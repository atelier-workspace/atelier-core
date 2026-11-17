//! Where documents are kept: the [`PageStore`] trait, and its in-memory
//! version.
//!
//! A workspace keeps every document's index entry in memory, but only a few
//! page contents (see [`Workspace`]). Everything else lives in a store: the
//! encrypted SQLite database on disk (`SqlitePageStore`, ADR 0003 and ADR
//! 0007), or memory for the tests and the generated workspaces
//! ([`MemoryPageStore`]). Both follow exactly the same rules.
//!
//! [`Workspace`]: crate::Workspace

use std::collections::HashMap;
use std::fmt;

use super::DocumentKind;
use crate::ids::DocumentId;
use crate::page::Page;
use crate::storage::{PageFormatError, decode_page, encode_page};

/// One document as the store lists it at startup: what the sidebar needs,
/// without the content.
#[derive(Clone, Debug, PartialEq)]
pub struct StoredDocument {
    /// The document.
    pub id: DocumentId,
    /// Whether it is a page (later: a whiteboard, a database).
    pub kind: DocumentKind,
    /// The document that contains it, `None` at the top level.
    pub parent: Option<DocumentId>,
    /// Its title, as typed.
    pub title: String,
    /// Its emoji, if it has one.
    pub icon: Option<String>,
}

impl StoredDocument {
    /// The index entry of `page`, as the store keeps it.
    pub fn of_page(page: &Page) -> Self {
        Self {
            id: page.id,
            kind: DocumentKind::Page,
            parent: page.parent,
            title: page.title().to_string(),
            icon: page.icon.clone(),
        }
    }
}

/// Changes to save in one go: either all of them are saved, or none (a
/// crash in the middle never leaves the store half updated).
#[derive(Debug, Default)]
pub struct StoreChanges<'workspace> {
    /// Pages created or changed: saved whole (index entry and content).
    pub saved_pages: Vec<&'workspace Page>,
    /// Documents deleted (with their content). Ids the store doesn't hold
    /// are ignored.
    pub removed_documents: Vec<DocumentId>,
    /// The order of the documents under a parent (`None`: the top level),
    /// for every parent whose list may have changed.
    pub orders: Vec<(Option<DocumentId>, &'workspace [DocumentId])>,
}

/// Why the store could not read or write.
#[derive(Clone, Debug, PartialEq)]
pub enum StoreError {
    /// The database could not be opened, read or written (disk full, file
    /// locked or not a database…). The message comes from SQLite or the
    /// file system.
    Database(String),
    /// The workspace in this folder is already open in another app.
    AlreadyOpen(String),
    /// The key doesn't open the database: another workspace's key, or a
    /// file that isn't an encrypted Atelier database.
    CannotDecrypt,
    /// The database in the folder belongs to another workspace than its
    /// keys file.
    WrongDatabase,
    /// A key could not be created, found or opened.
    Key(crate::crypto::KeyError),
    /// The database was created by a newer version of Atelier.
    NewerDatabase {
        /// The version of the database's layout.
        found: u32,
        /// The newest version this build knows.
        supported: u32,
    },
    /// The list of documents is damaged (an id of the wrong size, an
    /// unknown kind of document, a page saved under another id…).
    DamagedIndex(String),
    /// The saved content of this page can't be read back.
    DamagedPage(DocumentId, PageFormatError),
    /// The documents are readable but don't form a valid tree (a missing
    /// parent, a cycle…).
    InconsistentIndex(super::WorkspaceError),
}

impl fmt::Display for StoreError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::Database(message) => write!(formatter, "the database failed: {message}"),
            StoreError::CannotDecrypt => {
                write!(formatter, "the key doesn't open this workspace's database")
            }
            StoreError::Key(error) => write!(formatter, "{error}"),
            StoreError::WrongDatabase => write!(
                formatter,
                "the database in this folder belongs to another workspace"
            ),
            StoreError::AlreadyOpen(folder) => write!(
                formatter,
                "the workspace in {folder} is already open in another window"
            ),
            StoreError::NewerDatabase { found, supported } => write!(
                formatter,
                "the workspace was saved by a newer version of Atelier (layout {found}, this version reads up to {supported})"
            ),
            StoreError::DamagedIndex(reason) => {
                write!(formatter, "the list of pages is damaged: {reason}")
            }
            StoreError::DamagedPage(page_id, error) => {
                write!(formatter, "page {} can't be read: {error}", page_id.0)
            }
            StoreError::InconsistentIndex(error) => {
                write!(formatter, "the pages don't form a valid tree: {error}")
            }
        }
    }
}

impl std::error::Error for StoreError {}

/// Reads and writes the documents of a workspace.
///
/// The workspace reads the index once at startup ([`load_index`]), a page's
/// content when it is opened ([`load_page`]), and saves its changes in one
/// transaction ([`save_changes`]).
///
/// [`load_index`]: PageStore::load_index
/// [`load_page`]: PageStore::load_page
/// [`save_changes`]: PageStore::save_changes
pub trait PageStore {
    /// Every stored document. Documents with the same parent come in their
    /// saved order (the top level first is not required).
    fn load_index(&self) -> Result<Vec<StoredDocument>, StoreError>;

    /// The content of a page, `Ok(None)` if the store doesn't hold it.
    fn load_page(&self, page_id: DocumentId) -> Result<Option<Page>, StoreError>;

    /// Saves every change at once, or none of them.
    fn save_changes(&mut self, changes: &StoreChanges<'_>) -> Result<(), StoreError>;
}

/// One document kept by [`MemoryPageStore`]: the same columns as the
/// `pages` and `page_content` tables of the database.
#[derive(Debug)]
struct MemoryRow {
    document: StoredDocument,
    position: usize,
    content: Vec<u8>,
}

/// A [`PageStore`] in memory, for the tests and the generated workspaces
/// (`--stress`, `--bench`). Nothing survives quitting the app.
///
/// Pages are kept in their saved format (bytes), like on disk, so the
/// workspace behaves the same whatever its store.
#[derive(Debug, Default)]
pub struct MemoryPageStore {
    rows: HashMap<DocumentId, MemoryRow>,
}

impl PageStore for MemoryPageStore {
    fn load_index(&self) -> Result<Vec<StoredDocument>, StoreError> {
        let mut rows: Vec<&MemoryRow> = self.rows.values().collect();
        rows.sort_by_key(|row| (row.document.parent.map(|parent| parent.0), row.position));
        Ok(rows.into_iter().map(|row| row.document.clone()).collect())
    }

    fn load_page(&self, page_id: DocumentId) -> Result<Option<Page>, StoreError> {
        self.rows
            .get(&page_id)
            .map(|row| {
                decode_page(&row.content).map_err(|error| StoreError::DamagedPage(page_id, error))
            })
            .transpose()
    }

    fn save_changes(&mut self, changes: &StoreChanges<'_>) -> Result<(), StoreError> {
        for removed_id in &changes.removed_documents {
            self.rows.remove(removed_id);
        }
        for page in &changes.saved_pages {
            let position = self.rows.get(&page.id).map_or(0, |row| row.position);
            self.rows.insert(
                page.id,
                MemoryRow {
                    document: StoredDocument::of_page(page),
                    position,
                    content: encode_page(page),
                },
            );
        }
        for (_, ordered_ids) in &changes.orders {
            for (position, document_id) in ordered_ids.iter().enumerate() {
                if let Some(row) = self.rows.get_mut(document_id) {
                    row.position = position;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page_titled(title: &str, parent: Option<DocumentId>) -> Page {
        let mut page = Page::new(title);
        page.parent = parent;
        page
    }

    #[test]
    fn a_saved_page_loads_back_identical() {
        let mut store = MemoryPageStore::default();
        let page = page_titled("Notes", None);
        store
            .save_changes(&StoreChanges {
                saved_pages: vec![&page],
                ..StoreChanges::default()
            })
            .unwrap();
        assert_eq!(store.load_page(page.id), Ok(Some(page.clone())));
        assert_eq!(store.load_index(), Ok(vec![StoredDocument::of_page(&page)]));
    }

    #[test]
    fn an_unknown_page_loads_nothing() {
        let store = MemoryPageStore::default();
        assert_eq!(store.load_page(DocumentId::new()), Ok(None));
        assert_eq!(store.load_index(), Ok(vec![]));
    }

    #[test]
    fn removed_documents_are_gone() {
        let mut store = MemoryPageStore::default();
        let page = page_titled("Draft", None);
        store
            .save_changes(&StoreChanges {
                saved_pages: vec![&page],
                ..StoreChanges::default()
            })
            .unwrap();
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
    fn documents_come_back_in_their_saved_order() {
        let mut store = MemoryPageStore::default();
        let [first, second, third] = [
            page_titled("First", None),
            page_titled("Second", None),
            page_titled("Third", None),
        ];
        let order = [third.id, first.id, second.id];
        store
            .save_changes(&StoreChanges {
                saved_pages: vec![&first, &second, &third],
                removed_documents: vec![],
                orders: vec![(None, &order)],
            })
            .unwrap();
        let ids: Vec<DocumentId> = store
            .load_index()
            .unwrap()
            .into_iter()
            .map(|document| document.id)
            .collect();
        assert_eq!(ids, order);
    }

    #[test]
    fn errors_read_as_sentences() {
        assert_eq!(
            StoreError::NewerDatabase {
                found: 3,
                supported: 1
            }
            .to_string(),
            "the workspace was saved by a newer version of Atelier (layout 3, this version reads up to 1)"
        );
    }
}
