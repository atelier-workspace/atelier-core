//! "Collapse to page" (ADR 0028): selected blocks of a page, or selected
//! cards of a whiteboard, go into a new page, which takes the place of the
//! first one.
//!
//! - In a page, the blocks keep how they are nested, and a moved page block
//!   takes its sub-document along: the sub-document's parent becomes the
//!   new page. The new page's block goes where the first selected block
//!   was.
//! - On a whiteboard, each selected document becomes a page block of the
//!   new page, in the order of the cards (the sidebar's order), and the new
//!   page's card takes the first card's place on the canvas and in that
//!   order.
//!
//! The new page has an empty title: the app opens it, ready for its title,
//! as with `/page`. Databases, whiteboards and pages selected all move the
//! same way. A database's rows are never collapsed: only the content of a
//! page or a whiteboard is. Like every change, everything joins the open
//! undo step, so one undo puts it all back.

use std::ops::Range;

use super::{DocumentKind, Workspace};
use crate::block::{Block, BlockKind};
use crate::ids::{DocumentId, ElementId};
use crate::page::Page;
use crate::whiteboard::{
    CanvasRect, DOCUMENT_CARD_SIZE, DocumentCard, ElementKind, WhiteboardElement,
};

impl Workspace {
    /// "Collapse to page" on selected blocks of `page_id`: the group of
    /// `range` (whole branches, never the title, see
    /// [`Page::group_between`]) goes into a new sub-page, whose page block
    /// takes the group's place. Sub-documents of moved page blocks become
    /// sub-documents of the new page. Returns the new page's id.
    ///
    /// Returns `None`, and changes nothing, if `page_id` is not a page of
    /// the tree (a database, a whiteboard, a page in the Bin, a page that
    /// can't be read), or if the group is empty (only the title selected).
    ///
    /// ```
    /// use atelier_core::{Block, BlockKind, Workspace};
    ///
    /// let mut workspace = Workspace::new();
    /// let trip = workspace.create_page("Trip");
    /// workspace.edit_page(trip, |page| {
    ///     page.blocks[1].text = "Kyoto".into();
    ///     page.blocks.push(Block::new(BlockKind::Paragraph, "Osaka"));
    /// });
    ///
    /// let cities = workspace.collapse_blocks_to_page(trip, 1..3).unwrap();
    ///
    /// assert_eq!(workspace.info(trip).unwrap().children, [cities]);
    /// let texts: Vec<&str> = workspace.page(cities).unwrap().blocks[1..]
    ///     .iter()
    ///     .map(|block| block.text.as_str())
    ///     .collect();
    /// assert_eq!(texts, ["Kyoto", "Osaka"]);
    /// ```
    pub fn collapse_blocks_to_page(
        &mut self,
        page_id: DocumentId,
        range: Range<usize>,
    ) -> Option<DocumentId> {
        if self.is_read_only() {
            return None;
        }
        if self.kind_of(page_id)? != DocumentKind::Page || self.is_in_trash(page_id) {
            return None;
        }
        let page = self.open_page(page_id)?;
        let group = page.whole_group(&range)?;
        let moved_documents: Vec<DocumentId> = page.blocks[group.clone()]
            .iter()
            .filter_map(|block| block.kind.linked_page())
            .collect();
        // A document that can't be read must fail here, before anything
        // moved.
        if !moved_documents
            .iter()
            .all(|&document_id| self.load(document_id))
        {
            return None;
        }

        let mut new_page = Page::new("");
        new_page.parent = Some(page_id);
        let new_page_id = new_page.id;
        let (taken, _) = self
            .edit_page(page_id, |page| {
                page.take_group_into_page_block(group, new_page_id)
            })
            .flatten()?;
        new_page.blocks.truncate(1);
        new_page.blocks.extend(taken);
        // A group can start deeper than it ends (from a child down to a
        // top-level block): its first blocks would sit too deep under the
        // title, so they move up, as pasted blocks do.
        new_page.normalize_depths();
        self.remember_before_change(new_page_id);
        self.add_loaded_page(new_page);
        for document_id in moved_documents {
            self.set_parent(document_id, Some(new_page_id));
        }
        self.revision += 1;
        Some(new_page_id)
    }

    /// "Collapse to page" on selected cards of the whiteboard
    /// `whiteboard_id`: the documents of `documents` go into a new page, as
    /// its page blocks in the order of the cards. The new page's card takes
    /// the place of the first of these cards: its position on the canvas
    /// and its rank in the order of the cards. Returns the new page's id.
    ///
    /// Returns `None`, and changes nothing, if `whiteboard_id` is not a
    /// whiteboard of the tree (or is in the Bin), if `documents` is empty or
    /// names a document twice or one without a card on this board, or if a
    /// document can't be read.
    ///
    /// ```
    /// use atelier_core::{CanvasPoint, DocumentKind, Workspace};
    ///
    /// let mut workspace = Workspace::new();
    /// let board = workspace.create_whiteboard("Trip ideas");
    /// let kyoto = workspace
    ///     .create_on_whiteboard(board, DocumentKind::Page, "Kyoto", CanvasPoint::new(40.0, 0.0))
    ///     .unwrap();
    /// let osaka = workspace
    ///     .create_on_whiteboard(board, DocumentKind::Page, "Osaka", CanvasPoint::new(400.0, 0.0))
    ///     .unwrap();
    ///
    /// let cities = workspace.collapse_cards_to_page(board, &[osaka, kyoto]).unwrap();
    ///
    /// assert_eq!(workspace.info(board).unwrap().children, [cities]);
    /// assert_eq!(workspace.info(cities).unwrap().children, [kyoto, osaka]);
    /// let card = &workspace.whiteboard(board).unwrap().elements[0];
    /// assert_eq!(card.frame.origin, CanvasPoint::new(40.0, 0.0));
    /// ```
    pub fn collapse_cards_to_page(
        &mut self,
        whiteboard_id: DocumentId,
        documents: &[DocumentId],
    ) -> Option<DocumentId> {
        if self.is_read_only() {
            return None;
        }
        if self.kind_of(whiteboard_id)? != DocumentKind::Whiteboard
            || self.is_in_trash(whiteboard_id)
            || documents.is_empty()
        {
            return None;
        }
        let board = self.open_whiteboard(whiteboard_id)?;
        // The selected documents in the order of the cards; each must have
        // a card here, once.
        let in_card_order: Vec<DocumentId> = board
            .sub_documents()
            .into_iter()
            .filter(|document_id| documents.contains(document_id))
            .collect();
        if in_card_order.len() != documents.len() {
            return None;
        }
        let first_index = board.card_of(in_card_order[0])?;
        let first_position = board.elements[first_index].frame.origin;
        if !in_card_order
            .iter()
            .all(|&document_id| self.load(document_id))
        {
            return None;
        }

        let mut new_page = Page::new("");
        new_page.parent = Some(whiteboard_id);
        let new_page_id = new_page.id;
        new_page.blocks.truncate(1);
        new_page.blocks.extend(
            in_card_order
                .iter()
                .map(|&document| Block::new(BlockKind::Page { page: document }, "")),
        );
        self.edit_whiteboard(whiteboard_id, |board| {
            let collapsed: Vec<ElementId> = board
                .elements
                .iter()
                .filter(|element| {
                    element
                        .document()
                        .is_some_and(|document| in_card_order.contains(&document))
                })
                .map(|element| element.id)
                .collect();
            let mut card = WhiteboardElement::new(
                ElementKind::Document(DocumentCard::new(new_page_id)),
                CanvasRect::new(first_position, DOCUMENT_CARD_SIZE),
            );
            card.layer = board.elements[first_index].layer;
            board.elements.insert(first_index, card);
            board.remove(&collapsed);
        })?;
        self.remember_before_change(new_page_id);
        self.add_loaded_page(new_page);
        for &document_id in &in_card_order {
            self.set_parent(document_id, Some(new_page_id));
        }
        self.revision += 1;
        Some(new_page_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::{EditKind, PageCaret};
    use crate::{CanvasPoint, Caret};

    fn caret_in(document: DocumentId) -> PageCaret {
        PageCaret {
            page: document,
            caret: Caret::new(0, 0),
        }
    }

    /// A page "Trip" with: Kyoto, temples (in Kyoto), a sub-page "Hotels",
    /// Osaka. Returns the workspace, the page and the sub-page.
    fn trip() -> (Workspace, DocumentId, DocumentId) {
        let mut workspace = Workspace::new();
        let trip = workspace.create_page("Trip");
        let hotels = workspace.create_sub_page(trip, 1, "Hotels").unwrap();
        workspace.edit_page(trip, |page| {
            page.blocks
                .insert(1, Block::new(BlockKind::Bulleted, "Kyoto"));
            page.blocks
                .insert(2, Block::new(BlockKind::Bulleted, "temples").at_depth(1));
            page.blocks.push(Block::new(BlockKind::Paragraph, "Osaka"));
        });
        (workspace, trip, hotels)
    }

    fn texts(workspace: &Workspace, page_id: DocumentId) -> Vec<(String, usize)> {
        workspace.page(page_id).unwrap().blocks[1..]
            .iter()
            .map(|block| (block.text.clone(), block.depth))
            .collect()
    }

    #[test]
    fn collapsed_blocks_keep_their_nesting_in_the_new_page() {
        let (mut workspace, trip, _) = trip();
        let new_page = workspace.collapse_blocks_to_page(trip, 1..2).unwrap();
        assert_eq!(
            texts(&workspace, new_page),
            [("Kyoto".to_string(), 0), ("temples".to_string(), 1)]
        );
        let page = workspace.page(trip).unwrap();
        assert_eq!(page.blocks[1].kind.linked_page(), Some(new_page));
        assert_eq!(workspace.info(new_page).unwrap().title, "");
        assert_eq!(workspace.info(new_page).unwrap().parent, Some(trip));
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_group_starting_deeper_than_it_ends_moves_up_in_the_new_page() {
        let (mut workspace, trip, _) = trip();
        // From "temples" (inside Kyoto) down to "Osaka" (top level).
        let new_page = workspace.collapse_blocks_to_page(trip, 2..5).unwrap();
        let depths: Vec<usize> = texts(&workspace, new_page)
            .into_iter()
            .map(|(_, depth)| depth)
            .collect();
        assert!(depths.iter().all(|&depth| depth == 0), "{depths:?}");
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn collapsed_page_blocks_take_their_sub_pages_along() {
        let (mut workspace, trip, hotels) = trip();
        let new_page = workspace.collapse_blocks_to_page(trip, 1..5).unwrap();
        assert_eq!(workspace.info(hotels).unwrap().parent, Some(new_page));
        assert_eq!(workspace.page(hotels).unwrap().parent, Some(new_page));
        assert_eq!(workspace.info(new_page).unwrap().children, [hotels]);
        assert_eq!(workspace.info(trip).unwrap().children, [new_page]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_database_selected_in_a_page_moves_under_the_new_page() {
        let (mut workspace, trip, hotels) = trip();
        // A database is listed by a page block too.
        let books = workspace.create_database("Books");
        assert!(workspace.move_page(books, crate::PagePlace::Inside(trip)));
        let last = workspace.page(trip).unwrap().blocks.len();
        let new_page = workspace.collapse_blocks_to_page(trip, 3..last).unwrap();
        assert_eq!(workspace.info(books).unwrap().parent, Some(new_page));
        assert_eq!(workspace.info(new_page).unwrap().children, [hotels, books]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn selecting_the_title_collapses_only_the_blocks() {
        let (mut workspace, trip, _) = trip();
        let new_page = workspace.collapse_blocks_to_page(trip, 0..5).unwrap();
        let page = workspace.page(trip).unwrap();
        assert_eq!(page.title(), "Trip");
        assert_eq!(page.blocks.len(), 2);
        assert_eq!(workspace.page(new_page).unwrap().blocks.len(), 5);
        assert_eq!(workspace.collapse_blocks_to_page(trip, 0..1), None);
    }

    #[test]
    fn nothing_is_collapsed_in_a_database_a_board_or_the_bin() {
        let mut workspace = Workspace::new();
        let books = workspace.create_database("Books");
        let row = workspace.add_database_row(books, "Dune").unwrap();
        let board = workspace.create_whiteboard("Ideas");
        let trashed = workspace.create_page("Old");
        workspace.move_to_trash(trashed);
        let revision = workspace.revision();

        assert_eq!(workspace.collapse_blocks_to_page(books, 0..1), None);
        assert_eq!(workspace.collapse_blocks_to_page(board, 1..2), None);
        assert_eq!(workspace.collapse_blocks_to_page(trashed, 1..2), None);
        assert_eq!(workspace.collapse_cards_to_page(books, &[row]), None);
        assert_eq!(workspace.revision(), revision);
    }

    #[test]
    fn a_database_row_collapses_its_own_blocks() {
        let mut workspace = Workspace::new();
        let books = workspace.create_database("Books");
        let row = workspace.add_database_row(books, "Dune").unwrap();
        let new_page = workspace.collapse_blocks_to_page(row, 1..2).unwrap();
        assert_eq!(workspace.info(new_page).unwrap().parent, Some(row));
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn one_undo_puts_back_the_collapsed_blocks() {
        let (mut workspace, trip, hotels) = trip();
        let before = workspace.page(trip).unwrap().clone();
        workspace.start_undo_step(caret_in(trip), EditKind::Other);
        let new_page = workspace.collapse_blocks_to_page(trip, 1..5).unwrap();

        workspace.undo(caret_in(trip));
        assert_eq!(workspace.page(trip), Some(&before));
        assert!(workspace.info(new_page).is_none());
        assert_eq!(workspace.info(hotels).unwrap().parent, Some(trip));
        assert_eq!(workspace.validate(), Ok(()));

        workspace.redo(caret_in(trip));
        assert_eq!(workspace.info(hotels).unwrap().parent, Some(new_page));
        assert_eq!(workspace.validate(), Ok(()));
    }

    /// A board with three pages at different places, in this card order:
    /// Kyoto, Osaka, Nara.
    fn board() -> (Workspace, DocumentId, [DocumentId; 3]) {
        let mut workspace = Workspace::new();
        let board = workspace.create_whiteboard("Trip ideas");
        let mut place = |title: &str, x: f32| {
            workspace
                .create_on_whiteboard(board, DocumentKind::Page, title, CanvasPoint::new(x, 0.0))
                .unwrap()
        };
        let cards = [
            place("Kyoto", 0.0),
            place("Osaka", 300.0),
            place("Nara", 600.0),
        ];
        (workspace, board, cards)
    }

    #[test]
    fn collapsed_cards_become_page_blocks_in_the_order_of_the_cards() {
        let (mut workspace, board, [kyoto, osaka, nara]) = board();
        let new_page = workspace
            .collapse_cards_to_page(board, &[nara, osaka])
            .unwrap();
        assert_eq!(workspace.info(new_page).unwrap().children, [osaka, nara]);
        assert_eq!(workspace.info(osaka).unwrap().parent, Some(new_page));
        assert_eq!(workspace.info(board).unwrap().children, [kyoto, new_page]);
        let card = &workspace.whiteboard(board).unwrap().elements[1];
        assert_eq!(card.frame.origin, CanvasPoint::new(300.0, 0.0));
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn cards_of_another_board_or_named_twice_are_refused() {
        let (mut workspace, board, [kyoto, ..]) = board();
        let elsewhere = workspace.create_page("Elsewhere");
        assert_eq!(workspace.collapse_cards_to_page(board, &[]), None);
        assert_eq!(
            workspace.collapse_cards_to_page(board, &[kyoto, elsewhere]),
            None
        );
        assert_eq!(
            workspace.collapse_cards_to_page(board, &[kyoto, kyoto]),
            None
        );
        assert_eq!(workspace.info(board).unwrap().children.len(), 3);
    }

    #[test]
    fn one_undo_puts_back_the_collapsed_cards() {
        let (mut workspace, board, [kyoto, osaka, nara]) = board();
        let before = workspace.whiteboard(board).unwrap().clone();
        workspace.start_undo_step(caret_in(board), EditKind::Other);
        workspace
            .collapse_cards_to_page(board, &[kyoto, nara])
            .unwrap();

        workspace.undo(caret_in(board));
        assert_eq!(workspace.whiteboard(board), Some(&before));
        assert_eq!(workspace.info(nara).unwrap().parent, Some(board));
        assert_eq!(workspace.info(osaka).unwrap().parent, Some(board));
        assert_eq!(workspace.validate(), Ok(()));
    }
}
