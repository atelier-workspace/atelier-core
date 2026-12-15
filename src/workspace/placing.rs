//! Placing a document in another one, at a precise spot: what a document
//! dragged from the sidebar's tree and dropped on the open document does
//! (ADR 0029).
//!
//! - **In a page**: it becomes a page block at a given place among the
//!   blocks (not only next to the other sub-documents, as in the tree).
//! - **On a whiteboard**: its card lands at a given point of the canvas.
//! - **In a database**: a page becomes the database's last row, its cells
//!   empty. Only a page can be a row: a database or a whiteboard can't.
//!
//! The rules shared with [`Workspace::move_page`] hold: nothing goes inside
//! itself or one of its sub-documents, nothing in the Bin moves, and a
//! database row stays in its database. Like every change, each placement
//! joins the open undo step.

use super::links::ParentLink;
use super::{DocumentKind, PagePlace, Workspace};
use crate::ids::DocumentId;
use crate::page::BlockPlace;
use crate::whiteboard::CanvasPoint;

impl Workspace {
    /// Whether `document_id` can be placed in `new_parent`, whatever the
    /// spot: both exist and are outside the Bin, the new parent is neither
    /// the document nor one of its sub-documents, and the document isn't a
    /// database row.
    fn can_adopt(&self, document_id: DocumentId, new_parent: DocumentId) -> bool {
        let Some(document) = self.info(document_id) else {
            return false;
        };
        let is_row = document
            .parent
            .is_some_and(|parent| self.kind_of(parent) == Some(DocumentKind::Database));
        self.info(new_parent).is_some()
            && !is_row
            && !self.is_in_trash(document_id)
            && !self.is_in_trash(new_parent)
            && new_parent != document_id
            && !self.ancestors(new_parent).contains(&document_id)
    }

    /// Whether [`Workspace::move_page_into_page`] would accept `document_id`
    /// in the page `parent_page` (at any place among its blocks).
    pub fn can_move_page_into_page(
        &self,
        document_id: DocumentId,
        parent_page: DocumentId,
    ) -> bool {
        self.kind_of(parent_page) == Some(DocumentKind::Page)
            && self.can_adopt(document_id, parent_page)
    }

    /// Moves a document, with its sub-documents, into the page
    /// `parent_page`, its page block at `place` (indexes of the page before
    /// the move; the depth is brought within what the page allows there,
    /// like a dragged block). A document already in that page only has its
    /// page block moved. Returns whether it moved; when it didn't, nothing
    /// changed.
    ///
    /// ```
    /// use atelier_core::{BlockPlace, Workspace};
    ///
    /// let mut workspace = Workspace::new();
    /// let trip = workspace.create_page("Trip");
    /// let notes = workspace.create_page("Notes");
    /// workspace.edit_page(trip, |page| {
    ///     page.blocks[1].text = "Day one".to_string();
    /// });
    /// // Right under the title, above "Day one".
    /// let place = BlockPlace { before: 1, depth: 0 };
    /// assert!(workspace.move_page_into_page(notes, trip, place));
    /// let blocks = &workspace.page(trip).unwrap().blocks;
    /// assert_eq!(blocks[1].kind.linked_page(), Some(notes));
    /// assert_eq!(blocks[2].text, "Day one");
    /// ```
    pub fn move_page_into_page(
        &mut self,
        document_id: DocumentId,
        parent_page: DocumentId,
        place: BlockPlace,
    ) -> bool {
        if self.is_read_only() {
            return false;
        }
        if !self.can_move_page_into_page(document_id, parent_page) || !self.load(parent_page) {
            return false;
        }
        let block_count = self.page(parent_page).map_or(0, |page| page.blocks.len());
        if place.before == 0 || place.before > block_count {
            return false;
        }
        let already_there = self
            .info(document_id)
            .is_some_and(|info| info.parent == Some(parent_page));
        // Arriving, the page block goes last: the indexes of `place` still
        // hold, and it then moves to its place like a dragged block.
        if !already_there && !self.move_page(document_id, PagePlace::Inside(parent_page)) {
            return false;
        }
        let moved = self
            .edit_page(parent_page, |page| {
                let block_index = page.page_block_index(document_id)?;
                page.move_blocks(block_index..block_index + 1, place)
            })
            .flatten()
            .is_some();
        moved || !already_there
    }

    /// Whether [`Workspace::move_page_onto_whiteboard`] would accept
    /// `document_id` on the whiteboard `whiteboard_id`.
    pub fn can_move_page_onto_whiteboard(
        &self,
        document_id: DocumentId,
        whiteboard_id: DocumentId,
    ) -> bool {
        self.kind_of(whiteboard_id) == Some(DocumentKind::Whiteboard)
            && self.can_adopt(document_id, whiteboard_id)
    }

    /// Moves a document, with its sub-documents, onto the whiteboard
    /// `whiteboard_id`, its card's corner at `position`. A document already
    /// on that board only has its card moved. Returns whether it moved;
    /// when it didn't, nothing changed.
    ///
    /// ```
    /// use atelier_core::{CanvasPoint, Workspace};
    ///
    /// let mut workspace = Workspace::new();
    /// let board = workspace.create_whiteboard("Trip ideas");
    /// let kyoto = workspace.create_page("Kyoto");
    /// let spot = CanvasPoint::new(200.0, 80.0);
    /// assert!(workspace.move_page_onto_whiteboard(kyoto, board, spot));
    /// assert_eq!(workspace.whiteboard(board).unwrap().elements[0].frame.origin, spot);
    /// ```
    pub fn move_page_onto_whiteboard(
        &mut self,
        document_id: DocumentId,
        whiteboard_id: DocumentId,
        position: CanvasPoint,
    ) -> bool {
        if self.is_read_only() {
            return false;
        }
        if !position.is_finite() || !self.can_move_page_onto_whiteboard(document_id, whiteboard_id)
        {
            return false;
        }
        let already_there = self
            .info(document_id)
            .is_some_and(|info| info.parent == Some(whiteboard_id));
        if !already_there && !self.move_page(document_id, PagePlace::Inside(whiteboard_id)) {
            return false;
        }
        self.move_whiteboard_card(whiteboard_id, document_id, position) || !already_there
    }

    /// Whether [`Workspace::move_page_into_database`] would make `page_id`
    /// a row of `database_id`: a page (not a database or a whiteboard)
    /// that isn't a row yet.
    pub fn can_move_page_into_database(
        &self,
        page_id: DocumentId,
        database_id: DocumentId,
    ) -> bool {
        self.kind_of(page_id) == Some(DocumentKind::Page)
            && self.kind_of(database_id) == Some(DocumentKind::Database)
            && self.can_adopt(page_id, database_id)
    }

    /// Makes a page, with its sub-documents, the last row of the database
    /// `database_id`: it leaves its parent and keeps its blocks. Its values
    /// are adapted to the database, as for any page entering one
    /// (`DataSource::adopt`, ADR 0008): a value it kept from a database it
    /// was in fills the property with the same name, the other cells are
    /// empty. Returns whether it moved; when it didn't
    /// (see [`Workspace::can_move_page_into_database`], or a document that
    /// can't be read), nothing changed.
    ///
    /// ```
    /// use atelier_core::Workspace;
    ///
    /// let mut workspace = Workspace::new();
    /// let books = workspace.create_database("Books");
    /// let dune = workspace.create_page("Dune");
    /// assert!(workspace.move_page_into_database(dune, books));
    /// assert_eq!(workspace.info(books).unwrap().children, [dune]);
    /// assert!(workspace.root_documents().iter().all(|&root| root != dune));
    /// ```
    pub fn move_page_into_database(
        &mut self,
        page_id: DocumentId,
        database_id: DocumentId,
    ) -> bool {
        if self.is_read_only() {
            return false;
        }
        if !self.can_move_page_into_database(page_id, database_id) {
            return false;
        }
        let old_parent = self.info(page_id).and_then(|info| info.parent);
        // A document that can't be read must fail here, before anything
        // moved.
        let readable = [Some(page_id), old_parent, Some(database_id)]
            .into_iter()
            .flatten()
            .all(|document_id| self.load(document_id));
        if !readable {
            return false;
        }
        // The values of a database's rows may all be in memory: the new
        // row, loaded, keeps it so.
        self.keeping_all_values(database_id, |workspace| {
            let link: Option<ParentLink> = match old_parent {
                Some(parent_id) => workspace.take_link(parent_id, page_id),
                None => {
                    workspace.take_from_top_level(page_id);
                    None
                }
            };
            // A row is listed by the database alone: the link it had goes.
            drop(link);
            workspace.set_parent(page_id, Some(database_id));
            // The page's values and the database are in two documents: the
            // values leave the page while the database adopts them.
            let mut values = workspace
                .edit_page(page_id, |page| std::mem::take(&mut page.properties))
                .unwrap_or_default();
            workspace.edit_page(database_id, |database_page| {
                if let Some(database) = &mut database_page.database {
                    database.source_mut().adopt(&mut values);
                    database.source_mut().add_row(page_id);
                }
            });
            workspace.edit_page(page_id, |page| page.properties = values);
        });
        self.revision += 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::{Block, BlockKind};
    use crate::caret::Caret;
    use crate::workspace::{EditKind, PageCaret};

    fn caret_in(page: DocumentId) -> PageCaret {
        PageCaret {
            page,
            caret: Caret::new(0, 0),
        }
    }

    /// A page "Trip" holding "a", the sub-page "Kyoto", then "b"; a
    /// top-level page "Notes".
    fn trip_and_notes() -> (Workspace, DocumentId, DocumentId, DocumentId) {
        let mut workspace = Workspace::new();
        let trip = workspace.create_page("Trip");
        let notes = workspace.create_page("Notes");
        workspace.edit_page(trip, |page| {
            page.blocks.truncate(1);
            page.blocks.push(Block::new(BlockKind::Paragraph, "a"));
        });
        let kyoto = workspace.create_sub_page(trip, 1, "Kyoto").unwrap();
        workspace.edit_page(trip, |page| {
            page.blocks.push(Block::new(BlockKind::Paragraph, "b"));
        });
        (workspace, trip, notes, kyoto)
    }

    fn texts_and_links(workspace: &Workspace, page: DocumentId) -> Vec<String> {
        workspace.page(page).unwrap().blocks[1..]
            .iter()
            .map(|block| match block.kind.linked_page() {
                Some(linked) => format!("[{}]", workspace.info(linked).unwrap().title),
                None => block.text.clone(),
            })
            .collect()
    }

    #[test]
    fn a_page_lands_between_the_blocks_of_another_page() {
        let (mut workspace, trip, notes, _) = trip_and_notes();
        let between_a_and_kyoto = BlockPlace {
            before: 2,
            depth: 0,
        };
        assert!(workspace.move_page_into_page(notes, trip, between_a_and_kyoto));
        assert_eq!(
            texts_and_links(&workspace, trip),
            ["a", "[Notes]", "[Kyoto]", "b"]
        );
        assert_eq!(workspace.info(notes).unwrap().parent, Some(trip));
        assert_eq!(workspace.root_documents(), [trip]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_sub_page_already_there_only_has_its_block_moved() {
        let (mut workspace, trip, _, kyoto) = trip_and_notes();
        let at_the_end = BlockPlace {
            before: 4,
            depth: 0,
        };
        assert!(workspace.move_page_into_page(kyoto, trip, at_the_end));
        assert_eq!(texts_and_links(&workspace, trip), ["a", "b", "[Kyoto]"]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_page_never_goes_into_itself_or_its_sub_pages() {
        let (mut workspace, trip, _, kyoto) = trip_and_notes();
        let place = BlockPlace {
            before: 1,
            depth: 0,
        };
        assert!(!workspace.move_page_into_page(trip, trip, place));
        assert!(!workspace.move_page_into_page(trip, kyoto, place));
        assert_eq!(texts_and_links(&workspace, trip), ["a", "[Kyoto]", "b"]);
    }

    #[test]
    fn nothing_goes_above_the_title_or_past_the_end() {
        let (mut workspace, trip, notes, _) = trip_and_notes();
        for before in [0, 5] {
            let place = BlockPlace { before, depth: 0 };
            assert!(!workspace.move_page_into_page(notes, trip, place));
        }
        assert_eq!(workspace.info(notes).unwrap().parent, None);
    }

    #[test]
    fn one_undo_puts_a_placed_page_back() {
        let (mut workspace, trip, notes, _) = trip_and_notes();
        workspace.start_undo_step(caret_in(trip), EditKind::Other);
        let place = BlockPlace {
            before: 1,
            depth: 0,
        };
        assert!(workspace.move_page_into_page(notes, trip, place));
        workspace.undo(caret_in(trip));
        assert_eq!(workspace.root_documents(), [trip, notes]);
        assert_eq!(texts_and_links(&workspace, trip), ["a", "[Kyoto]", "b"]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_page_lands_on_a_whiteboard_where_it_is_dropped() {
        let (mut workspace, trip, _, kyoto) = trip_and_notes();
        let board = workspace.create_whiteboard("Ideas");
        let spot = CanvasPoint::new(300., 120.);
        assert!(workspace.move_page_onto_whiteboard(kyoto, board, spot));
        assert_eq!(
            workspace.whiteboard(board).unwrap().elements[0]
                .frame
                .origin,
            spot
        );
        assert_eq!(texts_and_links(&workspace, trip), ["a", "b"]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_whiteboard_is_never_placed_on_itself() {
        let mut workspace = Workspace::new();
        let board = workspace.create_whiteboard("Ideas");
        let spot = CanvasPoint::new(0., 0.);
        assert!(!workspace.move_page_onto_whiteboard(board, board, spot));
    }

    #[test]
    fn a_page_becomes_the_last_row_of_a_database() {
        let (mut workspace, trip, _, kyoto) = trip_and_notes();
        let cities = workspace.create_database("Cities");
        let paris = workspace.add_database_row(cities, "Paris").unwrap();
        workspace.create_sub_page(kyoto, 1, "Temples").unwrap();
        assert!(workspace.move_page_into_database(kyoto, cities));
        assert_eq!(workspace.info(cities).unwrap().children, [paris, kyoto]);
        assert_eq!(workspace.info(kyoto).unwrap().parent, Some(cities));
        assert_eq!(
            workspace.info(kyoto).unwrap().children.len(),
            1,
            "its sub-pages come along"
        );
        assert_eq!(texts_and_links(&workspace, trip), ["a", "b"]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_page_that_was_a_row_finds_its_values_again() {
        let mut workspace = Workspace::new();
        let countries = workspace.create_database("Countries");
        let cities = workspace.create_database("Cities");
        let old_country = workspace
            .add_property(countries, "Country", crate::PropertyType::Text)
            .unwrap();
        let country = workspace
            .add_property(cities, "Country", crate::PropertyType::Text)
            .unwrap();
        let paris = workspace.add_database_row(countries, "Paris").unwrap();
        let france = crate::PropertyValue::Text("France".into());
        workspace
            .set_property_value(paris, old_country, france.clone())
            .unwrap();
        // The page leaves its database (deleting a database will do it),
        // keeping its values, hidden.
        workspace.take_link(countries, paris);
        workspace.set_parent(paris, None);
        workspace.attach_at_top_level(paris, None);

        assert!(workspace.move_page_into_database(paris, cities));
        workspace.open_database(cities);
        let values = workspace.property_values(paris).unwrap();
        let source = workspace.database(cities).unwrap().source();
        let shown = source.visible_value(values, country);
        assert_eq!(shown, Some(&france));
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn only_a_page_outside_any_database_becomes_a_row() {
        let mut workspace = Workspace::new();
        let cities = workspace.create_database("Cities");
        let books = workspace.create_database("Books");
        let board = workspace.create_whiteboard("Ideas");
        let paris = workspace.add_database_row(cities, "Paris").unwrap();
        assert!(
            !workspace.move_page_into_database(books, cities),
            "a database"
        );
        assert!(
            !workspace.move_page_into_database(board, cities),
            "a whiteboard"
        );
        assert!(!workspace.move_page_into_database(paris, books), "a row");
        assert!(!workspace.move_page_into_database(paris, cities), "a row");
    }

    #[test]
    fn a_page_never_becomes_a_row_of_its_own_sub_database() {
        let mut workspace = Workspace::new();
        let trip = workspace.create_page("Trip");
        let cities = workspace.create_sub_database(trip, 1, "Cities").unwrap();
        assert!(!workspace.move_page_into_database(trip, cities));
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn one_undo_turns_a_new_row_back_into_a_page() {
        let (mut workspace, trip, notes, _) = trip_and_notes();
        let cities = workspace.create_database("Cities");
        workspace.start_undo_step(caret_in(notes), EditKind::Other);
        assert!(workspace.move_page_into_database(notes, cities));
        workspace.undo(caret_in(notes));
        assert_eq!(workspace.root_documents(), [trip, notes, cities]);
        assert_eq!(workspace.info(cities).unwrap().children, []);
        assert_eq!(workspace.validate(), Ok(()));
    }
}
