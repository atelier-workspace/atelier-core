//! Backups of a workspace (ADR 0032 in the docs repository).
//!
//! A backup is **one file holding a complete copy of `workspace.db`**,
//! encrypted with the same key. The key comes from the recovery phrase, so
//! the phrase alone opens a backup on any computer. Named
//! `Atelier 2026-11-29 14-30-05.atelierbackup` (local time), it is also a
//! plain SQLCipher database: renamed `workspace.db` in an empty folder, the
//! app opens it like a workspace whose keys file is missing (ADR 0007). The
//! workspace's keys file is kept next to the backups: copied with one, it
//! lets the phrase of the workspace's atelier open it (ADR 0106).
//!
//! - [`BackupSource`]: where a workspace's database is, and its key. Taken
//!   from an open workspace ([`Workspace::backup_source`]); it can be sent
//!   to another thread, so a backup never blocks the interface.
//! - [`BackupFolder`]: the folder of a workspace's backups. It makes them
//!   ([`BackupFolder::back_up`]), lists them, says when the next automatic
//!   one is due ([`BackupFolder::is_backup_due`]) and keeps a limited number
//!   ([`BackupFolder::prune`]: the newest of each of the last 7 days, 4
//!   weeks and 6 months).
//! - [`restore_backup`]: puts a backup back in place of the workspace's
//!   database, after a backup of the current state ("before restore"). A
//!   backup made by an older release is accepted: the restored workspace
//!   is upgraded when it opens (ADR 0037).
//!
//! Backups made before a restore or before an upgrade
//! ([`BackupKind::BeforeUpgrade`], named `… before upgrade from layout
//! 11.atelierbackup`) are never pruned.
//!
//! Making a backup reads the database through its own connection, in one
//! read transaction: it copies one saved state, never half of a save, while
//! the app goes on saving (write-ahead log, ADR 0026). The copy is written
//! to a `.partial` file, checked (SQLite's integrity check, layout,
//! workspace id, number of documents), forced to the disk, and only then
//! renamed: a backup that has its final name is whole. An app killed
//! half-way leaves a `.partial` file, deleted by the next backup.
//!
//! [`Workspace::backup_source`]: crate::Workspace::backup_source

use std::fmt;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension, params};
use uuid::Uuid;

use super::FIRST_RELEASED_SCHEMA_VERSION;
use super::folder::lock_folder;
use super::folder::{KEYS_FILE_NAME, write_atomically};
use super::sqlite::{
    SCHEMA_VERSION, database_error, io_error, remove_if_present, sibling, sync_folder_of,
    written_by_version,
};
use crate::crypto::WorkspaceKey;
use crate::ids::WorkspaceId;
use crate::workspace::StoreError;

/// The extension of a backup file.
pub const BACKUP_EXTENSION: &str = "atelierbackup";

/// How long after the last backup the next automatic one is due.
pub const AUTOMATIC_BACKUP_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// How many days, weeks and months keep a backup each ([`BackupFolder::prune`]).
pub const KEPT_DAYS: usize = 7;
/// See [`KEPT_DAYS`].
pub const KEPT_WEEKS: usize = 4;
/// See [`KEPT_DAYS`].
pub const KEPT_MONTHS: usize = 6;

/// What every backup's file name starts with.
const NAME_PREFIX: &str = "Atelier ";
/// What the name of a backup made before a restore ends with (before the
/// extension).
const BEFORE_RESTORE_SUFFIX: &str = " before restore";
/// What the name of a backup made before an upgrade ends with, followed by
/// the layout version it holds.
const BEFORE_UPGRADE_SUFFIX: &str = " before upgrade from layout ";
/// The format of the date and time in a backup's name: no `:`, which the
/// macOS Finder shows as `/`.
const NAME_TIME_FORMAT: &str = "%Y-%m-%d %H-%M-%S";

/// What went wrong with a backup.
#[derive(Debug, Clone, PartialEq)]
pub enum BackupError {
    /// The workspace's database or the backup folder could not be read or
    /// written (a full disk, a removed drive…), or the backup's layout is
    /// from another version of Atelier.
    Store(StoreError),
    /// The key doesn't open this file: a backup of a workspace with another
    /// recovery phrase, or not a backup at all.
    NotABackup,
    /// The backup opens with this key but belongs to another workspace.
    OtherWorkspace,
    /// The file is a backup but is damaged: what SQLite found.
    Damaged(String),
    /// The workspace has no database file to back up (it lives in memory).
    NothingToBackUp,
}

impl fmt::Display for BackupError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BackupError::Store(error) => write!(formatter, "{error}"),
            BackupError::NotABackup => write!(
                formatter,
                "this file isn't a backup of this workspace (another recovery phrase, or not a backup)"
            ),
            BackupError::OtherWorkspace => {
                write!(formatter, "this backup belongs to another workspace")
            }
            BackupError::Damaged(problems) => {
                write!(formatter, "the backup is damaged: {problems}")
            }
            BackupError::NothingToBackUp => {
                write!(formatter, "this workspace isn't saved in a file")
            }
        }
    }
}

impl std::error::Error for BackupError {}

impl From<StoreError> for BackupError {
    fn from(error: StoreError) -> Self {
        BackupError::Store(error)
    }
}

/// What a backup copies: a workspace's database file and its key.
///
/// Taken from an open workspace with
/// [`Workspace::backup_source`](crate::Workspace::backup_source). It can be
/// sent to a background thread, and outlives the workspace: after the
/// workspace is closed, it still restores a backup ([`restore_backup`]).
#[derive(Clone, Debug)]
pub struct BackupSource {
    database_path: PathBuf,
    /// `None` for a plain database (tests).
    key: Option<WorkspaceKey>,
    workspace_id: WorkspaceId,
}

impl BackupSource {
    pub(crate) fn new(
        database_path: PathBuf,
        key: Option<WorkspaceKey>,
        workspace_id: WorkspaceId,
    ) -> Self {
        Self {
            database_path,
            key,
            workspace_id,
        }
    }

    /// The workspace whose database this is.
    pub fn workspace_id(&self) -> WorkspaceId {
        self.workspace_id
    }

    /// The workspace's key, `None` for a plain database (tests).
    pub(crate) fn key(&self) -> Option<&WorkspaceKey> {
        self.key.as_ref()
    }

    /// The workspace's database file.
    pub fn database_path(&self) -> &Path {
        &self.database_path
    }

    /// When the database was last written: the later of the file and of its
    /// write-ahead log, where each save goes first.
    fn last_written(&self) -> Result<SystemTime, BackupError> {
        let mut latest = modified_time(&self.database_path)?
            .ok_or_else(|| BackupError::Store(missing_file(&self.database_path)))?;
        if let Some(log_time) = modified_time(&sibling(&self.database_path, "wal"))? {
            latest = latest.max(log_time);
        }
        Ok(latest)
    }

    /// Opens a connection to the workspace's database, with its key.
    fn connect(&self) -> Result<Connection, BackupError> {
        let connection = Connection::open(&self.database_path).map_err(database_error)?;
        apply_key(&connection, self.key.as_ref())?;
        // A save in progress holds the database for a few milliseconds:
        // wait for it rather than fail.
        connection
            .busy_timeout(Duration::from_secs(10))
            .map_err(database_error)?;
        Ok(connection)
    }

    /// Copies the database into `destination`, a new file that is whole
    /// and checked once this returns. Any file already there is replaced.
    ///
    /// Reads one saved state, in one transaction, while the app may go on
    /// saving. Fails with [`BackupError::Damaged`] if the copy doesn't pass
    /// its checks; `destination` is then left untouched.
    pub fn copy_to(&self, destination: &Path) -> Result<(), BackupError> {
        let partial = partial_path(destination);
        remove_if_present(&partial)?;
        let result = self.write_checked_copy(&partial);
        if result.is_err() {
            // Best effort: a `.partial` file left here is deleted next time.
            let _ = remove_if_present(&partial);
        }
        result?;
        std::fs::rename(&partial, destination).map_err(|error| io_error(destination, &error))?;
        sync_folder_of(destination)?;
        Ok(())
    }

    /// Writes the copy to `partial`, checks it, and forces it to the disk.
    fn write_checked_copy(&self, partial: &Path) -> Result<(), BackupError> {
        let (document_count, layout_version) = {
            let connection = self.connect()?;
            let raw_key = self.key.as_ref().map(WorkspaceKey::sqlcipher_raw_key);
            connection
                .execute(
                    "ATTACH DATABASE ?1 AS backup KEY ?2",
                    params![
                        partial.to_string_lossy(),
                        raw_key.as_ref().map_or("", |key| key.as_str())
                    ],
                )
                .map_err(database_error)?;
            // The copy gives deleted space back like the workspace's file
            // (set before its first write), and is one file: no journal
            // next to it (a failed copy is deleted anyway).
            connection
                .execute_batch(
                    "PRAGMA backup.auto_vacuum = INCREMENTAL;
                     PRAGMA backup.journal_mode = OFF;
                     PRAGMA backup.synchronous = OFF;",
                )
                .map_err(database_error)?;
            // One read transaction: every table is copied from the same
            // saved state. The first read pins that state. (SQLite attaches
            // and sets the copy up outside a transaction only.)
            connection
                .execute_batch("BEGIN DEFERRED")
                .map_err(database_error)?;
            connection
                .query_row("SELECT count(*) FROM sqlite_master", [], |_| Ok(()))
                .map_err(|error| match error.sqlite_error_code() {
                    Some(ErrorCode::NotADatabase) => BackupError::NotABackup,
                    _ => BackupError::Store(database_error(error)),
                })?;
            let version: u32 = connection
                .pragma_query_value(None, "user_version", |row| row.get(0))
                .map_err(database_error)?;
            // A newer Atelier's layout (ADR 0039) is copied as it is,
            // without reading its documents: their tables may have changed.
            let document_count = if version > SCHEMA_VERSION {
                None
            } else {
                Some(count_documents(&connection)?)
            };
            connection
                .query_row("SELECT sqlcipher_export('backup')", [], |_| Ok(()))
                .map_err(database_error)?;
            connection
                .execute_batch(&format!(
                    "PRAGMA backup.user_version = {version}; COMMIT; DETACH DATABASE backup;"
                ))
                .map_err(database_error)?;
            (document_count, version)
        };
        match document_count {
            Some(document_count) => {
                // The copy has the source's layout, which may be an older
                // one (the backup made before an upgrade).
                let summary = inspect_from_layout(partial, self.key.as_ref(), layout_version)?;
                if summary.workspace_id != Some(self.workspace_id) {
                    return Err(BackupError::Damaged(
                        "the copy doesn't carry the workspace's id".to_string(),
                    ));
                }
                if summary.document_count != document_count {
                    return Err(BackupError::Damaged(format!(
                        "the copy has {} documents instead of {document_count}",
                        summary.document_count
                    )));
                }
            }
            None => check_newer_copy(
                partial,
                self.key.as_ref(),
                layout_version,
                self.workspace_id,
            )?,
        }
        File::open(partial)
            .and_then(|file| file.sync_all())
            .map_err(|error| io_error(partial, &error))?;
        Ok(())
    }
}

/// Why a backup was made.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BackupKind {
    /// Made by the app on its own, or asked for ("Back up now"). Kept by
    /// [`BackupFolder::prune`] for a limited time.
    Regular,
    /// The workspace as it was just before a backup was restored over it,
    /// so a restore can be undone. Never deleted by
    /// [`BackupFolder::prune`].
    BeforeRestore,
    /// The workspace as an older release left it, just before this version
    /// upgraded it (ADR 0037): the way back if an older Atelier must open
    /// it again. Never deleted by [`BackupFolder::prune`].
    BeforeUpgrade {
        /// The layout version it holds, written in its name.
        from_layout: u32,
    },
}

/// A backup file of a [`BackupFolder`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackupFile {
    path: PathBuf,
    made_at: DateTime,
    kind: BackupKind,
    size: u64,
}

impl BackupFile {
    /// The file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Why it was made.
    pub fn kind(&self) -> BackupKind {
        self.kind
    }

    /// Its size, in bytes.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// When it was made, in the computer's time zone, as written in its
    /// name: `2026-11-29 14:30`.
    pub fn made_at_text(&self) -> String {
        self.made_at.strftime("%Y-%m-%d %H:%M").to_string()
    }

    /// When it was made, as a point in time (read from its name, in the
    /// computer's time zone).
    pub fn made_at(&self) -> SystemTime {
        self.made_at
            .to_zoned_datetime(TimeZone::system())
            .ok()
            .and_then(|zoned| u64::try_from(zoned.timestamp().as_second()).ok())
            .map_or(SystemTime::UNIX_EPOCH, |seconds| {
                SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)
            })
    }
}

/// The folder holding a workspace's backups, by default
/// `<app data>/backups/<workspace id>/` (the app chooses it).
///
/// Only files named like Atelier's backups are listed, pruned or
/// touched: anything else the user puts there stays.
#[derive(Clone, Debug)]
pub struct BackupFolder {
    folder: PathBuf,
}

impl BackupFolder {
    /// The backups in `folder` (created by the first backup).
    pub fn new(folder: impl Into<PathBuf>) -> Self {
        Self {
            folder: folder.into(),
        }
    }

    /// The folder.
    pub fn path(&self) -> &Path {
        &self.folder
    }

    /// The backups, newest first. A missing folder holds none.
    pub fn list(&self) -> Result<Vec<BackupFile>, BackupError> {
        let entries = match std::fs::read_dir(&self.folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(io_error(&self.folder, &error).into()),
        };
        let mut backups = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|error| io_error(&self.folder, &error))?;
            let file_name = entry.file_name();
            let Some((made_at, kind)) = file_name.to_str().and_then(parse_backup_name) else {
                continue;
            };
            let metadata = entry
                .metadata()
                .map_err(|error| io_error(&entry.path(), &error))?;
            if !metadata.is_file() {
                continue;
            }
            backups.push(BackupFile {
                path: entry.path(),
                made_at,
                kind,
                size: metadata.len(),
            });
        }
        backups.sort_by_key(|backup| std::cmp::Reverse(backup.made_at));
        Ok(backups)
    }

    /// Keeps the workspace's keys file next to its backups: put back with a
    /// backup in an empty folder, on any computer, it lets the atelier's
    /// recovery phrase open it (ADR 0106). A workspace without one (tests)
    /// has nothing to keep.
    fn keep_keys_file(&self, source: &BackupSource) -> Result<(), BackupError> {
        let keys_path = source.database_path.with_file_name(KEYS_FILE_NAME);
        let bytes = match std::fs::read(&keys_path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(io_error(&keys_path, &error).into()),
        };
        write_atomically(&self.folder.join(KEYS_FILE_NAME), &bytes)?;
        Ok(())
    }

    /// Makes a backup of `source` now, of the given kind, and returns it.
    /// Deletes what an interrupted backup left first. Never deletes a
    /// backup: [`prune`](Self::prune) does, once this one is made.
    pub fn back_up(
        &self,
        source: &BackupSource,
        kind: BackupKind,
        now: SystemTime,
    ) -> Result<BackupFile, BackupError> {
        self.back_up_at(source, kind, local_time(now))
    }

    fn back_up_at(
        &self,
        source: &BackupSource,
        kind: BackupKind,
        now: DateTime,
    ) -> Result<BackupFile, BackupError> {
        std::fs::create_dir_all(&self.folder).map_err(|error| io_error(&self.folder, &error))?;
        self.remove_unfinished()?;
        // Two backups in the same second (a restore right after a backup):
        // the later one takes the next free second.
        let mut made_at = now;
        let path = loop {
            let path = self.folder.join(backup_name(made_at, kind));
            if !path.exists() {
                break path;
            }
            made_at = made_at
                .checked_add(jiff::Span::new().seconds(1))
                .map_err(|error| BackupError::Store(StoreError::Database(error.to_string())))?;
        };
        source.copy_to(&path)?;
        self.keep_keys_file(source)?;
        let size = std::fs::metadata(&path)
            .map_err(|error| io_error(&path, &error))?
            .len();
        Ok(BackupFile {
            path,
            made_at,
            kind,
            size,
        })
    }

    /// The backup of `source` made before upgrading it from layout
    /// `from_layout` (ADR 0037). Reuses the newest such backup if the
    /// database wasn't written since it was made: after a crash during the
    /// upgrade, the next try doesn't make a second, identical one.
    pub(crate) fn before_upgrade(
        &self,
        source: &BackupSource,
        from_layout: u32,
        now: SystemTime,
    ) -> Result<BackupFile, BackupError> {
        let kind = BackupKind::BeforeUpgrade { from_layout };
        if let Some(newest) = self.list()?.into_iter().find(|backup| backup.kind == kind) {
            // The file's own time says when the copy was finished.
            let finished_at = modified_time(newest.path())?.unwrap_or_else(|| newest.made_at());
            if source.last_written()? <= finished_at {
                return Ok(newest);
            }
        }
        self.back_up(source, kind, now)
    }

    /// Whether the next automatic backup is due: there is no regular
    /// backup yet, or the newest is older than
    /// [`AUTOMATIC_BACKUP_INTERVAL`] and the workspace was saved since.
    pub fn is_backup_due(
        &self,
        source: &BackupSource,
        now: SystemTime,
    ) -> Result<bool, BackupError> {
        let newest = self
            .list()?
            .into_iter()
            .find(|backup| backup.kind == BackupKind::Regular);
        let Some(newest) = newest else {
            return Ok(true);
        };
        let made_at = newest.made_at();
        let old_enough = now
            .duration_since(made_at)
            .is_ok_and(|age| age >= AUTOMATIC_BACKUP_INTERVAL);
        // The file's own time says when the copy was finished: anything
        // written after it is not in it.
        let finished_at = modified_time(newest.path())?.unwrap_or(made_at);
        Ok(old_enough && source.last_written()? > finished_at)
    }

    /// Deletes the regular backups no longer kept, and returns them. Kept:
    /// the newest backup of each of the last [`KEPT_DAYS`] days,
    /// [`KEPT_WEEKS`] weeks and [`KEPT_MONTHS`] months that have one
    /// (calendar periods, in the computer's time zone, so a holiday away
    /// from the computer doesn't empty the folder). Backups made before a
    /// restore or an upgrade are never deleted.
    pub fn prune(&self) -> Result<Vec<BackupFile>, BackupError> {
        let backups = self.list()?;
        let regular: Vec<DateTime> = backups
            .iter()
            .filter(|backup| backup.kind == BackupKind::Regular)
            .map(|backup| backup.made_at)
            .collect();
        let kept = kept_backups(&regular);
        let mut removed = Vec::new();
        for backup in backups {
            if backup.kind == BackupKind::Regular && !kept.contains(&backup.made_at) {
                remove_if_present(&backup.path)?;
                removed.push(backup);
            }
        }
        Ok(removed)
    }

    /// Deletes the `.partial` files of backups that were interrupted.
    fn remove_unfinished(&self) -> Result<(), BackupError> {
        let entries =
            std::fs::read_dir(&self.folder).map_err(|error| io_error(&self.folder, &error))?;
        for entry in entries {
            let entry = entry.map_err(|error| io_error(&self.folder, &error))?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let is_unfinished = name
                .strip_suffix(".partial")
                .and_then(parse_backup_name)
                .is_some();
            if is_unfinished {
                remove_if_present(&entry.path())?;
            }
        }
        Ok(())
    }
}

/// The made-at times to keep among `made_at` (any order): the newest of
/// each of the last days, weeks and months that have one.
fn kept_backups(made_at: &[DateTime]) -> Vec<DateTime> {
    let mut newest_first = made_at.to_vec();
    newest_first.sort_by_key(|time| std::cmp::Reverse(*time));
    let mut kept = Vec::new();
    keep_newest_per_period(&newest_first, KEPT_DAYS, &mut kept, |time| {
        (i32::from(time.year()), i32::from(time.day_of_year()))
    });
    keep_newest_per_period(&newest_first, KEPT_WEEKS, &mut kept, |time| {
        let week = time.iso_week_date();
        (i32::from(week.year()), i32::from(week.week()))
    });
    keep_newest_per_period(&newest_first, KEPT_MONTHS, &mut kept, |time| {
        (i32::from(time.year()), i32::from(time.month()))
    });
    kept
}

/// Adds to `kept` the newest time of each of the `period_count` latest
/// periods (`period_of` names a time's period) among `newest_first`.
fn keep_newest_per_period(
    newest_first: &[DateTime],
    period_count: usize,
    kept: &mut Vec<DateTime>,
    period_of: impl Fn(DateTime) -> (i32, i32),
) {
    let mut periods_seen: Vec<(i32, i32)> = Vec::new();
    for &time in newest_first {
        let period = period_of(time);
        if periods_seen.contains(&period) {
            continue;
        }
        if periods_seen.len() == period_count {
            break;
        }
        periods_seen.push(period);
        if !kept.contains(&time) {
            kept.push(time);
        }
    }
}

/// What a backup file holds, read with its key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackupSummary {
    /// The workspace it was made from (`None` for a database saved before
    /// workspaces had ids).
    pub workspace_id: Option<WorkspaceId>,
    /// How many documents it holds, the Bin's included.
    pub document_count: u64,
    /// Its layout version: older than [`SCHEMA_VERSION`] for a backup made
    /// by an older release, which is upgraded when the restored workspace
    /// opens (ADR 0037).
    pub layout_version: u32,
}

/// Opens the backup at `path` read-only with `key` and checks it: it is a
/// database this key opens, of a layout this version of Atelier reads or
/// upgrades (from [`FIRST_RELEASED_SCHEMA_VERSION`] to [`SCHEMA_VERSION`]),
/// and SQLite's integrity check passes. Reads the whole file.
///
/// Fails with [`BackupError::NotABackup`] if the key doesn't open it,
/// [`BackupError::Damaged`] if the check fails, and
/// [`BackupError::Store`] with [`StoreError::OlderPrototypeDatabase`] (a
/// prototype's layout) or [`StoreError::NewerDatabase`] (a newer Atelier's).
pub fn inspect_backup(path: &Path, key: &WorkspaceKey) -> Result<BackupSummary, BackupError> {
    inspect(path, Some(key))
}

fn inspect(path: &Path, key: Option<&WorkspaceKey>) -> Result<BackupSummary, BackupError> {
    inspect_from_layout(path, key, FIRST_RELEASED_SCHEMA_VERSION)
}

/// [`inspect`], accepting layouts from `oldest_layout` to
/// [`SCHEMA_VERSION`]. The tests pass an older `oldest_layout` than the
/// first release's, to check backups of older layouts before one exists.
fn inspect_from_layout(
    path: &Path,
    key: Option<&WorkspaceKey>,
    oldest_layout: u32,
) -> Result<BackupSummary, BackupError> {
    if !path.is_file() {
        return Err(BackupError::Store(missing_file(path)));
    }
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(database_error)?;
    apply_key(&connection, key)?;
    let version: u32 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(|error| match error.sqlite_error_code() {
            Some(ErrorCode::NotADatabase) => BackupError::NotABackup,
            _ => BackupError::Store(database_error(error)),
        })?;
    match version {
        // An empty database, or something else: not a workspace.
        0 => return Err(BackupError::NotABackup),
        supported if (oldest_layout..=SCHEMA_VERSION).contains(&supported) => {}
        older if older < oldest_layout => {
            return Err(BackupError::Store(StoreError::OlderPrototypeDatabase {
                found: older,
                supported: oldest_layout,
            }));
        }
        newer => {
            return Err(BackupError::Store(StoreError::NewerDatabase {
                found: newer,
                supported: SCHEMA_VERSION,
                written_by: written_by_version(&connection),
            }));
        }
    }
    let mut statement = connection
        .prepare("PRAGMA integrity_check")
        .map_err(database_error)?;
    let problems: Vec<String> = statement
        .query_map([], |row| row.get(0))
        .map_err(database_error)?
        .collect::<Result<_, _>>()
        .map_err(database_error)?;
    if problems != ["ok"] {
        return Err(BackupError::Damaged(problems.join("; ")));
    }
    let id_bytes: Option<Vec<u8>> = connection
        .query_row(
            "SELECT value FROM meta WHERE name = 'workspace_id'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(database_error)?;
    let workspace_id = match id_bytes {
        Some(bytes) => Some(WorkspaceId(Uuid::from_slice(&bytes).map_err(|_| {
            BackupError::Damaged("the workspace id has the wrong size".to_string())
        })?)),
        None => None,
    };
    let document_count = count_documents(&connection)?;
    Ok(BackupSummary {
        workspace_id,
        document_count,
        layout_version: version,
    })
}

/// Checks the copy of a workspace of a newer layout than this version's,
/// without reading its documents: SQLite's quick check passes, and the
/// copy has the same layout and the workspace's id.
///
/// Relies on the one part of the layout every version keeps: the `meta`
/// table and its `workspace_id` row (ADR 0039).
fn check_newer_copy(
    path: &Path,
    key: Option<&WorkspaceKey>,
    layout_version: u32,
    workspace_id: WorkspaceId,
) -> Result<(), BackupError> {
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(database_error)?;
    apply_key(&connection, key)?;
    let copied_layout: u32 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(database_error)?;
    if copied_layout != layout_version {
        return Err(BackupError::Damaged(format!(
            "the copy has layout {copied_layout} instead of {layout_version}"
        )));
    }
    let mut statement = connection
        .prepare("PRAGMA quick_check")
        .map_err(database_error)?;
    let problems: Vec<String> = statement
        .query_map([], |row| row.get(0))
        .map_err(database_error)?
        .collect::<Result<_, _>>()
        .map_err(database_error)?;
    if problems != ["ok"] {
        return Err(BackupError::Damaged(problems.join("; ")));
    }
    let id_bytes: Option<Vec<u8>> = connection
        .query_row(
            "SELECT value FROM meta WHERE name = 'workspace_id'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(database_error)?;
    if id_bytes.as_deref() != Some(workspace_id.0.as_bytes().as_slice()) {
        return Err(BackupError::Damaged(
            "the copy doesn't carry the workspace's id".to_string(),
        ));
    }
    Ok(())
}

/// Puts the backup at `backup` back in place of the database of `source`'s
/// workspace. **The workspace must be closed**: this takes the folder's
/// lock, and fails with [`StoreError::AlreadyOpen`] while an app holds it.
///
/// Nothing is lost: the backup is checked first (it must be of this
/// workspace), then the workspace as it is now is backed up into
/// `backups` ([`BackupKind::BeforeRestore`], returned), and only then is
/// the backup copied in. If the app stops half-way, the folder holds the
/// old database or the restored one, whole.
///
/// The workspace may have a newer layout than this version's (a newer
/// Atelier upgraded it, ADR 0039): it is then kept as it is in the
/// [`BackupKind::BeforeRestore`] backup. Moving its write-ahead log into
/// its main file is the only write this version makes to such a database:
/// it changes no content.
pub fn restore_backup(
    source: &BackupSource,
    backup: &Path,
    backups: &BackupFolder,
    now: SystemTime,
) -> Result<BackupFile, BackupError> {
    let folder = source
        .database_path
        .parent()
        .ok_or(BackupError::NothingToBackUp)?;
    let _lock = lock_folder(folder)?;
    restore_backup_in_locked_folder(source, backup, backups, now, FIRST_RELEASED_SCHEMA_VERSION)
}

/// [`restore_backup`], once the caller holds the folder's lock, accepting
/// backups of layouts from `oldest_layout` to [`SCHEMA_VERSION`].
pub(crate) fn restore_backup_in_locked_folder(
    source: &BackupSource,
    backup: &Path,
    backups: &BackupFolder,
    now: SystemTime,
    oldest_layout: u32,
) -> Result<BackupFile, BackupError> {
    check_backup_of(
        backup,
        source.key.as_ref(),
        source.workspace_id,
        oldest_layout,
    )?;
    let before_restore = backups.back_up(source, BackupKind::BeforeRestore, now)?;
    // Everything of the current database into its main file, so its
    // write-ahead log can go: a log left next to the restored file would
    // be replayed into it.
    {
        let connection = source.connect()?;
        connection
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .map_err(database_error)?;
        // Closing the last connection deletes the log and its shared
        // memory.
    }
    remove_if_present(&sibling(&source.database_path, "wal"))?;
    remove_if_present(&sibling(&source.database_path, "shm"))?;
    install_file(backup, &source.database_path)?;
    Ok(before_restore)
}

/// Checks that `backup` is a sound backup of the workspace `workspace_id`,
/// of a layout from `oldest_layout` to [`SCHEMA_VERSION`].
pub(crate) fn check_backup_of(
    backup: &Path,
    key: Option<&WorkspaceKey>,
    workspace_id: WorkspaceId,
    oldest_layout: u32,
) -> Result<(), BackupError> {
    let summary = inspect_from_layout(backup, key, oldest_layout)?;
    match summary.workspace_id {
        Some(id) if id == workspace_id => Ok(()),
        _ => Err(BackupError::OtherWorkspace),
    }
}

/// Copies `backup` to `database_path` so that the database is never half
/// written: into a temporary file next to it, forced to the disk, then
/// renamed over the database.
pub(crate) fn install_file(backup: &Path, database_path: &Path) -> Result<(), BackupError> {
    let restoring = sibling(database_path, "restoring");
    remove_if_present(&restoring)?;
    std::fs::copy(backup, &restoring).map_err(|error| io_error(backup, &error))?;
    File::open(&restoring)
        .and_then(|file| file.sync_all())
        .map_err(|error| io_error(&restoring, &error))?;
    std::fs::rename(&restoring, database_path).map_err(|error| io_error(database_path, &error))?;
    sync_folder_of(database_path)?;
    Ok(())
}

/// Gives `connection` the key of the database it opened.
fn apply_key(connection: &Connection, key: Option<&WorkspaceKey>) -> Result<(), BackupError> {
    if let Some(key) = key {
        connection
            .pragma_update(None, "key", key.sqlcipher_raw_key().as_str())
            .map_err(database_error)?;
    }
    Ok(())
}

/// How many documents the database holds.
fn count_documents(connection: &Connection) -> Result<u64, BackupError> {
    connection
        .query_row("SELECT count(*) FROM pages", [], |row| row.get::<_, i64>(0))
        .map(|count| u64::try_from(count).unwrap_or_default())
        .map_err(|error| match error.sqlite_error_code() {
            Some(ErrorCode::NotADatabase) => BackupError::NotABackup,
            _ => BackupError::Store(database_error(error)),
        })
}

/// When the file at `path` was last changed, `None` if there is none.
fn modified_time(path: &Path) -> Result<Option<SystemTime>, BackupError> {
    match std::fs::metadata(path).and_then(|metadata| metadata.modified()) {
        Ok(time) => Ok(Some(time)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io_error(path, &error).into()),
    }
}

fn missing_file(path: &Path) -> StoreError {
    StoreError::Database(format!("{}: no such file", path.display()))
}

/// `backup.atelierbackup` → `backup.atelierbackup.partial`.
fn partial_path(destination: &Path) -> PathBuf {
    let mut name = destination.as_os_str().to_owned();
    name.push(".partial");
    PathBuf::from(name)
}

/// `now` in the computer's time zone, to the second: what a backup's name
/// says.
fn local_time(now: SystemTime) -> DateTime {
    let time = jiff::Timestamp::try_from(now)
        .map(|timestamp| TimeZone::system().to_datetime(timestamp))
        .unwrap_or_default();
    time.with().subsec_nanosecond(0).build().unwrap_or(time)
}

/// The file name of a backup made at `made_at`.
fn backup_name(made_at: DateTime, kind: BackupKind) -> String {
    let suffix = match kind {
        BackupKind::Regular => String::new(),
        BackupKind::BeforeRestore => BEFORE_RESTORE_SUFFIX.to_string(),
        BackupKind::BeforeUpgrade { from_layout } => {
            format!("{BEFORE_UPGRADE_SUFFIX}{from_layout}")
        }
    };
    format!(
        "{NAME_PREFIX}{}{suffix}.{BACKUP_EXTENSION}",
        made_at.strftime(NAME_TIME_FORMAT)
    )
}

/// When the backup named `name` was made, and why; `None` for a file that
/// isn't named like a backup.
fn parse_backup_name(name: &str) -> Option<(DateTime, BackupKind)> {
    let stem = name
        .strip_prefix(NAME_PREFIX)?
        .strip_suffix(BACKUP_EXTENSION)?
        .strip_suffix('.')?;
    let (time_text, kind) = if let Some(time_text) = stem.strip_suffix(BEFORE_RESTORE_SUFFIX) {
        (time_text, BackupKind::BeforeRestore)
    } else if let Some((time_text, layout_text)) = stem.rsplit_once(BEFORE_UPGRADE_SUFFIX) {
        // Digits only: `u32::from_str` would also take a leading `+`.
        if layout_text.is_empty() || !layout_text.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let from_layout = layout_text.parse().ok()?;
        (time_text, BackupKind::BeforeUpgrade { from_layout })
    } else {
        (stem, BackupKind::Regular)
    };
    let made_at = DateTime::strptime(NAME_TIME_FORMAT, time_text).ok()?;
    Some((made_at, kind))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Workspace;
    use crate::storage::SqlitePageStore;
    use proptest::prelude::*;

    fn at(text: &str) -> DateTime {
        text.parse().unwrap()
    }

    fn test_key() -> WorkspaceKey {
        WorkspaceKey::from_bytes(&[9; 32]).unwrap()
    }

    /// A workspace saved in `folder`, encrypted, with a page and a search
    /// index entry; its backup source.
    fn saved_workspace(folder: &Path, titles: &[&str]) -> (Workspace, BackupSource) {
        let mut store =
            SqlitePageStore::open_encrypted(&folder.join("workspace.db"), &test_key()).unwrap();
        store
            .set_workspace_id(WorkspaceId(Uuid::from_bytes([4; 16])))
            .unwrap();
        let mut workspace = Workspace::open(store).unwrap();
        for title in titles {
            workspace.create_page(*title);
        }
        workspace.save_changes().unwrap();
        let source = workspace.backup_source().unwrap().unwrap();
        (workspace, source)
    }

    fn titles_in(database_path: &Path) -> Vec<String> {
        let store = SqlitePageStore::open_encrypted(database_path, &test_key()).unwrap();
        let workspace = Workspace::open(store).unwrap();
        let mut titles: Vec<String> = workspace
            .documents_matching("")
            .into_iter()
            .map(|document| workspace.info(document).unwrap().title.clone())
            .collect();
        titles.sort();
        titles
    }

    #[test]
    fn a_backup_name_reads_back() {
        let made_at = at("2026-11-29T14:30:05");
        for kind in [
            BackupKind::Regular,
            BackupKind::BeforeRestore,
            BackupKind::BeforeUpgrade { from_layout: 11 },
        ] {
            let name = backup_name(made_at, kind);
            assert_eq!(parse_backup_name(&name), Some((made_at, kind)));
        }
        assert_eq!(
            backup_name(made_at, BackupKind::Regular),
            "Atelier 2026-11-29 14-30-05.atelierbackup"
        );
        assert_eq!(
            backup_name(made_at, BackupKind::BeforeUpgrade { from_layout: 11 }),
            "Atelier 2026-11-29 14-30-05 before upgrade from layout 11.atelierbackup"
        );
    }

    #[test]
    fn other_files_are_not_backups() {
        for name in [
            "notes.txt",
            "Atelier 2026-11-29.atelierbackup",
            "Atelier 2026-11-29 14-30-05.atelierbackup.partial",
            "Atelier 2026-11-29 14-30-05.db",
            "Atelier 2026-11-29 14-30-05 before upgrade from layout .atelierbackup",
            "Atelier 2026-11-29 14-30-05 before upgrade from layout +11.atelierbackup",
            "Atelier 2026-11-29 14-30-05 before upgrade from layout eleven.atelierbackup",
        ] {
            assert_eq!(parse_backup_name(name), None, "{name}");
        }
    }

    #[test]
    fn a_backup_holds_the_saved_workspace_and_opens_with_its_key() {
        let folder = tempfile::tempdir().unwrap();
        let (_workspace, source) = saved_workspace(folder.path(), &["Kyoto", "Books"]);
        let backups = BackupFolder::new(folder.path().join("backups"));
        let backup = backups
            .back_up(&source, BackupKind::Regular, SystemTime::now())
            .unwrap();
        let summary = inspect_backup(backup.path(), &test_key()).unwrap();
        assert_eq!(summary.workspace_id, Some(source.workspace_id()));
        assert_eq!(
            titles_in(backup.path()),
            titles_in(&folder.path().join("workspace.db"))
        );
    }

    #[test]
    fn a_backup_is_encrypted() {
        let folder = tempfile::tempdir().unwrap();
        let (_workspace, source) = saved_workspace(folder.path(), &["Secret diary"]);
        let backups = BackupFolder::new(folder.path().join("backups"));
        let backup = backups
            .back_up(&source, BackupKind::Regular, SystemTime::now())
            .unwrap();
        let bytes = std::fs::read(backup.path()).unwrap();
        assert!(!bytes.starts_with(b"SQLite format 3"));
        assert!(!bytes.windows(6).any(|window| window == b"Secret"));
        let other_key = WorkspaceKey::from_bytes(&[1; 32]).unwrap();
        assert_eq!(
            inspect_backup(backup.path(), &other_key),
            Err(BackupError::NotABackup)
        );
    }

    #[test]
    fn a_backup_copies_the_search_index() {
        let folder = tempfile::tempdir().unwrap();
        let (_workspace, source) = saved_workspace(folder.path(), &["Kyoto temples"]);
        let backups = BackupFolder::new(folder.path().join("backups"));
        let backup = backups
            .back_up(&source, BackupKind::Regular, SystemTime::now())
            .unwrap();
        let connection = Connection::open(backup.path()).unwrap();
        apply_key(&connection, Some(&test_key())).unwrap();
        let found: i64 = connection
            .query_row(
                "SELECT count(*) FROM search WHERE search MATCH 'temples'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(found, 1);
    }

    #[test]
    fn a_backup_sees_the_latest_save_while_the_workspace_is_open() {
        let folder = tempfile::tempdir().unwrap();
        let (mut workspace, source) = saved_workspace(folder.path(), &["First"]);
        workspace.create_page("Second");
        workspace.save_changes().unwrap();
        let backups = BackupFolder::new(folder.path().join("backups"));
        let backup = backups
            .back_up(&source, BackupKind::Regular, SystemTime::now())
            .unwrap();
        assert_eq!(titles_in(backup.path()), ["First", "Second"]);
    }

    #[test]
    fn an_interrupted_backup_is_cleaned_up_by_the_next_one() {
        let folder = tempfile::tempdir().unwrap();
        let (_workspace, source) = saved_workspace(folder.path(), &["Page"]);
        let backups = BackupFolder::new(folder.path().join("backups"));
        std::fs::create_dir_all(backups.path()).unwrap();
        let leftover = backups
            .path()
            .join("Atelier 2026-01-01 10-00-00.atelierbackup.partial");
        std::fs::write(&leftover, b"half a backup").unwrap();
        backups
            .back_up(&source, BackupKind::Regular, SystemTime::now())
            .unwrap();
        assert!(!leftover.exists());
        assert_eq!(backups.list().unwrap().len(), 1);
    }

    #[test]
    fn two_backups_in_the_same_second_both_stay() {
        let folder = tempfile::tempdir().unwrap();
        let (_workspace, source) = saved_workspace(folder.path(), &["Page"]);
        let backups = BackupFolder::new(folder.path().join("backups"));
        let now = at("2026-11-29T14:30:05");
        let first = backups
            .back_up_at(&source, BackupKind::Regular, now)
            .unwrap();
        let second = backups
            .back_up_at(&source, BackupKind::Regular, now)
            .unwrap();
        assert_ne!(first.path(), second.path());
        assert_eq!(backups.list().unwrap().len(), 2);
    }

    #[test]
    fn a_backup_is_due_only_after_a_day_with_changes() {
        let folder = tempfile::tempdir().unwrap();
        let (mut workspace, source) = saved_workspace(folder.path(), &["Page"]);
        let backups = BackupFolder::new(folder.path().join("backups"));
        let now = SystemTime::now();
        assert!(
            backups.is_backup_due(&source, now).unwrap(),
            "no backup yet"
        );
        let backup = backups.back_up(&source, BackupKind::Regular, now).unwrap();
        let tomorrow = backup.made_at() + AUTOMATIC_BACKUP_INTERVAL + Duration::from_secs(1);
        assert!(
            !backups.is_backup_due(&source, tomorrow).unwrap(),
            "nothing saved since"
        );
        // The file system's clock has a coarse resolution on some systems.
        std::thread::sleep(Duration::from_millis(1100));
        workspace.create_page("Later");
        workspace.save_changes().unwrap();
        assert!(backups.is_backup_due(&source, tomorrow).unwrap());
        assert!(
            !backups.is_backup_due(&source, backup.made_at()).unwrap(),
            "too soon"
        );
    }

    #[test]
    fn a_backup_of_an_older_supported_layout_is_accepted() {
        // Before the first release, no older layout is supported yet: the
        // oldest accepted layout is lowered for the test.
        let folder = tempfile::tempdir().unwrap();
        let (_workspace, source) = saved_workspace(folder.path(), &["From an older release"]);
        let backup = BackupFolder::new(folder.path().join("backups"))
            .back_up(&source, BackupKind::Regular, SystemTime::now())
            .unwrap();
        let older = SCHEMA_VERSION - 1;
        {
            let connection = Connection::open(backup.path()).unwrap();
            apply_key(&connection, Some(&test_key())).unwrap();
            connection
                .pragma_update(None, "user_version", older)
                .unwrap();
        }

        let summary = inspect_from_layout(backup.path(), Some(&test_key()), older).unwrap();
        assert_eq!(summary.layout_version, older);
        assert_eq!(summary.document_count, 1);

        assert_eq!(
            inspect_from_layout(backup.path(), Some(&test_key()), SCHEMA_VERSION),
            Err(BackupError::Store(StoreError::OlderPrototypeDatabase {
                found: older,
                supported: SCHEMA_VERSION
            }))
        );
    }

    #[test]
    fn restoring_brings_the_backup_back_and_keeps_the_state_before() {
        let folder = tempfile::tempdir().unwrap();
        let database_path = folder.path().join("workspace.db");
        let (mut workspace, source) = saved_workspace(folder.path(), &["Kept"]);
        let backups = BackupFolder::new(folder.path().join("backups"));
        let backup = backups
            .back_up(&source, BackupKind::Regular, SystemTime::now())
            .unwrap();
        workspace.create_page("Added after the backup");
        workspace.save_changes().unwrap();

        drop(workspace);

        {
            // An app holding the folder, as `open_workspace_folder` does.
            let _app_lock = lock_folder(folder.path()).unwrap();
            assert!(
                matches!(
                    restore_backup(&source, backup.path(), &backups, SystemTime::now()),
                    Err(BackupError::Store(StoreError::AlreadyOpen(_)))
                ),
                "the workspace is open"
            );
        }

        let before = restore_backup(&source, backup.path(), &backups, SystemTime::now()).unwrap();
        assert_eq!(before.kind(), BackupKind::BeforeRestore);
        assert_eq!(titles_in(&database_path), ["Kept"]);
        assert_eq!(titles_in(before.path()), ["Added after the backup", "Kept"]);
        assert!(!sibling(&database_path, "restoring").exists());
    }

    /// Makes the closed workspace at `database_path` look like one a newer
    /// Atelier upgraded: a layout this version doesn't know, with its
    /// documents moved to a table it doesn't know either.
    fn make_it_newer(database_path: &Path) {
        let connection = Connection::open(database_path).unwrap();
        apply_key(&connection, Some(&test_key())).unwrap();
        connection
            .execute_batch(&format!(
                "ALTER TABLE pages RENAME TO documents_of_a_newer_layout;
                 INSERT OR REPLACE INTO meta (name, value)
                     VALUES ('written_by_version', CAST('9.0.0' AS BLOB));
                 PRAGMA user_version = {};",
                SCHEMA_VERSION + 1
            ))
            .unwrap();
    }

    #[test]
    fn a_workspace_of_a_newer_layout_is_backed_up_as_it_is() {
        let folder = tempfile::tempdir().unwrap();
        let database_path = folder.path().join("workspace.db");
        let (workspace, source) = saved_workspace(folder.path(), &["Written later"]);
        drop(workspace);
        make_it_newer(&database_path);

        let backup = BackupFolder::new(folder.path().join("backups"))
            .back_up(&source, BackupKind::Regular, SystemTime::now())
            .unwrap();

        let connection = Connection::open(backup.path()).unwrap();
        apply_key(&connection, Some(&test_key())).unwrap();
        let layout: u32 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(layout, SCHEMA_VERSION + 1);
        let documents: i64 = connection
            .query_row(
                "SELECT count(*) FROM documents_of_a_newer_layout",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(documents, 1);
    }

    #[test]
    fn the_copy_of_a_newer_workspace_must_carry_its_id() {
        let folder = tempfile::tempdir().unwrap();
        let (workspace, mut source) = saved_workspace(folder.path(), &["Written later"]);
        drop(workspace);
        make_it_newer(&folder.path().join("workspace.db"));
        source.workspace_id = WorkspaceId(Uuid::from_bytes([5; 16]));

        let backups = BackupFolder::new(folder.path().join("backups"));
        assert!(matches!(
            backups.back_up(&source, BackupKind::Regular, SystemTime::now()),
            Err(BackupError::Damaged(_))
        ));
        assert!(backups.list().unwrap().is_empty(), "no backup is left");
    }

    #[test]
    fn a_backup_from_before_an_update_is_restored_over_a_newer_workspace() {
        let folder = tempfile::tempdir().unwrap();
        let database_path = folder.path().join("workspace.db");
        let (workspace, source) = saved_workspace(folder.path(), &["Before the update"]);
        let backups = BackupFolder::new(folder.path().join("backups"));
        let before_update = backups
            .back_up(
                &source,
                BackupKind::BeforeUpgrade {
                    from_layout: SCHEMA_VERSION,
                },
                SystemTime::now(),
            )
            .unwrap();
        drop(workspace);
        make_it_newer(&database_path);

        let newer_kept =
            restore_backup(&source, before_update.path(), &backups, SystemTime::now()).unwrap();

        assert_eq!(titles_in(&database_path), ["Before the update"]);
        assert_eq!(newer_kept.kind(), BackupKind::BeforeRestore);
        let connection = Connection::open(newer_kept.path()).unwrap();
        apply_key(&connection, Some(&test_key())).unwrap();
        assert_eq!(
            written_by_version(&connection).as_deref(),
            Some("9.0.0"),
            "the newer workspace is kept whole"
        );
    }

    #[test]
    fn a_backup_of_another_workspace_is_not_restored() {
        let folder = tempfile::tempdir().unwrap();
        let other_folder = tempfile::tempdir().unwrap();
        let (workspace, source) = saved_workspace(folder.path(), &["Mine"]);
        let (other_workspace, mut other_source) = saved_workspace(other_folder.path(), &["Theirs"]);
        other_source.workspace_id = WorkspaceId(Uuid::from_bytes([5; 16]));
        drop(other_workspace);
        {
            let mut store = SqlitePageStore::open_encrypted(
                &other_folder.path().join("workspace.db"),
                &test_key(),
            )
            .unwrap();
            store.set_workspace_id(other_source.workspace_id).unwrap();
        }
        let backups = BackupFolder::new(other_folder.path().join("backups"));
        let other_backup = backups
            .back_up(&other_source, BackupKind::Regular, SystemTime::now())
            .unwrap();
        drop(workspace);
        let own_backups = BackupFolder::new(folder.path().join("backups"));
        assert_eq!(
            restore_backup(
                &source,
                other_backup.path(),
                &own_backups,
                SystemTime::now()
            ),
            Err(BackupError::OtherWorkspace)
        );
        assert_eq!(titles_in(&folder.path().join("workspace.db")), ["Mine"]);
        assert!(own_backups.list().unwrap().is_empty(), "nothing was done");
    }

    #[test]
    fn a_damaged_backup_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let (_workspace, source) = saved_workspace(folder.path(), &["Page"]);
        let backups = BackupFolder::new(folder.path().join("backups"));
        let backup = backups
            .back_up(&source, BackupKind::Regular, SystemTime::now())
            .unwrap();
        let mut bytes = std::fs::read(backup.path()).unwrap();
        let middle = bytes.len() / 2;
        for byte in &mut bytes[middle..middle + 64] {
            *byte ^= 0xff;
        }
        std::fs::write(backup.path(), bytes).unwrap();
        assert!(inspect_backup(backup.path(), &test_key()).is_err());
    }

    #[test]
    fn pruning_keeps_days_weeks_and_months() {
        // One backup a day, at noon, for a year.
        let first = at("2026-01-01T12:00:00");
        let made_at: Vec<DateTime> = (0..365)
            .map(|day| first.checked_add(jiff::Span::new().days(day)).unwrap())
            .collect();
        let mut kept = kept_backups(&made_at);
        kept.sort();
        let kept_text: Vec<String> = kept
            .iter()
            .map(|time| time.strftime("%Y-%m-%d").to_string())
            .collect();
        assert_eq!(
            kept_text,
            [
                // Months: the newest of July to November (December's is
                // the newest of all).
                "2026-07-31",
                "2026-08-31",
                "2026-09-30",
                "2026-10-31",
                "2026-11-30",
                // Weeks: the Sundays of the weeks before the last two (the
                // last week's newest and the one before's are days).
                "2026-12-13",
                "2026-12-20",
                // Days: the last 7.
                "2026-12-25",
                "2026-12-26",
                "2026-12-27",
                "2026-12-28",
                "2026-12-29",
                "2026-12-30",
                "2026-12-31",
            ]
        );
    }

    #[test]
    fn pruning_deletes_only_regular_backups_no_longer_kept() {
        let folder = tempfile::tempdir().unwrap();
        let (_workspace, source) = saved_workspace(folder.path(), &["Page"]);
        let backups = BackupFolder::new(folder.path().join("backups"));
        let first = at("2026-01-01T12:00:00");
        for day in 0..10 {
            let time = first.checked_add(jiff::Span::new().days(day)).unwrap();
            backups
                .back_up_at(&source, BackupKind::Regular, time)
                .unwrap();
        }
        backups
            .back_up_at(&source, BackupKind::BeforeRestore, first)
            .unwrap();
        let before_upgrade = BackupKind::BeforeUpgrade { from_layout: 11 };
        backups.back_up_at(&source, before_upgrade, first).unwrap();
        let foreign = backups.path().join("my notes.txt");
        std::fs::write(&foreign, b"mine").unwrap();
        let removed = backups.prune().unwrap();
        // Kept: the 7 last days (the 4th to the 10th, which also hold the
        // newest of their two weeks and of January). Removed: the 1st to
        // the 3rd.
        let removed_days: Vec<String> = removed
            .iter()
            .map(|backup| backup.made_at.strftime("%d").to_string())
            .collect();
        assert_eq!(removed_days, ["03", "02", "01"]);
        assert!(foreign.exists());
        let left = backups.list().unwrap();
        assert_eq!(left.len(), 9);
        assert!(
            left.iter()
                .any(|backup| backup.kind == BackupKind::BeforeRestore)
        );
        assert!(left.iter().any(|backup| backup.kind == before_upgrade));
    }

    proptest! {
        /// Whatever backups exist, pruning keeps the newest, keeps at most
        /// one per day, week and month counted, and pruning again keeps
        /// them all.
        #[test]
        fn pruning_keeps_the_newest_and_is_stable(
            offsets in prop::collection::vec(0i64..(400 * 24 * 60), 1..60)
        ) {
            let start = at("2025-06-01T00:00:00");
            let made_at: Vec<DateTime> = offsets
                .iter()
                .map(|minutes| start.checked_add(jiff::Span::new().minutes(*minutes)).unwrap())
                .collect();
            let kept = kept_backups(&made_at);
            let newest = made_at.iter().max().unwrap();
            prop_assert!(kept.contains(newest));
            prop_assert!(kept.len() <= KEPT_DAYS + KEPT_WEEKS + KEPT_MONTHS);
            for time in &kept {
                prop_assert!(made_at.contains(time));
            }
            let mut kept_again = kept_backups(&kept);
            let mut kept_sorted = kept.clone();
            kept_again.sort();
            kept_sorted.sort();
            prop_assert_eq!(kept_again, kept_sorted);
        }
    }
}
