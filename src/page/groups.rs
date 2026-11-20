//! Changing several blocks at once: what a block selection does (ADR 0010).
//!
//! The editor selects whole blocks (Escape, Shift+arrows, the drag handle)
//! and keeps the selection as two block indexes. The core turns them into a
//! **group**: a contiguous range of blocks that always covers whole
//! branches, so a block never leaves its children behind
//! ([`Page::group_between`]). Every operation here takes such a range and
//! keeps the page valid:
//!
//! - [`Page::delete_blocks`] removes a group;
//! - [`Page::duplicate_blocks`] copies it right below itself;
//! - [`Page::move_blocks`] moves it anywhere, at any depth that keeps the tree
//!   valid (drag and drop, and the base of Cmd+Shift+arrows);
//! - [`Page::move_blocks_up`] and [`Page::move_blocks_down`] are
//!   Cmd+Shift+Up and Cmd+Shift+Down;
//! - [`Page::indent_blocks`] and [`Page::outdent_blocks`] are Tab and
//!   Shift+Tab on a group;
//! - [`Page::turn_blocks_into`] is "Turn into" on a group.
//!
//! Page blocks stand for sub-pages, which only the workspace creates and
//! deletes (ADR 0004): a group can move them, but deleting or duplicating a
//! group leaves them alone.

use std::ops::Range;

use super::Page;
use crate::block::{Block, BlockKind};
use crate::caret::Caret;

/// Where a moved group goes: before the block at index `before` (the number
/// of blocks to go at the very end), with its shallowest block at `depth`.
///
/// Indexes are those of the page **before** the move. The depth is a wish:
/// [`Page::move_blocks`] brings it within what the tree allows there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockPlace {
    /// The index of the block the group goes above.
    pub before: usize,
    /// The depth wanted for the group's shallowest block.
    pub depth: usize,
}

impl Page {
    /// The group of blocks between two selected blocks, in any order: from
    /// the first one down to the end of the last one's branch, with every
    /// block's children. The title is never part of a group: the range is
    /// empty if only the title is selected.
    ///
    /// # Panics
    ///
    /// If an index is past the last block.
    ///
    /// ```
    /// use atelier_core::{Block, BlockKind, Page};
    ///
    /// let page = Page::from_blocks(vec![
    ///     Block::new(BlockKind::Title, "Trip"),
    ///     Block::new(BlockKind::Bulleted, "Kyoto"),
    ///     Block::new(BlockKind::Bulleted, "temples").at_depth(1),
    ///     Block::new(BlockKind::Paragraph, "Osaka"),
    /// ]);
    /// // Selecting "Kyoto" selects its child too.
    /// assert_eq!(page.group_between(1, 1), 1..3);
    /// ```
    pub fn group_between(&self, anchor: usize, focus: usize) -> Range<usize> {
        let first = anchor.min(focus).max(1);
        let last = anchor.max(focus);
        if last < first {
            return first..first;
        }
        // A later block may be shallower than the first one: its branch can
        // reach further down, so every block's branch is taken into account.
        let end = (first..=last)
            .map(|index| self.subtree_end(index))
            .max()
            .unwrap_or(first);
        first..end
    }

    /// Any range made into a group of whole branches, `None` if it holds no
    /// block (or only the title). Lets every operation accept any range.
    fn whole_group(&self, range: &Range<usize>) -> Option<Range<usize>> {
        if range.is_empty() || self.blocks.is_empty() {
            return None;
        }
        let last = (range.end - 1).min(self.blocks.len() - 1);
        let group = self.group_between(range.start, last);
        (!group.is_empty()).then_some(group)
    }

    /// The blocks of a group whose parent is outside the group: its
    /// top-level blocks, which carry the others.
    fn group_roots(&self, group: &Range<usize>) -> Vec<usize> {
        group
            .clone()
            .filter(|&index| {
                self.parent_of(index)
                    .is_none_or(|parent| parent < group.start)
            })
            .collect()
    }

    /// Opens every closed toggle above a block, so it can be seen.
    fn reveal(&mut self, block_index: usize) {
        let mut ancestor = self.parent_of(block_index);
        while let Some(index) = ancestor {
            if let BlockKind::Toggle { open } = &mut self.blocks[index].kind {
                *open = true;
            }
            ancestor = self.parent_of(index);
        }
    }

    /// Delete or Backspace on selected blocks: removes the group, and
    /// returns the cursor at the end of the nearest visible text block
    /// above it. Page blocks in the group stay (deleting a sub-page is the
    /// workspace's job). Returns `None`, and changes nothing, if nothing
    /// could be deleted.
    pub fn delete_blocks(&mut self, range: Range<usize>) -> Option<Caret> {
        let group = self.whole_group(&range)?;
        let deleted_count = self.blocks[group.clone()]
            .iter()
            .filter(|block| block.kind.linked_page().is_none())
            .count();
        if deleted_count == 0 {
            return None;
        }
        let mut index = 0;
        self.blocks.retain(|block| {
            let deleted = group.contains(&index) && block.kind.linked_page().is_none();
            index += 1;
            !deleted
        });
        self.normalize_depths();
        // The title has text and is always visible: there is a landing block.
        let landing_index = (0..group.start)
            .rev()
            .find(|&index| self.blocks[index].kind.has_text() && !self.is_hidden(index))
            .unwrap_or(0);
        Some(Caret::new(
            landing_index,
            self.blocks[landing_index].text.len(),
        ))
    }

    /// Cmd+D on selected blocks: copies the group right below itself, with
    /// new ids, and returns where the copies are. Page blocks are not
    /// copied (a sub-page has one place). Returns `None`, and changes
    /// nothing, when there is nothing to copy.
    pub fn duplicate_blocks(&mut self, range: Range<usize>) -> Option<Range<usize>> {
        let group = self.whole_group(&range)?;
        let copies: Vec<Block> = self.blocks[group.clone()]
            .iter()
            .filter(|block| block.kind.linked_page().is_none())
            .map(|block| Block::new(block.kind, block.text.clone()).at_depth(block.depth))
            .collect();
        if copies.is_empty() {
            return None;
        }
        let copies_range = group.end..group.end + copies.len();
        self.blocks.splice(group.end..group.end, copies);
        // A group can start deeper than it ends: its copy then starts too
        // deep under the original's last block, and moves up.
        self.normalize_depths();
        Some(copies_range)
    }

    /// Moves a group (drag and drop): the blocks keep their order and how
    /// they are nested among themselves, and the shallowest one goes to
    /// `place.depth`, brought within what the tree allows there: no deeper
    /// than the block above lets it, and not so shallow that it would adopt
    /// the block below. Closed toggles around the new place open.
    ///
    /// Returns the group's new range, or `None` (nothing changes) if the
    /// group is empty, or `place` is above the title, past the end or inside
    /// the group itself.
    pub fn move_blocks(&mut self, range: Range<usize>, place: BlockPlace) -> Option<Range<usize>> {
        let group = self.whole_group(&range)?;
        let inside_the_group = group.start < place.before && place.before < group.end;
        if place.before == 0 || place.before > self.blocks.len() || inside_the_group {
            return None;
        }
        let mut moved: Vec<Block> = self.blocks.drain(group.clone()).collect();
        let insert_at = if place.before >= group.end {
            place.before - moved.len()
        } else {
            place.before
        };

        // Without the group, the page is still a valid tree, so the bounds
        // never cross: `shallowest <= deepest`.
        let above = &self.blocks[insert_at - 1];
        let deepest = if above.kind.can_have_children() {
            above.depth + 1
        } else {
            above.depth
        };
        let shallowest = self.blocks.get(insert_at).map_or(0, |below| below.depth);
        let depth = place.depth.clamp(shallowest, deepest);

        let group_depth = moved.iter().map(|block| block.depth).min().unwrap_or(0);
        for block in &mut moved {
            block.depth = block.depth - group_depth + depth;
        }
        let moved_count = moved.len();
        self.blocks.splice(insert_at..insert_at, moved);
        // Blocks that were deeper than the group's first one may now be too
        // deep: they move up, never below `depth`.
        self.normalize_depths();
        self.reveal(insert_at);
        Some(insert_at..insert_at + moved_count)
    }

    /// Cmd+Shift+Up: moves a group above its previous sibling, jumping over
    /// that sibling's whole branch, as in Notion. A group that is the first
    /// child of its parent leaves it and goes right above it, at its level.
    /// The nesting is decided by the group's first block.
    ///
    /// Returns the group's new range, or `None` (nothing changes) at the top
    /// of the page or for an empty group.
    pub fn move_blocks_up(&mut self, range: Range<usize>) -> Option<Range<usize>> {
        let group = self.whole_group(&range)?;
        let first_depth = self.blocks[group.start].depth;
        let (before, depth) = match self.previous_sibling(group.start) {
            Some(sibling) => (sibling, first_depth),
            None => {
                let parent = self.parent_of(group.start)?;
                (parent, self.blocks[parent].depth)
            }
        };
        // Nothing goes above the title.
        if before == 0 {
            return None;
        }
        let wished_depth = self.shallowest_depth_for(&group, first_depth, depth);
        self.move_blocks(
            group,
            BlockPlace {
                before,
                depth: wished_depth,
            },
        )
    }

    /// Cmd+Shift+Down: moves a group below its next sibling, jumping over
    /// that sibling's whole branch. A group that is the last child of its
    /// parent leaves it and goes right after it, at its level.
    ///
    /// Returns the group's new range, or `None` (nothing changes) at the end
    /// of the page or for an empty group.
    pub fn move_blocks_down(&mut self, range: Range<usize>) -> Option<Range<usize>> {
        let group = self.whole_group(&range)?;
        let first_depth = self.blocks[group.start].depth;
        let next_sibling = self
            .blocks
            .get(group.end)
            .filter(|next| next.depth == first_depth)
            .map(|_| group.end);
        let (before, depth) = match next_sibling {
            Some(sibling) => (self.subtree_end(sibling), first_depth),
            None => {
                // The last child: it goes after its parent's branch, which
                // ends right where the group ends.
                let parent = self.parent_of(group.start)?;
                (group.end, self.blocks[parent].depth)
            }
        };
        let wished_depth = self.shallowest_depth_for(&group, first_depth, depth);
        self.move_blocks(
            group,
            BlockPlace {
                before,
                depth: wished_depth,
            },
        )
    }

    /// The depth to ask [`Page::move_blocks`] for (it places the group's
    /// shallowest block) so that the group's first block goes from
    /// `first_depth` to `new_first_depth`.
    fn shallowest_depth_for(
        &self,
        group: &Range<usize>,
        first_depth: usize,
        new_first_depth: usize,
    ) -> usize {
        let shallowest = self.blocks[group.clone()]
            .iter()
            .map(|block| block.depth)
            .min()
            .unwrap_or(first_depth);
        (shallowest + new_first_depth).saturating_sub(first_depth)
    }

    /// Tab on selected blocks: each top-level block of the group is nested
    /// under the sibling above it, with its children, like Tab on one
    /// block. Returns `true` if any block moved.
    pub fn indent_blocks(&mut self, range: Range<usize>) -> bool {
        let Some(group) = self.whole_group(&range) else {
            return false;
        };
        let mut changed = false;
        // Indexes don't change: indenting only changes depths.
        for root in self.group_roots(&group) {
            changed |= self.indent(root);
        }
        changed
    }

    /// Shift+Tab on selected blocks: each top-level block of the group
    /// moves one level up, like Shift+Tab on one block. Done from the last
    /// one up, so the group's blocks don't adopt one another. Returns `true`
    /// if any block moved.
    pub fn outdent_blocks(&mut self, range: Range<usize>) -> bool {
        let Some(group) = self.whole_group(&range) else {
            return false;
        };
        let mut changed = false;
        for root in self.group_roots(&group).into_iter().rev() {
            changed |= self.outdent(root);
        }
        changed
    }

    /// "Turn into" on selected blocks: every text block of the group takes
    /// the new type and keeps its text. Returns `false`, and changes
    /// nothing, for a type without text (divider, page block) or the title,
    /// which can't be given to several blocks.
    pub fn turn_blocks_into(&mut self, range: Range<usize>, new_kind: BlockKind) -> bool {
        if !new_kind.has_text() || new_kind == BlockKind::Title {
            return false;
        }
        let Some(group) = self.whole_group(&range) else {
            return false;
        };
        let mut changed = false;
        for block in &mut self.blocks[group] {
            if block.kind.has_text() && block.kind != new_kind {
                block.kind = new_kind;
                changed = true;
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::DocumentId;

    /// A page from (kind, text, depth) triples.
    fn tree(blocks: &[(BlockKind, &str, usize)]) -> Page {
        Page::from_blocks(
            blocks
                .iter()
                .map(|&(kind, text, depth)| Block::new(kind, text).at_depth(depth))
                .collect(),
        )
    }

    fn outline(page: &Page) -> Vec<(&str, usize)> {
        page.blocks
            .iter()
            .map(|block| (block.text.as_str(), block.depth))
            .collect()
    }

    const TITLE: BlockKind = BlockKind::Title;
    const TEXT: BlockKind = BlockKind::Paragraph;
    const BULLET: BlockKind = BlockKind::Bulleted;

    /// T / a / a1 (in a) / a2 (in a1) / b / c
    fn sample() -> Page {
        tree(&[
            (TITLE, "T", 0),
            (TEXT, "a", 0),
            (TEXT, "a1", 1),
            (TEXT, "a2", 2),
            (TEXT, "b", 0),
            (TEXT, "c", 0),
        ])
    }

    #[test]
    fn a_group_takes_the_children_of_every_selected_block() {
        let page = sample();
        assert_eq!(page.group_between(1, 1), 1..4);
        assert_eq!(page.group_between(4, 2), 2..5, "in any order");
        assert_eq!(page.group_between(3, 4), 3..5);
        assert_eq!(page.group_between(0, 0), 1..1, "never the title");
        assert_eq!(page.group_between(0, 4), 1..5);
    }

    #[test]
    fn deleting_a_group_removes_its_branches_and_lands_above() {
        let mut page = sample();
        let caret = page.delete_blocks(1..2);
        assert_eq!(outline(&page), [("T", 0), ("b", 0), ("c", 0)]);
        assert_eq!(caret, Some(Caret::new(0, 1)), "end of the title");
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn deleting_a_group_leaves_its_page_blocks() {
        let sub_page = DocumentId::new();
        let mut page = tree(&[
            (TITLE, "T", 0),
            (TEXT, "a", 0),
            (BlockKind::Page { page: sub_page }, "", 0),
            (TEXT, "b", 0),
        ]);
        page.delete_blocks(1..4);
        assert_eq!(page.blocks.len(), 2);
        assert_eq!(page.blocks[1].kind.linked_page(), Some(sub_page));
        let mut only_a_page_block = page.clone();
        assert_eq!(only_a_page_block.delete_blocks(1..2), None);
    }

    #[test]
    fn duplicating_a_group_copies_it_below_with_new_ids() {
        let mut page = sample();
        let copies = page.duplicate_blocks(1..2);
        assert_eq!(copies, Some(4..7));
        assert_eq!(
            outline(&page)[4..7],
            [("a", 0), ("a1", 1), ("a2", 2)],
            "the whole branch, right after it"
        );
        assert_ne!(page.blocks[4].id, page.blocks[1].id);
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn moving_a_branch_down_keeps_its_children() {
        let mut page = sample();
        let moved = page.move_blocks(
            1..2,
            BlockPlace {
                before: 6,
                depth: 0,
            },
        );
        assert_eq!(moved, Some(3..6));
        assert_eq!(
            outline(&page),
            [("T", 0), ("b", 0), ("c", 0), ("a", 0), ("a1", 1), ("a2", 2)]
        );
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn moving_a_block_up_jumps_over_the_whole_branch_above() {
        let mut page = sample();
        // "b" goes above "a" and its whole branch.
        assert_eq!(page.move_blocks_up(4..5), Some(1..2));
        assert_eq!(
            outline(&page),
            [("T", 0), ("b", 0), ("a", 0), ("a1", 1), ("a2", 2), ("c", 0)]
        );
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn moving_a_block_up_takes_its_children_along() {
        let mut page = sample();
        // "a" with its branch can't go above the title.
        assert_eq!(page.move_blocks_up(1..2), None);
        assert_eq!(page.move_blocks_down(1..2), Some(2..5));
        assert_eq!(
            outline(&page),
            [("T", 0), ("b", 0), ("a", 0), ("a1", 1), ("a2", 2), ("c", 0)]
        );
    }

    #[test]
    fn a_first_child_moving_up_leaves_its_parent_and_goes_above_it() {
        let mut page = sample();
        // "a1" (with "a2") is the first child of "a".
        assert_eq!(page.move_blocks_up(2..3), Some(1..3));
        assert_eq!(
            outline(&page),
            [("T", 0), ("a1", 0), ("a2", 1), ("a", 0), ("b", 0), ("c", 0)]
        );
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn a_last_child_moving_down_leaves_its_parent_and_goes_after_it() {
        let mut page = sample();
        // "a2" is the last child of "a1", itself the last child of "a".
        assert_eq!(page.move_blocks_down(3..4), Some(3..4));
        assert_eq!(
            outline(&page)[3],
            ("a2", 1),
            "now after \"a1\", inside \"a\""
        );
        assert_eq!(page.move_blocks_down(3..4), Some(3..4));
        assert_eq!(outline(&page)[3], ("a2", 0), "now after \"a\"");
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn the_last_top_level_block_can_not_move_down() {
        let mut page = sample();
        let before = page.clone();
        assert_eq!(page.move_blocks_down(5..6), None);
        assert_eq!(page, before);
    }

    #[test]
    fn moving_a_group_down_jumps_over_the_next_branch() {
        let mut page = sample();
        // "b" and "c" are the last blocks: they can't go down.
        assert_eq!(page.move_blocks_down(4..6), None);
        // "a" (with its branch) and "b" go below "c".
        assert_eq!(page.move_blocks_down(1..5), Some(2..6));
        assert_eq!(
            outline(&page),
            [("T", 0), ("c", 0), ("a", 0), ("a1", 1), ("a2", 2), ("b", 0)]
        );
    }

    #[test]
    fn a_group_that_ends_shallower_moves_up_inside_the_branch_above() {
        // "a2" (deep) and "b" (top level), moved up over "a1"... "a2"'s
        // previous sibling is none: it is the first child of "a1", so the
        // group leaves "a1" and goes above it. "b" can't stay at the top
        // level there without adopting "a1": it comes in, beside "a2".
        let mut page = sample();
        assert_eq!(page.move_blocks_up(3..5), Some(2..4));
        assert_eq!(
            outline(&page),
            [("T", 0), ("a", 0), ("a2", 1), ("b", 1), ("a1", 1), ("c", 0)]
        );
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn moving_up_over_a_closed_toggle_leaves_it_closed() {
        let mut page = tree(&[
            (TITLE, "T", 0),
            (BlockKind::Toggle { open: false }, "t", 0),
            (TEXT, "hidden", 1),
            (TEXT, "x", 0),
        ]);
        assert_eq!(page.move_blocks_up(3..4), Some(1..2));
        assert_eq!(page.blocks[2].kind, BlockKind::Toggle { open: false });
        assert!(page.is_hidden(3), "its child stays hidden");
    }

    #[test]
    fn moving_a_block_up_inside_another_one() {
        let mut page = sample();
        // "c" dropped right under "a1", one level deeper: a child of "a1".
        let moved = page.move_blocks(
            5..6,
            BlockPlace {
                before: 3,
                depth: 2,
            },
        );
        assert_eq!(moved, Some(3..4));
        assert_eq!(
            outline(&page),
            [("T", 0), ("a", 0), ("a1", 1), ("c", 2), ("a2", 2), ("b", 0)]
        );
    }

    #[test]
    fn a_move_never_goes_deeper_than_the_tree_allows_nor_adopts_the_block_below() {
        let mut too_deep = sample();
        too_deep.move_blocks(
            5..6,
            BlockPlace {
                before: 5,
                depth: 7,
            },
        );
        assert_eq!(too_deep.blocks[5].depth, 1, "at most a child of \"b\"");
        let mut too_shallow = sample();
        // Between "a" and its child "a1": "c" can only be a child of "a".
        too_shallow.move_blocks(
            5..6,
            BlockPlace {
                before: 2,
                depth: 0,
            },
        );
        assert_eq!(outline(&too_shallow)[2], ("c", 1));
        assert_eq!(too_shallow.validate(), Ok(()));
    }

    #[test]
    fn a_group_can_not_move_into_itself_or_above_the_title() {
        let mut page = sample();
        let before = page.clone();
        assert_eq!(
            page.move_blocks(
                1..2,
                BlockPlace {
                    before: 2,
                    depth: 1
                }
            ),
            None
        );
        assert_eq!(
            page.move_blocks(
                1..2,
                BlockPlace {
                    before: 0,
                    depth: 0
                }
            ),
            None
        );
        assert_eq!(
            page.move_blocks(
                0..1,
                BlockPlace {
                    before: 5,
                    depth: 0
                }
            ),
            None
        );
        assert_eq!(page, before);
    }

    #[test]
    fn moving_into_a_closed_toggle_opens_it() {
        let mut page = tree(&[
            (TITLE, "T", 0),
            (BlockKind::Toggle { open: false }, "t", 0),
            (TEXT, "inside", 1),
            (TEXT, "x", 0),
        ]);
        page.move_blocks(
            3..4,
            BlockPlace {
                before: 2,
                depth: 1,
            },
        );
        assert_eq!(page.blocks[1].kind, BlockKind::Toggle { open: true });
        assert!(!page.is_hidden(2));
    }

    #[test]
    fn a_group_that_starts_deeper_than_it_ends_keeps_a_valid_shape() {
        let mut page = sample();
        // "a2" (depth 2) and "b" (depth 0), dropped at the end.
        let moved = page.move_blocks(
            3..5,
            BlockPlace {
                before: 6,
                depth: 0,
            },
        );
        assert_eq!(moved, Some(4..6));
        assert_eq!(outline(&page)[4..], [("a2", 1), ("b", 0)]);
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn tab_on_a_group_nests_each_of_its_top_level_blocks() {
        let mut page = sample();
        assert!(page.indent_blocks(4..6));
        assert_eq!(outline(&page)[4..], [("b", 1), ("c", 1)]);
        assert_eq!(page.parent_of(5), Some(1), "\"c\" is a sibling of \"b\"");
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn shift_tab_on_a_group_brings_it_up_without_nesting_it_in_itself() {
        let mut page = tree(&[
            (TITLE, "T", 0),
            (BULLET, "p", 0),
            (BULLET, "x", 1),
            (BULLET, "y", 1),
        ]);
        assert!(page.outdent_blocks(2..4));
        assert_eq!(outline(&page), [("T", 0), ("p", 0), ("x", 0), ("y", 0)]);
        assert!(!page.outdent_blocks(2..4), "already at the top level");
    }

    #[test]
    fn turn_into_on_a_group_changes_every_text_block() {
        let mut page = tree(&[
            (TITLE, "T", 0),
            (TEXT, "a", 0),
            (BlockKind::Divider, "", 0),
            (TEXT, "b", 0),
        ]);
        assert!(page.turn_blocks_into(1..4, BULLET));
        assert_eq!(page.blocks[1].kind, BULLET);
        assert_eq!(page.blocks[2].kind, BlockKind::Divider);
        assert_eq!(page.blocks[3].kind, BULLET);
        assert!(!page.turn_blocks_into(1..4, BlockKind::Divider));
        assert!(!page.turn_blocks_into(1..4, TITLE));
    }
}
