//! The tree of blocks inside a page (ADR 0004, revised on 2026-11-19).
//!
//! The blocks are kept as a flat list in reading order, each with a depth:
//! a block's children are the blocks right after it with a greater depth.
//! It is the same information as a tree, written the way an indented
//! outline is:
//!
//! ```text
//! Title              depth 0
//! ▸ Toggle           depth 0
//!     Child 1        depth 1
//!     • Bullet       depth 1
//!         Sub-bullet depth 2
//! Paragraph          depth 0
//! ```
//!
//! So a block and everything under it is always a **contiguous range**
//! (`index..subtree_end(index)`): moving or deleting a branch moves or
//! deletes a range. Positions keep working for the cursor, and the editor
//! still draws one line per block.
//!
//! The rules that make this a valid tree are checked by `Page::validate`:
//! the title is at depth 0, a block is at most one level deeper than the
//! block above it, and only blocks that can have children have some.

use std::ops::{Range, RangeInclusive};

use super::Page;
use crate::block::BlockKind;
use crate::caret::Caret;

impl Page {
    // --- Reading the tree -------------------------------------------------------

    /// The index right after a block's last descendant: the block and its
    /// branch are `block_index..subtree_end(block_index)`.
    pub fn subtree_end(&self, block_index: usize) -> usize {
        let depth = self.blocks[block_index].depth;
        self.blocks[block_index + 1..]
            .iter()
            .position(|block| block.depth <= depth)
            .map_or(self.blocks.len(), |offset| block_index + 1 + offset)
    }

    /// Whether a block has children.
    pub fn has_children(&self, block_index: usize) -> bool {
        self.subtree_end(block_index) > block_index + 1
    }

    /// The index of a block's parent, `None` for a top-level block.
    pub fn parent_of(&self, block_index: usize) -> Option<usize> {
        let depth = self.blocks[block_index].depth;
        if depth == 0 {
            return None;
        }
        (0..block_index)
            .rev()
            .find(|&index| self.blocks[index].depth < depth)
    }

    /// The sibling right above a block (same parent), `None` if it is the
    /// first child.
    pub(super) fn previous_sibling(&self, block_index: usize) -> Option<usize> {
        let depth = self.blocks[block_index].depth;
        let above = (0..block_index)
            .rev()
            .find(|&index| self.blocks[index].depth <= depth)?;
        (self.blocks[above].depth == depth).then_some(above)
    }

    /// For each block, whether it is hidden inside a closed toggle (at any
    /// level). Computed in one pass, so the editor can ask on every frame.
    pub fn hidden_blocks(&self) -> Vec<bool> {
        let mut hidden = Vec::with_capacity(self.blocks.len());
        // While inside a closed toggle: its depth. Deeper blocks are hidden.
        let mut closed_toggle_depth: Option<usize> = None;
        for block in &self.blocks {
            if let Some(toggle_depth) = closed_toggle_depth {
                if block.depth > toggle_depth {
                    hidden.push(true);
                    continue;
                }
                closed_toggle_depth = None;
            }
            hidden.push(false);
            if block.kind.is_closed_toggle() {
                closed_toggle_depth = Some(block.depth);
            }
        }
        hidden
    }

    /// Whether a block is hidden inside a closed toggle.
    pub fn is_hidden(&self, block_index: usize) -> bool {
        let mut depth = self.blocks[block_index].depth;
        for index in (0..block_index).rev() {
            // Walking up the ancestors; a top-level block has none left.
            if depth == 0 {
                break;
            }
            let block = &self.blocks[index];
            if block.depth < depth {
                if block.kind.is_closed_toggle() {
                    return true;
                }
                depth = block.depth;
            }
        }
        false
    }

    /// How many bulleted items a block sits under, which picks its bullet's
    /// look (•, ◦, ▪…). Only bullets count: a bullet inside a
    /// toggle or under a paragraph keeps the first look, and only a bullet
    /// inside a bullet changes.
    pub fn bullet_level(&self, block_index: usize) -> usize {
        let mut level = 0;
        let mut ancestor = self.parent_of(block_index);
        while let Some(index) = ancestor {
            if self.blocks[index].kind == BlockKind::Bulleted {
                level += 1;
            }
            ancestor = self.parent_of(index);
        }
        level
    }

    /// The nearest visible block above, `None` above the title.
    pub fn previous_visible(&self, block_index: usize) -> Option<usize> {
        (0..block_index).rev().find(|&index| !self.is_hidden(index))
    }

    /// The nearest visible block below, `None` under the last one.
    pub fn next_visible(&self, block_index: usize) -> Option<usize> {
        let hidden = self.hidden_blocks();
        (block_index + 1..self.blocks.len()).find(|&index| !hidden[index])
    }

    /// Where a new block goes "right after" a block (Enter, the `/` menu, a
    /// new sub-page), and at which depth: the first child of
    /// a block whose children are shown (an open toggle always takes it
    /// inside); after the whole branch of a closed toggle; otherwise the
    /// next sibling.
    pub(crate) fn position_after(&self, block_index: usize) -> (usize, usize) {
        let block = &self.blocks[block_index];
        match block.kind.toggle_open() {
            Some(false) => (self.subtree_end(block_index), block.depth),
            Some(true) => (block_index + 1, block.depth + 1),
            None if self.has_children(block_index) => (block_index + 1, block.depth + 1),
            None => (block_index + 1, block.depth),
        }
    }

    /// The depths a group of blocks can take if it moves right above the
    /// block at `before` (indexes of the page as it is now, the number of
    /// blocks for the very end): from the depth of the block that would be
    /// below it (it must not adopt that block) to one level under the block
    /// that would be above it (if that block can have children). It is the
    /// range [`Page::move_blocks`] brings a wished depth into, so the editor
    /// can show where a dragged group will really land.
    ///
    /// `group` must cover whole branches, as [`Page::group_between`] gives.
    /// Returns `None` when the group can't go there: an empty group or one
    /// holding the title, a place above the title, past the end or inside
    /// the group.
    ///
    /// ```
    /// use atelier_core::{Block, BlockKind, Page};
    ///
    /// let page = Page::from_blocks(vec![
    ///     Block::new(BlockKind::Title, "Trip"),
    ///     Block::new(BlockKind::Bulleted, "Kyoto"),
    ///     Block::new(BlockKind::Bulleted, "Osaka"),
    /// ]);
    /// // "Osaka" dropped back under "Kyoto": its sibling, or its child.
    /// assert_eq!(page.depths_for_move(&(2..3), 2), Some(0..=1));
    /// ```
    pub fn depths_for_move(
        &self,
        group: &Range<usize>,
        before: usize,
    ) -> Option<RangeInclusive<usize>> {
        let block_count = self.blocks.len();
        let inside_the_group = group.start < before && before < group.end;
        if group.is_empty()
            || group.start == 0
            || group.end > block_count
            || before == 0
            || before > block_count
            || inside_the_group
        {
            return None;
        }
        // The blocks around the new place, once the group has left it.
        let above_index = Self::index_above_drop(group, before);
        let below_index = if before == group.start {
            group.end
        } else {
            before
        };
        let above = &self.blocks[above_index];
        let deepest = if above.kind.can_have_children() {
            above.depth + 1
        } else {
            above.depth
        };
        let shallowest = self.blocks.get(below_index).map_or(0, |below| below.depth);
        Some(shallowest..=deepest)
    }

    /// The depths a group dragged by the mouse can take right above the
    /// block at `before`: those of [`Page::depths_for_move`], but, like Tab,
    /// only list items and toggles may become a child of the block above
    /// ([`BlockKind::nests_with_tab`], decided by the group's first block).
    /// Other blocks go at most beside the block above, unless the tree puts
    /// them deeper (dropped between a block and its first child).
    ///
    /// Returns `None` where the group can't go, as `depths_for_move`.
    pub fn depths_for_drag(
        &self,
        group: &Range<usize>,
        before: usize,
    ) -> Option<RangeInclusive<usize>> {
        let allowed = self.depths_for_move(group, before)?;
        if self.blocks[group.start].kind.nests_with_tab() {
            return Some(allowed);
        }
        let above_depth = self.blocks[Self::index_above_drop(group, before)].depth;
        let deepest = above_depth.max(*allowed.start());
        Some(*allowed.start()..=deepest)
    }

    /// The block that will be right above a moved group, once the group has
    /// left its place (indexes of the page before the move). The caller has
    /// checked that the place is valid.
    fn index_above_drop(group: &Range<usize>, before: usize) -> usize {
        if before == group.end {
            group.start - 1
        } else {
            before - 1
        }
    }

    // --- Changing the tree ------------------------------------------------------

    /// Tab: makes a block, with its children, the last child of the sibling
    /// above it. Returns `false`, and changes nothing, if there is no
    /// sibling above or it can't have children. A closed toggle opens, so
    /// the block stays in sight.
    pub fn indent(&mut self, block_index: usize) -> bool {
        let Some(new_parent) = self.previous_sibling(block_index) else {
            return false;
        };
        if !self.blocks[new_parent].kind.can_have_children() {
            return false;
        }
        self.blocks[new_parent].kind.set_open(true);
        let branch_end = self.subtree_end(block_index);
        for block in &mut self.blocks[block_index..branch_end] {
            block.depth += 1;
        }
        true
    }

    /// The Tab key on a block: nests it like [`Page::indent`], but only list
    /// items and toggles ([`BlockKind::nests_with_tab`]). Returns `false`,
    /// and changes nothing, for any other block.
    pub fn tab(&mut self, block_index: usize) -> bool {
        self.blocks[block_index].kind.nests_with_tab() && self.indent(block_index)
    }

    /// The Tab key on selected blocks: each top-level block of the group (its
    /// parent outside the group) that is a list item or a toggle is nested
    /// under the sibling above it; the others stay. Returns `true` if any
    /// block moved.
    pub fn tab_blocks(&mut self, group: Range<usize>) -> bool {
        let roots: Vec<usize> = group
            .clone()
            .filter(|&index| {
                self.parent_of(index)
                    .is_none_or(|parent| parent < group.start)
            })
            .collect();
        let mut changed = false;
        // Indexes don't change: nesting only changes depths.
        for root in roots {
            changed |= self.tab(root);
        }
        changed
    }

    /// Shift+Tab: moves a block, with its children, one level up. Its
    /// siblings below become its children. Returns `false`,
    /// and changes nothing, for a top-level block, or for a block that
    /// can't take those siblings as children.
    pub fn outdent(&mut self, block_index: usize) -> bool {
        let depth = self.blocks[block_index].depth;
        if depth == 0 {
            return false;
        }
        let branch_end = self.subtree_end(block_index);
        let has_siblings_below = self
            .blocks
            .get(branch_end)
            .is_some_and(|below| below.depth == depth);
        if has_siblings_below && !self.blocks[block_index].kind.can_have_children() {
            return false;
        }
        for block in &mut self.blocks[block_index..branch_end] {
            block.depth -= 1;
        }
        true
    }

    /// Opens or closes a toggle or a toggle heading, and returns where the
    /// cursor goes: if it was inside the toggle's hidden children, it moves
    /// to the end of the toggle's text. Does nothing on other blocks.
    pub fn toggle_open(&mut self, block_index: usize, caret: Caret) -> Caret {
        let kind = &mut self.blocks[block_index].kind;
        let Some(open) = kind.toggle_open() else {
            return caret;
        };
        kind.set_open(!open);
        if self.is_hidden(caret.block.min(self.blocks.len() - 1)) {
            return Caret::new(block_index, self.blocks[block_index].text.len());
        }
        caret
    }

    /// Repairs the depths after blocks were removed, merged or changed type:
    /// each block goes up until the block above can be its parent. Never
    /// changes a valid tree.
    pub(crate) fn normalize_depths(&mut self) {
        if let Some(title) = self.blocks.first_mut() {
            title.depth = 0;
        }
        for index in 1..self.blocks.len() {
            let above = &self.blocks[index - 1];
            let deepest_allowed = if above.kind.can_have_children() {
                above.depth + 1
            } else {
                above.depth
            };
            let block = &mut self.blocks[index];
            block.depth = block.depth.min(deepest_allowed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::Block;

    /// A page from (kind, text, depth) triples.
    fn tree(blocks: &[(BlockKind, &str, usize)]) -> Page {
        Page::from_blocks(
            blocks
                .iter()
                .map(|&(kind, text, depth)| Block::new(kind, text).at_depth(depth))
                .collect(),
        )
    }

    fn depths(page: &Page) -> Vec<usize> {
        page.blocks.iter().map(|block| block.depth).collect()
    }

    const OPEN: BlockKind = BlockKind::Toggle { open: true };
    const CLOSED_HEADING: BlockKind = BlockKind::ToggleHeading4 { open: false };
    const CLOSED: BlockKind = BlockKind::Toggle { open: false };
    const TEXT: BlockKind = BlockKind::Paragraph;

    #[test]
    fn a_branch_is_a_block_and_the_deeper_blocks_after_it() {
        let page = tree(&[
            (BlockKind::Title, "T", 0),
            (OPEN, "Toggle", 0),
            (TEXT, "child", 1),
            (TEXT, "grandchild", 2),
            (TEXT, "after", 0),
        ]);
        assert_eq!(page.subtree_end(1), 4);
        assert!(page.has_children(1));
        assert_eq!(page.parent_of(3), Some(2));
        assert_eq!(page.parent_of(4), None);
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn tab_nests_a_block_and_its_children_under_the_sibling_above() {
        let mut page = tree(&[
            (BlockKind::Title, "T", 0),
            (TEXT, "a", 0),
            (TEXT, "b", 0),
            (TEXT, "b child", 1),
        ]);
        assert!(page.indent(2));
        assert_eq!(depths(&page), [0, 0, 1, 2]);
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn tab_needs_a_sibling_above_that_can_have_children() {
        let mut first_child = tree(&[(BlockKind::Title, "T", 0), (TEXT, "a", 0)]);
        assert!(!first_child.indent(1), "the title can't have children");
        let mut under_divider = tree(&[
            (BlockKind::Title, "T", 0),
            (BlockKind::Divider, "", 0),
            (TEXT, "a", 0),
        ]);
        assert!(!under_divider.indent(2));
    }

    #[test]
    fn tab_under_a_closed_toggle_opens_it() {
        let mut page = tree(&[(BlockKind::Title, "T", 0), (CLOSED, "t", 0), (TEXT, "a", 0)]);
        assert!(page.indent(2));
        assert_eq!(page.blocks[1].kind, OPEN);
        assert!(!page.is_hidden(2));
    }

    #[test]
    fn shift_tab_moves_up_and_adopts_the_siblings_below() {
        let mut page = tree(&[
            (BlockKind::Title, "T", 0),
            (TEXT, "parent", 0),
            (TEXT, "first", 1),
            (TEXT, "middle", 1),
            (TEXT, "last", 1),
        ]);
        assert!(page.outdent(3));
        assert_eq!(depths(&page), [0, 0, 1, 0, 1]);
        assert_eq!(page.parent_of(4), Some(3), "\"last\" follows \"middle\"");
        assert!(!page.outdent(1), "already at the top level");
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn closed_toggles_hide_their_whole_branch() {
        let page = tree(&[
            (BlockKind::Title, "T", 0),
            (CLOSED, "t", 0),
            (OPEN, "inner", 1),
            (TEXT, "deep", 2),
            (TEXT, "after", 0),
        ]);
        assert_eq!(page.hidden_blocks(), [false, false, true, true, false]);
        assert!(page.is_hidden(3));
        assert_eq!(page.next_visible(1), Some(4));
        assert_eq!(page.previous_visible(4), Some(1));
    }

    #[test]
    fn a_closed_toggle_heading_hides_its_branch_until_it_opens() {
        let mut page = tree(&[
            (BlockKind::Title, "T", 0),
            (CLOSED_HEADING, "Chapter", 0),
            (TEXT, "inside", 1),
            (TEXT, "after", 0),
        ]);
        assert_eq!(page.hidden_blocks(), [false, false, true, false]);
        assert!(page.is_hidden(2));
        let caret = page.toggle_open(1, Caret::new(2, 3));
        assert_eq!(
            page.blocks[1].kind,
            BlockKind::ToggleHeading4 { open: true }
        );
        assert_eq!(page.hidden_blocks(), [false, false, false, false]);
        assert_eq!(caret, Caret::new(2, 3), "the cursor was not hidden");
    }

    #[test]
    fn closing_a_toggle_heading_brings_a_hidden_cursor_back_to_it() {
        let mut page = tree(&[
            (BlockKind::Title, "T", 0),
            (BlockKind::ToggleHeading1 { open: true }, "Chapter", 0),
            (TEXT, "inside", 1),
        ]);
        let caret = page.toggle_open(1, Caret::new(2, 3));
        assert!(page.blocks[1].kind.is_closed_toggle());
        assert_eq!(caret, Caret::new(1, "Chapter".len()));
    }

    #[test]
    fn only_bullets_inside_bullets_change_their_look() {
        const BULLET: BlockKind = BlockKind::Bulleted;
        let page = tree(&[
            (BlockKind::Title, "T", 0),
            (OPEN, "toggle", 0),
            (BULLET, "in a toggle", 1),
            (BULLET, "in a bullet", 2),
            (TEXT, "paragraph in a bullet", 3),
            (BULLET, "still two bullets up", 4),
        ]);
        assert_eq!(page.bullet_level(2), 0);
        assert_eq!(page.bullet_level(3), 1);
        assert_eq!(page.bullet_level(5), 2);
    }

    #[test]
    fn dragging_nests_only_lists_and_toggles_under_the_block_above() {
        const BULLET: BlockKind = BlockKind::Bulleted;
        let page = tree(&[
            (BlockKind::Title, "T", 0),
            (OPEN, "toggle", 0),
            (TEXT, "inside", 1),
            (TEXT, "p", 0),
            (BULLET, "bullet", 0),
            (TEXT, "text", 0),
        ]);
        let bullet = 4..5;
        let text = 5..6;
        // Under "p": a bullet may become its child, a paragraph may not.
        assert_eq!(page.depths_for_drag(&bullet, 4), Some(0..=1));
        assert_eq!(page.depths_for_drag(&text, 4), Some(0..=0));
        // Under "inside": the paragraph may stay in the toggle, beside it.
        assert_eq!(page.depths_for_drag(&text, 3), Some(0..=1));
        // Between the toggle and its child, the tree puts it inside anyway.
        assert_eq!(page.depths_for_drag(&text, 2), Some(1..=1));
        assert_eq!(page.depths_for_drag(&text, 0), None);
    }

    #[test]
    fn a_dropped_group_can_go_between_the_block_below_and_a_child_of_the_one_above() {
        let page = tree(&[
            (BlockKind::Title, "T", 0),
            (TEXT, "a", 0),
            (TEXT, "a1", 1),
            (TEXT, "b", 0),
            (BlockKind::Divider, "", 0),
            (TEXT, "c", 0),
        ]);
        let c = 5..6;
        assert_eq!(
            page.depths_for_move(&c, 2),
            Some(1..=1),
            "between a and its child"
        );
        assert_eq!(page.depths_for_move(&c, 3), Some(0..=2), "under a1");
        assert_eq!(page.depths_for_move(&c, 5), Some(0..=0), "under a divider");
        assert_eq!(page.depths_for_move(&c, 6), Some(0..=0), "its own place");
        let a = 1..3;
        assert_eq!(
            page.depths_for_move(&a, 1),
            Some(0..=0),
            "the title can't have children"
        );
        assert_eq!(page.depths_for_move(&a, 2), None, "inside itself");
        assert_eq!(page.depths_for_move(&a, 0), None, "above the title");
        assert_eq!(
            page.depths_for_move(&(0..1), 3),
            None,
            "the title never moves"
        );
    }

    #[test]
    fn tab_only_nests_lists_and_toggles() {
        let nests = [
            BlockKind::Bulleted,
            BlockKind::Numbered,
            BlockKind::Toggle { open: true },
        ];
        let stays = [
            TEXT,
            BlockKind::Heading1,
            BlockKind::Todo { checked: false },
            BlockKind::Quote,
            BlockKind::Callout,
        ];
        for kind in nests {
            let mut page = tree(&[(BlockKind::Title, "T", 0), (TEXT, "a", 0), (kind, "b", 0)]);
            assert!(page.tab(2), "{kind:?}");
            assert_eq!(page.blocks[2].depth, 1);
        }
        for kind in stays {
            let mut page = tree(&[(BlockKind::Title, "T", 0), (TEXT, "a", 0), (kind, "b", 0)]);
            assert!(!page.tab(2), "{kind:?}");
            assert_eq!(page.blocks[2].depth, 0);
        }
    }

    #[test]
    fn tab_on_a_group_nests_only_its_lists_and_toggles() {
        const BULLET: BlockKind = BlockKind::Bulleted;
        let mut page = tree(&[
            (BlockKind::Title, "T", 0),
            (BULLET, "a", 0),
            (BULLET, "b", 0),
            (TEXT, "c", 0),
            (BULLET, "d", 0),
        ]);
        assert!(page.tab_blocks(2..5));
        assert_eq!(depths(&page), [0, 0, 1, 0, 1]);
        assert_eq!(page.validate(), Ok(()));
        let mut only_text = tree(&[(BlockKind::Title, "T", 0), (TEXT, "a", 0), (TEXT, "b", 0)]);
        assert!(!only_text.tab_blocks(2..3));
    }

    #[test]
    fn closing_a_toggle_brings_the_cursor_out_of_it() {
        let mut page = tree(&[(BlockKind::Title, "T", 0), (OPEN, "t", 0), (TEXT, "in", 1)]);
        let caret = page.toggle_open(1, Caret::new(2, 1));
        assert_eq!(caret, Caret::new(1, 1));
        assert_eq!(page.blocks[1].kind, CLOSED);
        assert_eq!(page.toggle_open(1, caret), caret);
        assert_eq!(page.blocks[1].kind, OPEN);
    }

    #[test]
    fn normalizing_lifts_blocks_that_lost_their_parent() {
        let mut page = tree(&[
            (BlockKind::Title, "T", 0),
            (BlockKind::Divider, "", 0),
            (TEXT, "orphan", 3),
        ]);
        page.normalize_depths();
        assert_eq!(depths(&page), [0, 0, 0]);
        assert_eq!(page.validate(), Ok(()));
    }
}
