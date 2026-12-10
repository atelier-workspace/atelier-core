//! Favourite documents (ADR 0061): the documents the user keeps at hand,
//! shown in the app's sidebar in a list of their own, above the others.
//!
//! The favourites are an ordered list of document ids, kept in the
//! workspace's encrypted database (a `meta` row, see `storage::sqlite`).
//! Like the workspace's name, they are saved like an edit and are not a
//! step of undo.
//!
//! A favourite in the Bin is hidden, not forgotten: restoring the document
//! brings it back at its place in the list. A document deleted for good
//! leaves the list when the workspace is saved.

use super::Workspace;
use crate::ids::DocumentId;

impl Workspace {
    /// The favourite documents, in the user's order. Documents in the Bin
    /// (or inside a document in the Bin) are left out until they are
    /// restored.
    ///
    /// ```
    /// use atelier_core::Workspace;
    ///
    /// let mut workspace = Workspace::new();
    /// let notes = workspace.create_page("Notes");
    /// workspace.add_to_favourites(notes);
    /// assert_eq!(workspace.favourites(), vec![notes]);
    /// ```
    pub fn favourites(&self) -> Vec<DocumentId> {
        self.favourites
            .iter()
            .copied()
            .filter(|&document_id| self.is_shown_as_favourite(document_id))
            .collect()
    }

    /// Whether `document_id` is a favourite the sidebar shows: in the list,
    /// an existing document, and not in the Bin.
    pub fn is_favourite(&self, document_id: DocumentId) -> bool {
        self.favourites.contains(&document_id) && self.is_shown_as_favourite(document_id)
    }

    /// Adds `document_id` at the end of the favourites. Returns whether it
    /// was added: a document that doesn't exist, is in the Bin, or is a
    /// favourite already is not, and neither is anything in a read-only
    /// workspace. Saved with the next [`Workspace::save_changes`]; not a
    /// step of undo.
    pub fn add_to_favourites(&mut self, document_id: DocumentId) -> bool {
        let at_the_end = self.favourites().len();
        self.add_to_favourites_at(document_id, at_the_end)
    }

    /// Adds `document_id` to the favourites before the one at `index` in
    /// the list that [`Workspace::favourites`] gives now (at the end if
    /// `index` is past it), for a document dropped between two favourites.
    /// A favourite already there moves instead
    /// ([`Workspace::move_favourite`]).
    /// Returns whether the list changed; refused like
    /// [`Workspace::add_to_favourites`].
    pub fn add_to_favourites_at(&mut self, document_id: DocumentId, index: usize) -> bool {
        if self.is_read_only() || self.info(document_id).is_none() || self.is_in_trash(document_id)
        {
            return false;
        }
        if self.favourites.contains(&document_id) {
            return self.move_favourite(document_id, index);
        }
        let next_shown = self.favourites().get(index).copied();
        self.insert_favourite_before(document_id, next_shown);
        self.mark_favourites_changed();
        true
    }

    /// Takes `document_id` out of the favourites; the document itself
    /// stays where it is. Returns whether it was a favourite (always
    /// `false` in a read-only workspace).
    pub fn remove_from_favourites(&mut self, document_id: DocumentId) -> bool {
        if self.is_read_only() {
            return false;
        }
        let count_before = self.favourites.len();
        self.favourites
            .retain(|&favourite_id| favourite_id != document_id);
        if self.favourites.len() == count_before {
            return false;
        }
        self.mark_favourites_changed();
        true
    }

    /// Moves the favourite `document_id` before the one at `index` in the
    /// list that [`Workspace::favourites`] gives now (to the end if `index`
    /// is past it): the place a line between two favourites shows while
    /// one is dragged. Returns whether the list changed: `false` for a
    /// document that isn't a shown favourite, for the place it already
    /// has, and in a read-only workspace.
    ///
    /// ```
    /// use atelier_core::Workspace;
    ///
    /// let mut workspace = Workspace::new();
    /// let [first, second, third] = ["A", "B", "C"].map(|title| workspace.create_page(title));
    /// for document in [first, second, third] {
    ///     workspace.add_to_favourites(document);
    /// }
    /// workspace.move_favourite(first, 2); // before "C"
    /// assert_eq!(workspace.favourites(), vec![second, first, third]);
    /// ```
    pub fn move_favourite(&mut self, document_id: DocumentId, index: usize) -> bool {
        if self.is_read_only() || !self.is_favourite(document_id) {
            return false;
        }
        let next_shown = self.favourites().get(index).copied();
        if next_shown == Some(document_id) {
            return false;
        }
        let order_before = self.favourites.clone();
        self.favourites
            .retain(|&favourite_id| favourite_id != document_id);
        self.insert_favourite_before(document_id, next_shown);
        if self.favourites == order_before {
            return false;
        }
        self.mark_favourites_changed();
        true
    }

    /// The favourites to save: the whole list, those in the Bin included,
    /// without the documents that no longer exist.
    pub(super) fn favourites_to_save(&self) -> Vec<DocumentId> {
        self.favourites
            .iter()
            .copied()
            .filter(|document_id| self.info(*document_id).is_some())
            .collect()
    }

    /// Whether a favourite in the list is shown: the document exists and
    /// isn't in the Bin.
    fn is_shown_as_favourite(&self, document_id: DocumentId) -> bool {
        self.info(document_id).is_some() && !self.is_in_trash(document_id)
    }

    /// Puts `document_id` (not in the list) before the favourite
    /// `next_shown`, or at the very end when it is `None`. Hidden
    /// favourites (in the Bin) keep their place among the others.
    fn insert_favourite_before(&mut self, document_id: DocumentId, next_shown: Option<DocumentId>) {
        let position = next_shown
            .and_then(|next_id| {
                self.favourites
                    .iter()
                    .position(|&favourite_id| favourite_id == next_id)
            })
            .unwrap_or(self.favourites.len());
        self.favourites.insert(position, document_id);
    }

    /// Records that the list changed, for the next save and the app's
    /// autosave.
    fn mark_favourites_changed(&mut self) {
        self.favourites_changed = true;
        self.revision += 1;
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use crate::caret::Caret;
    use crate::ids::DocumentId;
    use crate::storage::SqlitePageStore;
    use crate::workspace::{MemoryPageStore, PageCaret, Workspace};

    /// A workspace with three top-level pages, "A", "B" and "C".
    fn three_pages() -> (Workspace, DocumentId, DocumentId, DocumentId) {
        let mut workspace = Workspace::new();
        let first = workspace.create_page("A");
        let second = workspace.create_page("B");
        let third = workspace.create_page("C");
        (workspace, first, second, third)
    }

    #[test]
    fn a_new_workspace_has_no_favourites() {
        assert!(Workspace::new().favourites().is_empty());
    }

    #[test]
    fn favourites_are_listed_in_the_order_they_were_added() {
        let (mut workspace, first, second, third) = three_pages();
        assert!(workspace.add_to_favourites(third));
        assert!(workspace.add_to_favourites(first));
        assert_eq!(workspace.favourites(), vec![third, first]);
        assert!(workspace.is_favourite(first));
        assert!(!workspace.is_favourite(second));
    }

    #[test]
    fn a_favourite_is_added_only_once() {
        let (mut workspace, first, _, _) = three_pages();
        assert!(workspace.add_to_favourites(first));
        assert!(!workspace.add_to_favourites(first));
        assert_eq!(workspace.favourites(), vec![first]);
    }

    #[test]
    fn databases_whiteboards_and_sub_pages_can_be_favourites() {
        let mut workspace = Workspace::new();
        let books = workspace.create_database("Books");
        let board = workspace.create_whiteboard("Plans");
        let parent = workspace.create_page("Parent");
        let child = workspace.create_sub_page(parent, 1, "Child").unwrap();
        for document in [books, board, child] {
            assert!(workspace.add_to_favourites(document));
        }
        assert_eq!(workspace.favourites(), vec![books, board, child]);
    }

    #[test]
    fn a_document_that_does_not_exist_is_refused() {
        let mut workspace = Workspace::new();
        assert!(!workspace.add_to_favourites(DocumentId::new()));
        assert!(workspace.favourites().is_empty());
    }

    #[test]
    fn removing_a_favourite_leaves_the_document_where_it_is() {
        let (mut workspace, first, second, _) = three_pages();
        workspace.add_to_favourites(first);
        workspace.add_to_favourites(second);
        assert!(workspace.remove_from_favourites(first));
        assert!(!workspace.remove_from_favourites(first), "not any more");
        assert_eq!(workspace.favourites(), vec![second]);
        assert!(workspace.info(first).is_some());
    }

    #[test]
    fn a_favourite_moves_to_another_place() {
        let (mut workspace, first, second, third) = three_pages();
        for document in [first, second, third] {
            workspace.add_to_favourites(document);
        }
        assert!(workspace.move_favourite(third, 0));
        assert_eq!(workspace.favourites(), vec![third, first, second]);
        assert!(workspace.move_favourite(third, 99), "past the end: last");
        assert_eq!(workspace.favourites(), vec![first, second, third]);
        assert!(!workspace.move_favourite(third, 2), "already there");
        assert!(!workspace.move_favourite(first, 1), "right before the next");
        assert!(workspace.move_favourite(first, 2), "before the third");
        assert_eq!(workspace.favourites(), vec![second, first, third]);
    }

    #[test]
    fn a_document_dropped_between_two_favourites_lands_there() {
        let (mut workspace, first, second, third) = three_pages();
        workspace.add_to_favourites(first);
        workspace.add_to_favourites(second);
        assert!(workspace.add_to_favourites_at(third, 1));
        assert_eq!(workspace.favourites(), vec![first, third, second]);
        assert!(
            workspace.add_to_favourites_at(second, 0),
            "already one: moved"
        );
        assert_eq!(workspace.favourites(), vec![second, first, third]);
    }

    #[test]
    fn a_favourite_in_the_bin_is_hidden_then_back_at_its_place() {
        let (mut workspace, first, second, third) = three_pages();
        for document in [first, second, third] {
            workspace.add_to_favourites(document);
        }
        workspace.move_to_trash(second).unwrap();
        assert_eq!(workspace.favourites(), vec![first, third]);
        assert!(!workspace.is_favourite(second));
        assert!(!workspace.add_to_favourites(second), "in the Bin");

        workspace.restore(second).unwrap();
        assert_eq!(workspace.favourites(), vec![first, second, third]);
    }

    #[test]
    fn a_sub_page_of_a_page_in_the_bin_is_hidden_too() {
        let mut workspace = Workspace::new();
        let parent = workspace.create_page("Parent");
        let child = workspace.create_sub_page(parent, 1, "Child").unwrap();
        workspace.add_to_favourites(child);
        workspace.move_to_trash(parent).unwrap();
        assert!(workspace.favourites().is_empty());
        workspace.restore(parent).unwrap();
        assert_eq!(workspace.favourites(), vec![child]);
    }

    #[test]
    fn moving_keeps_a_hidden_favourite_at_its_place() {
        let (mut workspace, first, second, third) = three_pages();
        for document in [first, second, third] {
            workspace.add_to_favourites(document);
        }
        workspace.move_to_trash(second).unwrap();
        // Shown: first, third. Third goes first.
        workspace.move_favourite(third, 0);
        workspace.restore(second).unwrap();
        assert_eq!(workspace.favourites(), vec![third, first, second]);
    }

    #[test]
    fn a_favourite_deleted_for_good_is_gone_after_saving() {
        let mut workspace = Workspace::open(SqlitePageStore::open_in_memory().unwrap()).unwrap();
        let kept = workspace.create_page("Kept");
        let binned = workspace.create_page("Binned");
        workspace.add_to_favourites(kept);
        workspace.add_to_favourites(binned);
        workspace.move_to_trash(binned).unwrap();
        workspace.empty_trash();
        workspace.save_changes().unwrap();

        let reopened = Workspace::open_boxed(workspace.store).unwrap();
        assert_eq!(reopened.favourites, vec![kept], "not even hidden");
    }

    #[test]
    fn favourites_are_saved_but_never_undone() {
        let (mut workspace, first, _, _) = three_pages();
        workspace.save_changes().unwrap();
        let revision = workspace.revision();

        workspace.add_to_favourites(first);
        assert!(workspace.has_unsaved_changes());
        assert!(workspace.revision() > revision, "the autosave notices it");

        workspace.undo(PageCaret {
            page: first,
            caret: Caret::new(0, 0),
        });
        assert_eq!(workspace.favourites(), vec![first], "not an undo step");
        workspace.save_changes().unwrap();
        assert!(!workspace.has_unsaved_changes());
    }

    #[test]
    fn favourites_are_back_when_the_workspace_opens_again() {
        let mut workspace = Workspace::open(MemoryPageStore::default()).unwrap();
        let first = workspace.create_page("A");
        let second = workspace.create_page("B");
        workspace.add_to_favourites(second);
        workspace.add_to_favourites(first);
        workspace.save_changes().unwrap();
        let reopened = Workspace::open_boxed(workspace.store).unwrap();
        assert_eq!(reopened.favourites(), vec![second, first]);
    }

    #[test]
    fn the_database_keeps_favourites_in_the_bin_too() {
        let mut workspace = Workspace::open(SqlitePageStore::open_in_memory().unwrap()).unwrap();
        let first = workspace.create_page("A");
        let second = workspace.create_page("B");
        workspace.add_to_favourites(first);
        workspace.add_to_favourites(second);
        workspace.move_to_trash(first).unwrap();
        workspace.save_changes().unwrap();

        let mut reopened = Workspace::open_boxed(workspace.store).unwrap();
        assert_eq!(reopened.favourites(), vec![second]);
        reopened.restore(first).unwrap();
        assert_eq!(reopened.favourites(), vec![first, second]);
    }

    #[test]
    fn a_read_only_workspace_changes_no_favourite() {
        let (mut workspace, first, second, _) = three_pages();
        workspace.add_to_favourites(first);
        let mut workspace = workspace.into_read_only().unwrap();
        assert!(!workspace.add_to_favourites(second));
        assert!(!workspace.remove_from_favourites(first));
        assert_eq!(workspace.favourites(), vec![first]);
    }

    /// One thing the user does to the favourites or to their documents.
    #[derive(Clone, Debug)]
    enum Action {
        Add(usize),
        AddAt(usize, usize),
        Remove(usize),
        Move(usize, usize),
        Bin(usize),
        Restore(usize),
        EmptyBin,
    }

    fn action() -> impl Strategy<Value = Action> {
        prop_oneof![
            (0..5_usize).prop_map(Action::Add),
            (0..5_usize, 0..6_usize).prop_map(|(page, index)| Action::AddAt(page, index)),
            (0..5_usize).prop_map(Action::Remove),
            (0..5_usize, 0..6_usize).prop_map(|(page, index)| Action::Move(page, index)),
            (0..5_usize).prop_map(Action::Bin),
            (0..5_usize).prop_map(Action::Restore),
            Just(Action::EmptyBin),
        ]
    }

    proptest! {
        /// Whatever the user does, the favourites hold each document once,
        /// only existing documents out of the Bin, and come back the same
        /// after saving and opening again.
        #[test]
        fn favourites_stay_a_list_of_shown_documents(
            actions in proptest::collection::vec(action(), 0..40),
        ) {
            let mut workspace =
                Workspace::open(SqlitePageStore::open_in_memory().unwrap()).unwrap();
            let pages: Vec<DocumentId> = (0..5)
                .map(|number| workspace.create_page(format!("Page {number}")))
                .collect();
            for action in actions {
                match action {
                    Action::Add(page) => {
                        workspace.add_to_favourites(pages[page]);
                    }
                    Action::AddAt(page, index) => {
                        workspace.add_to_favourites_at(pages[page], index);
                    }
                    Action::Remove(page) => {
                        workspace.remove_from_favourites(pages[page]);
                    }
                    Action::Move(page, index) => {
                        workspace.move_favourite(pages[page], index);
                    }
                    Action::Bin(page) => {
                        workspace.move_to_trash(pages[page]);
                    }
                    Action::Restore(page) => {
                        workspace.restore(pages[page]);
                    }
                    Action::EmptyBin => {
                        workspace.empty_trash();
                    }
                }
                let favourites = workspace.favourites();
                let mut unique = favourites.clone();
                unique.sort_by_key(|document_id| document_id.0);
                unique.dedup();
                prop_assert_eq!(unique.len(), favourites.len(), "no duplicate");
                for document_id in &favourites {
                    prop_assert!(workspace.info(*document_id).is_some());
                    prop_assert!(!workspace.is_in_trash(*document_id));
                }
            }
            let favourites = workspace.favourites();
            workspace.save_changes().unwrap();
            let reopened = Workspace::open_boxed(workspace.store).unwrap();
            prop_assert_eq!(reopened.favourites(), favourites);
        }
    }
}
