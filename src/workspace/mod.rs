//! Workspaces: every document of a user, organized as a tree.
//!
//! A workspace may hold thousands of pages, so it works on two levels (ADR
//! 0004 in the docs repository):
//!
//! - **the index**: one light [`DocumentInfo`] per document (title, icon,
//!   parent, sub-pages), always in memory. It is all the sidebar,
//!   breadcrumbs and page blocks need;
//! - **page contents**: the blocks of a page, loaded only when it is opened,
//!   and kept in a small cache so going back and forward is instant. Pages
//!   leaving the cache are handed to a [`PageStore`].
//!
//! Every change to a page goes through [`Workspace::edit_page`], which keeps
//! the index in step with the page (its title, icon and sub-pages), and lets
//! the undo history keep the page as it was.
//!
//! - `history`: undo and redo ([`Workspace::undo`]);
//! - `store`: the [`PageStore`] trait and its in-memory version;
//! - `invariants`: the rules a workspace always respects, checked by
//!   [`Workspace::validate`].

mod history;
mod invariants;
mod store;

pub use history::{EditKind, PageCaret};
pub use invariants::WorkspaceError;
pub use store::{MemoryPageStore, PageStore};

use std::collections::{HashMap, VecDeque};

use crate::ids::DocumentId;
use crate::page::Page;
use history::UndoHistory;

/// How many pages stay loaded at most. The open page and the last pages
/// visited stay in memory, so back and forward don't wait for storage; older
/// ones are released to the store.
const LOADED_PAGES_CAPACITY: usize = 16;

/// What kind of document an index entry describes. Whiteboards and
/// databases will be added here: they live in the same tree as pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocumentKind {
    /// A page of blocks.
    Page,
}

/// The light description of one document, always kept in memory: enough to
/// draw the sidebar, a breadcrumb or a page block without loading the
/// document itself (a few hundred bytes per document).
#[derive(Clone, Debug, PartialEq)]
pub struct DocumentInfo {
    /// The document described.
    pub id: DocumentId,
    /// Whether it is a page (later: a whiteboard, a database).
    pub kind: DocumentKind,
    /// The document that contains it, `None` at the top level.
    pub parent: Option<DocumentId>,
    /// Its title, as typed (may be empty: the apps show "Untitled").
    pub title: String,
    /// Its emoji, if it has one.
    pub icon: Option<String>,
    /// The documents it contains, in the order of their page blocks.
    pub children: Vec<DocumentId>,
}

impl DocumentInfo {
    /// The index entry describing `page`, read from the page itself.
    fn of_page(page: &Page) -> Self {
        Self {
            id: page.id,
            kind: DocumentKind::Page,
            parent: page.parent,
            title: page.title().to_string(),
            icon: page.icon.clone(),
            children: sub_pages_of(page),
        }
    }
}

/// The sub-pages of a page, in the order of their page blocks.
fn sub_pages_of(page: &Page) -> Vec<DocumentId> {
    page.blocks
        .iter()
        .filter_map(|block| block.kind.linked_page())
        .collect()
}

/// What [`Workspace::delete_page`] removed, so the app can update what it
/// shows (leave a deleted page, move the cursor up in the parent).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageDeletion {
    /// The parent of the deleted page, `None` if it was a top-level page.
    pub parent: Option<DocumentId>,
    /// The index the page block had in the parent, `None` for a top-level
    /// page.
    pub page_block_index: Option<usize>,
    /// The deleted page and its sub-pages, at every depth.
    pub deleted_documents: Vec<DocumentId>,
}

/// All the documents of one user, as a tree of pages.
///
/// # Invariants
///
/// Checked by [`Workspace::validate`], which the tests call after every
/// operation:
///
/// - every loaded page is valid, and agrees with its index entry (parent,
///   title, icon, sub-pages);
/// - each top-level document is listed once among the top-level documents,
///   and every other document is listed once among its parent's children
///   (for a page: exactly one page block in its parent points to it);
/// - every listed id exists in the index;
/// - following parents always ends at the top level (no cycles).
pub struct Workspace {
    /// Every document, light: always in memory.
    index: HashMap<DocumentId, DocumentInfo>,
    /// Top-level documents, in sidebar order.
    root_documents: Vec<DocumentId>,
    /// Full contents of the pages in use.
    loaded_pages: HashMap<DocumentId, Page>,
    /// Loaded pages, most recently used first: the last ones are released
    /// first when the cache is full.
    recently_used: VecDeque<DocumentId>,
    /// Where pages go when they leave the cache, and come back from.
    store: Box<dyn PageStore>,
    /// Steps that can be undone and redone.
    history: UndoHistory,
}

impl Workspace {
    /// Creates an empty workspace, which keeps its pages in memory.
    ///
    /// Loading an existing workspace (its index and its pages) will come with
    /// the encrypted database store (ADR 0003).
    pub fn new() -> Self {
        Self {
            index: HashMap::new(),
            root_documents: Vec::new(),
            loaded_pages: HashMap::new(),
            recently_used: VecDeque::new(),
            store: Box::new(MemoryPageStore::default()),
            history: UndoHistory::default(),
        }
    }

    // --- Reading the tree ---------------------------------------------------

    /// The index entry of a document, `None` if there is no such document.
    pub fn info(&self, document_id: DocumentId) -> Option<&DocumentInfo> {
        self.index.get(&document_id)
    }

    /// Top-level documents, in sidebar order.
    pub fn root_documents(&self) -> &[DocumentId] {
        &self.root_documents
    }

    /// Number of documents in the workspace, loaded or not.
    pub fn document_count(&self) -> usize {
        self.index.len()
    }

    /// The documents containing `document_id`, from the top level down to
    /// its parent: what a breadcrumb shows before the document itself. Empty
    /// for a top-level document or an unknown id.
    pub fn ancestors(&self, document_id: DocumentId) -> Vec<DocumentId> {
        let mut ancestors = Vec::new();
        let mut next_parent = self.info(document_id).and_then(|info| info.parent);
        while let Some(parent_id) = next_parent {
            // A cycle is a bug that `validate` reports; never loop forever.
            if ancestors.len() >= self.index.len() {
                break;
            }
            ancestors.push(parent_id);
            next_parent = self.info(parent_id).and_then(|info| info.parent);
        }
        ancestors.reverse();
        ancestors
    }

    // --- Creating pages -----------------------------------------------------

    /// Creates an empty top-level page, listed last in the sidebar, and
    /// returns its id.
    pub fn create_page(&mut self, title: impl Into<String>) -> DocumentId {
        let page = Page::new(title);
        let page_id = page.id;
        self.remember_root_documents_before_change();
        self.remember_before_change(page_id);
        self.root_documents.push(page_id);
        self.add_loaded_page(page);
        page_id
    }

    /// Creates an empty sub-page of `parent_id` and returns its id.
    ///
    /// Its page block goes at `block_index` in the parent, as `/page` does in
    /// Notion: an empty paragraph there is replaced; any other block is kept
    /// and the page block goes right below it.
    ///
    /// Returns `None`, and changes nothing, if the parent doesn't exist.
    ///
    /// # Panics
    ///
    /// If `block_index` is past the last block of the parent.
    pub fn create_sub_page(
        &mut self,
        parent_id: DocumentId,
        block_index: usize,
        title: impl Into<String>,
    ) -> Option<DocumentId> {
        let mut sub_page = Page::new(title);
        sub_page.parent = Some(parent_id);
        let sub_page_id = sub_page.id;
        self.edit_page(parent_id, |parent| {
            parent.place_page_block(block_index, sub_page_id)
        })?;
        self.remember_before_change(sub_page_id);
        self.add_loaded_page(sub_page);
        Some(sub_page_id)
    }

    // --- Deleting pages -------------------------------------------------------

    /// Deletes a page and all its sub-pages, at every depth, and removes its
    /// page block from its parent (or the page from the top level). Returns
    /// what was deleted, `None` if there is no such page.
    ///
    /// Like every change, it joins the open undo step: Cmd+Z brings the
    /// whole branch back. A trash will come with storage on disk (ADR 0005).
    pub fn delete_page(&mut self, page_id: DocumentId) -> Option<PageDeletion> {
        let parent = self.info(page_id)?.parent;
        let deleted_documents = self.branch(page_id);
        let page_block_index = match parent {
            Some(parent_id) => self
                .edit_page(parent_id, |parent_page| {
                    parent_page.remove_page_block(page_id)
                })
                .flatten(),
            None => {
                self.remember_root_documents_before_change();
                self.root_documents.retain(|&root_id| root_id != page_id);
                None
            }
        };
        for &document_id in &deleted_documents {
            self.remember_before_change(document_id);
            self.take_document(document_id);
        }
        Some(PageDeletion {
            parent,
            page_block_index,
            deleted_documents,
        })
    }

    /// A document and everything under it, parents before their children.
    fn branch(&self, document_id: DocumentId) -> Vec<DocumentId> {
        let mut branch = Vec::new();
        let mut pending = vec![document_id];
        while let Some(next_id) = pending.pop() {
            // A cycle is a bug that `validate` reports; never loop forever.
            if branch.contains(&next_id) {
                continue;
            }
            branch.push(next_id);
            if let Some(info) = self.info(next_id) {
                pending.extend(info.children.iter().rev());
            }
        }
        branch
    }

    /// Adds a new page to the index and to the loaded pages.
    fn add_loaded_page(&mut self, page: Page) {
        let page_id = page.id;
        self.index.insert(page_id, DocumentInfo::of_page(&page));
        self.loaded_pages.insert(page_id, page);
        self.mark_recently_used(page_id);
    }

    // --- Opening and editing pages ------------------------------------------

    /// Loads a page if needed, and returns it. Returns `None` if there is no
    /// such page.
    ///
    /// The page joins the most recently used ones, so it stays loaded while
    /// the user works on it.
    pub fn open_page(&mut self, page_id: DocumentId) -> Option<&Page> {
        if !self.load(page_id) {
            return None;
        }
        self.loaded_pages.get(&page_id)
    }

    /// A page that is already loaded, `None` otherwise. Unlike
    /// [`open_page`](Self::open_page), it never touches the store, so it can
    /// be called on every frame.
    pub fn page(&self, page_id: DocumentId) -> Option<&Page> {
        self.loaded_pages.get(&page_id)
    }

    /// Whether a page's contents are in memory right now.
    pub fn is_loaded(&self, page_id: DocumentId) -> bool {
        self.loaded_pages.contains_key(&page_id)
    }

    /// Changes a page: loads it if needed, runs `edit` on it, then updates
    /// the index from the page (title, icon, sub-pages). Returns what `edit`
    /// returns, or `None` if there is no such page.
    ///
    /// Every change to a page goes through here, so the index never falls
    /// behind:
    ///
    /// ```
    /// use atelier_core::Workspace;
    ///
    /// let mut workspace = Workspace::new();
    /// let page_id = workspace.create_page("Draft");
    ///
    /// workspace.edit_page(page_id, |page| page.blocks[0].text = "Ideas".into());
    ///
    /// assert_eq!(workspace.info(page_id).unwrap().title, "Ideas");
    /// ```
    pub fn edit_page<R>(
        &mut self,
        page_id: DocumentId,
        edit: impl FnOnce(&mut Page) -> R,
    ) -> Option<R> {
        if !self.load(page_id) {
            return None;
        }
        self.remember_before_change(page_id);
        let page = self.loaded_pages.get_mut(&page_id)?;
        let edit_result = edit(page);
        if let Some(info) = self.index.get_mut(&page_id) {
            if info.title != page.title() {
                info.title = page.title().to_string();
            }
            info.icon.clone_from(&page.icon);
            info.children = sub_pages_of(page);
        }
        Some(edit_result)
    }

    /// Makes sure a page is loaded and marks it as just used. Returns `false`
    /// if there is no such page.
    fn load(&mut self, page_id: DocumentId) -> bool {
        if !self.index.contains_key(&page_id) {
            return false;
        }
        if !self.loaded_pages.contains_key(&page_id) {
            let Some(page) = self.store.load_page(page_id) else {
                return false;
            };
            self.loaded_pages.insert(page_id, page);
        }
        self.mark_recently_used(page_id);
        true
    }

    /// Puts a page first in the recently used list, then releases the least
    /// recently used pages if there are too many. The page just used is first,
    /// so it is never the one released.
    fn mark_recently_used(&mut self, page_id: DocumentId) {
        self.recently_used.retain(|&used_id| used_id != page_id);
        self.recently_used.push_front(page_id);
        while self.recently_used.len() > LOADED_PAGES_CAPACITY {
            let Some(oldest_id) = self.recently_used.pop_back() else {
                break;
            };
            if let Some(released_page) = self.loaded_pages.remove(&oldest_id) {
                self.store.save_page(released_page);
            }
        }
    }
}

impl Default for Workspace {
    /// Same as [`Workspace::new`]: an empty workspace in memory.
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::{Block, BlockKind};

    #[test]
    fn a_new_workspace_is_empty_and_valid() {
        let workspace = Workspace::new();
        assert_eq!(workspace.document_count(), 0);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn created_pages_are_listed_at_the_top_level_in_order() {
        let mut workspace = Workspace::new();
        let first = workspace.create_page("First");
        let second = workspace.create_page("Second");
        assert_eq!(workspace.root_documents(), [first, second]);
        assert_eq!(workspace.info(second).unwrap().title, "Second");
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_sub_page_gets_a_page_block_in_its_parent() {
        let mut workspace = Workspace::new();
        let parent = workspace.create_page("Parent");
        // `Page::new` adds an empty paragraph at index 1: it is replaced.
        let child = workspace.create_sub_page(parent, 1, "Child").unwrap();

        let parent_page = workspace.page(parent).unwrap();
        assert_eq!(parent_page.blocks[1].kind, BlockKind::Page { page: child });
        assert_eq!(workspace.info(parent).unwrap().children, [child]);
        assert_eq!(workspace.info(child).unwrap().parent, Some(parent));
        assert_eq!(workspace.page(child).unwrap().parent, Some(parent));
        assert_eq!(workspace.root_documents(), [parent]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_sub_page_of_an_unknown_page_is_refused() {
        let mut workspace = Workspace::new();
        assert_eq!(workspace.create_sub_page(DocumentId::new(), 0, "x"), None);
        assert_eq!(workspace.document_count(), 0);
    }

    #[test]
    fn editing_a_page_updates_the_index() {
        let mut workspace = Workspace::new();
        let page_id = workspace.create_page("Draft");
        workspace.edit_page(page_id, |page| {
            page.blocks[0].text = "Final".to_string();
            page.icon = Some("📘".to_string());
        });
        let info = workspace.info(page_id).unwrap();
        assert_eq!(info.title, "Final");
        assert_eq!(info.icon.as_deref(), Some("📘"));
    }

    #[test]
    fn editing_an_unknown_page_does_nothing() {
        let mut workspace = Workspace::new();
        assert_eq!(workspace.edit_page(DocumentId::new(), |_| 42), None);
    }

    #[test]
    fn deleting_a_page_deletes_its_sub_pages_and_its_page_block() {
        let mut workspace = Workspace::new();
        let top = workspace.create_page("Top");
        let middle = workspace.create_sub_page(top, 1, "Middle").unwrap();
        let bottom = workspace.create_sub_page(middle, 1, "Bottom").unwrap();

        let deletion = workspace.delete_page(middle).unwrap();

        assert_eq!(deletion.parent, Some(top));
        assert_eq!(deletion.page_block_index, Some(1));
        assert_eq!(deletion.deleted_documents, [middle, bottom]);
        assert_eq!(workspace.document_count(), 1);
        assert_eq!(workspace.info(top).unwrap().children, []);
        assert_eq!(
            workspace.page(top).unwrap().blocks.len(),
            1,
            "only the title"
        );
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn deleting_a_top_level_page_removes_it_from_the_top_level() {
        let mut workspace = Workspace::new();
        let first = workspace.create_page("First");
        let second = workspace.create_page("Second");

        let deletion = workspace.delete_page(first).unwrap();

        assert_eq!(deletion.parent, None);
        assert_eq!(deletion.page_block_index, None);
        assert_eq!(workspace.root_documents(), [second]);
        assert_eq!(workspace.validate(), Ok(()));
        assert_eq!(workspace.delete_page(first), None, "already deleted");
    }

    #[test]
    fn ancestors_go_from_the_top_level_down_to_the_parent() {
        let mut workspace = Workspace::new();
        let top = workspace.create_page("Top");
        let middle = workspace.create_sub_page(top, 1, "Middle").unwrap();
        let bottom = workspace.create_sub_page(middle, 1, "Bottom").unwrap();
        assert_eq!(workspace.ancestors(bottom), [top, middle]);
        assert_eq!(workspace.ancestors(top), []);
    }

    #[test]
    fn old_pages_are_released_and_come_back_intact() {
        let mut workspace = Workspace::new();
        let first = workspace.create_page("First");
        workspace.edit_page(first, |page| page.blocks[1].text = "kept".to_string());
        for number in 0..LOADED_PAGES_CAPACITY + 4 {
            workspace.create_page(format!("Page {number}"));
        }

        assert!(!workspace.is_loaded(first), "released to the store");
        assert_eq!(workspace.loaded_pages.len(), LOADED_PAGES_CAPACITY);

        let reopened = workspace.open_page(first).unwrap();
        assert_eq!(reopened.blocks[1].text, "kept");
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn validate_reports_a_page_block_to_a_missing_page() {
        let mut workspace = Workspace::new();
        let page_id = workspace.create_page("Page");
        let missing = DocumentId::new();
        workspace.edit_page(page_id, |page| {
            page.blocks
                .push(Block::new(BlockKind::Page { page: missing }, ""))
        });
        assert_eq!(
            workspace.validate(),
            Err(WorkspaceError::MissingDocument(missing))
        );
    }

    #[test]
    fn validate_reports_a_page_out_of_sync_with_the_index() {
        let mut workspace = Workspace::new();
        let page_id = workspace.create_page("Page");
        // Bypass `edit_page`, which would have updated the index.
        workspace.loaded_pages.get_mut(&page_id).unwrap().blocks[0].text = "Changed".into();
        assert_eq!(
            workspace.validate(),
            Err(WorkspaceError::PageOutOfSync(page_id))
        );
    }

    #[test]
    fn validate_reports_a_cycle() {
        let mut workspace = Workspace::new();
        let first = workspace.create_page("First");
        let second = workspace.create_page("Second");
        // Make each page the parent of the other, in the index only.
        workspace.loaded_pages.clear();
        workspace.root_documents.clear();
        workspace.index.get_mut(&first).unwrap().parent = Some(second);
        workspace.index.get_mut(&first).unwrap().children = vec![second];
        workspace.index.get_mut(&second).unwrap().parent = Some(first);
        workspace.index.get_mut(&second).unwrap().children = vec![first];
        assert!(matches!(
            workspace.validate(),
            Err(WorkspaceError::Cycle(_))
        ));
    }
}
