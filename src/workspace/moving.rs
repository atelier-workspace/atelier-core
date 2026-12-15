//! Moving and copying a page in the tree (the sidebar's drag and drop and
//! its shortcuts): before or after another page, or inside it.
//!
//! A sub-page's place among its siblings is the place of its page block in
//! its parent, so moving a page moves that block, with its id; on a
//! whiteboard, it is the place of its card in the order of the cards (see
//! the `links` module). Like every change, a move joins the open undo step.
//! A database row stays in its database, and nothing moves into a
//! database here: a page becomes a row only through
//! `Workspace::move_page_into_database` (the `placing` module).
//!
//! A copy takes the page and all its sub-pages, with new ids. Mentions of a
//! page of the copied branch point to its copy; mentions of other pages
//! stay. A copied cover shares its image with the original.

use std::collections::HashMap;

use super::history::DocumentVersion;
use super::links::{Neighbor, ParentLink};
use super::{DocumentKind, Workspace};
use crate::block::{BlockKind, TextStyle};
use crate::ids::{BlockId, DocumentId};
use crate::page::Page;
use crate::whiteboard::Whiteboard;

/// Added to the title of a copied page, to tell it from the original.
const COPY_TITLE_SUFFIX: &str = " (copy)";

/// What the title of a copied page becomes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TitleOfCopy {
    /// " (copy)" is added, to tell the copy from the original.
    WithCopySuffix,
    /// The title stays as it is: the copy is not a double of anything
    /// nearby (a row pasted into another database).
    Unchanged,
}

/// Where a page goes in the tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PagePlace {
    /// Right before this page, under the same parent.
    Before(DocumentId),
    /// Right after this page, under the same parent.
    After(DocumentId),
    /// The last sub-page of this page.
    Inside(DocumentId),
}

impl PagePlace {
    /// The page this place is relative to.
    fn target(self) -> DocumentId {
        match self {
            Self::Before(target) | Self::After(target) | Self::Inside(target) => target,
        }
    }
}

impl Workspace {
    /// Whether moving `page_id` to `place` is allowed and changes something.
    /// Refused: a page in the trash, a database row, a place inside the page
    /// itself or its sub-pages, a place in a database, and the place it is
    /// already at.
    pub fn can_move_page(&self, page_id: DocumentId, place: PagePlace) -> bool {
        let target = place.target();
        let (Some(page), Some(target_info)) = (self.info(page_id), self.info(target)) else {
            return false;
        };
        let is_database = |parent: Option<DocumentId>| {
            parent
                .and_then(|parent_id| self.info(parent_id))
                .is_some_and(|parent| parent.kind == DocumentKind::Database)
        };
        let new_parent = match place {
            PagePlace::Inside(_) => Some(target),
            PagePlace::Before(_) | PagePlace::After(_) => target_info.parent,
        };
        if self.is_in_trash(page_id)
            || self.is_in_trash(target)
            || target == page_id
            || self.ancestors(target).contains(&page_id)
            || is_database(page.parent)
            || is_database(new_parent)
        {
            return false;
        }
        if page.parent != new_parent {
            return true;
        }
        let siblings = match new_parent.and_then(|parent_id| self.info(parent_id)) {
            Some(parent) => parent.children.as_slice(),
            None => self.root_documents.as_slice(),
        };
        let position_of = |document| siblings.iter().position(|&sibling| sibling == document);
        match place {
            PagePlace::Inside(_) => false,
            PagePlace::Before(_) => {
                position_of(page_id).map(|index| index + 1) != position_of(target)
            }
            PagePlace::After(_) => {
                position_of(target).map(|index| index + 1) != position_of(page_id)
            }
        }
    }

    /// Moves a page, with its sub-pages, to `place`. Returns whether it
    /// moved; when it didn't (see [`Workspace::can_move_page`], or a page
    /// that can't be read), nothing changed.
    ///
    /// ```
    /// use atelier_core::{PagePlace, Workspace};
    ///
    /// let mut workspace = Workspace::new();
    /// let trip = workspace.create_page("Trip");
    /// let notes = workspace.create_page("Notes");
    /// assert!(workspace.move_page(notes, PagePlace::Inside(trip)));
    /// assert_eq!(workspace.info(trip).unwrap().children, [notes]);
    /// assert_eq!(workspace.root_documents(), [trip]);
    /// ```
    pub fn move_page(&mut self, page_id: DocumentId, place: PagePlace) -> bool {
        if self.is_read_only() {
            return false;
        }
        if !self.can_move_page(page_id, place) {
            return false;
        }
        let old_parent = self.info(page_id).and_then(|info| info.parent);
        let new_parent = match place {
            PagePlace::Inside(target) => Some(target),
            PagePlace::Before(target) | PagePlace::After(target) => {
                self.info(target).and_then(|info| info.parent)
            }
        };
        // A page that can't be read must fail here, before anything moved.
        let readable = [Some(page_id), old_parent, new_parent]
            .into_iter()
            .flatten()
            .all(|document_id| self.load(document_id));
        if !readable {
            return false;
        }

        // Reordered on its own board: the card keeps its place on the canvas,
        // its arrows and its scenes, so it never leaves the board.
        if let Some(board_id) = new_parent
            && old_parent == new_parent
            && self.kind_of(board_id) == Some(DocumentKind::Whiteboard)
        {
            self.edit_whiteboard(board_id, |board| {
                board.reorder_document_card(page_id, neighbor_of(place));
            });
            return true;
        }

        let link = match old_parent {
            Some(parent_id) => self.take_link(parent_id, page_id),
            None => {
                self.take_from_top_level(page_id);
                None
            }
        };
        self.set_parent(page_id, new_parent);
        self.attach_at(page_id, link, new_parent, place);
        self.revision += 1;
        true
    }

    /// Whether moving all of `pages` to `place` is allowed: each one could
    /// move there on its own (see [`Workspace::can_move_page`]), none is
    /// listed twice, and none is inside another one (it already moves with
    /// it). Refused for an empty list.
    pub fn can_move_pages(&self, pages: &[DocumentId], place: PagePlace) -> bool {
        if pages.is_empty() {
            return false;
        }
        pages.iter().enumerate().all(|(index, &page_id)| {
            !pages[..index].contains(&page_id)
                && self.can_move_page(page_id, place)
                && !self
                    .ancestors(page_id)
                    .iter()
                    .any(|ancestor| pages.contains(ancestor))
        })
    }

    /// Moves `pages`, with their sub-pages, to `place`, side by side in the
    /// order of the list: "Move to" on the cards selected on a whiteboard.
    /// Returns whether they moved.
    ///
    /// All or nothing: when one of them can't move (see
    /// [`Workspace::can_move_pages`], or a document that can't be read),
    /// nothing changed. Like every change, it joins the open undo step, so
    /// one undo puts them all back.
    ///
    /// ```
    /// use atelier_core::{PagePlace, Workspace};
    ///
    /// let mut workspace = Workspace::new();
    /// let trip = workspace.create_page("Trip");
    /// let kyoto = workspace.create_page("Kyoto");
    /// let osaka = workspace.create_page("Osaka");
    /// assert!(workspace.move_pages(&[osaka, kyoto], PagePlace::Inside(trip)));
    /// assert_eq!(workspace.info(trip).unwrap().children, [osaka, kyoto]);
    /// ```
    pub fn move_pages(&mut self, pages: &[DocumentId], place: PagePlace) -> bool {
        if self.is_read_only() {
            return false;
        }
        if !self.can_move_pages(pages, place) {
            return false;
        }
        // Every document involved must be readable before the first one
        // moves, or a later one could fail halfway.
        let new_parent = match place {
            PagePlace::Inside(target) => Some(target),
            PagePlace::Before(target) | PagePlace::After(target) => {
                self.info(target).and_then(|info| info.parent)
            }
        };
        let old_parents: Vec<DocumentId> = pages
            .iter()
            .filter_map(|&page_id| self.info(page_id).and_then(|info| info.parent))
            .collect();
        let readable = pages
            .iter()
            .copied()
            .chain(old_parents)
            .chain(new_parent)
            .all(|document_id| self.load(document_id));
        if !readable {
            return false;
        }
        let mut previous: Option<DocumentId> = None;
        for &page_id in pages {
            // After the first page, the next ones follow it, so that "after
            // X" keeps the list's order instead of reversing it.
            let page_place = match (place, previous) {
                (PagePlace::After(_), Some(previous_page)) => PagePlace::After(previous_page),
                _ => place,
            };
            // Checked above: a move refused here would only mean the page
            // already sits at that place.
            self.move_page(page_id, page_place);
            previous = Some(page_id);
        }
        true
    }

    /// Lists a document at `place`, under `new_parent`: in that page or
    /// whiteboard (with `link`, what listed it before, when it can be
    /// kept), or among the top-level documents.
    fn attach_at(
        &mut self,
        document_id: DocumentId,
        link: Option<ParentLink>,
        new_parent: Option<DocumentId>,
        place: PagePlace,
    ) {
        match new_parent {
            Some(parent_id) => {
                self.attach_link(parent_id, document_id, link, neighbor_of(place));
            }
            None => {
                let target_index = self
                    .root_documents
                    .iter()
                    .position(|&root_id| root_id == place.target())
                    .unwrap_or(self.root_documents.len());
                let index = match place {
                    PagePlace::After(_) => target_index + 1,
                    _ => target_index,
                };
                self.attach_at_top_level(document_id, Some(index));
            }
        }
    }

    /// Whether `page_id` can be copied to `place`: a page of the tree (not
    /// in the trash, not a database row), to a place outside the trash and
    /// outside a database's rows. Unlike a move, a copy can go inside the
    /// page it comes from.
    pub fn can_copy_page(&self, page_id: DocumentId, place: PagePlace) -> bool {
        let target = place.target();
        let (Some(page), Some(target_info)) = (self.info(page_id), self.info(target)) else {
            return false;
        };
        let is_database = |parent: Option<DocumentId>| {
            parent
                .and_then(|parent_id| self.info(parent_id))
                .is_some_and(|parent| parent.kind == DocumentKind::Database)
        };
        let new_parent = match place {
            PagePlace::Inside(_) => Some(target),
            PagePlace::Before(_) | PagePlace::After(_) => target_info.parent,
        };
        !self.is_in_trash(page_id)
            && !self.is_in_trash(target)
            && !is_database(page.parent)
            && !is_database(new_parent)
    }

    /// Copies a page and all its sub-pages to `place`, titled "… (copy)",
    /// and returns the copy. `None`, with nothing changed, when it isn't
    /// allowed (see [`Workspace::can_copy_page`]) or a page of the branch
    /// can't be read. Like every change, it joins the open undo step.
    ///
    /// ```
    /// use atelier_core::{PagePlace, Workspace};
    ///
    /// let mut workspace = Workspace::new();
    /// let trip = workspace.create_page("Trip");
    /// let copy = workspace.copy_page(trip, PagePlace::After(trip)).unwrap();
    /// assert_eq!(workspace.root_documents(), [trip, copy]);
    /// assert_eq!(workspace.info(copy).unwrap().title, "Trip (copy)");
    /// ```
    pub fn copy_page(&mut self, page_id: DocumentId, place: PagePlace) -> Option<DocumentId> {
        if self.is_read_only() {
            return None;
        }
        self.copy_branch(page_id, place, RowsOfCopiedDatabases::Copied)
    }

    /// Like [`Workspace::copy_page`], but the databases of the branch are
    /// copied without their rows: their properties and views only
    /// ("Duplicate without content", ADR 0023). The apps offer it when the
    /// copy would hold many rows ([`MANY_ROWS_TO_COPY`]).
    pub fn copy_page_without_rows(
        &mut self,
        page_id: DocumentId,
        place: PagePlace,
    ) -> Option<DocumentId> {
        if self.is_read_only() {
            return None;
        }
        self.copy_branch(page_id, place, RowsOfCopiedDatabases::Left)
    }

    /// How many database rows copying `page_id` would copy: the rows of
    /// every database of its branch (the page itself, or one under it).
    /// Read from the index: no page is loaded.
    pub fn rows_copied_with(&self, page_id: DocumentId) -> usize {
        self.branch(page_id)
            .into_iter()
            .filter_map(|document| self.info(document))
            .filter(|info| info.kind == DocumentKind::Database)
            .map(|info| info.children.len())
            .sum()
    }

    /// Copies a page and its branch (see [`Workspace::copy_page`]), with or
    /// without the rows of its databases.
    fn copy_branch(
        &mut self,
        page_id: DocumentId,
        place: PagePlace,
        rows: RowsOfCopiedDatabases,
    ) -> Option<DocumentId> {
        if !self.can_copy_page(page_id, place) {
            return None;
        }
        let new_parent = match place {
            PagePlace::Inside(target) => Some(target),
            PagePlace::Before(target) | PagePlace::After(target) => self.info(target)?.parent,
        };
        self.copy_branch_unchecked(
            page_id,
            new_parent,
            place,
            rows,
            TitleOfCopy::WithCopySuffix,
        )
    }

    /// Copies `page_id`'s branch under `new_parent`, at `place`, without
    /// checking that the copy is allowed there: the callers do
    /// ([`Workspace::copy_page`], and `row_copies`, which also puts the
    /// copy among its database's rows). `None`, with nothing changed, when
    /// a page of the branch can't be read.
    pub(super) fn copy_branch_unchecked(
        &mut self,
        page_id: DocumentId,
        new_parent: Option<DocumentId>,
        place: PagePlace,
        rows: RowsOfCopiedDatabases,
        title: TitleOfCopy,
    ) -> Option<DocumentId> {
        // Read everything first: a page that can't be read must fail before
        // anything changed.
        if new_parent.is_some_and(|parent_id| !self.load(parent_id)) {
            return None;
        }
        let mut branch = self.branch(page_id);
        if rows == RowsOfCopiedDatabases::Left {
            // A row's whole branch stays behind: the row and its sub-pages.
            let left_behind: Vec<DocumentId> = branch
                .iter()
                .filter_map(|&document| self.info(document))
                .filter(|info| info.kind == DocumentKind::Database)
                .flat_map(|info| info.children.clone())
                .flat_map(|row| self.branch(row))
                .collect();
            branch.retain(|document| !left_behind.contains(document));
        }
        let mut originals = Vec::with_capacity(branch.len());
        for &document_id in &branch {
            if !self.load(document_id) {
                return None;
            }
            originals.push(self.loaded_version(document_id)?);
        }

        let new_ids: HashMap<DocumentId, DocumentId> = branch
            .iter()
            .map(|&original_id| (original_id, DocumentId::new()))
            .collect();
        let copy_id = *new_ids.get(&page_id)?;
        for original in &originals {
            match original {
                DocumentVersion::Page(original) => {
                    let mut copy = copied_page(original, &new_ids);
                    if rows == RowsOfCopiedDatabases::Left
                        && let Some(database) = &mut copy.database
                    {
                        database.source_mut().clear_rows();
                    }
                    if original.id == page_id {
                        copy.parent = new_parent;
                        if title == TitleOfCopy::WithCopySuffix && !copy.blocks[0].text.is_empty() {
                            copy.blocks[0].text.push_str(COPY_TITLE_SUFFIX);
                        }
                    }
                    self.remember_before_change(copy.id);
                    self.add_loaded_page(copy);
                }
                DocumentVersion::Whiteboard(original) => {
                    let mut copy = copied_whiteboard(original, &new_ids);
                    if original.id == page_id {
                        copy.parent = new_parent;
                        if title == TitleOfCopy::WithCopySuffix && !copy.title.is_empty() {
                            copy.title.push_str(COPY_TITLE_SUFFIX);
                        }
                    }
                    self.remember_before_change(copy.id);
                    self.add_loaded_whiteboard(copy);
                }
            }
        }
        self.attach_at(copy_id, None, new_parent, place);
        self.revision += 1;
        Some(copy_id)
    }
}

/// The sibling next to which `place` puts a document, `None` for last.
fn neighbor_of(place: PagePlace) -> Neighbor {
    match place {
        PagePlace::Before(target) => Some((target, false)),
        PagePlace::After(target) => Some((target, true)),
        PagePlace::Inside(_) => None,
    }
}

/// Above this many rows, the apps ask before copying the databases of a
/// page with their rows, or with their properties and views only
/// ([`Workspace::copy_page_without_rows`], ADR 0023).
pub const MANY_ROWS_TO_COPY: usize = 100;

/// Whether a copied branch takes the rows of its databases along.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RowsOfCopiedDatabases {
    /// The rows are copied, with their sub-pages.
    Copied,
    /// The databases are copied empty: properties and views only.
    Left,
}

/// A copy of `original` under its new id, with new block ids, and every
/// reference to a page of the copied branch (`new_ids`) following it.
fn copied_page(original: &Page, new_ids: &HashMap<DocumentId, DocumentId>) -> Page {
    let new_id_of = |document: DocumentId| new_ids.get(&document).copied().unwrap_or(document);
    let mut copy = original.clone();
    copy.id = new_id_of(original.id);
    copy.parent = original.parent.map(new_id_of);
    for block in &mut copy.blocks {
        block.id = BlockId::new();
        if let BlockKind::Page { page }
        | BlockKind::DatabaseView { database: page }
        | BlockKind::WhiteboardEmbed {
            whiteboard: page, ..
        } = &mut block.kind
        {
            *page = new_id_of(*page);
        }
        for mark in &mut block.marks {
            if let TextStyle::Mention { page }
            | TextStyle::Scene {
                whiteboard: page, ..
            } = &mut mark.style
            {
                *page = new_id_of(*page);
            }
        }
    }
    if let Some(database) = &mut copy.database {
        database.source_mut().replace_rows(new_id_of);
    }
    copy
}

/// A copy of the whiteboard `original` under its new id, its cards opening
/// the copies of its sub-documents (`new_ids`), at the same places. Its
/// links to documents of the copied branch follow the copies.
fn copied_whiteboard(
    original: &Whiteboard,
    new_ids: &HashMap<DocumentId, DocumentId>,
) -> Whiteboard {
    let new_id_of = |document: DocumentId| new_ids.get(&document).copied().unwrap_or(document);
    let mut copy = original.clone();
    copy.id = new_id_of(original.id);
    copy.parent = original.parent.map(new_id_of);
    for element in &mut copy.elements {
        if let Some(card) = element.document_card_mut() {
            card.document = new_id_of(card.document);
        }
    }
    copy.give_new_ids();
    copy
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caret::Caret;
    use crate::workspace::{EditKind, PageCaret};

    fn caret_in(page: DocumentId) -> PageCaret {
        PageCaret {
            page,
            caret: Caret::new(0, 0),
        }
    }

    #[test]
    fn a_page_copied_without_rows_copies_its_databases_empty() {
        let mut workspace = Workspace::new();
        let notes = workspace.create_page("Notes");
        let books = workspace.create_sub_database(notes, 1, "Books").unwrap();
        let author = workspace
            .add_property(books, "Author", crate::PropertyType::Text)
            .unwrap();
        let dune = workspace.add_database_row(books, "Dune").unwrap();
        workspace.create_sub_page(dune, 1, "Notes on Dune").unwrap();
        workspace.add_database_row(books, "Emma").unwrap();
        assert_eq!(workspace.rows_copied_with(notes), 2);
        let document_count = workspace.index.len();

        let copy = workspace
            .copy_page_without_rows(notes, PagePlace::After(notes))
            .unwrap();
        let books_copy = workspace.info(copy).unwrap().children[0];
        workspace.open_database(books_copy);
        let copied = workspace.database(books_copy).unwrap();
        assert!(copied.source().rows().is_empty());
        assert!(copied.source().property(author).is_some());
        // Only the page and its database were copied: no row, no sub-page
        // of a row.
        assert_eq!(workspace.index.len(), document_count + 2);
        assert_eq!(workspace.rows_copied_with(copy), 0);
        assert_eq!(workspace.validate(), Ok(()));
    }

    /// Top-level pages a, b, c; b holds b1 and b2.
    fn tree() -> (Workspace, [DocumentId; 5]) {
        let mut workspace = Workspace::new();
        let a = workspace.create_page("a");
        let b = workspace.create_page("b");
        let c = workspace.create_page("c");
        let b1 = workspace.create_sub_page(b, 1, "b1").unwrap();
        let b2 = workspace.create_sub_page(b, 1, "b2").unwrap();
        let children = workspace.info(b).unwrap().children.clone();
        assert_eq!(children, [b1, b2]);
        (workspace, [a, b, c, b1, b2])
    }

    fn children(workspace: &Workspace, page: DocumentId) -> Vec<DocumentId> {
        workspace.info(page).unwrap().children.clone()
    }

    #[test]
    fn several_pages_move_inside_a_page_in_the_order_given() {
        let mut workspace = Workspace::new();
        let trip = workspace.create_page("Trip");
        let kyoto = workspace.create_page("Kyoto");
        let osaka = workspace.create_page("Osaka");
        workspace.start_undo_step(caret_in(trip), EditKind::Other);

        assert!(workspace.move_pages(&[osaka, kyoto], PagePlace::Inside(trip)));

        assert_eq!(children(&workspace, trip), [osaka, kyoto]);
        assert_eq!(workspace.root_documents(), [trip]);
        assert_eq!(workspace.validate(), Ok(()));
        workspace.undo(caret_in(trip));
        assert_eq!(workspace.root_documents(), [trip, kyoto, osaka]);
        assert!(children(&workspace, trip).is_empty());
    }

    #[test]
    fn several_pages_moved_after_a_page_keep_their_order() {
        let mut workspace = Workspace::new();
        let trip = workspace.create_page("Trip");
        let notes = workspace.create_page("Notes");
        let kyoto = workspace.create_sub_page(trip, 1, "Kyoto").unwrap();
        let osaka = workspace.create_sub_page(trip, 1, "Osaka").unwrap();

        assert!(workspace.move_pages(&[kyoto, osaka], PagePlace::After(trip)));

        assert_eq!(workspace.root_documents(), [trip, kyoto, osaka, notes]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn several_pages_move_only_if_all_of_them_can() {
        let mut workspace = Workspace::new();
        let trip = workspace.create_page("Trip");
        let kyoto = workspace.create_page("Kyoto");
        let osaka = workspace.create_sub_page(kyoto, 1, "Osaka").unwrap();
        let notes = workspace.create_page("Notes");

        // Trip can't go inside itself, so Kyoto stays too.
        assert!(!workspace.move_pages(&[kyoto, trip], PagePlace::Inside(trip)));
        // Osaka already moves with Kyoto.
        assert!(!workspace.move_pages(&[kyoto, osaka], PagePlace::Inside(notes)));
        assert!(!workspace.move_pages(&[kyoto, kyoto], PagePlace::Inside(notes)));
        assert!(!workspace.move_pages(&[], PagePlace::Inside(notes)));

        assert_eq!(workspace.root_documents(), [trip, kyoto, notes]);
        assert_eq!(children(&workspace, kyoto), [osaka]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_top_level_page_is_reordered() {
        let (mut workspace, [a, b, c, ..]) = tree();
        assert!(workspace.move_page(c, PagePlace::Before(a)));
        assert_eq!(workspace.root_documents(), [c, a, b]);
        assert!(workspace.move_page(c, PagePlace::After(b)));
        assert_eq!(workspace.root_documents(), [a, b, c]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_sub_page_is_reordered_by_its_page_block() {
        let (mut workspace, [_, b, _, b1, b2]) = tree();
        let block_id = |workspace: &mut Workspace, sub_page| {
            let blocks = &workspace.open_page(b).unwrap().blocks;
            blocks
                .iter()
                .find(|block| block.kind.linked_page() == Some(sub_page))
                .unwrap()
                .id
        };
        let before = block_id(&mut workspace, b2);
        assert!(workspace.move_page(b2, PagePlace::Before(b1)));
        assert_eq!(children(&workspace, b), [b2, b1]);
        assert_eq!(
            block_id(&mut workspace, b2),
            before,
            "the block keeps its id"
        );
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_page_moves_inside_another_with_its_sub_pages() {
        let (mut workspace, [a, b, c, b1, b2]) = tree();
        assert!(workspace.move_page(b, PagePlace::Inside(a)));
        assert_eq!(workspace.root_documents(), [a, c]);
        assert_eq!(children(&workspace, a), [b]);
        assert_eq!(workspace.info(b).unwrap().parent, Some(a));
        assert_eq!(children(&workspace, b), [b1, b2]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_sub_page_moves_to_the_top_level_and_to_another_parent() {
        let (mut workspace, [a, b, c, b1, b2]) = tree();
        assert!(workspace.move_page(b1, PagePlace::After(a)));
        assert_eq!(workspace.root_documents(), [a, b1, b, c]);
        assert_eq!(workspace.info(b1).unwrap().parent, None);
        assert_eq!(children(&workspace, b), [b2]);
        assert!(workspace.move_page(b2, PagePlace::Inside(c)));
        assert_eq!(children(&workspace, b), []);
        assert_eq!(children(&workspace, c), [b2]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_page_never_moves_into_itself_or_its_sub_pages() {
        let (mut workspace, [_, b, _, b1, _]) = tree();
        for place in [
            PagePlace::Inside(b),
            PagePlace::Before(b),
            PagePlace::Inside(b1),
            PagePlace::Before(b1),
            PagePlace::After(b1),
        ] {
            assert!(!workspace.move_page(b, place), "{place:?}");
        }
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_place_it_already_has_is_no_move() {
        let (workspace, [a, b, c, b1, b2]) = tree();
        assert!(!workspace.can_move_page(b, PagePlace::Before(c)));
        assert!(!workspace.can_move_page(b, PagePlace::After(a)));
        assert!(!workspace.can_move_page(b1, PagePlace::Inside(b)));
        assert!(!workspace.can_move_page(b2, PagePlace::After(b1)));
        assert!(workspace.can_move_page(a, PagePlace::After(c)));
    }

    #[test]
    fn pages_in_the_trash_and_database_rows_stay_where_they_are() {
        let (mut workspace, [a, b, c, ..]) = tree();
        workspace.move_to_trash(c);
        assert!(!workspace.can_move_page(c, PagePlace::Inside(a)));
        assert!(!workspace.can_move_page(a, PagePlace::Inside(c)));

        let books = workspace.create_database("Books");
        let row = workspace.add_database_row(books, "row").unwrap();
        assert!(!workspace.can_move_page(row, PagePlace::Inside(a)));
        assert!(!workspace.can_move_page(a, PagePlace::Inside(books)));
        assert!(!workspace.can_move_page(a, PagePlace::Before(row)));
        assert!(
            workspace.can_move_page(books, PagePlace::Inside(b)),
            "a whole database moves"
        );
    }

    #[test]
    fn a_copy_takes_the_sub_pages_with_new_ids() {
        let (mut workspace, [a, b, c, b1, b2]) = tree();
        let copy = workspace.copy_page(b, PagePlace::After(b)).unwrap();
        assert_eq!(workspace.root_documents(), [a, b, copy, c]);
        assert_eq!(workspace.info(copy).unwrap().title, "b (copy)");
        let copied_children = children(&workspace, copy);
        assert_eq!(copied_children.len(), 2);
        assert!(!copied_children.contains(&b1) && !copied_children.contains(&b2));
        let first_copied_child = workspace.info(copied_children[0]).unwrap();
        assert_eq!(first_copied_child.title, "b1", "only the top is renamed");
        assert_eq!(first_copied_child.parent, Some(copy));
        assert_eq!(
            children(&workspace, b),
            [b1, b2],
            "the original is untouched"
        );
        let original_blocks: Vec<_> = workspace
            .open_page(b)
            .unwrap()
            .blocks
            .iter()
            .map(|block| block.id)
            .collect();
        let copy_blocks = &workspace.open_page(copy).unwrap().blocks;
        assert!(
            copy_blocks
                .iter()
                .all(|block| !original_blocks.contains(&block.id))
        );
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn mentions_inside_a_copied_branch_follow_the_copy() {
        let (mut workspace, [a, b, _, b1, _]) = tree();
        workspace.edit_page(b, |page| {
            page.blocks
                .push(crate::block::Block::new(BlockKind::Paragraph, ""));
            let start = Caret::new(page.blocks.len() - 1, 0);
            let after_first = page.insert_mention(start, b1).unwrap();
            page.insert_mention(after_first, a);
        });
        let copy = workspace.copy_page(b, PagePlace::After(b)).unwrap();
        let copied_b1 = children(&workspace, copy)[0];
        let mentions = &workspace.info(copy).unwrap().mentions;
        assert!(mentions.contains(&copied_b1) && mentions.contains(&a));
        assert!(!mentions.contains(&b1));
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_database_is_copied_with_its_rows() {
        let (mut workspace, [a, ..]) = tree();
        let books = workspace.create_database("Books");
        let row = workspace.add_database_row(books, "Dune").unwrap();
        let copy = workspace.copy_page(books, PagePlace::Inside(a)).unwrap();
        let copied_rows = workspace.database(copy).unwrap().source().rows().to_vec();
        assert_eq!(copied_rows.len(), 1);
        assert_ne!(copied_rows[0], row);
        assert_eq!(workspace.info(copied_rows[0]).unwrap().title, "Dune");
        assert_eq!(workspace.info(copied_rows[0]).unwrap().parent, Some(copy));
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_page_can_be_copied_inside_itself_once() {
        let (mut workspace, [_, b, _, b1, b2]) = tree();
        let copy = workspace.copy_page(b, PagePlace::Inside(b)).unwrap();
        assert_eq!(children(&workspace, b), [b1, b2, copy]);
        assert_eq!(children(&workspace, copy).len(), 2, "not itself again");
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn trash_and_database_rows_are_not_copied() {
        let (mut workspace, [a, _, c, ..]) = tree();
        workspace.move_to_trash(c);
        assert_eq!(workspace.copy_page(c, PagePlace::After(a)), None);
        assert_eq!(workspace.copy_page(a, PagePlace::Inside(c)), None);
        let books = workspace.create_database("Books");
        let row = workspace.add_database_row(books, "Dune").unwrap();
        assert_eq!(workspace.copy_page(row, PagePlace::After(a)), None);
        assert_eq!(workspace.copy_page(a, PagePlace::Inside(books)), None);
    }

    #[test]
    fn one_undo_removes_a_copy_and_redo_brings_it_back() {
        let (mut workspace, [a, b, c, ..]) = tree();
        workspace.start_undo_step(caret_in(a), EditKind::Other);
        let copy = workspace.copy_page(b, PagePlace::After(a)).unwrap();
        let count = workspace.document_count();
        workspace.undo(caret_in(a));
        assert_eq!(workspace.root_documents(), [a, b, c]);
        assert!(workspace.info(copy).is_none());
        assert_eq!(workspace.validate(), Ok(()));
        workspace.redo(caret_in(a));
        assert_eq!(workspace.root_documents(), [a, copy, b, c]);
        assert_eq!(workspace.document_count(), count);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn one_undo_puts_a_moved_page_back_and_redo_moves_it_again() {
        let (mut workspace, [a, b, c, b1, b2]) = tree();
        workspace.start_undo_step(caret_in(a), EditKind::Other);
        assert!(workspace.move_page(b1, PagePlace::Inside(c)));
        workspace.undo(caret_in(a));
        assert_eq!(children(&workspace, b), [b1, b2]);
        assert_eq!(children(&workspace, c), []);
        assert_eq!(workspace.info(b1).unwrap().parent, Some(b));
        assert_eq!(workspace.validate(), Ok(()));
        workspace.redo(caret_in(a));
        assert_eq!(children(&workspace, c), [b1]);
        assert_eq!(workspace.validate(), Ok(()));
    }
}
