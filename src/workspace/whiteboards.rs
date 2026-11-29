//! Whiteboards in a workspace (ADR 0025): creating, opening and changing
//! them.
//!
//! A whiteboard lives in the same tree as pages and shares their rules:
//! its index entry is always in memory, its cards are loaded when it is
//! opened, and every change goes through [`Workspace::edit_whiteboard`],
//! which keeps the index in step, lets undo keep the whiteboard as it was,
//! and marks it as unsaved.

use super::{DocumentInfo, Workspace};
use crate::ids::DocumentId;
use crate::whiteboard::Whiteboard;
use crate::workspace::StoreError;

impl Workspace {
    /// Creates an empty top-level whiteboard, listed last in the sidebar,
    /// and returns its id.
    pub fn create_whiteboard(&mut self, title: impl Into<String>) -> DocumentId {
        let whiteboard = Whiteboard::new(title);
        let whiteboard_id = whiteboard.id;
        self.remember_root_documents_before_change();
        self.remember_before_change(whiteboard_id);
        self.root_documents.push(whiteboard_id);
        self.root_order_changed = true;
        self.add_loaded_whiteboard(whiteboard);
        whiteboard_id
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

#[cfg(test)]
mod tests {
    use crate::caret::Caret;
    use crate::whiteboard::CanvasPoint;
    use crate::{DocumentKind, EditKind, PageCaret, SqlitePageStore, Workspace};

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
}
