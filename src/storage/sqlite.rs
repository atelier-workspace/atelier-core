//! The SQLite database of a workspace (ADR 0003, ADR 0007).
//!
//! One file per workspace, with these tables:
//!
//! ```sql
//! pages                  (id, kind, parent, position, title, icon, trashed_at, mentions, cover, block_assets, view_blocks, made_in_a_page, reminders, connections)  -- the index, read at startup
//! page_content           (id, content)          -- a page's blocks or a whiteboard's elements, read when opened
//! whiteboard_strokes     (whiteboard, tile_column, tile_row, content)  -- what is drawn by hand, by tile (ADR 0068)
//! page_properties_values (id, property_values)  -- a page's database values (ADR 0008)
//! assets                 (id, content)          -- binary files, such as cover images
//! meta                   (name, value)          -- the workspace's id and settings
//! search                 (title, body)          -- FTS5 index of the searchable text (ADR 0027)
//! search_rows            (row, id)              -- which `search` row holds which document
//! page_versions          (…)                    -- the history of a page (ADR 0079)
//! crdt_snapshots, crdt_updates                  -- the Loro copy of each document, for sync (ADR 0082)
//! ```
//!
//! `search` is kept in the same transaction as the documents it describes,
//! so it always says what the saved documents say, even after a crash.
//!
//! Property values have their own table so a database reads the values of
//! all its rows without reading their blocks. A page without values has no
//! row there.
//!
//! The workspace id is kept inside the (encrypted) database too, so a
//! database put in the wrong folder is recognized. The workspace's
//! settings are a `meta` row named `settings`, in their own versioned
//! format: a new setting changes that format, not the tables. The
//! workspace's name is a `meta` row named `workspace_name`, its UTF-8 text;
//! a workspace never named has no such row. The favourite documents are a
//! `meta` row named `favourites` (ADR 0061): a format version, then their
//! ids in order, 16 bytes each; a workspace that never had any has no such
//! row.
//!
//! `content` is a page in the saved format of [`encode_page`] (or a
//! whiteboard in that of [`encode_whiteboard`], when `pages.kind` is
//! `whiteboard`), and
//! `property_values` the values in the format of [`encode_property_values`]
//! (both versioned).
//! Ids are stored as 16 bytes. The layout's version is SQLite's
//! `user_version` ([`SCHEMA_VERSION`]): a database from a newer Atelier is
//! refused rather than misread.
//!
//! The app opens its database with a key ([`SqlitePageStore::open_encrypted`]):
//! SQLCipher then encrypts every page of the file as SQLite writes it. The
//! folder around it (lock, keys file) is handled by `storage::folder`.

use crate::dates::TextDate;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension, params};
use uuid::Uuid;

use crate::crypto::WorkspaceKey;
use crate::database::PagePropertiesValues;
use crate::ids::{AssetId, DevicePeerId, DocumentId, WorkspaceId};
use crate::page::{InvariantError, Page, PageCover, PageIcon};
use crate::search::SearchableText;
use crate::storage::BackupSource;
use crate::storage::crdt_copies::{self, CREATE_CRDT_COPIES, CopyWriter};
use crate::storage::encode_settings;
use crate::storage::migrations::{
    APP_VERSION, READABLE_FROM_LAYOUT_ROW, STEPS, readable_from_layout,
};
use crate::storage::page_versions::{self, CREATE_PAGE_VERSIONS};
use crate::storage::sync_exchange;
use crate::storage::{
    decode_page, decode_page_repairing, decode_property_values, decode_strokes, decode_whiteboard,
    encode_page, encode_property_values, encode_strokes, encode_whiteboard,
};
use crate::whiteboard::{DocumentConnection, SceneName, Strokes, TileId, Whiteboard};
use crate::workspace::{
    Actor, AssetReader, DocumentFacts, DocumentKind, PageStore, ReadStoredAssets, ReceivedChanges,
    SavedWhiteboard, StoreChanges, StoreError, StoredDocument, SyncChanges, SyncCopyCheck,
    SyncVersions, TidyUp, VersionId, VersionSummary, WorkspaceSettings, WorkspaceUpgrade,
    WorkspaceVersions, settings_from_bytes, time_from_text,
};

/// The first bytes of a plain (unencrypted) SQLite file. An encrypted file
/// starts with random-looking bytes instead.
const PLAIN_SQLITE_HEADER: &[u8] = b"SQLite format 3\0";

/// The version of the database layout this build writes and reads. Raised
/// whenever a table or an encoded shape changes (ADR 0037). Until the
/// first release, older layouts are refused rather than migrated (ADR
/// 0009); from then on, each raise comes with a step in
/// `storage::migrations`.
///
/// - 1: `pages`, `page_content`, `meta`;
/// - 2: `page_properties_values` added (databases, ADR 0008);
/// - 3: `pages.trashed_at` added (the trash, ADR 0011);
/// - 4: `pages.mentions` added (the mentioned pages' ids, 16 bytes each,
///   for the backlinks, ADR 0013);
/// - 5: `pages.icon` says whether it is an emoji or a symbol, and `assets`
///   added (binary files such as cover images);
/// - 6: `pages.cover` added (the cover's image id), so unused images can be
///   found without loading any page;
/// - 7: `pages.images` added (the ids of the images its blocks show, 16
///   bytes each), for the same reason;
/// - 8: it becomes `pages.block_assets`: the images and the files of its
///   blocks;
/// - 9: `pages.view_blocks` (the database view blocks of a page, with
///   postcard) and `pages.made_in_a_page` (0 or 1) added (ADR 0023);
/// - 10: `search` (an FTS5 index) and `search_rows` added (ADR 0027);
/// - 11: `pages.reminders` (the dates with a reminder) and page format 16
///   (ADR 0054);
/// - 12: property values format 3: a date value can have a reminder (ADR
///   0055);
/// - 13: the `meta` row `favourites` (ADR 0061);
/// - 14: whiteboard format 2 (elements, ADR 0067), `whiteboard_strokes`
///   (ADR 0068) and `pages.connections` (the documents joined by a
///   whiteboard's arrows, with postcard) added;
/// - 15: whiteboard format 3 (the font of a text) and `pages.scenes` (the
///   names of a whiteboard's scenes, with postcard) added (ADR 0069);
/// - 16: page format 17: the cells of a table block (ADR 0074);
/// - 17: `pages.saved_at` and `pages.saved_by` and the `page_versions`
///   table: the history of a page (ADR 0079);
/// - 18: page format 18: the linked image and URL blocks, the layout and
///   origin of images and files (ADR 0080);
/// - 19: `crdt_snapshots` and `crdt_updates`: the Loro copy of every page
///   and database, for sync (ADR 0082);
/// - 20: the Loro copy of every whiteboard, in the same tables;
/// - 21: the Loro copy of the workspace's own document (its tree of
///   documents, name, settings and favourites), in the same tables;
/// - 22: the Loro copies of databases and rows, merged by property, view
///   and value;
/// - 23: `crdt_snapshots.writer_draw`: the number a copy's writer peer id
///   is drawn with on this device;
/// - 24: strokes format 2: what an inking engine computes (ADR 0093).
/// - 25: sticky notes are shapes of their own form; no row changes, but an
///   older Atelier can't read a board holding one (ADR 0093).
/// - 26: whiteboard format 4: the font of an arrow's text (ADR 0108).
pub const SCHEMA_VERSION: u32 = 26;

/// The start of the `meta` rows saying when a device of the workspace was
/// last connected to this one: `seen/<its id in hexadecimal>`, holding
/// the time as 8 bytes, little-endian (ADR 0088). Never synced.
const LAST_SEEN_PREFIX: &str = "seen/";

/// The version of the `favourites` row's format, its first two bytes
/// (little-endian). Raised, with the layout, if the row's shape changes.
const FAVOURITES_FORMAT_VERSION: u16 = 1;

/// The `favourites` row's bytes for `favourites`: the format version,
/// then each id's 16 bytes, in order.
fn encode_favourites(favourites: &[DocumentId]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(2 + favourites.len() * 16);
    bytes.extend_from_slice(&FAVOURITES_FORMAT_VERSION.to_le_bytes());
    for document_id in favourites {
        bytes.extend_from_slice(document_id.0.as_bytes());
    }
    bytes
}

/// The favourites saved in `bytes` ([`encode_favourites`]). Fails on
/// another format version or a length that isn't whole ids.
fn decode_favourites(bytes: &[u8]) -> Result<Vec<DocumentId>, StoreError> {
    let damaged = |reason: &str| StoreError::DamagedIndex(format!("the favourites {reason}"));
    let (version, ids) = bytes
        .split_first_chunk::<2>()
        .ok_or_else(|| damaged("have no format version"))?;
    let version = u16::from_le_bytes(*version);
    if version != FAVOURITES_FORMAT_VERSION {
        return Err(damaged(&format!("are in an unknown format ({version})")));
    }
    if ids.len() % 16 != 0 {
        return Err(damaged("are cut in the middle of an id"));
    }
    let (whole_ids, _) = ids.as_chunks::<16>();
    whole_ids
        .iter()
        .map(|id_bytes| document_id_from_bytes(id_bytes))
        .collect()
}

/// The `connections` column of a document without any: an empty list, with
/// postcard.
pub(super) const NO_CONNECTIONS: &str = "x'00'";

/// The `scenes` column of a document without any.
pub(super) const NO_SCENES: &str = "x'00'";

/// The table of the strokes, apart from [`CREATE_TABLES`] so the upgrade to
/// layout 14 creates the same one.
pub(super) const CREATE_WHITEBOARD_STROKES: &str = "
    CREATE TABLE whiteboard_strokes (
        whiteboard BLOB NOT NULL,
        tile_column INTEGER NOT NULL,
        tile_row INTEGER NOT NULL,
        content BLOB NOT NULL,
        PRIMARY KEY (whiteboard, tile_column, tile_row)
    ) WITHOUT ROWID;
";

/// The other tables of the current layout.
const CREATE_TABLES: &str = "
    CREATE TABLE pages (
        id BLOB PRIMARY KEY,
        kind TEXT NOT NULL,
        parent BLOB,
        position INTEGER NOT NULL,
        title TEXT NOT NULL,
        icon TEXT,
        trashed_at INTEGER,
        mentions BLOB NOT NULL,
        cover BLOB,
        block_assets BLOB NOT NULL,
        view_blocks BLOB NOT NULL,
        made_in_a_page INTEGER NOT NULL,
        reminders BLOB NOT NULL,
        connections BLOB NOT NULL DEFAULT x'00',
        scenes BLOB NOT NULL DEFAULT x'00',
        saved_at INTEGER NOT NULL DEFAULT 0,
        saved_by TEXT NOT NULL DEFAULT 'user'
    ) WITHOUT ROWID;
    CREATE INDEX pages_by_parent ON pages (parent, position);
    CREATE TABLE page_content (
        id BLOB PRIMARY KEY,
        content BLOB NOT NULL
    ) WITHOUT ROWID;
    CREATE TABLE page_properties_values (
        id BLOB PRIMARY KEY,
        property_values BLOB NOT NULL
    ) WITHOUT ROWID;
    CREATE TABLE assets (
        id BLOB PRIMARY KEY,
        content BLOB NOT NULL
    ) WITHOUT ROWID;
    CREATE TABLE meta (
        name TEXT PRIMARY KEY,
        value BLOB NOT NULL
    ) WITHOUT ROWID;
    CREATE VIRTUAL TABLE search USING fts5 (
        title, body,
        tokenize = 'unicode61 remove_diacritics 2',
        prefix = '2 3'
    );
    CREATE TABLE search_rows (
        row INTEGER PRIMARY KEY,
        id BLOB NOT NULL UNIQUE
    );
";

/// The name of a document kind in the `kind` column.
fn kind_name(kind: DocumentKind) -> &'static str {
    match kind {
        DocumentKind::Page => "page",
        DocumentKind::Database => "database",
        DocumentKind::Whiteboard => "whiteboard",
    }
}

/// The document kind named `name` in the `kind` column, `None` for a name
/// this build doesn't know.
pub(super) fn kind_from_name(name: &str) -> Option<DocumentKind> {
    match name {
        "page" => Some(DocumentKind::Page),
        "database" => Some(DocumentKind::Database),
        "whiteboard" => Some(DocumentKind::Whiteboard),
        _ => None,
    }
}

/// A [`PageStore`] in a SQLite database file.
///
/// ```
/// use atelier_core::{SqlitePageStore, Workspace};
///
/// let mut workspace = Workspace::open(SqlitePageStore::open_in_memory()?)?;
/// workspace.create_page("Ideas");
/// workspace.save_changes()?;
/// # Ok::<(), atelier_core::StoreError>(())
/// ```
pub struct SqlitePageStore {
    connection: Connection,
    /// The locked `workspace.lock` of the workspace folder, kept as long as
    /// the store: released when the store is dropped, or by the OS if the
    /// app crashes (see `storage::folder`).
    _folder_lock: Option<File>,
    /// Reads the assets from other threads, through its own connection;
    /// `None` for a database in memory, which no other connection sees.
    asset_reader: Option<Arc<SqliteAssetReader>>,
    /// Opened read-only ([`SqlitePageStore::open_read_only`]): every
    /// write is refused with [`StoreError::ReadOnly`].
    read_only: bool,
    /// Writes the Loro copies of the documents saved, keeping the last
    /// ones open.
    copies: CopyWriter,
}

impl Drop for SqlitePageStore {
    /// Closes the image reader's connection before the store's own: SQLite
    /// copies the write-ahead log into the database and deletes it (with
    /// its shared memory) only when the last connection closes, and only a
    /// connection that may write can. Without this, `workspace.db-wal` and
    /// `workspace.db-shm` stayed in the folder after quitting.
    fn drop(&mut self) {
        if let Some(reader) = &self.asset_reader {
            reader.close();
        }
    }
}

/// Reads assets through its own read-only connection to the database
/// file, opened at the first read. The write-ahead log lets it read while
/// the workspace writes; it sees what was saved before each read.
struct SqliteAssetReader {
    path: PathBuf,
    key: Option<WorkspaceKey>,
    /// The `file:` address to open instead of `path`, for a read-only
    /// store: the same as the store's, so reading an image writes nothing
    /// either ([`SqlitePageStore::open_read_only`]).
    read_only_address: Option<String>,
    connection: Mutex<ReaderConnection>,
}

/// The image reader's connection.
enum ReaderConnection {
    /// No asset was read yet.
    NotOpened,
    Open(Connection),
    /// The store is gone: reading again would leave the write-ahead log
    /// behind (see `SqlitePageStore::drop`), so reads fail instead.
    Closed,
}

impl SqliteAssetReader {
    /// Opens the read-only connection, with the workspace's key.
    fn open(&self) -> Result<Connection, StoreError> {
        let connection = match &self.read_only_address {
            Some(address) => Connection::open_with_flags(
                address,
                OpenFlags::SQLITE_OPEN_READ_ONLY
                    | OpenFlags::SQLITE_OPEN_NO_MUTEX
                    | OpenFlags::SQLITE_OPEN_URI,
            ),
            None => Connection::open_with_flags(
                &self.path,
                OpenFlags::SQLITE_OPEN_READ_ONLY
                    | OpenFlags::SQLITE_OPEN_NO_MUTEX
                    | OpenFlags::SQLITE_OPEN_URI,
            ),
        }
        .map_err(database_error)?;
        if let Some(key) = &self.key {
            connection
                .pragma_update(None, "key", key.sqlcipher_raw_key().as_str())
                .map_err(database_error)?;
        }
        Ok(connection)
    }
}

impl ReadStoredAssets for SqliteAssetReader {
    fn load_asset(&self, asset_id: AssetId) -> Result<Option<Vec<u8>>, StoreError> {
        // Reads come in turn: one connection is enough for a few images
        // decoded at once, and opening one costs more than waiting.
        let mut connection = self
            .connection
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if matches!(*connection, ReaderConnection::NotOpened) {
            *connection = ReaderConnection::Open(self.open()?);
        }
        match &*connection {
            ReaderConnection::Open(connection) => select_asset(connection, asset_id),
            ReaderConnection::NotOpened | ReaderConnection::Closed => {
                Err(StoreError::Database("the workspace is closed".to_string()))
            }
        }
    }
}

impl SqliteAssetReader {
    /// Closes the connection for good (waiting for a read in progress).
    fn close(&self) {
        *self
            .connection
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = ReaderConnection::Closed;
    }
}

/// The store keeps the reader too, to close it.
impl ReadStoredAssets for Arc<SqliteAssetReader> {
    fn load_asset(&self, asset_id: AssetId) -> Result<Option<Vec<u8>>, StoreError> {
        self.as_ref().load_asset(asset_id)
    }
}

/// The `auto_vacuum` mode of a file that gives the space of deleted rows
/// back to the disk when asked.
const AUTO_VACUUM_INCREMENTAL: i64 = 2;

/// The ids of the stored assets that are not in `kept`.
fn unused_asset_ids(connection: &Connection, kept: &[AssetId]) -> Result<Vec<Vec<u8>>, StoreError> {
    let mut statement = connection
        .prepare("SELECT id FROM assets")
        .map_err(database_error)?;
    let stored: Vec<Vec<u8>> = statement
        .query_map([], |row| row.get(0))
        .map_err(database_error)?
        .collect::<Result<_, _>>()
        .map_err(database_error)?;
    Ok(stored
        .into_iter()
        .filter(|id| {
            !kept
                .iter()
                .any(|asset_id| asset_id.0.as_bytes() == id.as_slice())
        })
        .collect())
}

/// The bytes of an asset, read with `connection`.
fn select_asset(connection: &Connection, asset_id: AssetId) -> Result<Option<Vec<u8>>, StoreError> {
    connection
        .query_row(
            "SELECT content FROM assets WHERE id = ?1",
            params![asset_id.0.as_bytes()],
            |row| row.get(0),
        )
        .optional()
        .map_err(database_error)
}

/// The marks kept in the `meta` table while they hold: the pages of a
/// workspace just joined are on their way, and some saved change never
/// reached another device.
const WAITING_FOR_PAGES: &str = "waiting_for_pages";
const UNSHARED_CHANGES: &str = "unshared_changes";

impl SqlitePageStore {
    /// Opens the **unencrypted** database at `path`, creating it (and its
    /// tables) if the file doesn't exist: for tests, and to read databases
    /// written before encryption. The app opens its workspace with
    /// `open_workspace_folder` (encrypted, locked).
    ///
    /// Fails if the file can't be opened or isn't a database, or if it was
    /// written by a newer Atelier.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        Self::open_file(path, None)
    }

    /// Opens the database at `path`, encrypted with `key`, creating it if
    /// the file doesn't exist (encrypted from its first byte).
    ///
    /// Fails with [`StoreError::CannotDecrypt`] if the key doesn't open the
    /// file (another key, or not an encrypted database).
    pub fn open_encrypted(path: &Path, key: &WorkspaceKey) -> Result<Self, StoreError> {
        Self::open_file(path, Some(key))
    }

    /// Opens the database at `path`, encrypted with `key`, **read-only**:
    /// the database of a newer Atelier that this version can still read
    /// (ADR 0039). Every write of the store is refused with
    /// [`StoreError::ReadOnly`], and the connection itself can't write:
    ///
    /// - usually the newer Atelier closed the workspace, leaving no
    ///   write-ahead log: the file is opened as immutable, and nothing in
    ///   the folder changes, not even SQLite's lock files. The folder lock
    ///   makes sure no other app writes meanwhile;
    /// - if it stopped without closing, its last saves are still in the
    ///   log (`workspace.db-wal`), which an immutable file would ignore:
    ///   the file is then opened read-only. The database and the log stay
    ///   as they are; SQLite only rebuilds its index of the log
    ///   (`workspace.db-shm`), which it rebuilds at any opening anyway.
    ///
    /// Sets no pragma but the key. Doesn't check the layout version: the
    /// caller has checked that this version can read it. Fails with
    /// [`StoreError::CannotDecrypt`] if the key doesn't open the file.
    pub(crate) fn open_read_only(path: &Path, key: &WorkspaceKey) -> Result<Self, StoreError> {
        let log_path = sibling(path, "wal");
        let has_log = std::fs::metadata(&log_path).is_ok_and(|metadata| metadata.len() > 0);
        let address = if has_log {
            file_address(path, "mode=ro")
        } else {
            file_address(path, "immutable=1")
        };
        let connection = Connection::open_with_flags(
            address.as_str(),
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_URI,
        )
        .map_err(database_error)?;
        connection
            .pragma_update(None, "key", key.sqlcipher_raw_key().as_str())
            .map_err(database_error)?;
        connection
            .query_row("SELECT count(*) FROM sqlite_master", [], |_| Ok(()))
            .map_err(|error| match error.sqlite_error_code() {
                Some(ErrorCode::NotADatabase) => StoreError::CannotDecrypt,
                _ => database_error(error),
            })?;
        Ok(Self {
            connection,
            _folder_lock: None,
            asset_reader: Some(Arc::new(SqliteAssetReader {
                path: path.to_path_buf(),
                key: Some(key.clone()),
                read_only_address: Some(address),
                connection: Mutex::new(ReaderConnection::NotOpened),
            })),
            read_only: true,
            copies: CopyWriter::new(),
        })
    }

    /// Refuses a write if the store is read-only.
    fn check_writable(&self) -> Result<(), StoreError> {
        if self.read_only {
            Err(StoreError::ReadOnly)
        } else {
            Ok(())
        }
    }

    /// Keeps the folder's lock as long as this store (see `storage::folder`).
    pub(crate) fn hold_folder_lock(&mut self, lock: File) {
        self._folder_lock = Some(lock);
    }

    fn open_file(path: &Path, key: Option<&WorkspaceKey>) -> Result<Self, StoreError> {
        let connection = Connection::open(path).map_err(database_error)?;
        if let Some(key) = key {
            // Must come first: every page of the file is read and written
            // through this key.
            connection
                .pragma_update(None, "key", key.sqlcipher_raw_key().as_str())
                .map_err(database_error)?;
        }
        // Read the file once before anything else: a wrong key, or a file
        // that isn't a database, must be reported as such.
        connection
            .query_row("SELECT count(*) FROM sqlite_master", [], |_| Ok(()))
            .map_err(|error| match error.sqlite_error_code() {
                Some(ErrorCode::NotADatabase) => StoreError::CannotDecrypt,
                _ => database_error(error),
            })?;
        // The layout version before anything below: setting a pragma may
        // rewrite the file's first page (with SQLCipher, always with new
        // bytes), and a newer workspace must be left untouched (ADR 0037).
        check_layout_version(&connection, layout_version(&connection)?)?;
        // A new file gives the space of deleted rows back to the disk when
        // asked (`tidy_up`), instead of keeping it forever. Only takes effect
        // before the file's first write (reading it above writes nothing), so
        // before the write-ahead log below (ADR 0022); an older file is
        // switched by `tidy_up`.
        connection
            .pragma_update(None, "auto_vacuum", "INCREMENTAL")
            .map_err(database_error)?;
        // Write-ahead log: a crash never damages the file, and saving doesn't
        // wait for the disk twice. NORMAL is safe with it: at worst the last
        // save before a power cut is lost, never the file.
        connection
            .pragma_update(None, "journal_mode", "WAL")
            .map_err(database_error)?;
        connection
            .pragma_update(None, "synchronous", "NORMAL")
            .map_err(database_error)?;
        let mut store = Self::with_connection(connection)?;
        store.asset_reader = Some(Arc::new(SqliteAssetReader {
            path: path.to_path_buf(),
            key: key.cloned(),
            read_only_address: None,
            connection: Mutex::new(ReaderConnection::NotOpened),
        }));
        Ok(store)
    }

    /// The file's `auto_vacuum` mode ([`AUTO_VACUUM_INCREMENTAL`] for those
    /// that give space back).
    fn auto_vacuum_mode(&self) -> Result<i64, StoreError> {
        self.connection
            .query_row("PRAGMA auto_vacuum", [], |row| row.get(0))
            .map_err(database_error)
    }

    /// Gives the free pages of the file back to the disk, until `deadline`;
    /// `true` if all went. Each step frees one page (4 KB), and the pages
    /// freed before stopping stay freed.
    fn give_free_space_back(&self, deadline: Instant) -> Result<bool, StoreError> {
        let mut statement = self
            .connection
            .prepare("PRAGMA incremental_vacuum")
            .map_err(database_error)?;
        let mut steps = statement.query([]).map_err(database_error)?;
        let mut step_count: u32 = 0;
        while steps.next().map_err(database_error)?.is_some() {
            step_count += 1;
            // Checking the time costs more than a step: once every 256.
            if step_count.is_multiple_of(256) && Instant::now() >= deadline {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// A database that lives in memory only, for tests.
    pub fn open_in_memory() -> Result<Self, StoreError> {
        Self::with_connection(Connection::open_in_memory().map_err(database_error)?)
    }

    /// Creates the tables of a new database, or checks the layout version of
    /// an existing one.
    fn with_connection(connection: Connection) -> Result<Self, StoreError> {
        let version = layout_version(&connection)?;
        check_layout_version(&connection, version)?;
        if version == 0 {
            // Which older layouts can read it (ADR 0039): an older Atelier
            // opens a workspace this version created read-only if it can.
            let readable_from = readable_from_layout(STEPS, SCHEMA_VERSION);
            connection
                .execute_batch(&format!(
                    "BEGIN; {CREATE_TABLES} {CREATE_WHITEBOARD_STROKES} {CREATE_PAGE_VERSIONS} \
                     {CREATE_CRDT_COPIES} \
                     INSERT INTO meta (name, value) \
                         VALUES ('created_by_version', CAST('{APP_VERSION}' AS BLOB)), \
                                ('{READABLE_FROM_LAYOUT_ROW}', CAST('{readable_from}' AS BLOB)); \
                     PRAGMA user_version = {SCHEMA_VERSION}; COMMIT;"
                ))
                .map_err(database_error)?;
        }
        Ok(Self {
            connection,
            _folder_lock: None,
            asset_reader: None,
            read_only: false,
            copies: CopyWriter::new(),
        })
    }

    /// Checks the whole database file with SQLite's own check
    /// (`PRAGMA integrity_check`): every page of the file, every index.
    /// Reads the whole file, so it takes a while on a big workspace: for
    /// tests, and later a "Check the workspace" command.
    ///
    /// Fails with [`StoreError::DamagedIndex`] listing what SQLite found.
    pub fn check_integrity(&self) -> Result<(), StoreError> {
        let mut statement = self
            .connection
            .prepare("PRAGMA integrity_check")
            .map_err(database_error)?;
        let problems: Vec<String> = statement
            .query_map([], |row| row.get(0))
            .map_err(database_error)?
            .collect::<Result<_, _>>()
            .map_err(database_error)?;
        if problems == ["ok"] {
            Ok(())
        } else {
            Err(StoreError::DamagedIndex(format!(
                "the database file is damaged: {}",
                problems.join("; ")
            )))
        }
    }

    /// Whether the database bears `mark`.
    fn has_mark(&self, mark: &str) -> Result<bool, StoreError> {
        self.connection
            .query_row("SELECT 1 FROM meta WHERE name = ?1", [mark], |_| Ok(()))
            .optional()
            .map(|row| row.is_some())
            .map_err(database_error)
    }

    /// Puts `mark` on the database, or takes it off.
    fn set_mark(&mut self, mark: &str, present: bool) -> Result<(), StoreError> {
        self.check_writable()?;
        let statement = if present {
            "INSERT INTO meta (name, value) VALUES (?1, 1) ON CONFLICT (name) DO NOTHING"
        } else {
            "DELETE FROM meta WHERE name = ?1"
        };
        self.connection
            .execute(statement, [mark])
            .map(|_| ())
            .map_err(database_error)
    }

    /// The id of the workspace this database belongs to, `None` if it was
    /// never written (a database from before ids were kept).
    pub fn workspace_id(&self) -> Result<Option<WorkspaceId>, StoreError> {
        let bytes: Option<Vec<u8>> = self
            .connection
            .query_row(
                "SELECT value FROM meta WHERE name = 'workspace_id'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(database_error)?;
        bytes
            .map(|bytes| {
                Uuid::from_slice(&bytes).map(WorkspaceId).map_err(|_| {
                    StoreError::DamagedIndex("the workspace id has the wrong size".to_string())
                })
            })
            .transpose()
    }

    /// Writes the id of the workspace this database belongs to.
    ///
    /// Fails with [`StoreError::ReadOnly`] for a read-only store.
    pub fn set_workspace_id(&mut self, workspace_id: WorkspaceId) -> Result<(), StoreError> {
        self.check_writable()?;
        self.connection
            .execute(
                "INSERT INTO meta (name, value) VALUES ('workspace_id', ?1)
                 ON CONFLICT (name) DO UPDATE SET value = excluded.value",
                params![workspace_id.0.as_bytes()],
            )
            .map(|_| ())
            .map_err(database_error)
    }
}

/// The layout version of the open database (`PRAGMA user_version`), 0
/// for a new file. Reads only the file's first page.
///
/// It is the first read of a file: with a wrong key (or a file that isn't
/// ours), SQLite sees random bytes and says "not a database", reported as
/// [`StoreError::CannotDecrypt`].
pub(super) fn layout_version(connection: &Connection) -> Result<u32, StoreError> {
    connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(|error| match error.sqlite_error_code() {
            Some(ErrorCode::NotADatabase) => StoreError::CannotDecrypt,
            _ => database_error(error),
        })
}

/// Whether this build can open a database of layout `version` as it is: a
/// new file (0) or the current layout. An older layout (a prototype's, or
/// a release's that must be upgraded first, see `storage::migrations`) or
/// a newer Atelier's is refused before anything is written.
fn check_layout_version(connection: &Connection, version: u32) -> Result<(), StoreError> {
    match version {
        0 | SCHEMA_VERSION => Ok(()),
        older if older < SCHEMA_VERSION => Err(StoreError::OlderPrototypeDatabase {
            found: older,
            supported: SCHEMA_VERSION,
        }),
        newer => Err(StoreError::NewerDatabase {
            found: newer,
            supported: SCHEMA_VERSION,
            written_by: written_by_version(connection),
        }),
    }
}

/// The version of Atelier that last upgraded the database (its `meta` row
/// `written_by_version`, ADR 0037), `None` if it has none or it can't be
/// read: a newer layout may have changed the table. Only reads.
pub(super) fn written_by_version(connection: &Connection) -> Option<String> {
    connection
        .query_row(
            "SELECT value FROM meta WHERE name = 'written_by_version'",
            [],
            |row| row.get::<_, Vec<u8>>(0),
        )
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
}

/// The text of the `meta` row `name`, `None` if there is none. Text that
/// isn't UTF-8 is reported as a damaged index.
pub(crate) fn meta_text_row(
    connection: &Connection,
    name: &str,
) -> Result<Option<String>, StoreError> {
    let bytes: Option<Vec<u8>> = connection
        .query_row("SELECT value FROM meta WHERE name = ?1", [name], |row| {
            row.get(0)
        })
        .optional()
        .map_err(database_error)?;
    bytes
        .map(|bytes| {
            String::from_utf8(bytes).map_err(|_| {
                StoreError::DamagedIndex(format!("the meta row {name} isn't UTF-8 text"))
            })
        })
        .transpose()
}

/// What [`peek_database`] read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DatabasePeek {
    /// Its layout version (0: an empty file).
    pub(crate) layout: u32,
    /// The workspace it belongs to, if it says.
    pub(crate) workspace_id: Option<WorkspaceId>,
    /// The version of Atelier that last upgraded it, if it says.
    pub(crate) written_by: Option<String>,
    /// The oldest layout whose app can still read it (ADR 0039), if it
    /// says and the row can be read.
    pub(crate) readable_from: Option<u32>,
}

/// Reads the layout version and the workspace id of the database at
/// `path`, opened with `key`, without changing anything: no pragma, no
/// write. Opening the workspace looks first, to know whether it must be
/// upgraded.
///
/// Fails with [`StoreError::CannotDecrypt`] if the key doesn't open it.
pub(crate) fn peek_database(path: &Path, key: &WorkspaceKey) -> Result<DatabasePeek, StoreError> {
    let connection = connect_with_key(path, key)?;
    let layout = layout_version(&connection)?;
    let id_bytes: Option<Vec<u8>> = connection
        .query_row(
            "SELECT value FROM meta WHERE name = 'workspace_id'",
            [],
            |row| row.get(0),
        )
        .optional()
        .ok()
        .flatten();
    let workspace_id = id_bytes.and_then(|bytes| Uuid::from_slice(&bytes).ok().map(WorkspaceId));
    let readable_from = meta_text_row(&connection, READABLE_FROM_LAYOUT_ROW)
        .ok()
        .flatten()
        .and_then(|text| text.parse().ok());
    Ok(DatabasePeek {
        layout,
        workspace_id,
        written_by: written_by_version(&connection),
        readable_from,
    })
}

/// A connection to the database at `path`, with its key and no other
/// setting, for reading it before it is opened ([`peek_database`]) or
/// upgrading it (`storage::migrations`). Waits for a lock rather than
/// failing.
pub(crate) fn connect_with_key(path: &Path, key: &WorkspaceKey) -> Result<Connection, StoreError> {
    let connection = Connection::open(path).map_err(database_error)?;
    connection
        .pragma_update(None, "key", key.sqlcipher_raw_key().as_str())
        .map_err(database_error)?;
    connection
        .busy_timeout(std::time::Duration::from_secs(10))
        .map_err(database_error)?;
    Ok(connection)
}

impl SqlitePageStore {
    /// `page` with the property values saved for it.
    fn with_property_values(
        &self,
        page_id: DocumentId,
        mut page: Page,
    ) -> Result<Page, StoreError> {
        if let Some((_, values)) = self.load_property_values(&[page_id])?.pop() {
            page.properties = values;
        }
        Ok(page)
    }
}

impl PageStore for SqlitePageStore {
    fn load_index(&self) -> Result<Vec<StoredDocument>, StoreError> {
        load_index_from(&self.connection)
    }

    fn load_page(&self, page_id: DocumentId) -> Result<Option<Page>, StoreError> {
        let Some(content) = self.load_content(page_id)? else {
            return Ok(None);
        };
        let page =
            decode_page(&content).map_err(|error| StoreError::DamagedPage(page_id, error))?;
        self.with_property_values(page_id, page).map(Some)
    }

    fn load_page_repairing(
        &self,
        page_id: DocumentId,
    ) -> Result<Option<(Page, Option<InvariantError>)>, StoreError> {
        let Some(content) = self.load_content(page_id)? else {
            return Ok(None);
        };
        let (page, broken_rule) = decode_page_repairing(&content)
            .map_err(|error| StoreError::DamagedPage(page_id, error))?;
        Ok(Some((
            self.with_property_values(page_id, page)?,
            broken_rule,
        )))
    }

    fn load_whiteboard(&self, whiteboard_id: DocumentId) -> Result<Option<Whiteboard>, StoreError> {
        let Some(content) = self.load_content(whiteboard_id)? else {
            return Ok(None);
        };
        let strokes = load_strokes(&self.connection, whiteboard_id)?;
        decode_whiteboard(&content, strokes)
            .map(Some)
            .map_err(|error| StoreError::DamagedPage(whiteboard_id, error))
    }

    fn load_property_values(
        &self,
        page_ids: &[DocumentId],
    ) -> Result<Vec<(DocumentId, PagePropertiesValues)>, StoreError> {
        let mut statement = self
            .connection
            .prepare_cached("SELECT property_values FROM page_properties_values WHERE id = ?1")
            .map_err(database_error)?;
        let mut found = Vec::new();
        for &page_id in page_ids {
            let bytes: Option<Vec<u8>> = statement
                .query_row(params![page_id.0.as_bytes()], |row| row.get(0))
                .optional()
                .map_err(database_error)?;
            if let Some(bytes) = bytes {
                let values = decode_property_values(&bytes)
                    .map_err(|error| StoreError::DamagedPage(page_id, error))?;
                found.push((page_id, values));
            }
        }
        Ok(found)
    }

    fn load_settings(&self) -> Result<Option<WorkspaceSettings>, StoreError> {
        load_settings_from(&self.connection)
    }

    fn load_versions(&self) -> Result<WorkspaceVersions, StoreError> {
        let text = |name: &str| meta_text_row(&self.connection, name);
        let last_upgrade = text("written_by_version")?.map(|by| WorkspaceUpgrade {
            by,
            from: text("upgraded_from_version").ok().flatten(),
            at: text("upgraded_at")
                .ok()
                .flatten()
                .and_then(|seconds| time_from_text(&seconds)),
        });
        Ok(WorkspaceVersions {
            format: layout_version(&self.connection)?,
            created_by: text("created_by_version")?,
            last_upgrade,
        })
    }

    fn load_workspace_name(&self) -> Result<Option<String>, StoreError> {
        load_workspace_name_from(&self.connection)
    }

    fn load_favourites(&self) -> Result<Vec<DocumentId>, StoreError> {
        load_favourites_from(&self.connection)
    }

    fn load_asset(&self, asset_id: AssetId) -> Result<Option<Vec<u8>>, StoreError> {
        select_asset(&self.connection, asset_id)
    }

    fn asset_reader(&self) -> Option<AssetReader> {
        self.asset_reader
            .as_ref()
            .map(|reader| AssetReader::new(Arc::clone(reader)))
    }

    fn is_read_only(&self) -> bool {
        self.read_only
    }

    fn load_sync_devices(&self) -> Result<Vec<crate::workspace::SyncDevice>, StoreError> {
        Ok(super::crdt_copies::load_workspace(&self.connection)?
            .map(|workspace| workspace.devices)
            .unwrap_or_default())
    }

    fn load_keyring(&self) -> Result<crate::workspace::KeyringContents, StoreError> {
        super::crdt_copies::load_keyring(&self.connection)
    }

    fn has_asset(&self, asset_id: AssetId) -> Result<bool, StoreError> {
        self.connection
            .query_row(
                "SELECT 1 FROM assets WHERE id = ?1",
                params![asset_id.0.as_bytes()],
                |_| Ok(()),
            )
            .optional()
            .map(|row| row.is_some())
            .map_err(database_error)
    }

    fn is_waiting_for_its_pages(&self) -> Result<bool, StoreError> {
        self.has_mark(WAITING_FOR_PAGES)
    }

    fn has_unshared_changes(&self) -> Result<bool, StoreError> {
        self.has_mark(UNSHARED_CHANGES)
    }

    fn set_unshared_changes(&mut self, unshared: bool) -> Result<(), StoreError> {
        self.set_mark(UNSHARED_CHANGES, unshared)
    }

    fn become_workspace(&mut self, workspace_id: WorkspaceId) -> Result<(), StoreError> {
        self.set_workspace_id(workspace_id)
    }

    fn load_sync_last_seen(
        &self,
    ) -> Result<Vec<(crate::workspace::SyncDeviceId, u64)>, StoreError> {
        let mut statement = self
            .connection
            .prepare("SELECT name, value FROM meta WHERE name LIKE 'seen/%'")
            .map_err(database_error)?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?))
            })
            .map_err(database_error)?;
        let mut seen = Vec::new();
        for row in rows {
            let (name, value) = row.map_err(database_error)?;
            // A row that isn't one of ours is skipped: it is only shown.
            let device = name
                .strip_prefix(LAST_SEEN_PREFIX)
                .and_then(crate::workspace::SyncDeviceId::from_hex);
            let seen_at = <[u8; 8]>::try_from(value.as_slice()).map(u64::from_le_bytes);
            if let (Some(device), Ok(seen_at)) = (device, seen_at) {
                seen.push((device, seen_at));
            }
        }
        Ok(seen)
    }

    fn save_sync_last_seen(
        &mut self,
        device: crate::workspace::SyncDeviceId,
        seen_at: u64,
    ) -> Result<(), StoreError> {
        self.check_writable()?;
        self.connection
            .execute(
                "INSERT INTO meta (name, value) VALUES (?1, ?2)
                     ON CONFLICT (name) DO UPDATE SET value = excluded.value",
                params![
                    format!("{LAST_SEEN_PREFIX}{}", device.to_hex()),
                    seen_at.to_le_bytes().to_vec()
                ],
            )
            .map(|_| ())
            .map_err(database_error)
    }

    fn set_waiting_for_its_pages(&mut self, waiting: bool) -> Result<(), StoreError> {
        self.set_mark(WAITING_FOR_PAGES, waiting)
    }

    fn backup_source(&self) -> Result<Option<BackupSource>, StoreError> {
        // A read-only workspace never changes: nothing to back up, and its
        // backups are a newer Atelier's business.
        if self.read_only {
            return Ok(None);
        }
        // Only a database in a file has a reader (one in memory has none).
        let Some(reader) = &self.asset_reader else {
            return Ok(None);
        };
        let workspace_id = match self.workspace_id()? {
            Some(workspace_id) => workspace_id,
            None => {
                return Err(StoreError::DamagedIndex(
                    "the workspace has no id to back up under".to_string(),
                ));
            }
        };
        Ok(Some(BackupSource::new(
            reader.path.clone(),
            reader.key.clone(),
            workspace_id,
        )))
    }

    fn remove_assets_except(&mut self, kept: &[AssetId]) -> Result<usize, StoreError> {
        self.check_writable()?;
        let unused = unused_asset_ids(&self.connection, kept)?;
        let transaction = self.connection.transaction().map_err(database_error)?;
        for id in &unused {
            transaction
                .execute("DELETE FROM assets WHERE id = ?1", params![id])
                .map_err(database_error)?;
        }
        transaction.commit().map_err(database_error)?;
        Ok(unused.len())
    }

    fn tidy_up(&mut self, kept: &[AssetId], deadline: Instant) -> Result<TidyUp, StoreError> {
        self.check_writable()?;
        if self.auto_vacuum_mode()? != AUTO_VACUUM_INCREMENTAL {
            // A file made before the incremental mode: switched once. VACUUM
            // rewrites the whole file (about 5 ms per MB) and can't stop
            // halfway, so it ignores the deadline; the app is hidden by then.
            self.connection
                .pragma_update(None, "auto_vacuum", "INCREMENTAL")
                .map_err(database_error)?;
            self.connection
                .execute_batch("VACUUM")
                .map_err(database_error)?;
        }
        // One deletion at a time (about 30 ms for a photo: its pages are
        // read to be freed), each saved at once, so stopping at the deadline
        // keeps what was done.
        let mut removed_assets = 0;
        for id in unused_asset_ids(&self.connection, kept)? {
            if Instant::now() >= deadline {
                return Ok(TidyUp {
                    removed_assets,
                    finished: false,
                });
            }
            self.connection
                .execute("DELETE FROM assets WHERE id = ?1", params![id])
                .map_err(database_error)?;
            removed_assets += 1;
        }
        let finished = self.give_free_space_back(deadline)?;
        // The file only shrinks once the write-ahead log is copied into it.
        // Closing the store does that too, but the store may live on a
        // little (the app drops it later): so it is done here, and the log
        // is emptied.
        self.connection
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .map_err(database_error)?;
        Ok(TidyUp {
            removed_assets,
            finished,
        })
    }

    fn stored_workspace_id(&self) -> Result<Option<WorkspaceId>, StoreError> {
        self.workspace_id()
    }

    fn write_copies_as(&mut self, peer_id: DevicePeerId) {
        self.copies.use_peer_id(peer_id);
    }

    fn sync_versions(&self) -> Result<SyncVersions, StoreError> {
        sync_exchange::saved_versions(&self.connection)
    }

    fn sync_changes_since(&self, known: &SyncVersions) -> Result<SyncChanges, StoreError> {
        sync_exchange::changes_since(&self.connection, known)
    }

    fn apply_sync_changes(
        &mut self,
        changes: &SyncChanges,
        saved_at: u64,
    ) -> Result<ReceivedChanges, StoreError> {
        self.check_writable()?;
        let applied = self.apply_in_one_transaction(changes, saved_at);
        if applied.is_err() {
            // The open Loro copies may hold what was rolled back.
            self.copies.forget_open_copies();
        }
        applied
    }

    fn check_sync_copies(&self, deadline: Instant) -> Result<SyncCopyCheck, StoreError> {
        crdt_copies::check_copies(
            &self.connection,
            deadline,
            |page_id| self.load_page(page_id),
            |whiteboard_id| self.load_whiteboard(whiteboard_id),
        )
    }

    fn search_content(&self, words: &[String]) -> Result<Vec<DocumentId>, StoreError> {
        if words.is_empty() {
            return Ok(Vec::new());
        }
        // The title weighs ten times the body in the ranking. bm25 gives
        // lower scores to better matches.
        let mut statement = self
            .connection
            .prepare_cached(
                "SELECT search_rows.id
                 FROM (SELECT rowid, bm25(search, 10.0, 1.0) AS score
                       FROM search WHERE search MATCH ?1) AS found
                 JOIN search_rows ON search_rows.row = found.rowid
                 ORDER BY found.score, search_rows.row",
            )
            .map_err(database_error)?;
        let rows = statement
            .query_map(params![fts5_query(words)], |row| row.get::<_, Vec<u8>>(0))
            .map_err(database_error)?;
        rows.map(|bytes| document_id_from_bytes(&bytes.map_err(database_error)?))
            .collect()
    }

    fn load_searchable_text(
        &self,
        document_id: DocumentId,
    ) -> Result<Option<SearchableText>, StoreError> {
        self.connection
            .prepare_cached(
                "SELECT title, body FROM search
                 WHERE rowid = (SELECT row FROM search_rows WHERE id = ?1)",
            )
            .map_err(database_error)?
            .query_row(params![document_id.0.as_bytes()], |row| {
                Ok(SearchableText {
                    title: row.get(0)?,
                    body: row.get(1)?,
                })
            })
            .optional()
            .map_err(database_error)
    }

    fn load_document_facts(
        &self,
        document_id: DocumentId,
        assets: &[AssetId],
    ) -> Result<Option<DocumentFacts>, StoreError> {
        let id = document_id.0.as_bytes();
        let row: Option<(i64, i64)> = self
            .connection
            .prepare_cached(
                "SELECT saved_at,
                    coalesce((SELECT length(content) FROM page_content WHERE id = ?1), 0)
                    + coalesce((SELECT length(property_values)
                                FROM page_properties_values WHERE id = ?1), 0)
                    + coalesce((SELECT sum(length(content))
                                FROM whiteboard_strokes WHERE whiteboard = ?1), 0)
                 FROM pages WHERE id = ?1",
            )
            .map_err(database_error)?
            .query_row(params![id], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()
            .map_err(database_error)?;
        let Some((saved_at, mut size)) = row else {
            return Ok(None);
        };
        let mut asset_size = self
            .connection
            .prepare_cached("SELECT length(content) FROM assets WHERE id = ?1")
            .map_err(database_error)?;
        for asset in assets {
            let bytes: Option<i64> = asset_size
                .query_row(params![asset.0.as_bytes()], |row| row.get(0))
                .optional()
                .map_err(database_error)?;
            size += bytes.unwrap_or(0);
        }
        Ok(Some(DocumentFacts {
            saved_at: u64::try_from(saved_at).ok().filter(|&at| at > 0),
            size_in_bytes: u64::try_from(size).unwrap_or(0),
        }))
    }

    fn list_versions(&self, page_id: DocumentId) -> Result<Vec<VersionSummary>, StoreError> {
        page_versions::list(&self.connection, page_id)
    }

    fn load_version(
        &self,
        page_id: DocumentId,
        version_id: VersionId,
    ) -> Result<Option<Page>, StoreError> {
        let Some(saved) = page_versions::load_bytes(&self.connection, page_id, version_id)? else {
            return Ok(None);
        };
        let mut page =
            decode_page(&saved.content).map_err(|error| StoreError::DamagedPage(page_id, error))?;
        if let Some(bytes) = saved.property_values {
            page.properties = decode_property_values(&bytes)
                .map_err(|error| StoreError::DamagedPage(page_id, error))?;
        }
        Ok(Some(page))
    }

    fn archive_current_version(
        &mut self,
        page_id: DocumentId,
        name: Option<&str>,
        actor: &Actor,
        now: u64,
    ) -> Result<Option<VersionId>, StoreError> {
        self.check_writable()?;
        let transaction = self.connection.transaction().map_err(database_error)?;
        let version = page_versions::archive_current(&transaction, page_id, name, actor, now)?;
        transaction.commit().map_err(database_error)?;
        Ok(version)
    }

    fn delete_version(
        &mut self,
        page_id: DocumentId,
        version_id: VersionId,
    ) -> Result<(), StoreError> {
        self.check_writable()?;
        page_versions::delete(&self.connection, page_id, version_id)
    }

    fn save_changes(&mut self, changes: &StoreChanges<'_>) -> Result<(), StoreError> {
        self.check_writable()?;
        let saved = self.save_changes_in_one_transaction(changes);
        if saved.is_err() {
            // The open Loro copies may hold what was rolled back.
            self.copies.forget_open_copies();
        }
        saved
    }
}

impl SqlitePageStore {
    /// Merges `changes` and saves what they changed, in one transaction
    /// ([`PageStore::apply_sync_changes`]).
    fn apply_in_one_transaction(
        &mut self,
        changes: &SyncChanges,
        saved_at: u64,
    ) -> Result<ReceivedChanges, StoreError> {
        let transaction = self.connection.transaction().map_err(database_error)?;
        let Some(merged) = sync_exchange::merge_changes(&transaction, &mut self.copies, changes)?
        else {
            transaction.commit().map_err(database_error)?;
            return Ok(ReceivedChanges::default());
        };
        let store_changes = StoreChanges {
            saved_pages: merged.pages.iter().collect(),
            saved_whiteboards: merged
                .whiteboards
                .iter()
                .map(|whiteboard| SavedWhiteboard {
                    whiteboard,
                    strokes_before: None,
                })
                .collect(),
            removed_documents: merged.removed.clone(),
            orders: merged
                .orders
                .iter()
                .map(|(parent, listed)| (*parent, listed.as_slice()))
                .collect(),
            sync_devices: &[],
            keyring: &[],
            settings: merged.settings.as_ref(),
            workspace_name: merged.name.as_deref(),
            favourites: merged.favourites.as_deref(),
            saved_assets: Vec::new(),
            saved_at,
            // The person, on another device.
            saved_by: Actor::User,
        };
        write_changes(&transaction, &mut self.copies, &store_changes)?;
        transaction.commit().map_err(database_error)?;
        Ok(ReceivedChanges {
            saved_documents: merged
                .pages
                .iter()
                .map(|page| page.id)
                .chain(merged.whiteboards.iter().map(|whiteboard| whiteboard.id))
                .collect(),
            removed_documents: merged.removed,
            workspace_changed: !merged.orders.is_empty()
                || merged.name.is_some()
                || merged.settings.is_some()
                || merged.favourites.is_some(),
        })
    }

    /// Saves `changes` in one transaction ([`PageStore::save_changes`]).
    fn save_changes_in_one_transaction(
        &mut self,
        changes: &StoreChanges<'_>,
    ) -> Result<(), StoreError> {
        // Everything happens in one transaction: if anything fails, nothing
        // is written (the transaction is rolled back when dropped).
        let transaction = self.connection.transaction().map_err(database_error)?;
        write_changes(&transaction, &mut self.copies, changes)?;
        transaction.commit().map_err(database_error)
    }
}

/// Writes `changes` with `connection`, inside a transaction the caller
/// commits: a save, or the documents merged from another device.
fn write_changes(
    transaction: &rusqlite::Transaction<'_>,
    copies: &mut CopyWriter,
    changes: &StoreChanges<'_>,
) -> Result<(), StoreError> {
    // An image never changes: one already stored stays as it is.
    let mut save_asset = transaction
        .prepare_cached("INSERT OR IGNORE INTO assets (id, content) VALUES (?1, ?2)")
        .map_err(database_error)?;
    for (asset_id, bytes) in &changes.saved_assets {
        save_asset
            .execute(params![asset_id.0.as_bytes(), bytes])
            .map_err(database_error)?;
    }
    if let Some(settings) = changes.settings {
        transaction
            .execute(
                "INSERT INTO meta (name, value) VALUES ('settings', ?1)
                     ON CONFLICT (name) DO UPDATE SET value = excluded.value",
                params![encode_settings(settings)],
            )
            .map_err(database_error)?;
    }
    if let Some(workspace_name) = changes.workspace_name {
        transaction
            .execute(
                "INSERT INTO meta (name, value) VALUES ('workspace_name', ?1)
                     ON CONFLICT (name) DO UPDATE SET value = excluded.value",
                params![workspace_name.as_bytes()],
            )
            .map_err(database_error)?;
    }
    if let Some(favourites) = changes.favourites {
        transaction
            .execute(
                "INSERT INTO meta (name, value) VALUES ('favourites', ?1)
                     ON CONFLICT (name) DO UPDATE SET value = excluded.value",
                params![encode_favourites(favourites)],
            )
            .map_err(database_error)?;
    }
    let mut delete_page = transaction
        .prepare_cached("DELETE FROM pages WHERE id = ?1")
        .map_err(database_error)?;
    let mut delete_content = transaction
        .prepare_cached("DELETE FROM page_content WHERE id = ?1")
        .map_err(database_error)?;
    let mut delete_property_values = transaction
        .prepare_cached("DELETE FROM page_properties_values WHERE id = ?1")
        .map_err(database_error)?;
    let mut delete_strokes = transaction
        .prepare_cached("DELETE FROM whiteboard_strokes WHERE whiteboard = ?1")
        .map_err(database_error)?;
    for removed_id in &changes.removed_documents {
        let id = removed_id.0.as_bytes();
        remove_from_search(transaction, id)?;
        delete_page.execute(params![id]).map_err(database_error)?;
        delete_content
            .execute(params![id])
            .map_err(database_error)?;
        delete_property_values
            .execute(params![id])
            .map_err(database_error)?;
        delete_strokes
            .execute(params![id])
            .map_err(database_error)?;
        page_versions::remove_all(transaction, *removed_id)?;
        crdt_copies::remove_document(transaction, copies, *removed_id)?;
    }

    // A page keeps its position when saved again; new pages get 0
    // until their parent's order is written below.
    let mut save_page = transaction
            .prepare_cached(
                "INSERT INTO pages (id, kind, parent, position, title, icon, trashed_at, mentions, cover, block_assets, view_blocks, made_in_a_page, reminders, connections, scenes, saved_at, saved_by)
                 VALUES (?1, ?2, ?3, 0, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
                 ON CONFLICT (id) DO UPDATE SET
                    kind = excluded.kind, parent = excluded.parent,
                    title = excluded.title, icon = excluded.icon,
                    trashed_at = excluded.trashed_at, mentions = excluded.mentions,
                    cover = excluded.cover, block_assets = excluded.block_assets,
                    view_blocks = excluded.view_blocks, made_in_a_page = excluded.made_in_a_page,
                    reminders = excluded.reminders, connections = excluded.connections,
                    scenes = excluded.scenes, saved_at = excluded.saved_at,
                    saved_by = excluded.saved_by",
            )
            .map_err(database_error)?;
    let mut save_content = transaction
        .prepare_cached(
            "INSERT INTO page_content (id, content) VALUES (?1, ?2)
                 ON CONFLICT (id) DO UPDATE SET content = excluded.content",
        )
        .map_err(database_error)?;
    let mut save_property_values = transaction
        .prepare_cached(
            "INSERT INTO page_properties_values (id, property_values) VALUES (?1, ?2)
                 ON CONFLICT (id) DO UPDATE SET property_values = excluded.property_values",
        )
        .map_err(database_error)?;
    let saved_at = i64::try_from(changes.saved_at).unwrap_or(i64::MAX);
    let saved_by = changes.saved_by.to_stored_text();
    for page in &changes.saved_pages {
        let id = page.id.0.as_bytes();
        let new_content = encode_page(page);
        let new_property_values = if page.properties.entries().is_empty() {
            Vec::new()
        } else {
            encode_property_values(&page.properties)
        };
        page_versions::archive_before_overwrite(
            transaction,
            page.id,
            &new_content,
            &new_property_values,
            changes.saved_at,
        )?;
        save_page
            .execute(params![
                id,
                kind_name(DocumentKind::of_page(page)),
                page.parent.map(|parent| parent.0.as_bytes().to_vec()),
                page.title(),
                page.icon.as_ref().map(PageIcon::to_stored_text),
                page.trashed_at
                    .map(|seconds| i64::try_from(seconds).unwrap_or(i64::MAX)),
                page.mentioned_pages()
                    .iter()
                    .flat_map(|mentioned| *mentioned.0.as_bytes())
                    .collect::<Vec<u8>>(),
                page.cover
                    .and_then(PageCover::image)
                    .map(|image| image.0.as_bytes().to_vec()),
                page.block_assets()
                    .iter()
                    .flat_map(|asset| *asset.0.as_bytes())
                    .collect::<Vec<u8>>(),
                postcard::to_allocvec(&page.view_blocks())
                    .expect("view blocks hold only ids and text"),
                crate::workspace::made_in_a_page(page),
                postcard::to_allocvec(&page.reminders()).expect("dates hold only numbers"),
                postcard::to_allocvec(&Vec::<DocumentConnection>::new())
                    .expect("an empty list can be encoded"),
                postcard::to_allocvec(&Vec::<SceneName>::new())
                    .expect("an empty list can be encoded"),
                saved_at,
                saved_by,
            ])
            .map_err(database_error)?;
        save_content
            .execute(params![id, new_content])
            .map_err(database_error)?;
        index_for_search(transaction, id, &SearchableText::of_page(page))?;
        crdt_copies::write_page(transaction, copies, page)?;
        if new_property_values.is_empty() {
            delete_property_values
                .execute(params![id])
                .map_err(database_error)?;
        } else {
            save_property_values
                .execute(params![id, new_property_values])
                .map_err(database_error)?;
        }
    }

    let mut save_strokes = transaction
        .prepare_cached(
            "INSERT INTO whiteboard_strokes (whiteboard, tile_column, tile_row, content)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (whiteboard, tile_column, tile_row)
                 DO UPDATE SET content = excluded.content",
        )
        .map_err(database_error)?;
    let mut delete_tile = transaction
        .prepare_cached(
            "DELETE FROM whiteboard_strokes
                 WHERE whiteboard = ?1 AND tile_column = ?2 AND tile_row = ?3",
        )
        .map_err(database_error)?;
    for SavedWhiteboard {
        whiteboard,
        strokes_before,
    } in &changes.saved_whiteboards
    {
        let id = whiteboard.id.0.as_bytes();
        save_page
            .execute(params![
                id,
                kind_name(DocumentKind::Whiteboard),
                whiteboard.parent.map(|parent| parent.0.as_bytes().to_vec()),
                whiteboard.title,
                whiteboard.icon.as_ref().map(PageIcon::to_stored_text),
                whiteboard
                    .trashed_at
                    .map(|seconds| i64::try_from(seconds).unwrap_or(i64::MAX)),
                whiteboard
                    .linked_documents()
                    .iter()
                    .flat_map(|linked| *linked.0.as_bytes())
                    .collect::<Vec<u8>>(),
                None::<Vec<u8>>,
                whiteboard
                    .assets()
                    .iter()
                    .flat_map(|asset| *asset.0.as_bytes())
                    .collect::<Vec<u8>>(),
                postcard::to_allocvec(&Vec::<crate::page::ViewBlock>::new())
                    .expect("an empty list can be encoded"),
                false,
                postcard::to_allocvec(&Vec::<TextDate>::new())
                    .expect("an empty list can be encoded"),
                postcard::to_allocvec(&whiteboard.document_connections())
                    .expect("connections hold only ids and text"),
                postcard::to_allocvec(&whiteboard.scene_names())
                    .expect("scene names hold only ids and text"),
                saved_at,
                saved_by,
            ])
            .map_err(database_error)?;
        save_content
            .execute(params![id, encode_whiteboard(whiteboard)])
            .map_err(database_error)?;
        index_for_search(transaction, id, &SearchableText::of_whiteboard(whiteboard))?;
        crdt_copies::write_whiteboard(transaction, copies, whiteboard, *strokes_before)?;
        let nothing_saved = Strokes::default();
        let strokes_before = match strokes_before {
            Some(strokes) => strokes,
            None => {
                delete_strokes
                    .execute(params![id])
                    .map_err(database_error)?;
                &nothing_saved
            }
        };
        for (tile_id, tile) in whiteboard.strokes.changes_since(strokes_before) {
            match tile {
                Some(strokes) => save_strokes.execute(params![
                    id,
                    tile_id.column,
                    tile_id.row,
                    encode_strokes(&strokes)
                ]),
                None => delete_tile.execute(params![id, tile_id.column, tile_id.row]),
            }
            .map_err(database_error)?;
        }
    }

    let mut set_position = transaction
        .prepare_cached("UPDATE pages SET position = ?1 WHERE id = ?2")
        .map_err(database_error)?;
    for (_, ordered_ids) in &changes.orders {
        for (position, document_id) in ordered_ids.iter().enumerate() {
            let position = i64::try_from(position).unwrap_or(i64::MAX);
            set_position
                .execute(params![position, document_id.0.as_bytes()])
                .map_err(database_error)?;
        }
    }
    // Last: a new copy of the workspace reads the index as this save
    // leaves it.
    crdt_copies::write_workspace(transaction, copies, changes)
}

/// The index of every document, by parent then place among its siblings.
pub(crate) fn load_index_from(connection: &Connection) -> Result<Vec<StoredDocument>, StoreError> {
    let mut statement = connection
        .prepare(
            "SELECT id, kind, parent, title, icon, trashed_at, mentions, cover, block_assets, \
             view_blocks, made_in_a_page, reminders, connections, scenes FROM pages \
             ORDER BY parent, position",
        )
        .map_err(database_error)?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, Vec<u8>>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<Vec<u8>>>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<i64>>(5)?,
                row.get::<_, Vec<u8>>(6)?,
                row.get::<_, Option<Vec<u8>>>(7)?,
                row.get::<_, Vec<u8>>(8)?,
                row.get::<_, Vec<u8>>(9)?,
                row.get::<_, bool>(10)?,
                row.get::<_, Vec<u8>>(11)?,
                row.get::<_, Vec<u8>>(12)?,
                row.get::<_, Vec<u8>>(13)?,
            ))
        })
        .map_err(database_error)?;
    let mut documents = Vec::new();
    for row in rows {
        let (
            id,
            kind,
            parent,
            title,
            icon,
            trashed_at,
            mentions,
            cover,
            block_assets,
            view_blocks,
            made_in_a_page,
            reminders,
            connections,
            scenes,
        ) = row.map_err(database_error)?;
        let Some(kind) = kind_from_name(&kind) else {
            return Err(StoreError::DamagedIndex(format!(
                "unknown kind of document \"{kind}\""
            )));
        };
        documents.push(StoredDocument {
            id: document_id_from_bytes(&id)?,
            kind,
            parent: parent
                .map(|parent| document_id_from_bytes(&parent))
                .transpose()?,
            title,
            icon: icon
                .map(|stored_text| {
                    PageIcon::from_stored_text(&stored_text).ok_or_else(|| {
                        StoreError::DamagedIndex(format!("unknown icon \"{stored_text}\""))
                    })
                })
                .transpose()?,
            // A date before 1970 would be damage: read as 1970.
            trashed_at: trashed_at.map(|seconds| u64::try_from(seconds).unwrap_or(0)),
            mentions: mentions
                .chunks(16)
                .map(document_id_from_bytes)
                .collect::<Result<_, _>>()?,
            cover: cover
                .map(|bytes| {
                    Uuid::from_slice(&bytes).map(AssetId).map_err(|_| {
                        StoreError::DamagedIndex("a cover id has the wrong size".to_string())
                    })
                })
                .transpose()?,
            block_assets: block_assets
                .chunks(16)
                .map(|bytes| {
                    Uuid::from_slice(bytes).map(AssetId).map_err(|_| {
                        StoreError::DamagedIndex("an asset id has the wrong size".to_string())
                    })
                })
                .collect::<Result<_, _>>()?,
            view_blocks: postcard::from_bytes(&view_blocks).map_err(|_| {
                StoreError::DamagedIndex("the view blocks of a page can't be read".to_string())
            })?,
            made_in_a_page,
            reminders: postcard::from_bytes(&reminders).map_err(|error| {
                StoreError::DamagedIndex(format!("unreadable reminders: {error}"))
            })?,
            connections: postcard::from_bytes(&connections).map_err(|error| {
                StoreError::DamagedIndex(format!("unreadable connections: {error}"))
            })?,
            scenes: postcard::from_bytes(&scenes)
                .map_err(|error| StoreError::DamagedIndex(format!("unreadable scenes: {error}")))?,
        });
    }
    Ok(documents)
}

/// The workspace's settings, if they were ever saved.
pub(crate) fn load_settings_from(
    connection: &Connection,
) -> Result<Option<WorkspaceSettings>, StoreError> {
    let bytes: Option<Vec<u8>> = connection
        .query_row(
            "SELECT value FROM meta WHERE name = 'settings'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(database_error)?;
    bytes.as_deref().map(settings_from_bytes).transpose()
}

/// The workspace's name, if it was ever saved.
pub(crate) fn load_workspace_name_from(
    connection: &Connection,
) -> Result<Option<String>, StoreError> {
    let bytes: Option<Vec<u8>> = connection
        .query_row(
            "SELECT value FROM meta WHERE name = 'workspace_name'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(database_error)?;
    bytes
        .map(|bytes| {
            String::from_utf8(bytes).map_err(|_| {
                StoreError::DamagedIndex("the workspace's name isn't UTF-8 text".to_string())
            })
        })
        .transpose()
}

/// The favourite documents, in order.
pub(crate) fn load_favourites_from(connection: &Connection) -> Result<Vec<DocumentId>, StoreError> {
    let bytes: Option<Vec<u8>> = connection
        .query_row(
            "SELECT value FROM meta WHERE name = 'favourites'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(database_error)?;
    bytes.map_or(Ok(Vec::new()), |bytes| decode_favourites(&bytes))
}

/// The strokes of a whiteboard: every tile it has.
pub(super) fn load_strokes(
    connection: &Connection,
    whiteboard_id: DocumentId,
) -> Result<Strokes, StoreError> {
    let mut statement = connection
        .prepare_cached(
            "SELECT tile_column, tile_row, content FROM whiteboard_strokes WHERE whiteboard = ?1",
        )
        .map_err(database_error)?;
    let mut rows = statement
        .query(params![whiteboard_id.0.as_bytes()])
        .map_err(database_error)?;
    let mut tiles = Vec::new();
    while let Some(row) = rows.next().map_err(database_error)? {
        let tile_id = TileId {
            column: row.get(0).map_err(database_error)?,
            row: row.get(1).map_err(database_error)?,
        };
        let content: Vec<u8> = row.get(2).map_err(database_error)?;
        let strokes = decode_strokes(&content)
            .map_err(|error| StoreError::DamagedPage(whiteboard_id, error))?;
        tiles.push((tile_id, strokes));
    }
    Ok(Strokes::from_tiles(tiles))
}

/// The FTS5 query for `words` (from `search_words`): each word, quoted so
/// that FTS5 reads no operator in it, as the start of a word (`*`), all of
/// them required.
fn fts5_query(words: &[String]) -> String {
    words
        .iter()
        .map(|word| format!("\"{}\"*", word.replace('"', "\"\"")))
        .collect::<Vec<String>>()
        .join(" ")
}

/// Writes the searchable text of the document `id` (16 bytes) in the
/// search index, replacing what was there.
fn index_for_search(
    transaction: &rusqlite::Transaction<'_>,
    id: &[u8],
    text: &SearchableText,
) -> Result<(), StoreError> {
    transaction
        .prepare_cached("INSERT INTO search_rows (id) VALUES (?1) ON CONFLICT (id) DO NOTHING")
        .map_err(database_error)?
        .execute(params![id])
        .map_err(database_error)?;
    let row: i64 = transaction
        .prepare_cached("SELECT row FROM search_rows WHERE id = ?1")
        .map_err(database_error)?
        .query_row(params![id], |row| row.get(0))
        .map_err(database_error)?;
    transaction
        .prepare_cached("DELETE FROM search WHERE rowid = ?1")
        .map_err(database_error)?
        .execute(params![row])
        .map_err(database_error)?;
    transaction
        .prepare_cached("INSERT INTO search (rowid, title, body) VALUES (?1, ?2, ?3)")
        .map_err(database_error)?
        .execute(params![row, text.title, text.body])
        .map_err(database_error)?;
    Ok(())
}

/// Removes the document `id` (16 bytes) from the search index, if it is
/// there.
fn remove_from_search(
    transaction: &rusqlite::Transaction<'_>,
    id: &[u8],
) -> Result<(), StoreError> {
    transaction
        .prepare_cached(
            "DELETE FROM search WHERE rowid = (SELECT row FROM search_rows WHERE id = ?1)",
        )
        .map_err(database_error)?
        .execute(params![id])
        .map_err(database_error)?;
    transaction
        .prepare_cached("DELETE FROM search_rows WHERE id = ?1")
        .map_err(database_error)?
        .execute(params![id])
        .map_err(database_error)?;
    Ok(())
}

/// A file system error on `path`, as a [`StoreError`].
pub(crate) fn io_error(path: &Path, error: &std::io::Error) -> StoreError {
    StoreError::Database(format!("{}: {error}", path.display()))
}

/// Whether the file at `path` is a plain (unencrypted) SQLite database.
pub(crate) fn is_plain_database(path: &Path) -> Result<bool, StoreError> {
    use std::io::Read;
    let mut header = [0u8; 16];
    let mut file = File::open(path).map_err(|error| io_error(path, &error))?;
    match file.read_exact(&mut header) {
        Ok(()) => Ok(header == PLAIN_SQLITE_HEADER),
        // Shorter than a header: an empty file, never written.
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => Ok(false),
        Err(error) => Err(io_error(path, &error)),
    }
}

/// Encrypts the plain database at `path` with `key`, in place (a workspace
/// saved before encryption existed).
///
/// The encrypted copy is written next to it, checked (same number of
/// pages), and only then replaces the plain file: if anything fails, the
/// plain file is left as it was.
pub(crate) fn encrypt_plain_database(path: &Path, key: &WorkspaceKey) -> Result<(), StoreError> {
    let encrypted_path = sibling(path, "encrypting");
    remove_if_present(&encrypted_path)?;
    let page_count = {
        let plain = Connection::open(path).map_err(database_error)?;
        // Everything into the main file first (the write-ahead log too).
        plain
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .map_err(database_error)?;
        let page_count: i64 = plain
            .query_row("SELECT count(*) FROM pages", [], |row| row.get(0))
            .map_err(database_error)?;
        let version: u32 = plain
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(database_error)?;
        plain
            .execute(
                "ATTACH DATABASE ?1 AS encrypted KEY ?2",
                params![
                    encrypted_path.to_string_lossy(),
                    key.sqlcipher_raw_key().as_str()
                ],
            )
            .map_err(database_error)?;
        plain
            .query_row("SELECT sqlcipher_export('encrypted')", [], |_| Ok(()))
            .map_err(database_error)?;
        plain
            .execute_batch(&format!(
                "PRAGMA encrypted.user_version = {version}; DETACH DATABASE encrypted;"
            ))
            .map_err(database_error)?;
        page_count
    };
    {
        let encrypted = SqlitePageStore::open_encrypted(&encrypted_path, key)?;
        let encrypted_count: i64 = encrypted
            .connection
            .query_row("SELECT count(*) FROM pages", [], |row| row.get(0))
            .map_err(database_error)?;
        if encrypted_count != page_count {
            return Err(StoreError::Database(format!(
                "the encrypted copy has {encrypted_count} pages instead of {page_count}"
            )));
        }
    }
    std::fs::rename(&encrypted_path, path).map_err(|error| io_error(path, &error))?;
    // The rename reaches the disk before the stale log goes: after a power
    // cut, the folder holds the plain file with its log, or the encrypted
    // one (SQLite synced it when the export was committed).
    sync_folder_of(path)?;
    // The plain file's log and shared memory are stale now.
    remove_if_present(&sibling(path, "wal"))?;
    remove_if_present(&sibling(path, "shm"))?;
    Ok(())
}

/// Copies the database at `path`, encrypted with `key`, to `copy_path`, a
/// new file encrypted with `copy_key`. The first may be open meanwhile.
pub(crate) fn copy_with_another_key(
    path: &Path,
    key: &WorkspaceKey,
    copy_path: &Path,
    copy_key: &WorkspaceKey,
) -> Result<(), StoreError> {
    let connection = connect_with_key(path, key)?;
    let layout = layout_version(&connection)?;
    connection
        .execute(
            "ATTACH DATABASE ?1 AS copy KEY ?2",
            params![
                copy_path.to_string_lossy(),
                copy_key.sqlcipher_raw_key().as_str()
            ],
        )
        .map_err(database_error)?;
    connection
        .execute_batch("PRAGMA copy.auto_vacuum = INCREMENTAL;")
        .map_err(database_error)?;
    connection
        .query_row("SELECT sqlcipher_export('copy')", [], |_| Ok(()))
        .map_err(database_error)?;
    connection
        .execute_batch(&format!(
            "PRAGMA copy.user_version = {layout}; DETACH DATABASE copy;"
        ))
        .map_err(database_error)?;
    sync_folder_of(copy_path)
}

/// Forces the folder holding `path` to the disk, so that a file just
/// renamed or created in it stays after a power cut. On Windows a folder
/// can't be opened this way, and renames are journaled by NTFS: nothing
/// to do.
pub(crate) fn sync_folder_of(path: &Path) -> Result<(), StoreError> {
    #[cfg(unix)]
    if let Some(folder) = path.parent() {
        let folder = if folder.as_os_str().is_empty() {
            Path::new(".")
        } else {
            folder
        };
        File::open(folder)
            .and_then(|folder_file| folder_file.sync_all())
            .map_err(|error| io_error(folder, &error))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// The `file:` address of the absolute `path` with `parameters`, as SQLite reads it
/// (`file:/a%20b/workspace.db?immutable=1`): the characters that mean
/// something in an address are escaped, so any folder name works.
fn file_address(path: &Path, parameters: &str) -> String {
    let mut address = String::from("file:");
    // A Windows path (`C:\Users\…`) is written `/C:/Users/…`.
    let path_text = path.to_string_lossy().replace('\\', "/");
    if !path_text.starts_with('/') {
        address.push('/');
    }
    for character in path_text.chars() {
        match character {
            '%' | '?' | '#' | ' ' => {
                let mut buffer = [0; 4];
                for byte in character.encode_utf8(&mut buffer).bytes() {
                    address.push_str(&format!("%{byte:02X}"));
                }
            }
            other => address.push(other),
        }
    }
    address.push('?');
    address.push_str(parameters);
    address
}
/// `workspace.db` → `workspace.db-<suffix>` (SQLite's own naming).
pub(crate) fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push("-");
    name.push(suffix);
    PathBuf::from(name)
}

/// Deletes a file if it exists.
pub(crate) fn remove_if_present(path: &Path) -> Result<(), StoreError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io_error(path, &error)),
    }
}

impl SqlitePageStore {
    /// The database connection, for the tests of the other storage
    /// modules.
    #[cfg(test)]
    pub(crate) fn connection(&self) -> &Connection {
        &self.connection
    }

    /// The saved content of a document (a page or a whiteboard, in its
    /// saved format), `Ok(None)` if the store doesn't hold it.
    fn load_content(&self, document_id: DocumentId) -> Result<Option<Vec<u8>>, StoreError> {
        self.connection
            .query_row(
                "SELECT content FROM page_content WHERE id = ?1",
                params![document_id.0.as_bytes()],
                |row| row.get(0),
            )
            .optional()
            .map_err(database_error)
    }
}

/// A SQLite error, as a [`StoreError`].
pub(crate) fn database_error(error: rusqlite::Error) -> StoreError {
    StoreError::Database(error.to_string())
}

/// A document id read from the 16 bytes it is stored as.
pub(super) fn document_id_from_bytes(bytes: &[u8]) -> Result<DocumentId, StoreError> {
    Uuid::from_slice(bytes).map(DocumentId).map_err(|_| {
        StoreError::DamagedIndex(format!("an id has {} bytes instead of 16", bytes.len()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::ElementId;
    use crate::whiteboard::{Stroke, StrokePoint, StrokeTool};

    #[test]
    fn favourites_come_back_from_their_bytes_in_order() {
        let favourites = vec![DocumentId::new(), DocumentId::new(), DocumentId::new()];
        let bytes = encode_favourites(&favourites);
        assert_eq!(bytes.len(), 2 + 3 * 16);
        assert_eq!(decode_favourites(&bytes), Ok(favourites));
        assert_eq!(decode_favourites(&encode_favourites(&[])), Ok(Vec::new()));
    }

    #[test]
    fn damaged_favourites_are_reported() {
        let mut bytes = encode_favourites(&[DocumentId::new()]);
        assert!(decode_favourites(&bytes[..bytes.len() - 1]).is_err(), "cut");
        assert!(decode_favourites(&[]).is_err(), "no version");
        bytes[0] = 9;
        assert!(decode_favourites(&bytes).is_err(), "unknown format");
    }
    use crate::block::{Block, BlockKind};

    fn page_titled(title: &str, parent: Option<DocumentId>) -> Page {
        let mut page = Page::new(title);
        page.parent = parent;
        page
    }

    fn save(store: &mut SqlitePageStore, pages: &[&Page]) {
        store
            .save_changes(&StoreChanges {
                saved_pages: pages.to_vec(),
                ..StoreChanges::default()
            })
            .unwrap();
    }

    fn page_saying(title: &str, text: &str) -> Page {
        let mut page = Page::new(title);
        page.blocks[1].text = text.to_string();
        page
    }

    fn search(store: &SqlitePageStore, query: &str) -> Vec<DocumentId> {
        store
            .search_content(&crate::search::search_words(query))
            .unwrap()
    }

    /// An encrypted database at `path` with one page, closed (its
    /// write-ahead log copied into it), and the page.
    fn saved_database(path: &Path, key: &WorkspaceKey) -> Page {
        let mut store = SqlitePageStore::open_encrypted(path, key).unwrap();
        let page = page_saying("Read me", "kept as it is");
        store
            .save_changes(&StoreChanges {
                saved_pages: vec![&page],
                ..StoreChanges::default()
            })
            .unwrap();
        page
    }

    #[test]
    fn a_read_only_store_reads_and_refuses_every_write_leaving_every_byte() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("workspace.db");
        let key = WorkspaceKey::generate().unwrap();
        let page = saved_database(&path, &key);
        let before = files_of(folder.path());

        {
            let mut store = SqlitePageStore::open_read_only(&path, &key).unwrap();
            assert!(store.is_read_only());
            assert_eq!(store.load_page(page.id), Ok(Some(page.clone())));
            assert_eq!(search(&store, "kept"), vec![page.id]);
            let other = Page::new("Never saved");
            assert_eq!(
                store.save_changes(&StoreChanges {
                    saved_pages: vec![&other],
                    ..StoreChanges::default()
                }),
                Err(StoreError::ReadOnly)
            );
            assert_eq!(store.remove_assets_except(&[]), Err(StoreError::ReadOnly));
            assert_eq!(
                store.tidy_up(&[], Instant::now() + std::time::Duration::from_secs(1)),
                Err(StoreError::ReadOnly)
            );
            assert_eq!(
                store.set_workspace_id(WorkspaceId::new()),
                Err(StoreError::ReadOnly)
            );
            assert!(
                matches!(store.backup_source(), Ok(None)),
                "nothing to back up"
            );
        }

        assert_eq!(files_of(folder.path()), before, "not even a lock file");
    }

    #[test]
    fn a_read_only_store_reads_images_in_any_folder_without_writing() {
        let parent = tempfile::tempdir().unwrap();
        let folder = parent.path().join("Application Support #1 %20?");
        std::fs::create_dir(&folder).unwrap();
        let path = folder.join("workspace.db");
        let key = WorkspaceKey::generate().unwrap();
        let image_id = AssetId::new();
        {
            let mut store = SqlitePageStore::open_encrypted(&path, &key).unwrap();
            store
                .save_changes(&StoreChanges {
                    saved_assets: vec![(image_id, b"image bytes".as_slice())],
                    ..StoreChanges::default()
                })
                .unwrap();
        }
        let before = files_of(&folder);

        {
            let store = SqlitePageStore::open_read_only(&path, &key).unwrap();
            let reader = store.asset_reader().expect("a file has a reader");
            assert_eq!(
                reader.load_asset(image_id),
                Ok(Some(b"image bytes".to_vec()))
            );
        }

        assert_eq!(files_of(&folder), before);
    }

    #[test]
    fn a_read_only_store_refuses_a_wrong_key() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("workspace.db");
        saved_database(&path, &WorkspaceKey::generate().unwrap());

        assert!(matches!(
            SqlitePageStore::open_read_only(&path, &WorkspaceKey::generate().unwrap()),
            Err(StoreError::CannotDecrypt)
        ));
    }

    /// A newer Atelier that stopped without closing leaves its last saves
    /// in the write-ahead log: a read-only store reads them too, and
    /// changes neither file.
    #[test]
    fn a_read_only_store_reads_what_a_stopped_app_left_in_the_write_ahead_log() {
        let original = tempfile::tempdir().unwrap();
        let path = original.path().join("workspace.db");
        let key = WorkspaceKey::generate().unwrap();
        saved_database(&path, &key);
        let mut store = SqlitePageStore::open_encrypted(&path, &key).unwrap();
        let late = page_saying("Saved last", "only in the log");
        store
            .save_changes(&StoreChanges {
                saved_pages: vec![&late],
                ..StoreChanges::default()
            })
            .unwrap();
        // The app "stops": its files are copied while it still has them
        // open, the last save still in the log.
        let stopped = tempfile::tempdir().unwrap();
        for name in ["workspace.db", "workspace.db-wal", "workspace.db-shm"] {
            std::fs::copy(original.path().join(name), stopped.path().join(name)).unwrap();
        }
        drop(store);
        let copied = stopped.path().join("workspace.db");
        let before = files_of(stopped.path());

        {
            let store = SqlitePageStore::open_read_only(&copied, &key).unwrap();
            assert_eq!(store.load_page(late.id), Ok(Some(late.clone())));
        }

        // The database and the log are left as they were; only SQLite's
        // index of the log may be rebuilt.
        let after = files_of(stopped.path());
        let kept = |files: &[(String, Vec<u8>)]| -> Vec<(String, Vec<u8>)> {
            files
                .iter()
                .filter(|(name, _)| name != "workspace.db-shm")
                .cloned()
                .collect()
        };
        assert_eq!(kept(&after), kept(&before));
    }

    #[test]
    fn a_new_database_says_which_older_layouts_can_read_it() {
        let store = SqlitePageStore::open_in_memory().unwrap();
        assert_eq!(
            meta_text_row(&store.connection, READABLE_FROM_LAYOUT_ROW),
            Ok(Some(
                readable_from_layout(STEPS, SCHEMA_VERSION).to_string()
            ))
        );
    }

    #[test]
    fn a_new_database_says_which_version_created_it() {
        let store = SqlitePageStore::open_in_memory().unwrap();
        let versions = store.load_versions().unwrap();
        assert_eq!(versions.format, SCHEMA_VERSION);
        assert_eq!(versions.created_by.as_deref(), Some(APP_VERSION));
        assert_eq!(versions.last_upgrade, None, "never upgraded");
    }

    #[test]
    fn saved_pages_are_found_by_the_start_of_their_words_case_and_accents_ignored() {
        let mut store = SqlitePageStore::open_in_memory().unwrap();
        let cafe = page_saying("Breakfast", "Un café crème à Paris");
        let osaka = page_saying("Trip to Osaka", "Book the ryokan");
        save(&mut store, &[&cafe, &osaka]);
        assert_eq!(search(&store, "CAFE creme"), [cafe.id]);
        assert_eq!(
            search(&store, "osa ryo"),
            [osaka.id],
            "title and body together"
        );
        assert_eq!(search(&store, "parí"), [cafe.id]);
        assert!(
            search(&store, "saka").is_empty(),
            "inside a word is not a start"
        );
        assert!(
            search(&store, "café osaka").is_empty(),
            "every word is needed"
        );
        assert!(search(&store, "").is_empty());
    }

    #[test]
    fn query_words_are_never_read_as_search_operators() {
        let mut store = SqlitePageStore::open_in_memory().unwrap();
        let page = page_saying("Logic", "this AND that OR NOT near");
        save(&mut store, &[&page]);
        for query in [
            "and", "OR", "not", "near", "\"this", "that*", "(this)", "logic:", "-near",
        ] {
            assert_eq!(search(&store, query), [page.id], "{query}");
        }
    }

    #[test]
    fn a_title_match_ranks_before_a_body_match() {
        let mut store = SqlitePageStore::open_in_memory().unwrap();
        let in_body = page_saying("Notes", "kyoto kyoto kyoto");
        let in_title = page_saying("Kyoto", "Temples");
        save(&mut store, &[&in_body, &in_title]);
        assert_eq!(search(&store, "kyoto"), [in_title.id, in_body.id]);
    }

    #[test]
    fn the_index_follows_saves_and_removals() {
        let mut store = SqlitePageStore::open_in_memory().unwrap();
        let mut page = page_saying("Notes", "ryokan");
        let whiteboard = Whiteboard::new("Ryokan map");
        save(&mut store, &[&page]);
        store
            .save_changes(&StoreChanges {
                saved_whiteboards: vec![whole(&whiteboard)],
                ..StoreChanges::default()
            })
            .unwrap();
        assert_eq!(search(&store, "ryokan"), [whiteboard.id, page.id]);

        page.blocks[1].text = "hotel".to_string();
        save(&mut store, &[&page]);
        assert_eq!(search(&store, "ryokan"), [whiteboard.id]);
        assert_eq!(search(&store, "hotel"), [page.id]);
        assert_eq!(
            store.load_searchable_text(page.id).unwrap(),
            Some(SearchableText::of_page(&page))
        );

        store
            .save_changes(&StoreChanges {
                removed_documents: vec![page.id, whiteboard.id],
                ..StoreChanges::default()
            })
            .unwrap();
        assert!(search(&store, "ryokan hotel").is_empty());
        assert!(search(&store, "hotel").is_empty());
        assert_eq!(store.load_searchable_text(page.id).unwrap(), None);
        let rows: i64 = store
            .connection
            .query_row("SELECT count(*) FROM search_rows", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 0, "no row is left behind");
    }

    #[test]
    fn the_index_is_encrypted_with_the_rest_of_the_file() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("workspace.db");
        let key = WorkspaceKey::generate().unwrap();
        {
            let mut store = SqlitePageStore::open_encrypted(&path, &key).unwrap();
            save(
                &mut store,
                &[&page_saying("Secret", "unmistakablesecretword")],
            );
        }
        let bytes = std::fs::read(&path).unwrap();
        let needle = b"unmistakablesecretword";
        assert!(!bytes.windows(needle.len()).any(|window| window == needle));
        let store = SqlitePageStore::open_encrypted(&path, &key).unwrap();
        assert_eq!(search(&store, "unmistakable").len(), 1);
    }

    #[test]
    fn a_whiteboard_is_saved_with_its_kind_and_loads_back_identical() {
        let mut store = SqlitePageStore::open_in_memory().unwrap();
        let notes = page_titled("Notes", None);
        let mut board = Whiteboard::new("Trip ideas");
        board.parent = Some(notes.id);
        board.place_document_card(DocumentId::new(), crate::CanvasPoint::new(-4.0, 8.5));
        store
            .save_changes(&StoreChanges {
                saved_pages: vec![&notes],
                saved_whiteboards: vec![whole(&board)],
                ..StoreChanges::default()
            })
            .unwrap();

        assert_eq!(store.load_whiteboard(board.id), Ok(Some(board.clone())));
        let index = store.load_index().unwrap();
        assert!(index.contains(&StoredDocument::of_whiteboard(&board)));
        assert!(matches!(
            store.load_page(board.id),
            Err(StoreError::DamagedPage(id, _)) if id == board.id
        ));
        assert!(store.load_whiteboard(notes.id).is_err());
    }

    /// `whiteboard` to save whole, its strokes included.
    fn whole(whiteboard: &Whiteboard) -> SavedWhiteboard<'_> {
        SavedWhiteboard {
            whiteboard,
            strokes_before: None,
        }
    }

    /// A stroke starting at `x`, in the tile of `x`.
    fn stroke_at(x: f32) -> Stroke {
        Stroke {
            id: ElementId::new(),
            layer: 0,
            tool: StrokeTool::Pen,
            color: crate::StrokeColor::Named(crate::database::OptionColor::Blue),
            width: 40,
            started_at: 1_800_000_000_000.0 / 1000.0,
            transform: None,
            mask: None,
            random_seed: 0,
            engine: None,
            points: vec![
                StrokePoint::new(crate::CanvasPoint::new(x, 0.0), 0),
                StrokePoint::new(crate::CanvasPoint::new(x + 5.5, 3.0), 9),
            ],
        }
    }

    #[test]
    fn strokes_are_saved_by_tile_and_only_the_changed_tiles_are_written() {
        let mut store = SqlitePageStore::open_in_memory().unwrap();
        let mut board = Whiteboard::new("Sketches");
        let near = board.add_stroke(stroke_at(10.0));
        let far = board.add_stroke(stroke_at(9000.0));
        board.create_scene(&[near]);
        let save = |store: &mut SqlitePageStore, board: &Whiteboard, before: Option<&Strokes>| {
            store
                .save_changes(&StoreChanges {
                    saved_whiteboards: vec![SavedWhiteboard {
                        whiteboard: board,
                        strokes_before: before,
                    }],
                    ..StoreChanges::default()
                })
                .unwrap();
        };
        save(&mut store, &board, None);
        assert_eq!(store.load_whiteboard(board.id), Ok(Some(board.clone())));

        // The far tile is damaged on purpose: saving a change of the near
        // one must not write it.
        store
            .connection
            .execute(
                "UPDATE whiteboard_strokes SET content = x'00' WHERE tile_column > 0",
                [],
            )
            .unwrap();
        let before = board.strokes.clone();
        board.add_stroke(stroke_at(20.0));
        save(&mut store, &board, Some(&before));
        assert!(store.load_whiteboard(board.id).is_err());

        // Without knowing what the store holds, every tile is replaced.
        save(&mut store, &board, None);
        assert_eq!(store.load_whiteboard(board.id), Ok(Some(board.clone())));

        // An emptied tile leaves the table, and a deleted board takes its
        // strokes with it.
        let before = board.strokes.clone();
        board.remove(&[far]);
        save(&mut store, &board, Some(&before));
        let tiles = |store: &SqlitePageStore| -> i64 {
            store
                .connection
                .query_row("SELECT count(*) FROM whiteboard_strokes", [], |row| {
                    row.get(0)
                })
                .unwrap()
        };
        assert_eq!(tiles(&store), 1);
        store
            .save_changes(&StoreChanges {
                removed_documents: vec![board.id],
                ..StoreChanges::default()
            })
            .unwrap();
        assert_eq!(tiles(&store), 0);
    }

    #[test]
    fn a_new_database_is_empty_and_has_the_current_layout() {
        let store = SqlitePageStore::open_in_memory().unwrap();
        assert_eq!(store.load_index(), Ok(vec![]));
        let version: u32 = store
            .connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn a_saved_page_comes_back_with_its_content_and_index_entry() {
        let mut store = SqlitePageStore::open_in_memory().unwrap();
        let mut page = page_titled("Kyoto", Some(DocumentId::new()));
        page.icon = Some(PageIcon::emoji("✈️"));
        page.blocks
            .push(Block::new(BlockKind::Todo { checked: true }, "Book"));
        save(&mut store, &[&page]);

        assert_eq!(store.load_page(page.id), Ok(Some(page.clone())));
        assert_eq!(store.load_index(), Ok(vec![StoredDocument::of_page(&page)]));
    }

    #[test]
    fn the_images_of_a_page_come_back_in_its_index_entry() {
        let mut store = SqlitePageStore::open_in_memory().unwrap();
        let mut page = page_titled("Trip", None);
        let photos = [AssetId::new(), AssetId::new()];
        for image in photos {
            page.blocks.push(Block::new(BlockKind::Image { image }, ""));
        }
        save(&mut store, &[&page]);
        let index = store.load_index().unwrap();
        assert_eq!(index[0].block_assets, photos);
        assert_eq!(index, vec![StoredDocument::of_page(&page)]);
    }

    #[test]
    fn saving_a_page_again_replaces_it() {
        let mut store = SqlitePageStore::open_in_memory().unwrap();
        let mut page = page_titled("Draft", None);
        save(&mut store, &[&page]);
        page.blocks[0].text = "Final".to_string();
        save(&mut store, &[&page]);

        assert_eq!(store.load_page(page.id), Ok(Some(page.clone())));
        assert_eq!(store.load_index().unwrap()[0].title, "Final");
        assert_eq!(store.load_index().unwrap().len(), 1);
    }

    #[test]
    fn an_unknown_page_loads_nothing() {
        let store = SqlitePageStore::open_in_memory().unwrap();
        assert_eq!(store.load_page(DocumentId::new()), Ok(None));
    }

    #[test]
    fn removed_documents_are_gone_with_their_content() {
        let mut store = SqlitePageStore::open_in_memory().unwrap();
        let page = page_titled("Draft", None);
        save(&mut store, &[&page]);
        store
            .save_changes(&StoreChanges {
                removed_documents: vec![page.id, DocumentId::new()],
                ..StoreChanges::default()
            })
            .unwrap();
        assert_eq!(store.load_page(page.id), Ok(None));
        assert_eq!(store.load_index(), Ok(vec![]));
    }

    #[test]
    fn documents_come_back_in_their_saved_order_under_each_parent() {
        let mut store = SqlitePageStore::open_in_memory().unwrap();
        let top = page_titled("Top", None);
        let [first, second, third] = [
            page_titled("First", Some(top.id)),
            page_titled("Second", Some(top.id)),
            page_titled("Third", Some(top.id)),
        ];
        let order = [third.id, first.id, second.id];
        let roots = [top.id];
        store
            .save_changes(&StoreChanges {
                saved_pages: vec![&top, &first, &second, &third],
                saved_whiteboards: vec![],
                removed_documents: vec![],
                orders: vec![(Some(top.id), &order), (None, &roots)],
                settings: None,
                workspace_name: None,
                favourites: None,
                saved_assets: Vec::new(),
                ..StoreChanges::default()
            })
            .unwrap();
        let children: Vec<DocumentId> = store
            .load_index()
            .unwrap()
            .into_iter()
            .filter(|document| document.parent == Some(top.id))
            .map(|document| document.id)
            .collect();
        assert_eq!(children, order);
    }

    #[test]
    fn a_reopened_file_holds_what_was_saved() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("workspace.db");
        let page = page_titled("Kept", None);
        {
            let mut store = SqlitePageStore::open(&path).unwrap();
            save(&mut store, &[&page]);
        }
        let reopened = SqlitePageStore::open(&path).unwrap();
        assert_eq!(reopened.load_page(page.id), Ok(Some(page.clone())));
        assert_eq!(reopened.load_index().unwrap().len(), 1);
    }

    #[test]
    fn a_symbol_icon_comes_back_in_the_index() {
        let mut store = SqlitePageStore::open_in_memory().unwrap();
        let mut page = page_titled("Trip", None);
        page.icon = Some(PageIcon::symbol("airplane"));
        save(&mut store, &[&page]);
        assert_eq!(store.load_index().unwrap()[0].icon, page.icon);
    }

    #[test]
    fn a_damaged_icon_in_the_index_is_reported() {
        let mut store = SqlitePageStore::open_in_memory().unwrap();
        let page = page_titled("Trip", None);
        save(&mut store, &[&page]);
        store
            .connection
            .execute("UPDATE pages SET icon = 'not an icon'", [])
            .unwrap();
        assert!(matches!(
            store.load_index(),
            Err(StoreError::DamagedIndex(_))
        ));
    }

    #[test]
    fn an_image_is_kept_in_the_database() {
        let mut store = SqlitePageStore::open_in_memory().unwrap();
        let asset_id = AssetId::new();
        assert_eq!(store.load_asset(asset_id), Ok(None));
        store
            .save_changes(&StoreChanges {
                saved_assets: vec![(asset_id, b"image".as_slice())],
                ..StoreChanges::default()
            })
            .unwrap();
        assert_eq!(store.load_asset(asset_id), Ok(Some(b"image".to_vec())));
    }

    #[test]
    fn images_are_read_on_another_thread_while_the_workspace_saves() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("workspace.db");
        let key = WorkspaceKey::generate().unwrap();
        let mut store = SqlitePageStore::open_encrypted(&path, &key).unwrap();
        let (first, second) = (AssetId::new(), AssetId::new());
        store
            .save_changes(&StoreChanges {
                saved_assets: vec![(first, b"first image".as_slice())],
                ..StoreChanges::default()
            })
            .unwrap();
        let reader = store.asset_reader().expect("a database file has a reader");
        let read_on_another_thread = |asset_id| {
            let reader = reader.clone();
            std::thread::spawn(move || reader.load_asset(asset_id))
                .join()
                .unwrap()
        };
        assert_eq!(
            read_on_another_thread(first),
            Ok(Some(b"first image".to_vec()))
        );
        // Saved after the reader opened its connection: still seen.
        store
            .save_changes(&StoreChanges {
                saved_assets: vec![(second, b"second image".as_slice())],
                ..StoreChanges::default()
            })
            .unwrap();
        assert_eq!(
            read_on_another_thread(second),
            Ok(Some(b"second image".to_vec()))
        );
        assert_eq!(read_on_another_thread(AssetId::new()), Ok(None));
    }

    #[test]
    fn a_database_in_memory_has_no_reader_for_other_threads() {
        let store = SqlitePageStore::open_in_memory().unwrap();
        assert!(store.asset_reader().is_none());
    }

    #[test]
    fn a_new_database_file_can_give_space_back() {
        let folder = tempfile::tempdir().unwrap();
        let plain = SqlitePageStore::open(&folder.path().join("plain.db")).unwrap();
        assert_eq!(plain.auto_vacuum_mode(), Ok(AUTO_VACUUM_INCREMENTAL));
        let key = WorkspaceKey::generate().unwrap();
        let encrypted =
            SqlitePageStore::open_encrypted(&folder.path().join("encrypted.db"), &key).unwrap();
        assert_eq!(encrypted.auto_vacuum_mode(), Ok(AUTO_VACUUM_INCREMENTAL));
    }

    #[test]
    fn an_older_file_is_switched_when_tidied_up() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("workspace.db");
        // A file made before the incremental mode: written once already.
        Connection::open(&path)
            .unwrap()
            .execute_batch("PRAGMA journal_mode = WAL; CREATE TABLE before (id INTEGER);")
            .unwrap();
        let mut store = SqlitePageStore::open(&path).unwrap();
        assert_eq!(store.auto_vacuum_mode(), Ok(0));
        let far_away = Instant::now() + std::time::Duration::from_secs(60);
        assert_eq!(
            store.tidy_up(&[], far_away),
            Ok(TidyUp {
                removed_assets: 0,
                finished: true
            })
        );
        assert_eq!(store.auto_vacuum_mode(), Ok(AUTO_VACUUM_INCREMENTAL));
    }

    #[test]
    fn unused_images_are_removed_and_used_ones_kept() {
        let mut store = SqlitePageStore::open_in_memory().unwrap();
        let (kept, removed) = (AssetId::new(), AssetId::new());
        store
            .save_changes(&StoreChanges {
                saved_assets: vec![(kept, b"a".as_slice()), (removed, b"b".as_slice())],
                ..StoreChanges::default()
            })
            .unwrap();
        assert_eq!(store.remove_assets_except(&[kept]), Ok(1));
        assert!(store.load_asset(kept).unwrap().is_some());
        assert_eq!(store.load_asset(removed), Ok(None));
    }

    #[test]
    fn settings_are_kept_in_the_database() {
        let mut store = SqlitePageStore::open_in_memory().unwrap();
        assert_eq!(store.load_settings(), Ok(None), "never saved");
        let settings = WorkspaceSettings {
            default_reminder_time: crate::TimeOfDay::new(7, 15).unwrap(),
        };
        store
            .save_changes(&StoreChanges {
                settings: Some(&settings),
                ..StoreChanges::default()
            })
            .unwrap();
        assert_eq!(store.load_settings(), Ok(Some(settings)));
    }

    #[test]
    fn damaged_settings_are_reported() {
        let store = SqlitePageStore::open_in_memory().unwrap();
        // Version 1, then 25:00: no time of day.
        store
            .connection
            .execute(
                "INSERT INTO meta (name, value) VALUES ('settings', x'01001900')",
                [],
            )
            .unwrap();
        assert!(matches!(
            store.load_settings(),
            Err(StoreError::DamagedIndex(_))
        ));
    }

    #[test]
    fn a_failed_save_writes_nothing() {
        let mut store = SqlitePageStore::open_in_memory().unwrap();
        let kept = page_titled("Kept", None);
        save(&mut store, &[&kept]);
        // Make the second half of the next save fail.
        store
            .connection
            .execute_batch("DROP TABLE page_content")
            .unwrap();
        let mut renamed = kept.clone();
        renamed.blocks[0].text = "Renamed".to_string();
        let result = store.save_changes(&StoreChanges {
            saved_pages: vec![&renamed],
            ..StoreChanges::default()
        });

        assert!(matches!(result, Err(StoreError::Database(_))));
        assert_eq!(store.load_index().unwrap()[0].title, "Kept", "rolled back");
    }

    #[test]
    fn an_encrypted_database_shows_no_text_and_needs_its_key() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("workspace.db");
        let key = WorkspaceKey::generate().unwrap();
        let page = page_titled("Secret trip to Kyoto", None);
        {
            let mut store = SqlitePageStore::open_encrypted(&path, &key).unwrap();
            save(&mut store, &[&page]);
        }
        let bytes = std::fs::read(&path).unwrap();
        assert!(!bytes.starts_with(PLAIN_SQLITE_HEADER));
        assert!(!bytes.windows(6).any(|window| window == b"Secret"));
        assert!(!is_plain_database(&path).unwrap());

        let reopened = SqlitePageStore::open_encrypted(&path, &key).unwrap();
        assert_eq!(reopened.load_page(page.id), Ok(Some(page.clone())));
        let other_key = WorkspaceKey::generate().unwrap();
        assert_eq!(
            SqlitePageStore::open_encrypted(&path, &other_key).err(),
            Some(StoreError::CannotDecrypt)
        );
        assert_eq!(
            SqlitePageStore::open(&path).err(),
            Some(StoreError::CannotDecrypt),
            "without a key"
        );
    }

    #[test]
    fn a_plain_database_is_encrypted_in_place_without_losing_anything() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("workspace.db");
        let parent = page_titled("Plain parent", None);
        let child = page_titled("Plain child", Some(parent.id));
        {
            let mut store = SqlitePageStore::open(&path).unwrap();
            let children = [child.id];
            store
                .save_changes(&StoreChanges {
                    saved_pages: vec![&parent, &child],
                    saved_whiteboards: vec![],
                    removed_documents: vec![],
                    orders: vec![(Some(parent.id), &children)],
                    settings: None,
                    workspace_name: None,
                    favourites: None,
                    saved_assets: Vec::new(),
                    ..StoreChanges::default()
                })
                .unwrap();
        }
        assert!(is_plain_database(&path).unwrap());
        let index_before = SqlitePageStore::open(&path).unwrap().load_index().unwrap();

        let key = WorkspaceKey::generate().unwrap();
        encrypt_plain_database(&path, &key).unwrap();

        assert!(!is_plain_database(&path).unwrap());
        assert!(
            !std::fs::read(&path)
                .unwrap()
                .windows(5)
                .any(|window| window == b"Plain")
        );
        let encrypted = SqlitePageStore::open_encrypted(&path, &key).unwrap();
        assert_eq!(encrypted.load_index().unwrap(), index_before);
        assert_eq!(encrypted.load_page(child.id), Ok(Some(child.clone())));
        assert!(!sibling(&path, "encrypting").exists());
    }

    #[test]
    fn the_workspace_id_is_kept_in_the_database() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("workspace.db");
        let workspace_id = WorkspaceId::new();
        {
            let mut store = SqlitePageStore::open(&path).unwrap();
            assert_eq!(store.workspace_id(), Ok(None));
            store.set_workspace_id(workspace_id).unwrap();
        }
        let reopened = SqlitePageStore::open(&path).unwrap();
        assert_eq!(reopened.workspace_id(), Ok(Some(workspace_id)));
    }

    #[test]
    fn a_database_from_a_newer_atelier_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("workspace.db");
        {
            let store = SqlitePageStore::open(&path).unwrap();
            store
                .connection
                .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
                .unwrap();
        }
        assert_eq!(
            SqlitePageStore::open(&path).err(),
            Some(StoreError::NewerDatabase {
                found: SCHEMA_VERSION + 1,
                supported: SCHEMA_VERSION,
                written_by: None,
            })
        );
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
    fn a_database_from_a_newer_atelier_is_left_byte_for_byte() {
        // ADR 0037: an older app refuses a newer workspace and never writes
        // to it, so the newer app still finds it as it left it.
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("workspace.db");
        let key = WorkspaceKey::from_bytes(&[0x5a; crate::crypto::KEY_LENGTH]).unwrap();
        {
            let mut store = SqlitePageStore::open_encrypted(&path, &key).unwrap();
            let page = Page::new("Written by a newer Atelier");
            store
                .save_changes(&StoreChanges {
                    saved_pages: vec![&page],
                    ..StoreChanges::default()
                })
                .unwrap();
            store
                .connection
                .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
                .unwrap();
        }
        let files_before = files_of(folder.path());

        assert!(matches!(
            SqlitePageStore::open_encrypted(&path, &key),
            Err(StoreError::NewerDatabase { .. })
        ));

        assert_eq!(files_of(folder.path()), files_before);
    }

    #[test]
    fn a_newer_database_says_which_atelier_upgraded_it() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("workspace.db");
        {
            let store = SqlitePageStore::open(&path).unwrap();
            store
                .connection
                .execute_batch(&format!(
                    "INSERT INTO meta (name, value) VALUES ('written_by_version', CAST('0.9.0' AS BLOB));
                     PRAGMA user_version = {};",
                    SCHEMA_VERSION + 1
                ))
                .unwrap();
        }
        assert_eq!(
            SqlitePageStore::open(&path).err(),
            Some(StoreError::NewerDatabase {
                found: SCHEMA_VERSION + 1,
                supported: SCHEMA_VERSION,
                written_by: Some("0.9.0".to_string()),
            })
        );
    }

    #[test]
    fn a_database_from_an_older_prototype_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("workspace.db");
        {
            let store = SqlitePageStore::open(&path).unwrap();
            store
                .connection
                .pragma_update(None, "user_version", 1)
                .unwrap();
        }
        assert_eq!(
            SqlitePageStore::open(&path).err(),
            Some(StoreError::OlderPrototypeDatabase {
                found: 1,
                supported: SCHEMA_VERSION
            })
        );
    }

    #[test]
    fn a_database_and_its_row_values_are_saved_and_read_back() {
        let mut database_page = Page::new_database("Books");
        let mut row = page_titled("Dune", Some(database_page.id));
        let database = database_page.database.as_mut().unwrap();
        database.source_mut().add_row(row.id);
        let score = database
            .source_mut()
            .add_property("Score", crate::PropertyType::Text)
            .unwrap();
        database
            .source()
            .set_value(
                &mut row.properties,
                score,
                crate::PropertyValue::Text("Great".into()),
            )
            .unwrap();
        let mut store = SqlitePageStore::open_in_memory().unwrap();
        save(&mut store, &[&database_page, &row]);

        let index = store.load_index().unwrap();
        let database_entry = index
            .iter()
            .find(|entry| entry.id == database_page.id)
            .unwrap();
        assert_eq!(database_entry.kind, DocumentKind::Database);
        assert_eq!(store.load_page(database_page.id), Ok(Some(database_page)));
        assert_eq!(store.load_page(row.id), Ok(Some(row.clone())));
        assert_eq!(
            store.load_property_values(&[row.id]),
            Ok(vec![(row.id, row.properties.clone())])
        );

        // Emptying the values removes them from their table.
        row.properties = PagePropertiesValues::new();
        save(&mut store, &[&row]);
        assert_eq!(store.load_property_values(&[row.id]), Ok(vec![]));
    }

    #[test]
    fn a_file_that_is_not_a_database_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("workspace.db");
        std::fs::write(&path, "these are my notes, not a database".repeat(100)).unwrap();
        // To SQLite, a file that isn't a database looks like an encrypted one
        // opened without its key.
        assert_eq!(
            SqlitePageStore::open(&path).err(),
            Some(StoreError::CannotDecrypt)
        );
        let key = WorkspaceKey::generate().unwrap();
        assert_eq!(
            SqlitePageStore::open_encrypted(&path, &key).err(),
            Some(StoreError::CannotDecrypt)
        );
    }

    #[test]
    fn damaged_page_content_is_reported() {
        let mut store = SqlitePageStore::open_in_memory().unwrap();
        let page = page_titled("Fragile", None);
        save(&mut store, &[&page]);
        store
            .connection
            .execute(
                "UPDATE page_content SET content = x'0100ff' WHERE id = ?1",
                params![page.id.0.as_bytes()],
            )
            .unwrap();
        assert!(matches!(
            store.load_page(page.id),
            Err(StoreError::DamagedPage(id, _)) if id == page.id
        ));
    }

    #[test]
    fn a_damaged_index_is_reported() {
        let mut store = SqlitePageStore::open_in_memory().unwrap();
        let page = page_titled("Fragile", None);
        save(&mut store, &[&page]);

        store
            .connection
            .execute("UPDATE pages SET kind = 'spreadsheet'", [])
            .unwrap();
        assert!(matches!(
            store.load_index(),
            Err(StoreError::DamagedIndex(_))
        ));

        store
            .connection
            .execute("UPDATE pages SET kind = 'page', id = x'0102'", [])
            .unwrap();
        assert!(matches!(
            store.load_index(),
            Err(StoreError::DamagedIndex(_))
        ));
    }
}
