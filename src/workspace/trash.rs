//! The trash (ADR 0011): deleted pages wait there, and can be restored or
//! deleted for good.
//!
//! Moving a page to the trash takes it out of the tree (its page block, or
//! its database row, or its place at the top level goes away), but keeps it
//! and its sub-pages saved, with the date ([`Page::trashed_at`]). It keeps
//! its `parent`: that is where [`Workspace::restore`] puts it back, at the
//! end, or at the top level if that parent is gone or in the trash itself.
//!
//! [`Workspace::delete_page`] deletes for good, and
//! [`Workspace::empty_trash`] deletes every page of the trash.

use std::ops::Range;
use std::time::{SystemTime, UNIX_EPOCH};

use super::{DocumentKind, PageDeletion, Workspace};
use crate::caret::Caret;
use crate::ids::DocumentId;

impl Workspace {
    /// Delete or Backspace on selected blocks of a page: text blocks go, and
    /// the sub-pages linked by page blocks go to the trash with their own
    /// sub-pages. Returns the cursor at the end of the nearest
    /// visible text block above, or `None` (nothing changed) for an unknown
    /// page or an empty group. Like every change, it joins the open undo
    /// step, so one undo brings everything back.
    pub fn delete_blocks(&mut self, page_id: DocumentId, range: Range<usize>) -> Option<Caret> {
        if self.is_read_only() {
            return None;
        }
        let page = self.open_page(page_id)?;
        let group = page.whole_group(&range)?;
        let sub_pages: Vec<DocumentId> = page.blocks[group.clone()]
            .iter()
            .filter_map(|block| block.kind.linked_page())
            .collect();
        // Each sub-page moved to the trash takes its page block, which was
        // inside the group, out of the page.
        let trashed_count = sub_pages
            .iter()
            .filter(|&&sub_page| self.move_to_trash(sub_page).is_some())
            .count();
        let remaining = group.start..group.end - trashed_count;
        if remaining.is_empty() {
            return self.page(page_id).map(|page| page.caret_above(group.start));
        }
        let caret = self.edit_page(page_id, |page| page.delete_blocks(remaining))?;
        match caret {
            Some(caret) => Some(caret),
            // Only page blocks that could not be trashed were left.
            None if trashed_count > 0 => {
                self.page(page_id).map(|page| page.caret_above(group.start))
            }
            None => None,
        }
    }

    /// Moves a page, with its sub-pages, to the trash. Returns where it
    /// was, so the app can update what it shows: its parent, and the index
    /// its page block had there. Returns `None`, and changes nothing, for an
    /// unknown page or one already in the trash.
    ///
    /// Like every change, it joins the open undo step.
    pub fn move_to_trash(&mut self, page_id: DocumentId) -> Option<PageDeletion> {
        if self.is_read_only() {
            return None;
        }
        let info = self.info(page_id)?;
        if info.trashed_at.is_some() {
            return None;
        }
        let parent = info.parent;
        let trashed_documents = self.branch(page_id);
        let page_block_index = self.detach_from_parent(page_id, parent);
        let trashed_at = seconds_since_1970();
        self.set_trashed_at(page_id, Some(trashed_at))?;
        Some(PageDeletion {
            parent,
            page_block_index,
            deleted_documents: trashed_documents,
        })
    }

    /// The pages in the trash, the most recently trashed first. Their
    /// sub-pages are in the trash with them, but not listed.
    pub fn trash(&self) -> Vec<DocumentId> {
        let mut trashed: Vec<(u64, DocumentId)> = self
            .index
            .values()
            .filter_map(|info| info.trashed_at.map(|trashed_at| (trashed_at, info.id)))
            .collect();
        // Newest first; the same second sorted by id, so the order is stable.
        trashed.sort_by(|first, second| second.0.cmp(&first.0).then(first.1.0.cmp(&second.1.0)));
        trashed
            .into_iter()
            .map(|(_, document_id)| document_id)
            .collect()
    }

    /// Whether a document is in the trash: trashed itself, or inside a
    /// trashed page.
    pub fn is_in_trash(&self, document_id: DocumentId) -> bool {
        let mut next = Some(document_id);
        // A cycle is a bug that `validate` reports; never loop forever.
        for _ in 0..=self.index.len() {
            let Some(info) = next.and_then(|id| self.info(id)) else {
                return false;
            };
            if info.trashed_at.is_some() {
                return true;
            }
            next = info.parent;
        }
        false
    }

    /// Takes a document out of the trash, with its sub-documents: back at
    /// the end of its parent (a page block, a row of its database, whose
    /// values are matched to the database's properties again, or a card at
    /// the whiteboard's free position), or at the end of the top level if
    /// that parent was deleted or is in the trash. Returns
    /// where it went (`None` for the top level).
    ///
    /// Returns `None` too, and changes nothing, for a page that isn't in the
    /// trash itself: check [`Workspace::trash`] first.
    pub fn restore(&mut self, page_id: DocumentId) -> Option<Option<DocumentId>> {
        if self.is_read_only() {
            return None;
        }
        let info = self.info(page_id)?;
        info.trashed_at?;
        let new_parent = info
            .parent
            .filter(|&parent_id| self.info(parent_id).is_some() && !self.is_in_trash(parent_id));

        match new_parent {
            Some(parent_id) if self.kind_of(parent_id)? == DocumentKind::Database => {
                // A row comes back into its database: its values are matched
                // to the properties again (they may have changed meanwhile).
                let mut values =
                    self.edit_page(page_id, |page| std::mem::take(&mut page.properties))?;
                self.edit_page(parent_id, |parent| {
                    if let Some(database) = &mut parent.database {
                        database.source_mut().adopt(&mut values);
                        database.source_mut().add_row(page_id);
                    }
                })?;
                self.edit_page(page_id, |page| page.properties = values)?;
            }
            Some(parent_id) => self.attach_link(parent_id, page_id, None, None)?,
            None => self.attach_at_top_level(page_id, None),
        }
        self.set_trashed_at(page_id, None)?;
        self.set_parent(page_id, new_parent)?;
        Some(new_parent)
    }

    /// Deletes every page of the trash for good, with their sub-pages.
    /// Returns how many pages the trash listed.
    pub fn empty_trash(&mut self) -> usize {
        if self.is_read_only() {
            return 0;
        }
        let trashed = self.trash();
        for &page_id in &trashed {
            self.delete_page(page_id);
        }
        trashed.len()
    }
}

/// Now, in seconds since 1970 (UTC). A clock set before 1970 gives 0.
pub(super) fn seconds_since_1970() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::BlockKind;
    use crate::storage::SqlitePageStore;
    use crate::workspace::{EditKind, PageCaret};

    /// A top-level page "Parent", with a sub-page "Child", itself with a
    /// sub-page "Grandchild".
    fn family() -> (Workspace, DocumentId, DocumentId, DocumentId) {
        let mut workspace = Workspace::new();
        let parent = workspace.create_page("Parent");
        let child = workspace.create_sub_page(parent, 1, "Child").unwrap();
        let grandchild = workspace.create_sub_page(child, 1, "Grandchild").unwrap();
        (workspace, parent, child, grandchild)
    }

    fn texts_of(workspace: &mut Workspace, page_id: DocumentId) -> Vec<String> {
        workspace
            .open_page(page_id)
            .unwrap()
            .blocks
            .iter()
            .map(|block| block.text.clone())
            .collect()
    }

    #[test]
    fn deleting_a_selected_link_to_a_sub_page_moves_the_sub_page_to_the_trash() {
        let (mut workspace, parent, child, grandchild) = family();
        workspace.start_undo_step(caret_in(parent), EditKind::Other);
        let caret = workspace.delete_blocks(parent, 1..2).unwrap();
        assert_eq!(caret, Caret::new(0, "Parent".len()), "the title is above");
        assert_eq!(page_blocks_of(&mut workspace, parent), []);
        assert_eq!(workspace.trash(), [child]);
        assert!(workspace.is_in_trash(grandchild), "with its own sub-pages");
        assert_eq!(workspace.validate(), Ok(()));
        workspace.undo(caret_in(parent));
        assert_eq!(
            page_blocks_of(&mut workspace, parent),
            [child],
            "one undo step"
        );
        assert!(workspace.trash().is_empty());
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn deleting_text_and_links_together_removes_both() {
        let (mut workspace, parent, child, _) = family();
        workspace.edit_page(parent, |page| {
            let caret = page.split(Caret::new(0, "Parent".len()));
            page.replace_text(caret.block, 0..0, "before");
        });
        // Title, "before", the link to Child.
        assert_eq!(texts_of(&mut workspace, parent), ["Parent", "before", ""]);
        let caret = workspace.delete_blocks(parent, 1..3).unwrap();
        assert_eq!(texts_of(&mut workspace, parent), ["Parent"]);
        assert_eq!(caret, Caret::new(0, "Parent".len()));
        assert_eq!(workspace.trash(), [child]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    fn caret_in(page: DocumentId) -> PageCaret {
        PageCaret {
            page,
            caret: Caret::new(0, 0),
        }
    }

    fn page_blocks_of(workspace: &mut Workspace, page_id: DocumentId) -> Vec<DocumentId> {
        workspace
            .open_page(page_id)
            .unwrap()
            .blocks
            .iter()
            .filter_map(|block| block.kind.linked_page())
            .collect()
    }

    #[test]
    fn a_page_moved_to_the_trash_leaves_the_tree_with_its_sub_pages() {
        let (mut workspace, parent, child, grandchild) = family();
        let trashed = workspace.move_to_trash(child).unwrap();
        assert_eq!(trashed.parent, Some(parent));
        assert_eq!(trashed.page_block_index, Some(1));
        assert_eq!(trashed.deleted_documents, [child, grandchild]);
        assert!(page_blocks_of(&mut workspace, parent).is_empty());
        assert_eq!(workspace.trash(), [child]);
        assert!(workspace.is_in_trash(grandchild), "inside a trashed page");
        assert!(!workspace.is_in_trash(parent));
        assert_eq!(
            workspace.info(child).unwrap().parent,
            Some(parent),
            "remembered"
        );
        assert_eq!(workspace.validate(), Ok(()));
        assert_eq!(workspace.move_to_trash(child), None, "already there");
    }

    #[test]
    fn a_top_level_page_leaves_the_sidebar() {
        let (mut workspace, parent, _, _) = family();
        workspace.move_to_trash(parent);
        assert!(workspace.root_documents().is_empty());
        assert_eq!(workspace.trash(), [parent]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_restored_page_comes_back_at_the_end_of_its_parent() {
        let (mut workspace, parent, child, grandchild) = family();
        let other = workspace.create_sub_page(parent, 1, "Other").unwrap();
        workspace.move_to_trash(child);
        assert_eq!(workspace.restore(child), Some(Some(parent)));
        assert_eq!(page_blocks_of(&mut workspace, parent), [other, child]);
        assert!(workspace.trash().is_empty());
        assert!(!workspace.is_in_trash(grandchild));
        assert_eq!(workspace.validate(), Ok(()));
        assert_eq!(workspace.restore(child), None, "not in the trash");
    }

    #[test]
    fn a_page_whose_parent_was_deleted_comes_back_at_the_top_level() {
        let (mut workspace, parent, child, _) = family();
        workspace.move_to_trash(child);
        workspace.delete_page(parent);
        assert_eq!(
            workspace.validate(),
            Ok(()),
            "a trashed page may lose its parent"
        );
        assert_eq!(workspace.restore(child), Some(None));
        assert_eq!(workspace.root_documents(), [child]);
        assert_eq!(workspace.info(child).unwrap().parent, None);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_page_whose_parent_is_in_the_trash_comes_back_at_the_top_level() {
        let (mut workspace, parent, child, _) = family();
        workspace.move_to_trash(child);
        workspace.move_to_trash(parent);
        assert_eq!(workspace.restore(child), Some(None));
        assert_eq!(workspace.root_documents(), [child]);
        assert_eq!(workspace.trash(), [parent]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_trashed_row_comes_back_into_its_database() {
        let mut workspace = Workspace::new();
        let database = workspace.create_database("Books");
        let row = workspace.add_database_row(database, "Dune").unwrap();
        workspace.move_to_trash(row);
        assert!(workspace.info(database).unwrap().children.is_empty());
        assert_eq!(workspace.validate(), Ok(()));
        assert_eq!(workspace.restore(row), Some(Some(database)));
        assert_eq!(workspace.info(database).unwrap().children, [row]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn a_trashed_page_is_cut_off_from_its_old_ancestors() {
        let (mut workspace, _, child, grandchild) = family();
        workspace.move_to_trash(child);
        assert!(workspace.ancestors(child).is_empty());
        assert_eq!(workspace.ancestors(grandchild), [child]);
    }

    #[test]
    fn undo_takes_a_page_back_out_of_the_trash() {
        let (mut workspace, parent, child, _) = family();
        let caret = PageCaret {
            page: parent,
            caret: Caret::new(0, 0),
        };
        workspace.start_undo_step(caret, EditKind::Other);
        workspace.move_to_trash(child);
        workspace.undo(caret);
        assert!(workspace.trash().is_empty());
        assert_eq!(page_blocks_of(&mut workspace, parent), [child]);
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn emptying_the_trash_deletes_its_pages_for_good() {
        let (mut workspace, parent, child, grandchild) = family();
        let other = workspace.create_page("Other");
        workspace.move_to_trash(child);
        workspace.move_to_trash(other);
        assert_eq!(workspace.empty_trash(), 2);
        assert!(workspace.trash().is_empty());
        for gone in [child, grandchild, other] {
            assert!(workspace.info(gone).is_none());
        }
        assert!(workspace.info(parent).is_some());
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn the_trash_survives_saving_and_reopening() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("workspace.db");
        let (child, parent) = {
            let mut workspace = Workspace::open(SqlitePageStore::open(&path).unwrap()).unwrap();
            let parent = workspace.create_page("Parent");
            let child = workspace.create_sub_page(parent, 1, "Child").unwrap();
            workspace.move_to_trash(child);
            workspace.save_changes().unwrap();
            (child, parent)
        };
        let mut reopened = Workspace::open(SqlitePageStore::open(&path).unwrap()).unwrap();
        assert_eq!(reopened.trash(), [child]);
        assert_eq!(reopened.root_documents(), [parent]);
        assert_eq!(reopened.validate(), Ok(()));
        assert_eq!(reopened.restore(child), Some(Some(parent)));
        let blocks = &reopened.open_page(parent).unwrap().blocks;
        assert!(matches!(blocks.last().unwrap().kind, BlockKind::Page { page } if page == child));
    }
}
