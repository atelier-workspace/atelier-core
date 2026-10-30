//! Where page contents are kept when they are not in use.
//!
//! The workspace only keeps a few pages loaded (see [`Workspace`]); the
//! others live in a [`PageStore`]. Today the only store is in memory; the
//! encrypted SQLCipher database of ADR 0003 will be a second implementation
//! of the same trait, without changing the workspace.
//!
//! [`Workspace`]: crate::Workspace

use std::collections::HashMap;

use crate::ids::DocumentId;
use crate::page::Page;

/// Reads and writes the full contents of pages.
///
/// The workspace calls it when it opens a page that isn't loaded, and when it
/// releases a page it no longer needs.
pub trait PageStore {
    /// Returns a copy of the stored page, or `None` if this store has never
    /// saved a page with this id.
    fn load_page(&self, page_id: DocumentId) -> Option<Page>;

    /// Saves a page, replacing any earlier version with the same id.
    fn save_page(&mut self, page: Page);

    /// Removes a page and returns it, or `None` if it isn't stored. Undoing
    /// the creation of a page removes it this way.
    fn remove_page(&mut self, page_id: DocumentId) -> Option<Page>;
}

/// A [`PageStore`] that keeps pages in memory: used by the prototype and the
/// tests. Nothing survives quitting the app.
#[derive(Debug, Default)]
pub struct MemoryPageStore {
    pages: HashMap<DocumentId, Page>,
}

impl PageStore for MemoryPageStore {
    fn load_page(&self, page_id: DocumentId) -> Option<Page> {
        self.pages.get(&page_id).cloned()
    }

    fn save_page(&mut self, page: Page) {
        self.pages.insert(page.id, page);
    }

    fn remove_page(&mut self, page_id: DocumentId) -> Option<Page> {
        self.pages.remove(&page_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_page_loads_back_identical() {
        let mut store = MemoryPageStore::default();
        let page = Page::new("Notes");
        store.save_page(page.clone());
        assert_eq!(store.load_page(page.id), Some(page));
    }

    #[test]
    fn a_removed_page_is_gone() {
        let mut store = MemoryPageStore::default();
        let page = Page::new("Draft");
        store.save_page(page.clone());
        assert_eq!(store.remove_page(page.id), Some(page.clone()));
        assert_eq!(store.load_page(page.id), None);
    }

    #[test]
    fn an_unknown_page_loads_nothing() {
        let store = MemoryPageStore::default();
        assert_eq!(store.load_page(DocumentId::new()), None);
    }
}
