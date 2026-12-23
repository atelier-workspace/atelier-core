//! A workspace on disk: a folder, encrypted, opened by one app at a time
//! (ADR 0007).
//!
//! ```text
//! <workspace folder>/
//! ├── workspace.db      the pages, encrypted with the workspace key
//! ├── workspace.db-wal  recent changes, while the app is open
//! ├── keys              the workspace's id, and how to recognize its key
//! └── workspace.lock    locked while an app has the workspace open
//! ```
//!
//! The keys file and the database go together: both carry the workspace's
//! id. [`open_workspace_folder`] looks at what the folder holds and never
//! decides alone when something is missing:
//!
//! | The folder holds | Outcome |
//! |---|---|
//! | nothing (new) | [`OpenedFolder::New`]: a phrase is made, **nothing is written** until [`NewWorkspace::create`] |
//! | a plain database (saved before encryption) | [`OpenedFolder::New`] too: `create` encrypts it in place |
//! | keys + database, key on this computer | [`OpenedFolder::Unlocked`] |
//! | keys + database, key not here | [`OpenedFolder::Locked`]: ask for the phrase |
//! | a database without keys file | [`OpenedFolder::Locked`]: the phrase reopens it and writes the keys file again |
//! | keys without database | [`OpenedFolder::DatabaseMissing`]: put it back, or start over (same phrase) |
//! | another workspace's database | [`StoreError::WrongDatabase`] |
//! | keys + database of an older release, key on this computer | [`OpenedFolder::NeedsUpgrade`]: back it up, upgrade it, open it (ADR 0037) |
//! | keys + database of a newer Atelier, key on this computer | [`OpenedFolder::Newer`]: update Atelier, or restore the backup from before that update (ADR 0039) |
//!
//! Opening with the phrase ([`LockedFolder::unlock`]) or from a backup
//! ([`MissingDatabase::restore_backup`]) may find an older release's
//! database too: they give an [`OpenedWorkspace`], ready or waiting for its
//! upgrade ([`PendingUpgrade`]). The phrase may also find a newer
//! Atelier's database ([`NewerWorkspace`]).
//!
//! A new folder can also take a workspace another device holds
//! ([`NewWorkspace::join`], ADR 0086): the recovery phrase gives the key,
//! the other device tells the id, and [`JoiningWorkspace::create`] makes
//! the workspace empty; sync then brings its pages.
//!
//! The workspace key is computed from the recovery phrase, so the phrase
//! alone always reopens the database.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use super::SqlitePageStore;
use super::backup::{
    BackupError, BackupFile, BackupFolder, BackupKind, BackupSource, check_backup_of, install_file,
    restore_backup_in_locked_folder,
};
use super::migrations::{UpgradePlan, upgrade};
use super::sqlite::{
    DatabasePeek, SCHEMA_VERSION, connect_with_key, encrypt_plain_database, io_error,
    is_plain_database, peek_database, sync_folder_of,
};
use crate::crypto::{
    DeviceSyncSecret, KeyError, KeyVault, KeysFile, RecoveryPhrase, SyncKeys, WorkspaceKey,
};
use crate::ids::WorkspaceId;
use crate::workspace::{PageStore, StoreError, Workspace};

/// The database file inside a workspace folder.
pub const DATABASE_FILE_NAME: &str = "workspace.db";

/// The keys file inside a workspace folder.
pub const KEYS_FILE_NAME: &str = "keys";

/// The lock file inside a workspace folder: locked while an app has the
/// workspace open, so a second app can't open it too.
pub const LOCK_FILE_NAME: &str = "workspace.lock";

/// What [`open_workspace_folder`] found.
#[derive(Debug)]
#[expect(
    clippy::large_enum_variant,
    reason = "made once per launch and taken apart at once; a box would only add noise"
)]
pub enum OpenedFolder {
    /// Opened with the key kept on this computer.
    Unlocked(Workspace),
    /// No workspace yet (or one saved before encryption): its phrase is
    /// ready to be shown, and [`NewWorkspace::create`] makes it.
    New(NewWorkspace),
    /// The recovery phrase is needed (see [`LockedFolder::reason`]).
    Locked(LockedFolder),
    /// The keys file is here but the database (the pages) is not.
    DatabaseMissing(MissingDatabase),
    /// The database was saved by an older release: it must be backed up
    /// and upgraded before it opens ([`PendingUpgrade::upgrade`]).
    NeedsUpgrade(PendingUpgrade),
    /// The database was upgraded by a newer Atelier: this version can't
    /// open it (ADR 0039).
    Newer(NewerWorkspace),
}

/// A workspace about to be made: its recovery phrase exists only here, in
/// memory, and nothing of it is written yet. Show the phrase, make sure the
/// user has stored it, then call [`create`](Self::create). Dropped before
/// that, it leaves the folder as it was, and the next opening makes another
/// phrase: no workspace ever exists whose phrase nobody saw.
///
/// The folder stays locked meanwhile, so a second app can't make the same
/// workspace.
#[derive(Debug)]
pub struct NewWorkspace {
    folder: PathBuf,
    workspace_id: WorkspaceId,
    phrase: RecoveryPhrase,
    lock: Option<File>,
}

impl NewWorkspace {
    /// The recovery phrase of the workspace to make. It is not kept anywhere.
    pub fn phrase(&self) -> &RecoveryPhrase {
        &self.phrase
    }

    /// Makes the workspace: keeps its key in `vault`, writes the keys file,
    /// then creates (or encrypts) the database. The workspace is empty if
    /// the folder was.
    ///
    /// After a failure it can be called again, with the same phrase. The
    /// order matters if the app stops half-way: once the keys file exists,
    /// the next launch finds the key and finishes encrypting a database
    /// that is still plain.
    ///
    /// Fails when the key, the keys file or the database can't be written,
    /// and if the workspace was already made.
    pub fn create(&mut self, vault: &mut dyn KeyVault) -> Result<Workspace, StoreError> {
        if self.lock.is_none() {
            return Err(StoreError::Database(
                "this workspace was already created".to_string(),
            ));
        }
        let key = self.phrase.workspace_key().map_err(StoreError::Key)?;
        make_workspace(
            &self.folder,
            self.workspace_id,
            &key,
            vault,
            &mut self.lock,
            false,
        )
    }

    /// Takes, instead of a new workspace, the workspace another device
    /// holds, whose recovery phrase is `phrase`: the folder stays locked
    /// and empty until [`JoiningWorkspace::create`] (ADR 0086).
    ///
    /// # Errors
    ///
    /// [`StoreError::Key`] if the phrase gives no key, and
    /// [`StoreError::Database`] if the folder already holds a database
    /// (one saved before encryption): its pages would be mixed into the
    /// other device's.
    pub fn join(self, phrase: &RecoveryPhrase) -> Result<JoiningWorkspace, StoreError> {
        let key = phrase.workspace_key().map_err(StoreError::Key)?;
        self.join_with_key(key)
    }

    /// [`join`](Self::join) with the workspace's key itself, as pairing
    /// gives it.
    ///
    /// # Errors
    ///
    /// [`StoreError::Database`] if the folder already holds a database.
    pub fn join_with_key(mut self, key: WorkspaceKey) -> Result<JoiningWorkspace, StoreError> {
        if has_database(&self.folder.join(DATABASE_FILE_NAME))? {
            return Err(StoreError::Database(
                "this folder already holds pages: a workspace can only be joined in an \
                 empty folder"
                    .to_string(),
            ));
        }
        Ok(JoiningWorkspace {
            folder: self.folder.clone(),
            key,
            lock: self.lock.take(),
        })
    }
}

/// An empty folder waiting for a workspace that another device holds
/// (ADR 0086): this device has its key, from the recovery phrase, and
/// learns its id from a device of the workspace, over sync
/// ([`SyncMessage::About`](crate::SyncMessage::About)). Nothing is
/// written before [`create`](Self::create); dropped, it leaves the folder
/// empty.
///
/// The folder stays locked meanwhile.
#[derive(Debug)]
pub struct JoiningWorkspace {
    folder: PathBuf,
    key: WorkspaceKey,
    lock: Option<File>,
}

impl JoiningWorkspace {
    /// The workspace's sync keys: enough to prove the key to a device of
    /// the workspace, and to read what it sends.
    pub fn sync_keys(&self) -> SyncKeys {
        SyncKeys::new(&self.key)
    }

    /// Gives up joining: the folder, still empty and locked, waits for a
    /// new workspace again, with a new recovery phrase.
    ///
    /// Fails only if the system can't give random bytes.
    pub fn give_up(mut self) -> Result<NewWorkspace, StoreError> {
        Ok(NewWorkspace {
            folder: self.folder.clone(),
            workspace_id: WorkspaceId::new(),
            phrase: RecoveryPhrase::generate().map_err(StoreError::Key)?,
            lock: self.lock.take(),
        })
    }

    /// Makes the workspace `workspace_id` in the folder, empty: keeps its
    /// key in `vault`, writes the keys file, then creates the database.
    /// Sync then brings the pages from the other devices; until the first
    /// ones arrive, it is [waiting for
    /// them](Workspace::is_waiting_for_its_pages), even after the app
    /// restarts.
    ///
    /// The id must be the one a device of the workspace sent: one that
    /// proved it holds the same key. Made with another id, the folder
    /// would hold a workspace of its own that its devices refuse to sync
    /// with (their databases' ids differ).
    ///
    /// Fails when the key, the keys file or the database can't be
    /// written, and if the workspace was already made.
    pub fn create(
        &mut self,
        workspace_id: WorkspaceId,
        vault: &mut dyn KeyVault,
    ) -> Result<Workspace, StoreError> {
        if self.lock.is_none() {
            return Err(StoreError::Database(
                "this workspace was already created".to_string(),
            ));
        }
        make_workspace(
            &self.folder,
            workspace_id,
            &self.key,
            vault,
            &mut self.lock,
            true,
        )
    }
}

/// Makes the workspace `workspace_id` in `folder`: keeps `key` in
/// `vault`, writes the keys file, then creates (or encrypts) the
/// database, marked as waiting for its pages if `joined`. The order
/// matters if the app stops half-way: once the keys file exists, the next
/// launch finds the key.
fn make_workspace(
    folder: &Path,
    workspace_id: WorkspaceId,
    key: &WorkspaceKey,
    vault: &mut dyn KeyVault,
    lock: &mut Option<File>,
    joined: bool,
) -> Result<Workspace, StoreError> {
    let keys_file = KeysFile::new(workspace_id, key).map_err(StoreError::Key)?;
    vault.store(workspace_id, key).map_err(StoreError::Key)?;
    if joined {
        // A copy joined again is a new device to the others. An earlier
        // copy may have left its sync secret in the vault, and the device
        // it names may have been removed: kept, it would stay refused.
        let secret = DeviceSyncSecret::generate().map_err(StoreError::Key)?;
        vault
            .store_sync_secret(workspace_id, &secret)
            .map_err(StoreError::Key)?;
    }
    write_folder(folder, &keys_file, key, lock, joined)
}

/// Makes a workspace of an atelier in `folder`, which holds none yet: its
/// key is in the keyring, so no vault keeps it (ADR 0106). `joined` if its
/// pages come from another device.
pub(super) fn make_database(
    folder: &Path,
    keys_file: &KeysFile,
    key: &WorkspaceKey,
    joined: bool,
) -> Result<Workspace, StoreError> {
    let mut lock = Some(lock_folder(folder)?);
    write_folder(folder, keys_file, key, &mut lock, joined)
}

/// Writes the keys file, then the database, and opens it.
fn write_folder(
    folder: &Path,
    keys_file: &KeysFile,
    key: &WorkspaceKey,
    lock: &mut Option<File>,
    joined: bool,
) -> Result<Workspace, StoreError> {
    write_atomically(&folder.join(KEYS_FILE_NAME), &keys_file.encode())?;
    // A plain database predates every release: it is never upgraded.
    let mut store = open_store(&folder.join(DATABASE_FILE_NAME), key)?;
    store.set_workspace_id(keys_file.workspace_id())?;
    if joined {
        store.set_waiting_for_its_pages(true)?;
    }
    finish_opening(store, lock)
}

/// A workspace opened with its key: ready, or saved by an older release and
/// waiting for its upgrade.
#[derive(Debug)]
pub enum OpenedWorkspace {
    /// Opened. Boxed: a workspace is much bigger than a pending upgrade,
    /// and is moved out once.
    Ready(Box<Workspace>),
    /// Must be upgraded first ([`PendingUpgrade::upgrade`]).
    NeedsUpgrade(PendingUpgrade),
    /// Upgraded by a newer Atelier: this version can't open it.
    Newer(NewerWorkspace),
}

impl OpenedWorkspace {
    /// The workspace if it opened, `None` if it waits for its upgrade.
    pub fn into_ready(self) -> Option<Workspace> {
        match self {
            OpenedWorkspace::Ready(workspace) => Some(*workspace),
            OpenedWorkspace::NeedsUpgrade(_) | OpenedWorkspace::Newer(_) => None,
        }
    }
}

/// A workspace saved by an older release of Atelier, waiting for its
/// upgrade (ADR 0037). It stays locked (no other app can open it) until
/// it is upgraded or dropped. Nothing in the folder has changed yet.
///
/// Opening it takes two calls, so the slow part can run off the
/// interface's thread: [`upgrade`](Self::upgrade) (the backup and the
/// transaction, on any thread), then [`UpgradedWorkspace::open`] (quick,
/// on the thread that keeps the [`Workspace`], which can't move between
/// threads).
#[derive(Debug)]
pub struct PendingUpgrade {
    folder: PathBuf,
    key: WorkspaceKey,
    workspace_id: WorkspaceId,
    from_layout: u32,
    plan: UpgradePlan,
    lock: Option<File>,
}

impl PendingUpgrade {
    /// The workspace folder.
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// The workspace to upgrade: its backups go in its own folder.
    pub fn workspace_id(&self) -> WorkspaceId {
        self.workspace_id
    }

    /// The layout version the database has now.
    pub fn from_layout(&self) -> u32 {
        self.from_layout
    }

    /// Backs the workspace up into `backups` ([`BackupKind::BeforeUpgrade`],
    /// never pruned), then upgrades it to this version's layout in one
    /// transaction. Reads and writes the whole database: run it off the
    /// interface's thread. Then [`UpgradedWorkspace::open`] opens it.
    ///
    /// On failure, the database is as it was (the transaction is rolled
    /// back) and the folder stays locked: [`FailedUpgrade`] gives the
    /// error and this pending upgrade back, to show the error and try
    /// again. The backup, if made, stays.
    ///
    /// [`BackupKind::BeforeUpgrade`]: super::BackupKind::BeforeUpgrade
    pub fn upgrade(
        self,
        backups: &BackupFolder,
        now: SystemTime,
    ) -> Result<UpgradedWorkspace, Box<FailedUpgrade>> {
        match self.run_upgrade(backups, now) {
            Ok(()) => Ok(UpgradedWorkspace {
                folder: self.folder,
                key: self.key,
                workspace_id: self.workspace_id,
                lock: self.lock,
            }),
            Err(error) => Err(Box::new(FailedUpgrade {
                pending: self,
                error,
            })),
        }
    }

    /// The backup, then the transaction.
    fn run_upgrade(&self, backups: &BackupFolder, now: SystemTime) -> Result<(), BackupError> {
        let database_path = self.folder.join(DATABASE_FILE_NAME);
        let source = BackupSource::new(
            database_path.clone(),
            Some(self.key.clone()),
            self.workspace_id,
        );
        backups.before_upgrade(&source, self.from_layout, now)?;
        let mut connection = connect_with_key(&database_path, &self.key)?;
        upgrade(&mut connection, self.plan.steps, SCHEMA_VERSION, now)?;
        Ok(())
    }
}

/// An upgrade that failed: nothing changed in the database, and the folder
/// is still locked by [`pending`](Self::pending), ready to try again.
#[derive(Debug)]
pub struct FailedUpgrade {
    /// The workspace, still waiting for its upgrade.
    pub pending: PendingUpgrade,
    /// Why it failed.
    pub error: BackupError,
}

/// A workspace just upgraded, still locked, ready to open: see
/// [`PendingUpgrade::upgrade`].
#[derive(Debug)]
pub struct UpgradedWorkspace {
    folder: PathBuf,
    key: WorkspaceKey,
    workspace_id: WorkspaceId,
    lock: Option<File>,
}

impl UpgradedWorkspace {
    /// Opens the upgraded workspace. Quick (the database is already in the
    /// current layout): call it on the thread that keeps the workspace.
    pub fn open(mut self) -> Result<Workspace, StoreError> {
        let database_path = self.folder.join(DATABASE_FILE_NAME);
        let mut store = SqlitePageStore::open_encrypted(&database_path, &self.key)?;
        check_workspace_id(&mut store, self.workspace_id)?;
        finish_opening(store, &mut self.lock)
    }
}

/// A workspace whose database a newer Atelier upgraded to a layout this
/// version doesn't know (ADR 0039). It stays locked (no other app can open
/// it) until it is dropped. Nothing in the folder was changed.
///
/// Two ways out: update Atelier, or put back the backup that newer
/// Atelier made before its upgrade ([`restore_backup`](Self::restore_backup)),
/// losing what was written since but keeping it in a backup.
#[derive(Debug)]
pub struct NewerWorkspace {
    folder: PathBuf,
    key: WorkspaceKey,
    workspace_id: WorkspaceId,
    found_layout: u32,
    written_by: Option<String>,
    readable_from: Option<u32>,
    plan: UpgradePlan,
    lock: Option<File>,
}

impl NewerWorkspace {
    /// The workspace folder.
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// The workspace: its backups go in its own folder.
    pub fn workspace_id(&self) -> WorkspaceId {
        self.workspace_id
    }

    /// The layout version of its database, newer than [`SCHEMA_VERSION`].
    pub fn found_layout(&self) -> u32 {
        self.found_layout
    }

    /// The version of Atelier that upgraded it, if the database says.
    pub fn written_by(&self) -> Option<&str> {
        self.written_by.as_deref()
    }

    /// Whether this version can still read the workspace, read-only
    /// ([`open_read_only`](Self::open_read_only)): every step the newer
    /// Atelier took since this version's layout kept older readers, as its
    /// `meta` row `readable_from_layout` says (ADR 0039). A database
    /// without the row can't be read.
    pub fn can_be_read(&self) -> bool {
        self.readable_from
            .is_some_and(|readable_from| readable_from <= SCHEMA_VERSION)
    }

    /// Opens the workspace **read-only** ([`Workspace::is_read_only`]):
    /// it shows everything, refuses every change, and nothing in its
    /// folder is ever written. The folder stays locked as long as the
    /// workspace is open.
    ///
    /// Fails with [`StoreError::NewerDatabase`] if this version can't read
    /// it ([`can_be_read`](Self::can_be_read) is false), like
    /// [`Workspace::open`] if a document can't be read, and if it was
    /// already opened.
    pub fn open_read_only(&mut self) -> Result<Workspace, StoreError> {
        if !self.can_be_read() {
            return Err(StoreError::NewerDatabase {
                found: self.found_layout,
                supported: SCHEMA_VERSION,
                written_by: self.written_by.clone(),
            });
        }
        let database_path = self.folder.join(DATABASE_FILE_NAME);
        let store = SqlitePageStore::open_read_only(&database_path, &self.key)?;
        finish_opening(store, &mut self.lock)
    }

    /// The backups in `backups` made just before a newer Atelier upgraded
    /// the workspace, that this version opens: newest first. The first is
    /// the one to offer.
    pub fn before_update_backups(
        &self,
        backups: &BackupFolder,
    ) -> Result<Vec<BackupFile>, BackupError> {
        let readable = self.plan.oldest_layout..=SCHEMA_VERSION;
        Ok(backups
            .list()?
            .into_iter()
            .filter(|backup| {
                matches!(backup.kind(), BackupKind::BeforeUpgrade { from_layout }
                    if readable.contains(&from_layout))
            })
            .collect())
    }

    /// Puts `backup` (one of [`before_update_backups`](Self::before_update_backups))
    /// in place of the newer database, then opens it: ready, or waiting for
    /// its upgrade if an older release made it.
    ///
    /// The newer database is first kept whole in `backups`
    /// ([`BackupKind::BeforeRestore`]): nothing written by the newer
    /// Atelier is lost, a newer Atelier can restore it.
    ///
    /// Fails with [`BackupError::OtherWorkspace`] for another workspace's
    /// backup; the folder is then left as it was and stays locked.
    pub fn restore_backup(
        &mut self,
        backup: &Path,
        backups: &BackupFolder,
        now: SystemTime,
    ) -> Result<OpenedWorkspace, BackupError> {
        let database_path = self.folder.join(DATABASE_FILE_NAME);
        let source = BackupSource::new(
            database_path.clone(),
            Some(self.key.clone()),
            self.workspace_id,
        );
        restore_backup_in_locked_folder(&source, backup, backups, now, self.plan.oldest_layout)?;
        match open_or_upgrade(&database_path, &self.key, self.plan)? {
            StoreOrUpgrade::Store(mut store) => {
                check_workspace_id(&mut store, self.workspace_id)?;
                Ok(OpenedWorkspace::Ready(Box::new(finish_opening(
                    store,
                    &mut self.lock,
                )?)))
            }
            StoreOrUpgrade::Upgrade { from_layout, .. } => {
                Ok(OpenedWorkspace::NeedsUpgrade(PendingUpgrade {
                    folder: self.folder.clone(),
                    key: self.key.clone(),
                    workspace_id: self.workspace_id,
                    from_layout,
                    plan: self.plan,
                    lock: self.lock.take(),
                }))
            }
            // The backup was checked: it is of a layout this version reads.
            StoreOrUpgrade::Newer(peek) => Err(BackupError::Store(newer_database_error(&peek))),
        }
    }
}

/// Why a folder needs its recovery phrase.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LockReason {
    /// This computer doesn't keep the key (a copy, another computer, a
    /// reset keychain).
    KeyNotOnThisComputer,
    /// The keychain failed or refused.
    KeychainFailed(KeyError),
    /// The keys file is missing: the phrase reopens the database and the
    /// keys file is written again.
    KeysFileMissing,
}

/// A workspace folder waiting for its recovery phrase. It stays locked (no
/// other app can open it) until [`unlock`](Self::unlock) succeeds or it is
/// dropped.
#[derive(Debug)]
pub struct LockedFolder {
    folder: PathBuf,
    keys_file: Option<KeysFile>,
    lock: Option<File>,
    reason: LockReason,
    plan: UpgradePlan,
}

impl LockedFolder {
    /// Why the phrase is needed.
    pub fn reason(&self) -> &LockReason {
        &self.reason
    }

    /// The workspace folder.
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// Opens the workspace with its recovery phrase, writes its keys file
    /// again if it was missing, and keeps the key in `vault` so the next
    /// launches don't ask again. A database saved by an older release is
    /// not opened yet: it waits for its upgrade
    /// ([`OpenedWorkspace::NeedsUpgrade`]).
    ///
    /// A wrong phrase gives [`StoreError::Key`]`(`[`KeyError::WrongPhrase`]`)`
    /// and leaves the folder locked: the user can try again.
    pub fn unlock(
        &mut self,
        phrase: &RecoveryPhrase,
        vault: &mut dyn KeyVault,
    ) -> Result<OpenedWorkspace, StoreError> {
        let key = match &self.keys_file {
            Some(keys_file) => keys_file.key_from(phrase),
            None => phrase.workspace_key(),
        }
        .map_err(StoreError::Key)?;
        let database_path = self.folder.join(DATABASE_FILE_NAME);
        let opening = match open_or_upgrade(&database_path, &key, self.plan) {
            Ok(opening) => opening,
            // Without a keys file, the database is the only judge.
            Err(StoreError::CannotDecrypt) if self.keys_file.is_none() => {
                return Err(StoreError::Key(KeyError::WrongPhrase));
            }
            Err(StoreError::CannotDecrypt) => return Err(StoreError::WrongDatabase),
            Err(error) => return Err(error),
        };
        match opening {
            StoreOrUpgrade::Store(mut store) => {
                let workspace_id = match &self.keys_file {
                    Some(keys_file) => keys_file.workspace_id(),
                    None => {
                        let workspace_id = store.workspace_id()?.unwrap_or_default();
                        self.write_keys_file(workspace_id, &key)?;
                        workspace_id
                    }
                };
                check_workspace_id(&mut store, workspace_id)?;
                // If the keychain refuses, the workspace still opens: the
                // phrase will be asked again next time.
                let _ = vault.store(workspace_id, &key);
                finish_opening(store, &mut self.lock)
                    .map(|workspace| OpenedWorkspace::Ready(Box::new(workspace)))
            }
            StoreOrUpgrade::Upgrade {
                from_layout,
                workspace_id: found_id,
            } => {
                let workspace_id = match &self.keys_file {
                    Some(keys_file) => {
                        check_found_id(found_id, keys_file.workspace_id())?;
                        keys_file.workspace_id()
                    }
                    None => {
                        let workspace_id = found_id.ok_or_else(released_database_without_id)?;
                        self.write_keys_file(workspace_id, &key)?;
                        workspace_id
                    }
                };
                let _ = vault.store(workspace_id, &key);
                Ok(OpenedWorkspace::NeedsUpgrade(PendingUpgrade {
                    folder: self.folder.clone(),
                    key,
                    workspace_id,
                    from_layout,
                    plan: self.plan,
                    lock: self.lock.take(),
                }))
            }
            StoreOrUpgrade::Newer(peek) => {
                let workspace_id = match &self.keys_file {
                    Some(keys_file) => {
                        check_found_id(peek.workspace_id, keys_file.workspace_id())?;
                        keys_file.workspace_id()
                    }
                    None => {
                        let workspace_id =
                            peek.workspace_id.ok_or_else(released_database_without_id)?;
                        self.write_keys_file(workspace_id, &key)?;
                        workspace_id
                    }
                };
                let _ = vault.store(workspace_id, &key);
                Ok(OpenedWorkspace::Newer(NewerWorkspace {
                    folder: self.folder.clone(),
                    key,
                    workspace_id,
                    found_layout: peek.layout,
                    written_by: peek.written_by,
                    readable_from: peek.readable_from,
                    plan: self.plan,
                    lock: self.lock.take(),
                }))
            }
        }
    }

    /// Writes the keys file of `workspace_id` again (it was missing).
    fn write_keys_file(
        &mut self,
        workspace_id: WorkspaceId,
        key: &WorkspaceKey,
    ) -> Result<(), StoreError> {
        let keys_file = KeysFile::new(workspace_id, key).map_err(StoreError::Key)?;
        write_atomically(&self.folder.join(KEYS_FILE_NAME), &keys_file.encode())?;
        self.keys_file = Some(keys_file);
        Ok(())
    }
}

/// A workspace folder whose keys file is here but whose database is not
/// (moved, deleted, a backup restored half-way).
#[derive(Debug)]
pub struct MissingDatabase {
    folder: PathBuf,
    keys_file: KeysFile,
    lock: Option<File>,
    /// The key, if this computer keeps it.
    key: Option<WorkspaceKey>,
    plan: UpgradePlan,
}

impl MissingDatabase {
    /// The workspace folder, to show in the Finder (so the user can put the
    /// database back).
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// Whether this computer keeps the key: starting over then needs no
    /// phrase.
    pub fn has_key(&self) -> bool {
        self.key.is_some()
    }

    /// Starts over with an empty workspace, **keeping the same recovery
    /// phrase** (and key). Needs the phrase if this computer doesn't keep
    /// the key.
    pub fn start_over(
        &mut self,
        phrase: Option<&RecoveryPhrase>,
        vault: &mut dyn KeyVault,
    ) -> Result<Workspace, StoreError> {
        let key = self.key_with(phrase)?;
        let database_path = self.folder.join(DATABASE_FILE_NAME);
        let mut store = SqlitePageStore::open_encrypted(&database_path, &key)?;
        store.set_workspace_id(self.keys_file.workspace_id())?;
        let _ = vault.store(self.keys_file.workspace_id(), &key);
        finish_opening(store, &mut self.lock)
    }

    /// Puts a backup of this workspace in place of the missing database,
    /// then opens the workspace (ADR 0032). Needs the phrase if this
    /// computer doesn't keep the key. A backup made by an older release
    /// is put back, then waits for its upgrade
    /// ([`OpenedWorkspace::NeedsUpgrade`]).
    ///
    /// Fails with [`BackupError::OtherWorkspace`] for another workspace's
    /// backup, and [`BackupError::NotABackup`] for a file the key doesn't
    /// open; the folder is then left as it was.
    pub fn restore_backup(
        &mut self,
        backup: &Path,
        phrase: Option<&RecoveryPhrase>,
        vault: &mut dyn KeyVault,
    ) -> Result<OpenedWorkspace, BackupError> {
        let key = self.key_with(phrase)?;
        let workspace_id = self.keys_file.workspace_id();
        check_backup_of(backup, Some(&key), workspace_id, self.plan.oldest_layout)?;
        let database_path = self.folder.join(DATABASE_FILE_NAME);
        install_file(backup, &database_path)?;
        let _ = vault.store(workspace_id, &key);
        match open_or_upgrade(&database_path, &key, self.plan)? {
            StoreOrUpgrade::Store(mut store) => {
                check_workspace_id(&mut store, workspace_id)?;
                Ok(OpenedWorkspace::Ready(Box::new(finish_opening(
                    store,
                    &mut self.lock,
                )?)))
            }
            StoreOrUpgrade::Upgrade { from_layout, .. } => {
                Ok(OpenedWorkspace::NeedsUpgrade(PendingUpgrade {
                    folder: self.folder.clone(),
                    key,
                    workspace_id,
                    from_layout,
                    plan: self.plan,
                    lock: self.lock.take(),
                }))
            }
            // The backup was checked: it is of a layout this version reads.
            StoreOrUpgrade::Newer(peek) => Err(BackupError::Store(newer_database_error(&peek))),
        }
    }

    /// The workspace's key: the one this computer keeps, or the one
    /// `phrase` gives if it is this workspace's.
    fn key_with(&self, phrase: Option<&RecoveryPhrase>) -> Result<WorkspaceKey, StoreError> {
        match (&self.key, phrase) {
            (Some(key), _) => Ok(key.clone()),
            (None, Some(phrase)) => self.keys_file.key_from(phrase).map_err(StoreError::Key),
            (None, None) => Err(StoreError::Key(KeyError::WrongPhrase)),
        }
    }
}

/// Opens (or creates) the encrypted workspace in `folder`, locking it for
/// this app. See the module documentation for every outcome.
///
/// Fails with [`StoreError::AlreadyOpen`] if another app has it open, with
/// [`StoreError::WrongDatabase`] if its database belongs to another
/// workspace, and like [`Workspace::open`] if it is damaged.
pub fn open_workspace_folder(
    folder: &Path,
    vault: &mut dyn KeyVault,
) -> Result<OpenedFolder, StoreError> {
    open_workspace_folder_with(folder, vault, UpgradePlan::RELEASED)
}

/// [`open_workspace_folder`], upgrading the layouts of `plan` (the tests
/// give one of their own).
pub(crate) fn open_workspace_folder_with(
    folder: &Path,
    vault: &mut dyn KeyVault,
    plan: UpgradePlan,
) -> Result<OpenedFolder, StoreError> {
    std::fs::create_dir_all(folder).map_err(|error| io_error(folder, &error))?;
    let mut lock = Some(lock_folder(folder)?);
    let database_path = folder.join(DATABASE_FILE_NAME);
    let keys_path = folder.join(KEYS_FILE_NAME);
    let keys_file = read_keys_file(&keys_path)?;
    let has_database = has_database(&database_path)?;

    let Some(keys_file) = keys_file else {
        if has_database && !is_plain_database(&database_path)? {
            return Ok(OpenedFolder::Locked(LockedFolder {
                folder: folder.to_path_buf(),
                keys_file: None,
                lock,
                reason: LockReason::KeysFileMissing,
                plan,
            }));
        }
        // New, or plain: nothing is written before the phrase was shown.
        return Ok(OpenedFolder::New(NewWorkspace {
            folder: folder.to_path_buf(),
            workspace_id: WorkspaceId::new(),
            phrase: RecoveryPhrase::generate().map_err(StoreError::Key)?,
            lock,
        }));
    };

    let kept_key = match vault.load(keys_file.workspace_id()) {
        Ok(Some(key)) if keys_file.matches(&key).map_err(StoreError::Key)? => Ok(Some(key)),
        // A key that isn't this workspace's (an old one): ignored.
        Ok(_) => Ok(None),
        Err(error) => Err(error),
    };

    if !has_database {
        return Ok(OpenedFolder::DatabaseMissing(MissingDatabase {
            folder: folder.to_path_buf(),
            keys_file,
            lock,
            key: kept_key.ok().flatten(),
            plan,
        }));
    }

    match kept_key {
        Ok(Some(key)) => {
            let opening = match open_or_upgrade(&database_path, &key, plan) {
                Err(StoreError::CannotDecrypt) => return Err(StoreError::WrongDatabase),
                result => result?,
            };
            match opening {
                StoreOrUpgrade::Store(mut store) => {
                    check_workspace_id(&mut store, keys_file.workspace_id())?;
                    finish_opening(store, &mut lock).map(OpenedFolder::Unlocked)
                }
                StoreOrUpgrade::Upgrade {
                    from_layout,
                    workspace_id: found_id,
                } => {
                    check_found_id(found_id, keys_file.workspace_id())?;
                    Ok(OpenedFolder::NeedsUpgrade(PendingUpgrade {
                        folder: folder.to_path_buf(),
                        key,
                        workspace_id: keys_file.workspace_id(),
                        from_layout,
                        plan,
                        lock: lock.take(),
                    }))
                }
                StoreOrUpgrade::Newer(peek) => {
                    check_found_id(peek.workspace_id, keys_file.workspace_id())?;
                    Ok(OpenedFolder::Newer(NewerWorkspace {
                        folder: folder.to_path_buf(),
                        key,
                        workspace_id: keys_file.workspace_id(),
                        found_layout: peek.layout,
                        written_by: peek.written_by,
                        readable_from: peek.readable_from,
                        plan,
                        lock: lock.take(),
                    }))
                }
            }
        }
        Ok(None) => Ok(OpenedFolder::Locked(LockedFolder {
            folder: folder.to_path_buf(),
            keys_file: Some(keys_file),
            lock,
            reason: LockReason::KeyNotOnThisComputer,
            plan,
        })),
        Err(error) => Ok(OpenedFolder::Locked(LockedFolder {
            folder: folder.to_path_buf(),
            keys_file: Some(keys_file),
            lock,
            reason: LockReason::KeychainFailed(error),
            plan,
        })),
    }
}

/// Opens the database with `key`, encrypting it first if it is still plain
/// (or creating it if there is none).
fn open_store(database_path: &Path, key: &WorkspaceKey) -> Result<SqlitePageStore, StoreError> {
    if has_database(database_path)? && is_plain_database(database_path)? {
        encrypt_plain_database(database_path, key)?;
    }
    SqlitePageStore::open_encrypted(database_path, key)
}

/// The store of a database, or the upgrade it needs before it opens.
enum StoreOrUpgrade {
    /// The database opens as it is.
    Store(SqlitePageStore),
    /// The database was saved by an older release, at layout
    /// `from_layout`, for the workspace `workspace_id` (if it says).
    Upgrade {
        from_layout: u32,
        workspace_id: Option<WorkspaceId>,
    },
    /// The database was upgraded by a newer Atelier: nothing is opened.
    Newer(DatabasePeek),
}

/// Opens the database at `database_path` with `key`, unless it was saved by
/// an older release that `plan` upgrades, or by a newer Atelier: then
/// nothing is opened or written yet, and what it needs is returned.
fn open_or_upgrade(
    database_path: &Path,
    key: &WorkspaceKey,
    plan: UpgradePlan,
) -> Result<StoreOrUpgrade, StoreError> {
    if has_database(database_path)? && !is_plain_database(database_path)? {
        let peek = peek_database(database_path, key)?;
        if peek.layout > SCHEMA_VERSION {
            return Ok(StoreOrUpgrade::Newer(peek));
        }
        if plan.needs_upgrade(peek.layout) {
            return Ok(StoreOrUpgrade::Upgrade {
                from_layout: peek.layout,
                workspace_id: peek.workspace_id,
            });
        }
    }
    open_store(database_path, key).map(StoreOrUpgrade::Store)
}

/// The error a newer Atelier's database gives where it can't be offered
/// as a [`NewerWorkspace`].
fn newer_database_error(peek: &DatabasePeek) -> StoreError {
    StoreError::NewerDatabase {
        found: peek.layout,
        supported: SCHEMA_VERSION,
        written_by: peek.written_by.clone(),
    }
}

/// Checks that a database waiting for its upgrade belongs to
/// `workspace_id`. Unlike [`check_workspace_id`], never writes: the
/// database must stay as it is until its backup is made.
fn check_found_id(found: Option<WorkspaceId>, workspace_id: WorkspaceId) -> Result<(), StoreError> {
    match found {
        Some(found) if found == workspace_id => Ok(()),
        Some(_) => Err(StoreError::WrongDatabase),
        None => Err(released_database_without_id()),
    }
}

/// Every released database carries its workspace's id; one that doesn't
/// is damaged.
fn released_database_without_id() -> StoreError {
    StoreError::DamagedIndex("the database of an older release has no workspace id".to_string())
}

/// Makes sure the database belongs to `workspace_id`, writing the id if
/// the database has none yet (saved before ids were kept).
fn check_workspace_id(
    store: &mut SqlitePageStore,
    workspace_id: WorkspaceId,
) -> Result<(), StoreError> {
    match store.workspace_id()? {
        Some(stored_id) if stored_id == workspace_id => Ok(()),
        Some(_) => Err(StoreError::WrongDatabase),
        None => store.set_workspace_id(workspace_id),
    }
}

/// Hands the folder's lock to the store, then reads the workspace. The lock
/// is only taken on success, so a failure leaves the folder locked for
/// another try.
fn finish_opening(
    mut store: SqlitePageStore,
    lock: &mut Option<File>,
) -> Result<Workspace, StoreError> {
    let Some(workspace_lock) = lock.take() else {
        return Err(StoreError::Database(
            "this workspace folder was already opened".to_string(),
        ));
    };
    store.hold_folder_lock(workspace_lock);
    Workspace::open(store)
}

/// How long [`lock_folder`] keeps trying before it says the workspace is
/// open in another app.
///
/// The lock belongs to the open lock file, not to the app: a process
/// starting at that moment (the app converting a cover image, say)
/// shares every open file until it has started, so a workspace just
/// closed can stay locked for a few milliseconds. Long enough to outlast
/// that on a busy computer, short enough that a workspace really open
/// elsewhere is still reported at once.
const LOCK_PATIENCE: Duration = Duration::from_millis(500);

/// The pause between two tries of [`lock_folder`].
const LOCK_RETRY_PAUSE: Duration = Duration::from_millis(5);

/// Locks `workspace.lock`, so no other app opens the workspace. Fails with
/// [`StoreError::AlreadyOpen`] if the lock is still taken after
/// [`LOCK_PATIENCE`].
pub(crate) fn lock_folder(folder: &Path) -> Result<File, StoreError> {
    let lock_path = folder.join(LOCK_FILE_NAME);
    let lock_file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .map_err(|error| io_error(&lock_path, &error))?;
    let give_up_at = Instant::now() + LOCK_PATIENCE;
    loop {
        match lock_file.try_lock() {
            Ok(()) => return Ok(lock_file),
            Err(TryLockError::WouldBlock) if Instant::now() < give_up_at => {
                std::thread::sleep(LOCK_RETRY_PAUSE);
            }
            Err(TryLockError::WouldBlock) => {
                return Err(StoreError::AlreadyOpen(folder.display().to_string()));
            }
            Err(TryLockError::Error(error)) => return Err(io_error(&lock_path, &error)),
        }
    }
}

/// The keys file, `None` if the folder has none.
pub(super) fn read_keys_file(keys_path: &Path) -> Result<Option<KeysFile>, StoreError> {
    match std::fs::read(keys_path) {
        Ok(bytes) => KeysFile::decode(&bytes).map(Some).map_err(StoreError::Key),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io_error(keys_path, &error)),
    }
}

/// Whether the folder holds a database with something in it. An empty file
/// (created, never written) is removed and counts as none.
pub(super) fn has_database(database_path: &Path) -> Result<bool, StoreError> {
    match std::fs::metadata(database_path) {
        Ok(metadata) if metadata.len() > 0 => Ok(true),
        Ok(_) => {
            std::fs::remove_file(database_path).map_err(|error| io_error(database_path, &error))?;
            Ok(false)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(io_error(database_path, &error)),
    }
}

/// Writes `bytes` to `path` so that the file is never half written, even
/// after a power cut: into a temporary file first, forced to the disk, then
/// renamed over the old one, and the rename forced to the disk too.
/// Without the first sync, the rename could reach the disk before the
/// bytes, leaving an empty file.
pub(super) fn write_atomically(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    use std::io::Write;
    let mut temporary_name = path.as_os_str().to_owned();
    temporary_name.push(".new");
    let temporary = PathBuf::from(temporary_name);
    let mut file = File::create(&temporary).map_err(|error| io_error(&temporary, &error))?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|error| io_error(&temporary, &error))?;
    drop(file);
    std::fs::rename(&temporary, path).map_err(|error| io_error(path, &error))?;
    sync_folder_of(path)
}

#[cfg(test)]
mod tests {
    use rusqlite::Transaction;

    use super::*;
    use crate::crypto::MemoryKeyVault;
    use crate::storage::BackupKind;
    use crate::storage::migrations::MigrationStep;
    use crate::storage::sqlite::{database_error, layout_version};

    /// The layout the tests pretend an older release saved.
    const OLDER: u32 = SCHEMA_VERSION - 1;

    /// A test step from [`OLDER`]: marks the database, so a test sees the
    /// step ran.
    const MARK: MigrationStep = MigrationStep {
        from: OLDER,
        keeps_older_readers: false,
        run: |transaction: &Transaction<'_>| {
            transaction
                .execute(
                    "INSERT INTO meta (name, value) VALUES ('upgraded', x'01')",
                    [],
                )
                .map(|_| ())
                .map_err(database_error)
        },
    };

    /// A test step from [`OLDER`] that fails, like a full disk.
    const FAIL: MigrationStep = MigrationStep {
        from: OLDER,
        keeps_older_readers: false,
        run: |_| Err(StoreError::Database("the disk is full".to_string())),
    };

    fn plan(steps: &'static [MigrationStep]) -> UpgradePlan {
        UpgradePlan {
            oldest_layout: OLDER,
            steps,
        }
    }

    /// A workspace in `folder` with one page, closed, then marked as
    /// saved by an older release ([`OLDER`]). Returns its phrase.
    fn older_release_workspace(folder: &Path, vault: &mut MemoryKeyVault) -> RecoveryPhrase {
        let OpenedFolder::New(mut new) = open_workspace_folder(folder, vault).unwrap() else {
            panic!("a new folder creates a workspace");
        };
        let mut workspace = new.create(vault).unwrap();
        let phrase = RecoveryPhrase::parse(&new.phrase().to_text()).unwrap();
        workspace.create_page("Written by an older release");
        workspace.save_changes().unwrap();
        drop(workspace);
        set_layout(&folder.join(DATABASE_FILE_NAME), &phrase, OLDER);
        phrase
    }

    fn set_layout(path: &Path, phrase: &RecoveryPhrase, layout: u32) {
        let connection = connect_with_key(path, &phrase.workspace_key().unwrap()).unwrap();
        connection
            .pragma_update(None, "user_version", layout)
            .unwrap();
    }

    fn layout_of(path: &Path, phrase: &RecoveryPhrase) -> u32 {
        let connection = connect_with_key(path, &phrase.workspace_key().unwrap()).unwrap();
        layout_version(&connection).unwrap()
    }

    fn page_titles(workspace: &Workspace) -> Vec<String> {
        workspace
            .root_documents()
            .iter()
            .map(|&document| workspace.info(document).unwrap().title.clone())
            .collect()
    }

    #[test]
    fn joining_a_workspace_again_gives_this_device_a_new_sync_identity() {
        let folder = tempfile::tempdir().unwrap();
        let mut vault = MemoryKeyVault::default();
        let workspace_id = WorkspaceId::new();
        // What an earlier copy of this workspace left in the keychain: the
        // other devices may have removed the device known by it.
        let earlier = vault.device_sync_secret(workspace_id).unwrap();

        let OpenedFolder::New(new) =
            open_workspace_folder(&folder.path().join("again"), &mut vault).unwrap()
        else {
            panic!("a new folder creates a workspace");
        };
        let phrase = RecoveryPhrase::generate().unwrap();
        new.join(&phrase)
            .unwrap()
            .create(workspace_id, &mut vault)
            .unwrap();

        let now = vault.device_sync_secret(workspace_id).unwrap();
        assert_ne!(now.as_bytes(), earlier.as_bytes());
    }

    #[test]
    fn a_workspace_of_an_older_release_is_backed_up_upgraded_and_opened() {
        let folder = tempfile::tempdir().unwrap();
        let workspace_folder = folder.path().join("workspace");
        let mut vault = MemoryKeyVault::default();
        let phrase = older_release_workspace(&workspace_folder, &mut vault);
        let database_path = workspace_folder.join(DATABASE_FILE_NAME);
        let database_before = std::fs::read(&database_path).unwrap();

        let OpenedFolder::NeedsUpgrade(pending) =
            open_workspace_folder_with(&workspace_folder, &mut vault, plan(&[MARK])).unwrap()
        else {
            panic!("an older release's workspace waits for its upgrade");
        };
        assert_eq!(pending.from_layout(), OLDER);
        assert_eq!(
            std::fs::read(&database_path).unwrap(),
            database_before,
            "nothing is written before the upgrade"
        );

        let backups = BackupFolder::new(folder.path().join("backups"));
        let workspace = pending
            .upgrade(&backups, SystemTime::now())
            .unwrap()
            .open()
            .unwrap();

        assert_eq!(page_titles(&workspace), ["Written by an older release"]);
        let upgrade = workspace.versions().last_upgrade.as_ref();
        assert_eq!(
            upgrade.map(|upgrade| upgrade.by.as_str()),
            Some(env!("CARGO_PKG_VERSION")),
            "the opened workspace says which version upgraded it"
        );
        let made = backups.list().unwrap();
        assert_eq!(made.len(), 1);
        assert_eq!(
            made[0].kind(),
            BackupKind::BeforeUpgrade { from_layout: OLDER }
        );
        assert_eq!(layout_of(made[0].path(), &phrase), OLDER);
        drop(workspace);
        assert_eq!(layout_of(&database_path, &phrase), SCHEMA_VERSION);
        assert!(matches!(
            open_workspace_folder(&workspace_folder, &mut vault).unwrap(),
            OpenedFolder::Unlocked(_)
        ));
    }

    #[test]
    fn the_slow_part_of_an_upgrade_can_run_on_another_thread() {
        fn can_move_between_threads<T: Send>() {}
        can_move_between_threads::<PendingUpgrade>();
        can_move_between_threads::<UpgradedWorkspace>();
        can_move_between_threads::<FailedUpgrade>();
    }

    #[test]
    fn a_failed_upgrade_changes_nothing_and_its_backup_is_reused() {
        let folder = tempfile::tempdir().unwrap();
        let workspace_folder = folder.path().join("workspace");
        let mut vault = MemoryKeyVault::default();
        let phrase = older_release_workspace(&workspace_folder, &mut vault);
        let backups = BackupFolder::new(folder.path().join("backups"));

        let OpenedFolder::NeedsUpgrade(pending) =
            open_workspace_folder_with(&workspace_folder, &mut vault, plan(&[FAIL])).unwrap()
        else {
            panic!("an older release's workspace waits for its upgrade");
        };
        let failed = pending.upgrade(&backups, SystemTime::now()).unwrap_err();
        assert!(matches!(
            failed.error,
            BackupError::Store(StoreError::Database(_))
        ));
        let pending = failed.pending;
        let database_path = workspace_folder.join(DATABASE_FILE_NAME);
        assert_eq!(layout_of(&database_path, &phrase), OLDER);
        assert!(
            matches!(
                open_workspace_folder(&workspace_folder, &mut vault),
                Err(StoreError::AlreadyOpen(_))
            ),
            "the folder stays locked after a failed upgrade"
        );
        drop(pending);

        // The next try (a fixed app, say) reuses the backup: the database
        // didn't change since.
        let OpenedFolder::NeedsUpgrade(pending) =
            open_workspace_folder_with(&workspace_folder, &mut vault, plan(&[MARK])).unwrap()
        else {
            panic!("still waiting for its upgrade");
        };
        pending.upgrade(&backups, SystemTime::now()).unwrap();
        assert_eq!(backups.list().unwrap().len(), 1);
    }

    #[test]
    fn opening_with_the_phrase_finds_the_upgrade_too() {
        let folder = tempfile::tempdir().unwrap();
        let workspace_folder = folder.path().join("workspace");
        let phrase = older_release_workspace(&workspace_folder, &mut MemoryKeyVault::default());
        let mut other_computer = MemoryKeyVault::default();

        let OpenedFolder::Locked(mut locked) =
            open_workspace_folder_with(&workspace_folder, &mut other_computer, plan(&[MARK]))
                .unwrap()
        else {
            panic!("another computer asks for the phrase");
        };
        let OpenedWorkspace::NeedsUpgrade(pending) =
            locked.unlock(&phrase, &mut other_computer).unwrap()
        else {
            panic!("the phrase opens it, then it waits for its upgrade");
        };
        let backups = BackupFolder::new(folder.path().join("backups"));
        let workspace = pending
            .upgrade(&backups, SystemTime::now())
            .unwrap()
            .open()
            .unwrap();
        assert_eq!(page_titles(&workspace), ["Written by an older release"]);
    }

    #[test]
    fn a_backup_of_an_older_release_is_restored_then_upgraded() {
        let folder = tempfile::tempdir().unwrap();
        let workspace_folder = folder.path().join("workspace");
        let mut vault = MemoryKeyVault::default();
        let phrase = older_release_workspace(&workspace_folder, &mut vault);
        let database_path = workspace_folder.join(DATABASE_FILE_NAME);
        // A backup made by the older release is a copy of its database.
        let backup = folder.path().join("older.atelierbackup");
        std::fs::copy(&database_path, &backup).unwrap();
        std::fs::remove_file(&database_path).unwrap();

        let OpenedFolder::DatabaseMissing(mut missing) =
            open_workspace_folder_with(&workspace_folder, &mut vault, plan(&[MARK])).unwrap()
        else {
            panic!("the pages are missing");
        };
        let OpenedWorkspace::NeedsUpgrade(pending) =
            missing.restore_backup(&backup, None, &mut vault).unwrap()
        else {
            panic!("the restored backup waits for its upgrade");
        };
        assert_eq!(layout_of(&database_path, &phrase), OLDER);
        let backups = BackupFolder::new(folder.path().join("backups"));
        let workspace = pending
            .upgrade(&backups, SystemTime::now())
            .unwrap()
            .open()
            .unwrap();
        assert_eq!(page_titles(&workspace), ["Written by an older release"]);
    }

    /// The workspace in `folder` (closed), as a newer Atelier leaves it:
    /// first its backup from before the update in `backups`, then a layout
    /// this version doesn't know, written by "9.0.0", that layouts from
    /// `readable_from` can still read. When this version can (its own
    /// layout or older), the update only added a column and a table, as a
    /// step that keeps older readers does.
    fn updated_by_a_newer_atelier(
        folder: &Path,
        phrase: &RecoveryPhrase,
        backups: &BackupFolder,
        readable_from: u32,
    ) {
        let database_path = folder.join(DATABASE_FILE_NAME);
        let key = phrase.workspace_key().unwrap();
        let workspace_id = peek_database(&database_path, &key)
            .unwrap()
            .workspace_id
            .expect("the workspace has an id");
        let source = BackupSource::new(database_path.clone(), Some(key.clone()), workspace_id);
        backups
            .back_up(
                &source,
                BackupKind::BeforeUpgrade {
                    from_layout: SCHEMA_VERSION,
                },
                SystemTime::now(),
            )
            .unwrap();
        let connection = connect_with_key(&database_path, &key).unwrap();
        connection
            .execute_batch(&format!(
                "INSERT OR REPLACE INTO meta (name, value)
                     VALUES ('written_by_version', CAST('9.0.0' AS BLOB)),
                            ('readable_from_layout', CAST('{readable_from}' AS BLOB));
                 PRAGMA user_version = {};",
                SCHEMA_VERSION + 1
            ))
            .unwrap();
        if readable_from <= SCHEMA_VERSION {
            connection
                .execute_batch(
                    "ALTER TABLE pages ADD COLUMN colour TEXT;
                     CREATE TABLE reminders (id BLOB PRIMARY KEY, due INTEGER);",
                )
                .unwrap();
        }
    }

    /// A workspace with one page, in `folder`, closed. Returns its phrase.
    fn closed_workspace(folder: &Path, vault: &mut MemoryKeyVault, title: &str) -> RecoveryPhrase {
        let OpenedFolder::New(mut new) = open_workspace_folder(folder, vault).unwrap() else {
            panic!("a new folder creates a workspace");
        };
        let mut workspace = new.create(vault).unwrap();
        let phrase = RecoveryPhrase::parse(&new.phrase().to_text()).unwrap();
        workspace.create_page(title);
        workspace.save_changes().unwrap();
        phrase
    }

    #[test]
    fn a_workspace_of_a_newer_atelier_is_left_as_it_is() {
        let folder = tempfile::tempdir().unwrap();
        let workspace_folder = folder.path().join("workspace");
        let mut vault = MemoryKeyVault::default();
        let phrase = closed_workspace(&workspace_folder, &mut vault, "Before the update");
        let backups = BackupFolder::new(folder.path().join("backups"));
        updated_by_a_newer_atelier(&workspace_folder, &phrase, &backups, SCHEMA_VERSION + 1);
        let database_path = workspace_folder.join(DATABASE_FILE_NAME);
        let database_before = std::fs::read(&database_path).unwrap();

        let OpenedFolder::Newer(newer) =
            open_workspace_folder(&workspace_folder, &mut vault).unwrap()
        else {
            panic!("a newer Atelier's workspace isn't opened");
        };
        assert_eq!(newer.found_layout(), SCHEMA_VERSION + 1);
        assert_eq!(newer.written_by(), Some("9.0.0"));
        assert!(!newer.can_be_read(), "its update lost older readers");
        assert_eq!(std::fs::read(&database_path).unwrap(), database_before);
        assert!(
            matches!(
                open_workspace_folder(&workspace_folder, &mut vault),
                Err(StoreError::AlreadyOpen(_))
            ),
            "the folder stays locked while the choice is shown"
        );
        let offered = newer.before_update_backups(&backups).unwrap();
        assert_eq!(offered.len(), 1);
    }

    /// Every file of `folder`, by name, with its bytes.
    fn files_of(folder: &Path) -> Vec<(String, Vec<u8>)> {
        let mut files: Vec<(String, Vec<u8>)> = std::fs::read_dir(folder)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (
                    entry.file_name().to_string_lossy().into_owned(),
                    std::fs::read(entry.path()).unwrap(),
                )
            })
            .collect();
        files.sort();
        files
    }

    #[test]
    fn a_newer_workspace_that_keeps_older_readers_opens_read_only() {
        let folder = tempfile::tempdir().unwrap();
        let workspace_folder = folder.path().join("workspace");
        let mut vault = MemoryKeyVault::default();
        let phrase = closed_workspace(&workspace_folder, &mut vault, "Before the update");
        let backups = BackupFolder::new(folder.path().join("backups"));
        updated_by_a_newer_atelier(&workspace_folder, &phrase, &backups, SCHEMA_VERSION);
        let files_before = files_of(&workspace_folder);

        let OpenedFolder::Newer(mut newer) =
            open_workspace_folder(&workspace_folder, &mut vault).unwrap()
        else {
            panic!("a newer Atelier's workspace isn't opened as it is");
        };
        assert!(newer.can_be_read());
        let mut workspace = newer.open_read_only().unwrap();

        assert!(workspace.is_read_only());
        assert_eq!(page_titles(&workspace), ["Before the update"]);
        assert!(
            matches!(
                open_workspace_folder(&workspace_folder, &mut vault),
                Err(StoreError::AlreadyOpen(_))
            ),
            "the folder stays locked while it is read"
        );
        workspace.create_page("Never written");
        workspace.close(std::time::Duration::from_secs(5)).unwrap();
        drop(newer);
        assert_eq!(files_of(&workspace_folder), files_before);
    }

    #[test]
    fn a_newer_workspace_that_lost_older_readers_is_not_read() {
        let folder = tempfile::tempdir().unwrap();
        let workspace_folder = folder.path().join("workspace");
        let mut vault = MemoryKeyVault::default();
        let phrase = closed_workspace(&workspace_folder, &mut vault, "Before the update");
        let backups = BackupFolder::new(folder.path().join("backups"));
        updated_by_a_newer_atelier(&workspace_folder, &phrase, &backups, SCHEMA_VERSION + 1);

        let OpenedFolder::Newer(mut newer) =
            open_workspace_folder(&workspace_folder, &mut vault).unwrap()
        else {
            panic!("a newer Atelier's workspace isn't opened as it is");
        };

        assert!(!newer.can_be_read());
        assert!(matches!(
            newer.open_read_only(),
            Err(StoreError::NewerDatabase { written_by: Some(version), .. }) if version == "9.0.0"
        ));
    }

    #[test]
    fn the_backup_from_before_the_update_is_restored_and_the_newer_one_kept() {
        let folder = tempfile::tempdir().unwrap();
        let workspace_folder = folder.path().join("workspace");
        let mut vault = MemoryKeyVault::default();
        let phrase = closed_workspace(&workspace_folder, &mut vault, "Before the update");
        let backups = BackupFolder::new(folder.path().join("backups"));
        updated_by_a_newer_atelier(&workspace_folder, &phrase, &backups, SCHEMA_VERSION + 1);

        let OpenedFolder::Newer(mut newer) =
            open_workspace_folder(&workspace_folder, &mut vault).unwrap()
        else {
            panic!("a newer Atelier's workspace isn't opened");
        };
        let before_update = newer.before_update_backups(&backups).unwrap().remove(0);
        let OpenedWorkspace::Ready(workspace) = newer
            .restore_backup(before_update.path(), &backups, SystemTime::now())
            .unwrap()
        else {
            panic!("the backup is of this version's layout");
        };

        assert_eq!(page_titles(&workspace), ["Before the update"]);
        let kept = backups
            .list()
            .unwrap()
            .into_iter()
            .find(|backup| backup.kind() == BackupKind::BeforeRestore)
            .expect("the newer workspace is kept");
        assert_eq!(layout_of(kept.path(), &phrase), SCHEMA_VERSION + 1);
    }

    #[test]
    fn the_phrase_finds_a_newer_atelier_workspace_too() {
        let folder = tempfile::tempdir().unwrap();
        let workspace_folder = folder.path().join("workspace");
        let phrase = closed_workspace(
            &workspace_folder,
            &mut MemoryKeyVault::default(),
            "Before the update",
        );
        let backups = BackupFolder::new(folder.path().join("backups"));
        updated_by_a_newer_atelier(&workspace_folder, &phrase, &backups, SCHEMA_VERSION + 1);
        let mut other_computer = MemoryKeyVault::default();

        let OpenedFolder::Locked(mut locked) =
            open_workspace_folder(&workspace_folder, &mut other_computer).unwrap()
        else {
            panic!("another computer asks for the phrase");
        };
        assert!(matches!(
            locked.unlock(&phrase, &mut other_computer).unwrap(),
            OpenedWorkspace::Newer(_)
        ));
    }

    #[test]
    fn a_prototype_older_than_the_plan_is_still_refused() {
        let folder = tempfile::tempdir().unwrap();
        let workspace_folder = folder.path().join("workspace");
        let mut vault = MemoryKeyVault::default();
        let phrase = older_release_workspace(&workspace_folder, &mut vault);
        set_layout(
            &workspace_folder.join(DATABASE_FILE_NAME),
            &phrase,
            OLDER - 1,
        );

        assert!(matches!(
            open_workspace_folder_with(&workspace_folder, &mut vault, plan(&[MARK])),
            Err(StoreError::OlderPrototypeDatabase { .. })
        ));
    }

    /// A process starting on another thread (the app converting a cover
    /// image, say) briefly shares every file the app has open, the lock
    /// included: closing the workspace then doesn't free the folder at
    /// once. Opening it again right away must still work.
    #[cfg(unix)]
    #[test]
    fn a_folder_closed_while_a_process_starts_opens_again_at_once() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let folder = tempfile::tempdir().unwrap();
        let reopening_done = Arc::new(AtomicBool::new(false));
        let process_starters: Vec<_> = (0..4)
            .map(|_| {
                let reopening_done = Arc::clone(&reopening_done);
                std::thread::spawn(move || {
                    while !reopening_done.load(Ordering::Relaxed) {
                        std::process::Command::new("true").status().unwrap();
                    }
                })
            })
            .collect();

        let mut refused_reopenings = 0;
        for _ in 0..500 {
            drop(lock_folder(folder.path()).unwrap());
            match lock_folder(folder.path()) {
                Ok(lock) => drop(lock),
                Err(StoreError::AlreadyOpen(_)) => refused_reopenings += 1,
                Err(error) => panic!("unexpected error: {error}"),
            }
        }
        reopening_done.store(true, Ordering::Relaxed);
        for starter in process_starters {
            starter.join().unwrap();
        }
        assert_eq!(refused_reopenings, 0, "the folder was closed each time");
    }

    #[test]
    fn a_folder_open_in_another_app_stays_refused() {
        let folder = tempfile::tempdir().unwrap();
        let _held = lock_folder(folder.path()).unwrap();
        assert!(matches!(
            lock_folder(folder.path()),
            Err(StoreError::AlreadyOpen(_))
        ));
    }
}
