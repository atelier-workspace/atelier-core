//! The SQLite database of a workspace (ADR 0003, ADR 0007).
//!
//! One file per workspace, with two tables:
//!
//! ```sql
//! pages        (id, kind, parent, position, title, icon)  -- the index, read at startup
//! page_content (id, content)                              -- a page's blocks, read when opened
//! ```
//!
//! `content` is a page in the saved format of [`encode_page`] (versioned).
//! Ids are stored as 16 bytes. The layout's version is SQLite's
//! `user_version` ([`SCHEMA_VERSION`]): a database from a newer Atelier is
//! refused rather than misread.
//!
//! SQLCipher is compiled in: step 4 of ADR 0007 adds the key that encrypts
//! the file. Until then the file is a plain SQLite database.
//!
//! A workspace is a folder ([`SqlitePageStore::open_folder`]):
//!
//! ```text
//! <workspace folder>/
//! ├── workspace.db      the database
//! ├── workspace.db-wal  recent changes, while the app is open
//! └── workspace.lock    locked while an app has the workspace open
//! ```

use std::fs::{File, OpenOptions, TryLockError};
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

use crate::ids::DocumentId;
use crate::page::Page;
use crate::storage::{decode_page, encode_page};
use crate::workspace::{DocumentKind, PageStore, StoreChanges, StoreError, StoredDocument};

/// The database file inside a workspace folder.
pub const DATABASE_FILE_NAME: &str = "workspace.db";

/// The lock file inside a workspace folder: locked while an app has the
/// workspace open, so a second app can't open it too (ADR 0007).
pub const LOCK_FILE_NAME: &str = "workspace.lock";

/// The version of the database layout this build writes and reads. Raised
/// whenever a table changes, with a migration from the older versions.
pub const SCHEMA_VERSION: u32 = 1;

/// The tables of layout version 1.
const CREATE_TABLES: &str = "
    CREATE TABLE pages (
        id BLOB PRIMARY KEY,
        kind TEXT NOT NULL,
        parent BLOB,
        position INTEGER NOT NULL,
        title TEXT NOT NULL,
        icon TEXT
    ) WITHOUT ROWID;
    CREATE INDEX pages_by_parent ON pages (parent, position);
    CREATE TABLE page_content (
        id BLOB PRIMARY KEY,
        content BLOB NOT NULL
    ) WITHOUT ROWID;
";

/// The name of a document kind in the `kind` column.
fn kind_name(kind: DocumentKind) -> &'static str {
    match kind {
        DocumentKind::Page => "page",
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
    /// The locked `workspace.lock` of the folder, when opened with
    /// [`open_folder`](Self::open_folder). The lock is released when the
    /// store is dropped, or by the OS if the app crashes.
    _folder_lock: Option<File>,
}

impl SqlitePageStore {
    /// Opens the workspace saved in `folder`: creates the folder and its
    /// database if needed, then locks the folder so that no other app can
    /// open it at the same time (the lock lasts as long as the store).
    ///
    /// Fails with [`StoreError::AlreadyOpen`] if another app (or another
    /// store in this app) has the workspace open, and like
    /// [`open`](Self::open) otherwise.
    pub fn open_folder(folder: &Path) -> Result<Self, StoreError> {
        std::fs::create_dir_all(folder).map_err(|error| io_error(folder, &error))?;
        let lock_path = folder.join(LOCK_FILE_NAME);
        let lock_file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
            .map_err(|error| io_error(&lock_path, &error))?;
        match lock_file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err(StoreError::AlreadyOpen(folder.display().to_string()));
            }
            Err(TryLockError::Error(error)) => return Err(io_error(&lock_path, &error)),
        }
        // Locked first: the database is never opened by two apps.
        let mut store = Self::open(&folder.join(DATABASE_FILE_NAME))?;
        store._folder_lock = Some(lock_file);
        Ok(store)
    }

    /// Opens the database at `path`, creating it (and its tables) if the
    /// file doesn't exist. The folder must exist. Takes no lock: prefer
    /// [`open_folder`](Self::open_folder) in the app.
    ///
    /// Fails if the file can't be opened or isn't a database, or if it was
    /// written by a newer Atelier.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let connection = Connection::open(path).map_err(database_error)?;
        // Write-ahead log: a crash never damages the file, and saving doesn't
        // wait for the disk twice. NORMAL is safe with it: at worst the last
        // save before a power cut is lost, never the file.
        connection
            .pragma_update(None, "journal_mode", "WAL")
            .map_err(database_error)?;
        connection
            .pragma_update(None, "synchronous", "NORMAL")
            .map_err(database_error)?;
        Self::with_connection(connection)
    }

    /// A database that lives in memory only, for tests.
    pub fn open_in_memory() -> Result<Self, StoreError> {
        Self::with_connection(Connection::open_in_memory().map_err(database_error)?)
    }

    /// Creates the tables of a new database, or checks the layout version of
    /// an existing one.
    fn with_connection(connection: Connection) -> Result<Self, StoreError> {
        let version: u32 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(database_error)?;
        match version {
            0 => {
                connection
                    .execute_batch(&format!(
                        "BEGIN; {CREATE_TABLES} PRAGMA user_version = {SCHEMA_VERSION}; COMMIT;"
                    ))
                    .map_err(database_error)?;
            }
            SCHEMA_VERSION => {}
            newer => {
                return Err(StoreError::NewerDatabase {
                    found: newer,
                    supported: SCHEMA_VERSION,
                });
            }
        }
        Ok(Self {
            connection,
            _folder_lock: None,
        })
    }
}

impl PageStore for SqlitePageStore {
    fn load_index(&self) -> Result<Vec<StoredDocument>, StoreError> {
        let mut statement = self
            .connection
            .prepare("SELECT id, kind, parent, title, icon FROM pages ORDER BY parent, position")
            .map_err(database_error)?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, Vec<u8>>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<Vec<u8>>>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                ))
            })
            .map_err(database_error)?;
        let mut documents = Vec::new();
        for row in rows {
            let (id, kind, parent, title, icon) = row.map_err(database_error)?;
            let kind = match kind.as_str() {
                "page" => DocumentKind::Page,
                unknown => {
                    return Err(StoreError::DamagedIndex(format!(
                        "unknown kind of document \"{unknown}\""
                    )));
                }
            };
            documents.push(StoredDocument {
                id: document_id_from_bytes(&id)?,
                kind,
                parent: parent
                    .map(|parent| document_id_from_bytes(&parent))
                    .transpose()?,
                title,
                icon,
            });
        }
        Ok(documents)
    }

    fn load_page(&self, page_id: DocumentId) -> Result<Option<Page>, StoreError> {
        let content: Option<Vec<u8>> = self
            .connection
            .query_row(
                "SELECT content FROM page_content WHERE id = ?1",
                params![page_id.0.as_bytes()],
                |row| row.get(0),
            )
            .optional()
            .map_err(database_error)?;
        content
            .map(|bytes| {
                decode_page(&bytes).map_err(|error| StoreError::DamagedPage(page_id, error))
            })
            .transpose()
    }

    fn save_changes(&mut self, changes: &StoreChanges<'_>) -> Result<(), StoreError> {
        // Everything happens in one transaction: if anything fails, nothing
        // is written (the transaction is rolled back when dropped).
        let transaction = self.connection.transaction().map_err(database_error)?;
        {
            let mut delete_page = transaction
                .prepare_cached("DELETE FROM pages WHERE id = ?1")
                .map_err(database_error)?;
            let mut delete_content = transaction
                .prepare_cached("DELETE FROM page_content WHERE id = ?1")
                .map_err(database_error)?;
            for removed_id in &changes.removed_documents {
                let id = removed_id.0.as_bytes();
                delete_page.execute(params![id]).map_err(database_error)?;
                delete_content
                    .execute(params![id])
                    .map_err(database_error)?;
            }

            // A page keeps its position when saved again; new pages get 0
            // until their parent's order is written below.
            let mut save_page = transaction
                .prepare_cached(
                    "INSERT INTO pages (id, kind, parent, position, title, icon)
                     VALUES (?1, ?2, ?3, 0, ?4, ?5)
                     ON CONFLICT (id) DO UPDATE SET
                        kind = excluded.kind, parent = excluded.parent,
                        title = excluded.title, icon = excluded.icon",
                )
                .map_err(database_error)?;
            let mut save_content = transaction
                .prepare_cached(
                    "INSERT INTO page_content (id, content) VALUES (?1, ?2)
                     ON CONFLICT (id) DO UPDATE SET content = excluded.content",
                )
                .map_err(database_error)?;
            for page in &changes.saved_pages {
                let id = page.id.0.as_bytes();
                save_page
                    .execute(params![
                        id,
                        kind_name(DocumentKind::Page),
                        page.parent.map(|parent| parent.0.as_bytes().to_vec()),
                        page.title(),
                        page.icon,
                    ])
                    .map_err(database_error)?;
                save_content
                    .execute(params![id, encode_page(page)])
                    .map_err(database_error)?;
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
        }
        transaction.commit().map_err(database_error)
    }
}

/// A file system error on `path`, as a [`StoreError`].
fn io_error(path: &Path, error: &std::io::Error) -> StoreError {
    StoreError::Database(format!("{}: {error}", path.display()))
}

/// A SQLite error, as a [`StoreError`].
fn database_error(error: rusqlite::Error) -> StoreError {
    StoreError::Database(error.to_string())
}

/// A document id read from the 16 bytes it is stored as.
fn document_id_from_bytes(bytes: &[u8]) -> Result<DocumentId, StoreError> {
    Uuid::from_slice(bytes).map(DocumentId).map_err(|_| {
        StoreError::DamagedIndex(format!("an id has {} bytes instead of 16", bytes.len()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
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
        page.icon = Some("✈️".to_string());
        page.blocks
            .push(Block::new(BlockKind::Todo { checked: true }, "Book"));
        save(&mut store, &[&page]);

        assert_eq!(store.load_page(page.id), Ok(Some(page.clone())));
        assert_eq!(store.load_index(), Ok(vec![StoredDocument::of_page(&page)]));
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
                removed_documents: vec![],
                orders: vec![(Some(top.id), &order), (None, &roots)],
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
    fn a_workspace_folder_is_created_with_its_database() {
        let parent = tempfile::tempdir().unwrap();
        let folder = parent.path().join("workspaces").join("first");
        let mut store = SqlitePageStore::open_folder(&folder).unwrap();
        let page = page_titled("Inside", None);
        save(&mut store, &[&page]);
        assert!(folder.join(DATABASE_FILE_NAME).is_file());
        assert!(folder.join(LOCK_FILE_NAME).is_file());
    }

    #[test]
    fn a_workspace_folder_can_be_open_by_only_one_store_at_a_time() {
        let folder = tempfile::tempdir().unwrap();
        let first = SqlitePageStore::open_folder(folder.path()).unwrap();
        assert_eq!(
            SqlitePageStore::open_folder(folder.path()).err(),
            Some(StoreError::AlreadyOpen(folder.path().display().to_string()))
        );
        drop(first);
        assert!(
            SqlitePageStore::open_folder(folder.path()).is_ok(),
            "free again once the first is closed"
        );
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
                supported: SCHEMA_VERSION
            })
        );
    }

    #[test]
    fn a_file_that_is_not_a_database_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("workspace.db");
        std::fs::write(&path, "these are my notes, not a database".repeat(100)).unwrap();
        assert!(matches!(
            SqlitePageStore::open(&path),
            Err(StoreError::Database(_))
        ));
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
