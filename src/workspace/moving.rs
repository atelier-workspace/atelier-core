//! Moving a page in the tree (the sidebar's drag and drop): before or after
//! another page, or inside it.
//!
//! A sub-page's place among its siblings is the place of its page block in
//! its parent, so moving a page moves that block, with its id. Like every
//! change, a move joins the open undo step. A database row stays in its
//! database, and nothing moves into a database: rows are made there.

use super::{DocumentKind, Workspace};
use crate::block::{Block, BlockKind};
use crate::ids::DocumentId;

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

        let page_block = match old_parent {
            Some(parent_id) => self
                .edit_page(parent_id, |parent| parent.take_page_block(page_id))
                .flatten(),
            None => {
                self.remember_root_documents_before_change();
                self.root_documents.retain(|&root_id| root_id != page_id);
                self.root_order_changed = true;
                None
            }
        };
        self.edit_page(page_id, |page| page.parent = new_parent);
        match new_parent {
            Some(parent_id) => {
                let page_block =
                    page_block.unwrap_or_else(|| Block::new(BlockKind::Page { page: page_id }, ""));
                let neighbor = match place {
                    PagePlace::Before(target) => Some((target, false)),
                    PagePlace::After(target) => Some((target, true)),
                    PagePlace::Inside(_) => None,
                };
                self.edit_page(parent_id, |parent| {
                    parent.insert_page_block(page_block, neighbor);
                });
            }
            None => {
                self.remember_root_documents_before_change();
                let target_index = self
                    .root_documents
                    .iter()
                    .position(|&root_id| root_id == place.target())
                    .unwrap_or(self.root_documents.len());
                let index = match place {
                    PagePlace::After(_) => target_index + 1,
                    _ => target_index,
                };
                self.root_documents.insert(index, page_id);
                self.root_order_changed = true;
            }
        }
        self.revision += 1;
        true
    }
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
