//! Whiteboards in a workspace (ADR 0025): creating, opening and changing
//! them.
//!
//! A whiteboard lives in the same tree as pages and shares their rules:
//! its index entry is always in memory, its cards are loaded when it is
//! opened, and every change goes through [`Workspace::edit_whiteboard`],
//! which keeps the index in step, lets undo keep the whiteboard as it was,
//! and marks it as unsaved.

use super::{DocumentInfo, DocumentKind, Workspace};
use crate::block::BlockKind;
use crate::ids::DocumentId;
use crate::page::Page;
use crate::whiteboard::{CanvasPoint, Whiteboard};
use crate::workspace::StoreError;

impl Workspace {
    /// Creates an empty top-level whiteboard, listed last in the sidebar,
    /// and returns its id.
    ///
    /// In a read-only workspace nothing is created: the id returned
    /// belongs to no document, so every later call with it finds nothing.
    pub fn create_whiteboard(&mut self, title: impl Into<String>) -> DocumentId {
        let whiteboard = Whiteboard::new(title);
        let whiteboard_id = whiteboard.id;
        if self.is_read_only() {
            return whiteboard_id;
        }
        self.remember_root_documents_before_change();
        self.remember_before_change(whiteboard_id);
        self.root_documents.push(whiteboard_id);
        self.root_order_changed = true;
        self.add_loaded_whiteboard(whiteboard);
        whiteboard_id
    }

    /// Creates an empty document of `kind` (a page, a database or a
    /// whiteboard) on the whiteboard `whiteboard_id`, its card at
    /// `position` in front of the other cards, and returns its id.
    ///
    /// Returns `None`, and changes nothing, if `whiteboard_id` isn't a
    /// whiteboard of the tree (unknown, a page, or in the Bin) or if
    /// `position` isn't a point of the canvas.
    ///
    /// ```
    /// use atelier_core::{CanvasPoint, DocumentKind, Workspace};
    ///
    /// let mut workspace = Workspace::new();
    /// let board = workspace.create_whiteboard("Trip ideas");
    /// let books = workspace
    ///     .create_on_whiteboard(board, DocumentKind::Database, "Books", CanvasPoint::new(40.0, 0.0))
    ///     .unwrap();
    ///
    /// assert_eq!(workspace.info(board).unwrap().children, [books]);
    /// assert_eq!(workspace.info(books).unwrap().kind, DocumentKind::Database);
    /// ```
    pub fn create_on_whiteboard(
        &mut self,
        whiteboard_id: DocumentId,
        kind: DocumentKind,
        title: impl Into<String>,
        position: CanvasPoint,
    ) -> Option<DocumentId> {
        if self.is_read_only() {
            return None;
        }
        let is_whiteboard_of_the_tree = self.kind_of(whiteboard_id)
            == Some(DocumentKind::Whiteboard)
            && !self.is_in_trash(whiteboard_id);
        if !is_whiteboard_of_the_tree || !position.is_finite() {
            return None;
        }
        let parent = Some(whiteboard_id);
        let new_document = match kind {
            DocumentKind::Page => NewDocument::Page(Page::new(title)),
            DocumentKind::Database => NewDocument::Page(Page::new_database(title)),
            DocumentKind::Whiteboard => NewDocument::Whiteboard(Whiteboard::new(title)),
        };
        let document_id = new_document.id();
        self.edit_whiteboard(whiteboard_id, |whiteboard| {
            whiteboard.place_document_card(document_id, position);
        })?;
        self.remember_before_change(document_id);
        match new_document {
            NewDocument::Page(mut page) => {
                page.parent = parent;
                self.add_loaded_page(page);
            }
            NewDocument::Whiteboard(mut whiteboard) => {
                whiteboard.parent = parent;
                self.add_loaded_whiteboard(whiteboard);
            }
        }
        Some(document_id)
    }

    /// Creates an empty whiteboard as a sub-document of the page
    /// `parent_id`, at `block_index`, the way `/whiteboard` does: the page
    /// shows a link opening it (like [`Workspace::create_sub_page`]).
    /// Returns its id.
    ///
    /// Returns `None`, and changes nothing, if the parent isn't a page (a
    /// database's sub-documents are its rows).
    ///
    /// # Panics
    ///
    /// If `block_index` is past the last block of the parent.
    pub fn create_sub_whiteboard(
        &mut self,
        parent_id: DocumentId,
        block_index: usize,
        title: impl Into<String>,
    ) -> Option<DocumentId> {
        if self.is_read_only() {
            return None;
        }
        if self.kind_of(parent_id)? != DocumentKind::Page {
            return None;
        }
        let mut whiteboard = Whiteboard::new(title);
        whiteboard.parent = Some(parent_id);
        let whiteboard_id = whiteboard.id;
        self.edit_page(parent_id, |parent| {
            parent.place_page_block(
                block_index,
                BlockKind::Page {
                    page: whiteboard_id,
                },
            )
        })?;
        self.remember_before_change(whiteboard_id);
        self.add_loaded_whiteboard(whiteboard);
        Some(whiteboard_id)
    }

    /// Loads a whiteboard if needed, and returns it. Returns `None` if
    /// there is no such whiteboard (a page's id gives `None` too).
    ///
    /// The whiteboard joins the most recently used documents, so it stays
    /// loaded while the user works on it.
    pub fn open_whiteboard(&mut self, whiteboard_id: DocumentId) -> Option<&Whiteboard> {
        if !self.load(whiteboard_id) {
            return None;
        }
        self.loaded_whiteboards.get(&whiteboard_id)
    }

    /// A whiteboard that is already loaded, `None` otherwise. Like
    /// [`Workspace::page`], it never touches the store, so it can be called
    /// on every frame.
    pub fn whiteboard(&self, whiteboard_id: DocumentId) -> Option<&Whiteboard> {
        self.loaded_whiteboards.get(&whiteboard_id)
    }

    /// Changes a whiteboard: loads it if needed, runs `edit` on it, then
    /// updates the index from it (title, icon, sub-documents) and marks it
    /// as unsaved. Returns what `edit` returns, or `None` if there is no
    /// such whiteboard (or it can't be read).
    ///
    /// ```
    /// use atelier_core::Workspace;
    ///
    /// let mut workspace = Workspace::new();
    /// let board_id = workspace.create_whiteboard("Draft");
    ///
    /// workspace.edit_whiteboard(board_id, |board| board.title = "Ideas".into());
    ///
    /// assert_eq!(workspace.info(board_id).unwrap().title, "Ideas");
    /// ```
    pub fn edit_whiteboard<R>(
        &mut self,
        whiteboard_id: DocumentId,
        edit: impl FnOnce(&mut Whiteboard) -> R,
    ) -> Option<R> {
        if self.is_read_only() {
            return None;
        }
        if !self.load(whiteboard_id) {
            return None;
        }
        self.remember_before_change(whiteboard_id);
        let whiteboard = self.loaded_whiteboards.get_mut(&whiteboard_id)?;
        let edit_result = edit(whiteboard);
        let updated_info = DocumentInfo::of_whiteboard(whiteboard);
        self.index.insert(whiteboard_id, updated_info);
        self.mark_unsaved(whiteboard_id);
        Some(edit_result)
    }

    /// Renames a whiteboard. A title holds no line break: one typed or
    /// pasted becomes a space. Returns `None`, with nothing changed, if
    /// there is no such whiteboard.
    ///
    /// ```
    /// use atelier_core::Workspace;
    ///
    /// let mut workspace = Workspace::new();
    /// let board = workspace.create_whiteboard("");
    /// workspace.rename_whiteboard(board, "Trip\nideas");
    /// assert_eq!(workspace.info(board).unwrap().title, "Trip ideas");
    /// ```
    pub fn rename_whiteboard(&mut self, whiteboard_id: DocumentId, title: &str) -> Option<()> {
        if self.is_read_only() {
            return None;
        }
        let title: String = title
            .chars()
            .map(|character| match character {
                '\n' | '\r' => ' ',
                other => other,
            })
            .collect();
        self.edit_whiteboard(whiteboard_id, |whiteboard| whiteboard.title = title)
    }

    /// Adds a new whiteboard (or one brought back by undo) to the index and
    /// to the loaded whiteboards, as unsaved.
    pub(super) fn add_loaded_whiteboard(&mut self, whiteboard: Whiteboard) {
        let whiteboard_id = whiteboard.id;
        self.index
            .insert(whiteboard_id, DocumentInfo::of_whiteboard(&whiteboard));
        self.loaded_whiteboards.insert(whiteboard_id, whiteboard);
        self.mark_unsaved(whiteboard_id);
        self.mark_recently_used(whiteboard_id);
    }

    /// Reads a whiteboard from the store into the loaded whiteboards.
    /// Returns `false`, keeping the error, if the store can't give it back.
    pub(super) fn read_whiteboard(&mut self, whiteboard_id: DocumentId) -> bool {
        let whiteboard = match self.store.load_whiteboard(whiteboard_id) {
            Ok(Some(whiteboard)) if whiteboard.id == whiteboard_id => whiteboard,
            Ok(Some(other_whiteboard)) => {
                self.load_errors.push(StoreError::DamagedIndex(format!(
                    "whiteboard {} was saved under the id of whiteboard {}",
                    other_whiteboard.id.0, whiteboard_id.0
                )));
                return false;
            }
            Ok(None) => {
                self.load_errors.push(StoreError::DamagedIndex(format!(
                    "whiteboard {} is listed but its content is missing",
                    whiteboard_id.0
                )));
                return false;
            }
            Err(error) => {
                self.load_errors.push(error);
                return false;
            }
        };
        self.loaded_whiteboards.insert(whiteboard_id, whiteboard);
        true
    }
}

/// A document being created, before it joins the workspace.
enum NewDocument {
    /// A page or a database.
    Page(Page),
    /// A whiteboard.
    Whiteboard(Whiteboard),
}

impl NewDocument {
    fn id(&self) -> DocumentId {
        match self {
            NewDocument::Page(page) => page.id,
            NewDocument::Whiteboard(whiteboard) => whiteboard.id,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::caret::Caret;
    use crate::whiteboard::{CARD_SPACING, CanvasOffset, CanvasPoint};
    use crate::{
        DocumentId, DocumentKind, EditKind, PageCaret, PagePlace, SqlitePageStore, Workspace,
    };

    /// A top-level whiteboard "Board" holding a page "Kyoto" at (0, 0) and
    /// a database "Books" at (300, 100).
    fn board_with_cards() -> (Workspace, DocumentId, DocumentId, DocumentId) {
        let mut workspace = Workspace::new();
        let board = workspace.create_whiteboard("Board");
        let kyoto = workspace
            .create_on_whiteboard(board, DocumentKind::Page, "Kyoto", CanvasPoint::default())
            .unwrap();
        let books = workspace
            .create_on_whiteboard(
                board,
                DocumentKind::Database,
                "Books",
                CanvasPoint::new(300.0, 100.0),
            )
            .unwrap();
        (workspace, board, kyoto, books)
    }

    fn position_on(workspace: &Workspace, board: DocumentId, document: DocumentId) -> CanvasPoint {
        let whiteboard = workspace.whiteboard(board).unwrap();
        whiteboard.cards[whiteboard.card_of(document).unwrap()].position
    }

    /// Where the cursor "is" for undo: whiteboards have no cursor yet, so
    /// the tests use the start of the given document.
    fn caret_in(document: crate::DocumentId) -> PageCaret {
        PageCaret {
            page: document,
            caret: Caret::new(0, 0),
        }
    }

    #[test]
    fn a_new_whiteboard_is_listed_at_the_top_level_as_a_whiteboard() {
        let mut workspace = Workspace::new();
        let notes = workspace.create_page("Notes");
        let board = workspace.create_whiteboard("Trip ideas");

        assert_eq!(workspace.root_documents(), [notes, board]);
        let info = workspace.info(board).unwrap();
        assert_eq!(info.kind, DocumentKind::Whiteboard);
        assert_eq!(info.title, "Trip ideas");
        assert!(workspace.whiteboard(board).unwrap().cards.is_empty());
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_whiteboard_is_not_a_page_and_a_page_is_not_a_whiteboard() {
        let mut workspace = Workspace::new();
        let notes = workspace.create_page("Notes");
        let board = workspace.create_whiteboard("Trip ideas");

        assert!(workspace.open_page(board).is_none());
        assert!(workspace.edit_page(board, |_| ()).is_none());
        assert!(workspace.open_whiteboard(notes).is_none());
        assert!(workspace.edit_whiteboard(notes, |_| ()).is_none());
        assert!(workspace.take_load_errors().is_empty());
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn editing_a_whiteboard_updates_the_index() {
        let mut workspace = Workspace::new();
        let board = workspace.create_whiteboard("Draft");
        let kyoto = workspace.create_page("Kyoto");

        workspace.edit_whiteboard(board, |whiteboard| {
            whiteboard.title = "Trip ideas".into();
        });

        assert_eq!(workspace.info(board).unwrap().title, "Trip ideas");
        assert_eq!(workspace.documents_matching("trip"), [board]);
        assert!(workspace.info(kyoto).unwrap().children.is_empty());
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_saved_whiteboard_opens_again_from_the_database() {
        let store = SqlitePageStore::open_in_memory().unwrap();
        let mut workspace = Workspace::open(store).unwrap();
        let board = workspace.create_whiteboard("Trip ideas");
        workspace.save_changes().unwrap();
        assert!(!workspace.has_unsaved_changes());

        // Push the whiteboard out of memory with many other pages.
        for number in 0..40 {
            workspace.create_page(format!("Page {number}"));
        }
        workspace.save_changes().unwrap();
        assert!(!workspace.is_loaded(board));

        let reopened = workspace.open_whiteboard(board).unwrap();
        assert_eq!(reopened.title, "Trip ideas");
        assert!(workspace.is_loaded(board));
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn undo_removes_a_new_whiteboard_and_redo_brings_it_back() {
        let mut workspace = Workspace::new();
        let notes = workspace.create_page("Notes");
        workspace.start_undo_step(caret_in(notes), EditKind::Other);
        let board = workspace.create_whiteboard("Trip ideas");

        workspace.undo(caret_in(notes));
        assert!(workspace.info(board).is_none());
        assert_eq!(workspace.root_documents(), [notes]);
        assert_eq!(workspace.validate(), Ok(()));

        workspace.redo(caret_in(notes));
        assert_eq!(
            workspace.info(board).unwrap().kind,
            DocumentKind::Whiteboard
        );
        assert_eq!(workspace.root_documents(), [notes, board]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn undo_puts_back_a_whiteboard_as_it_was() {
        let mut workspace = Workspace::new();
        let board = workspace.create_whiteboard("Draft");
        workspace.start_undo_step(caret_in(board), EditKind::Other);
        workspace.edit_whiteboard(board, |whiteboard| {
            whiteboard.title = "Trip ideas".into();
        });

        workspace.undo(caret_in(board));

        assert_eq!(workspace.whiteboard(board).unwrap().title, "Draft");
        assert_eq!(workspace.info(board).unwrap().title, "Draft");
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn an_edit_that_changes_nothing_is_no_undo_step() {
        let mut workspace = Workspace::new();
        let board = workspace.create_whiteboard("Draft");
        workspace.save_changes().unwrap();
        workspace.start_undo_step(caret_in(board), EditKind::Other);
        workspace.edit_whiteboard(board, |whiteboard| {
            whiteboard.title = "Draft".into();
        });
        // The step closes on the next one, and is dropped: nothing changed.
        workspace.start_undo_step(caret_in(board), EditKind::Other);
        assert_eq!(workspace.undo(caret_in(board)), None);
    }

    #[test]
    fn a_whiteboard_with_a_card_for_a_missing_document_breaks_the_workspace() {
        let mut workspace = Workspace::new();
        let board = workspace.create_whiteboard("Trip ideas");
        let unknown = crate::DocumentId::new();
        workspace.edit_whiteboard(board, |whiteboard| {
            whiteboard.place_document_card(unknown, CanvasPoint::default());
        });
        assert_eq!(
            workspace.validate(),
            Err(crate::WorkspaceError::MissingDocument(unknown))
        );
    }

    #[test]
    fn pages_databases_and_whiteboards_are_created_on_a_board() {
        let (mut workspace, board, kyoto, books) = board_with_cards();
        let sketches = workspace
            .create_on_whiteboard(
                board,
                DocumentKind::Whiteboard,
                "Sketches",
                CanvasPoint::new(-80.0, 40.0),
            )
            .unwrap();

        assert_eq!(
            workspace.info(board).unwrap().children,
            [kyoto, books, sketches]
        );
        assert_eq!(workspace.info(kyoto).unwrap().kind, DocumentKind::Page);
        assert_eq!(workspace.info(books).unwrap().kind, DocumentKind::Database);
        assert_eq!(
            workspace.info(sketches).unwrap().kind,
            DocumentKind::Whiteboard
        );
        assert_eq!(workspace.info(books).unwrap().parent, Some(board));
        assert_eq!(
            position_on(&workspace, board, books),
            CanvasPoint::new(300.0, 100.0)
        );
        assert_eq!(workspace.ancestors(sketches), [board]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn nothing_is_created_on_a_page_a_trashed_board_or_off_the_canvas() {
        let (mut workspace, board, kyoto, _) = board_with_cards();
        let count = workspace.document_count();
        let on = |workspace: &mut Workspace, parent, position| {
            workspace.create_on_whiteboard(parent, DocumentKind::Page, "Nope", position)
        };
        assert!(on(&mut workspace, kyoto, CanvasPoint::default()).is_none());
        assert!(on(&mut workspace, board, CanvasPoint::new(f32::INFINITY, 0.0)).is_none());
        workspace.move_to_trash(board).unwrap();
        assert!(on(&mut workspace, board, CanvasPoint::default()).is_none());
        assert_eq!(workspace.document_count(), count);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn slash_whiteboard_links_a_new_board_from_a_page() {
        let mut workspace = Workspace::new();
        let notes = workspace.create_page("Notes");
        let board = workspace.create_sub_whiteboard(notes, 1, "Ideas").unwrap();

        assert_eq!(workspace.info(notes).unwrap().children, [board]);
        assert_eq!(workspace.info(board).unwrap().parent, Some(notes));
        assert_eq!(workspace.validate(), Ok(()));

        let books = workspace.create_database("Books");
        assert!(workspace.create_sub_whiteboard(books, 0, "Nope").is_none());
    }

    #[test]
    fn a_card_dragged_on_the_canvas_keeps_its_place_in_the_sidebar() {
        let (mut workspace, board, kyoto, books) = board_with_cards();
        assert!(workspace.move_whiteboard_card(board, kyoto, CanvasPoint::new(50.0, 60.0)));
        assert_eq!(
            position_on(&workspace, board, kyoto),
            CanvasPoint::new(50.0, 60.0)
        );
        assert_eq!(workspace.info(board).unwrap().children, [kyoto, books]);

        let elsewhere = workspace.create_page("Elsewhere");
        assert!(!workspace.move_whiteboard_card(board, elsewhere, CanvasPoint::default()));
        assert!(!workspace.move_whiteboard_card(board, kyoto, CanvasPoint::new(f32::NAN, 0.0)));
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn selected_cards_move_together_in_one_undo_step_and_keep_the_sidebar_order() {
        let (mut workspace, board, kyoto, books) = board_with_cards();
        workspace.start_undo_step(caret_in(board), EditKind::Other);
        let offset = CanvasOffset::new(-20.0, 35.0);
        assert!(workspace.move_whiteboard_cards(board, &[books, kyoto], offset));

        assert_eq!(
            position_on(&workspace, board, kyoto),
            CanvasPoint::new(-20.0, 35.0)
        );
        assert_eq!(
            position_on(&workspace, board, books),
            CanvasPoint::new(280.0, 135.0)
        );
        assert_eq!(workspace.info(board).unwrap().children, [kyoto, books]);
        assert_eq!(workspace.validate(), Ok(()));

        workspace.undo(caret_in(board));
        assert_eq!(
            position_on(&workspace, board, kyoto),
            CanvasPoint::default()
        );
        assert_eq!(
            position_on(&workspace, board, books),
            CanvasPoint::new(300.0, 100.0)
        );
    }

    #[test]
    fn a_card_listed_twice_moves_once() {
        let (mut workspace, board, kyoto, _) = board_with_cards();
        let offset = CanvasOffset::new(10.0, 10.0);
        assert!(workspace.move_whiteboard_cards(board, &[kyoto, kyoto], offset));
        assert_eq!(
            position_on(&workspace, board, kyoto),
            CanvasPoint::new(10.0, 10.0)
        );
    }

    #[test]
    fn moving_cards_changes_nothing_when_one_of_them_cannot_move() {
        let (mut workspace, board, kyoto, books) = board_with_cards();
        let elsewhere = workspace.create_page("Elsewhere");
        let offset = CanvasOffset::new(10.0, 10.0);

        assert!(!workspace.move_whiteboard_cards(board, &[kyoto, elsewhere], offset));
        assert!(!workspace.move_whiteboard_cards(board, &[], offset));
        let not_a_number = CanvasOffset::new(f32::NAN, 0.0);
        assert!(!workspace.move_whiteboard_cards(board, &[kyoto], not_a_number));
        // Fine for Kyoto, but Books would land beyond the largest number.
        workspace.move_whiteboard_card(board, books, CanvasPoint::new(f32::MAX, 0.0));
        let huge = CanvasOffset::new(f32::MAX, 0.0);
        assert!(!workspace.move_whiteboard_cards(board, &[kyoto, books], huge));

        assert_eq!(
            position_on(&workspace, board, kyoto),
            CanvasPoint::default()
        );
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_page_moved_onto_a_board_gets_a_card_at_the_free_position() {
        let (mut workspace, board, _, _) = board_with_cards();
        let notes = workspace.create_page("Notes");

        assert!(workspace.move_page(notes, PagePlace::Inside(board)));

        assert_eq!(workspace.info(notes).unwrap().parent, Some(board));
        assert_eq!(
            position_on(&workspace, board, notes),
            CanvasPoint::new(300.0 + CARD_SPACING, 100.0)
        );
        assert_eq!(workspace.info(board).unwrap().children.last(), Some(&notes));
        assert!(!workspace.root_documents().contains(&notes));
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_card_moved_in_the_sidebar_keeps_its_place_on_the_canvas() {
        let (mut workspace, board, kyoto, books) = board_with_cards();
        assert!(workspace.move_page(kyoto, PagePlace::After(books)));
        assert_eq!(workspace.info(board).unwrap().children, [books, kyoto]);
        assert_eq!(
            position_on(&workspace, board, kyoto),
            CanvasPoint::default()
        );
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn documents_move_between_boards_and_pages() {
        let (mut workspace, board, kyoto, _) = board_with_cards();
        let other_board = workspace.create_whiteboard("Other");
        let notes = workspace.create_page("Notes");

        assert!(workspace.move_page(kyoto, PagePlace::Inside(other_board)));
        assert_eq!(workspace.info(other_board).unwrap().children, [kyoto]);
        // The first board's coordinates mean nothing on the other one.
        assert_eq!(
            position_on(&workspace, other_board, kyoto),
            CanvasPoint::default()
        );

        assert!(workspace.move_page(kyoto, PagePlace::Inside(notes)));
        assert_eq!(workspace.info(notes).unwrap().children, [kyoto]);
        assert!(workspace.whiteboard(other_board).unwrap().cards.is_empty());

        assert!(workspace.move_page(board, PagePlace::Inside(notes)));
        assert_eq!(workspace.info(notes).unwrap().children, [kyoto, board]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_board_never_moves_inside_itself() {
        let (mut workspace, board, kyoto, _) = board_with_cards();
        assert!(!workspace.move_page(board, PagePlace::Inside(kyoto)));
        assert!(!workspace.move_page(board, PagePlace::Inside(board)));
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_board_goes_to_the_bin_with_its_cards_and_comes_back() {
        let (mut workspace, board, kyoto, books) = board_with_cards();

        workspace.move_to_trash(board).unwrap();
        assert!(workspace.root_documents().is_empty());
        assert_eq!(workspace.trash(), [board]);
        assert!(workspace.is_in_trash(kyoto) && workspace.is_in_trash(books));
        assert_eq!(workspace.validate(), Ok(()));

        assert_eq!(workspace.restore(board), Some(None));
        assert_eq!(workspace.root_documents(), [board]);
        assert_eq!(workspace.info(board).unwrap().children, [kyoto, books]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_page_trashed_from_a_board_comes_back_at_the_free_position() {
        let (mut workspace, board, kyoto, books) = board_with_cards();

        let deletion = workspace.move_to_trash(kyoto).unwrap();
        assert_eq!(deletion.parent, Some(board));
        assert_eq!(workspace.info(board).unwrap().children, [books]);

        assert_eq!(workspace.restore(kyoto), Some(Some(board)));
        assert_eq!(workspace.info(board).unwrap().children, [books, kyoto]);
        assert_eq!(
            position_on(&workspace, board, kyoto),
            CanvasPoint::new(300.0 + CARD_SPACING, 100.0)
        );
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn deleting_a_board_for_good_takes_its_branch_and_undo_brings_it_back() {
        let (mut workspace, board, kyoto, books) = board_with_cards();
        workspace.start_undo_step(caret_in(board), EditKind::Other);

        let deletion = workspace.delete_page(board).unwrap();

        assert_eq!(deletion.deleted_documents, [board, kyoto, books]);
        assert_eq!(workspace.document_count(), 0);
        assert_eq!(workspace.validate(), Ok(()));

        workspace.undo(caret_in(board));
        assert_eq!(workspace.root_documents(), [board]);
        assert_eq!(workspace.info(board).unwrap().children, [kyoto, books]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_copied_board_holds_copies_of_its_documents_at_the_same_places() {
        let (mut workspace, board, kyoto, books) = board_with_cards();

        let copy = workspace.copy_page(board, PagePlace::After(board)).unwrap();

        assert_eq!(workspace.root_documents(), [board, copy]);
        assert_eq!(workspace.info(copy).unwrap().title, "Board (copy)");
        let copied_children = workspace.info(copy).unwrap().children.clone();
        assert_eq!(copied_children.len(), 2);
        assert!(!copied_children.contains(&kyoto) && !copied_children.contains(&books));
        assert_eq!(workspace.info(copied_children[0]).unwrap().title, "Kyoto");
        assert_eq!(
            position_on(&workspace, copy, copied_children[1]),
            CanvasPoint::new(300.0, 100.0)
        );
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_board_and_its_cards_open_again_from_the_database() {
        let mut workspace = Workspace::open(SqlitePageStore::open_in_memory().unwrap()).unwrap();
        let board = workspace.create_whiteboard("Board");
        let kyoto = workspace
            .create_on_whiteboard(
                board,
                DocumentKind::Page,
                "Kyoto",
                CanvasPoint::new(5.0, 6.0),
            )
            .unwrap();
        let books = workspace
            .create_on_whiteboard(
                board,
                DocumentKind::Database,
                "Books",
                CanvasPoint::default(),
            )
            .unwrap();
        workspace.move_page(kyoto, PagePlace::After(books));
        workspace.save_changes().unwrap();
        for number in 0..40 {
            workspace.create_page(format!("Page {number}"));
        }
        workspace.save_changes().unwrap();
        assert!(!workspace.is_loaded(board));

        assert_eq!(workspace.info(board).unwrap().children, [books, kyoto]);
        let reopened = workspace.open_whiteboard(board).unwrap();
        assert_eq!(reopened.sub_documents(), [books, kyoto]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn no_sub_page_is_created_in_a_database_or_a_whiteboard() {
        let (mut workspace, board, _, books) = board_with_cards();
        let count = workspace.document_count();
        assert!(workspace.create_sub_page(books, 0, "Nope").is_none());
        assert!(workspace.create_sub_page(board, 0, "Nope").is_none());
        assert_eq!(workspace.document_count(), count);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_board_is_renamed_without_line_breaks() {
        let mut workspace = Workspace::new();
        let board = workspace.create_whiteboard("");
        workspace.rename_whiteboard(board, "Trip\r\nideas").unwrap();
        assert_eq!(workspace.whiteboard(board).unwrap().title, "Trip  ideas");
        let notes = workspace.create_page("Notes");
        assert!(workspace.rename_whiteboard(notes, "Nope").is_none());
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn the_icon_of_any_document_is_set_the_same_way() {
        let (mut workspace, board, kyoto, books) = board_with_cards();
        let icon = Some(crate::PageIcon::emoji("🗺️"));
        for document in [board, kyoto, books] {
            workspace.set_document_icon(document, icon.clone()).unwrap();
            assert_eq!(workspace.info(document).unwrap().icon, icon);
        }
        assert_eq!(workspace.whiteboard(board).unwrap().icon, icon);
        assert_eq!(workspace.validate(), Ok(()));
    }
}
