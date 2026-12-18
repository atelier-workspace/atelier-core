//! What the keyboard does to a page.
//!
//! Each operation takes the cursor position, changes the blocks, and returns
//! where the cursor goes next. The reference for these behaviors is in the
//! docs repository (`product/resources.fr.md`).

use std::ops::Range;

use super::Page;
use crate::block::marks;
use crate::block::{Block, BlockKind, new_table_of};
use crate::caret::Caret;
use crate::ids::DocumentId;

impl Page {
    /// Replaces the bytes in `range` of a block's text with `new_text`, and
    /// returns the cursor position right after the inserted text.
    ///
    /// This is the single entry point for typing, deleting and pasting. Line
    /// breaks in `new_text` become spaces, because a block holds a single
    /// line, except in a code block, which keeps them (as `\n`, whatever the
    /// line ends of the pasted text). Pasting several lines as several blocks
    /// is [`Page::paste_blocks`].
    ///
    /// Returns `None`, and changes nothing, when the block cannot hold text
    /// (a divider). Found by the property tests: without this check, typing
    /// on a divider gave it text and put the cursor on it.
    pub fn replace_text(
        &mut self,
        block_index: usize,
        range: Range<usize>,
        new_text: &str,
    ) -> Option<Caret> {
        let block = &mut self.blocks[block_index];
        if !block.kind.has_text() {
            return None;
        }
        // Only `insert_mention` puts mention characters in a text.
        let new_text = new_text.replace(crate::block::INLINE_OBJECT_CHARACTER, "");
        // Typed or pasted line breaks stay in code; elsewhere a line break
        // only comes from Shift+Enter (`insert_line_break`).
        let inserted_text = if block.kind.holds_source() {
            new_text.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            new_text.replace(['\n', '\r'], " ")
        };
        block.text.replace_range(range.clone(), &inserted_text);
        marks::shift_for_replacement(&mut block.marks, range.clone(), inserted_text.len());
        Some(Caret::new(block_index, range.start + inserted_text.len()))
    }

    /// Enter key: splits the block at the cursor, and returns the new
    /// cursor (usually the start of the new block).
    ///
    /// The text after the cursor moves to a new block below. Its type follows
    /// these rules:
    ///
    /// - a list item, to-do or toggle continues the list (a to-do starts
    ///   unticked);
    /// - anything else (title, heading, quote, callout) is followed by a
    ///   paragraph;
    /// - Enter on an **empty** list item ends the list: a nested item moves
    ///   one level up, a top-level item turns into a paragraph;
    /// - the new block goes inside an open toggle or a block with children
    ///   (as its first child), after the whole branch of a closed toggle,
    ///   and right below otherwise;
    /// - at the **start** of a block that has text (except the title), the
    ///   block itself moves down, with its type and children, under a new
    ///   empty paragraph; the cursor stays at its start;
    /// - in a database page (only a title), nothing happens.
    ///
    /// ```
    /// use atelier_core::{Caret, Page};
    ///
    /// let mut page = Page::new("Notes");
    /// page.blocks[1].text = "Hello world".to_string();
    ///
    /// // Cursor after "Hello", press Enter.
    /// let caret = page.split(Caret::new(1, 5));
    ///
    /// assert_eq!(page.blocks[1].text, "Hello");
    /// assert_eq!(page.blocks[2].text, " world");
    /// assert_eq!(caret, Caret::new(2, 0)); // start of the new block
    /// ```
    pub fn split(&mut self, caret: Caret) -> Caret {
        // A database page holds only its title: Enter there does nothing.
        if self.is_database() {
            return caret;
        }
        let kind = self.blocks[caret.block].kind;

        if kind.holds_source() {
            return self.enter_in_code(caret);
        }

        if kind.continues_on_enter() && self.blocks[caret.block].text.is_empty() {
            if !self.outdent(caret.block) {
                self.blocks[caret.block].kind = BlockKind::Paragraph;
            }
            return Caret::new(caret.block, 0);
        }

        let (new_index, new_depth) = self.position_after(caret.block);
        if !kind.has_text() {
            self.blocks.insert(
                new_index,
                Block::new(BlockKind::Paragraph, "").at_depth(new_depth),
            );
            return Caret::new(new_index, 0);
        }

        // At the start of a block, Enter pushes the whole block down (with
        // its type and its children) under a new empty paragraph. The title can't move: it gets a paragraph below instead.
        // An empty block falls through: Enter there adds a block below.
        let at_start_of_text = caret.offset == 0 && !self.blocks[caret.block].text.is_empty();
        if at_start_of_text && kind != BlockKind::Title {
            let (depth, font) = (
                self.blocks[caret.block].depth,
                self.blocks[caret.block].font,
            );
            self.blocks.insert(
                caret.block,
                Block::new(BlockKind::Paragraph, "")
                    .at_depth(depth)
                    .in_font(font),
            );
            return Caret::new(caret.block + 1, 0);
        }

        let text_after_caret = self.blocks[caret.block].text.split_off(caret.offset);
        let marks_after_caret = marks::split_off(&mut self.blocks[caret.block].marks, caret.offset);
        let new_kind = match kind {
            BlockKind::Todo { .. } => BlockKind::Todo { checked: false },
            // Inside an open toggle, Enter writes its content.
            BlockKind::Toggle { open: true } => BlockKind::Paragraph,
            BlockKind::Toggle { open: false } => BlockKind::Toggle { open: true },
            list_kind if list_kind.continues_on_enter() => list_kind,
            _ => BlockKind::Paragraph,
        };
        self.blocks.insert(
            new_index,
            Block::new(new_kind, text_after_caret)
                .at_depth(new_depth)
                .with_marks(marks_after_caret)
                .in_font(self.blocks[caret.block].font),
        );
        Caret::new(new_index, 0)
    }

    /// Backspace pressed at the very start of a block. Returns the new cursor
    /// position, or `None` when there is nothing to do (start of the title).
    ///
    /// This happens in steps:
    ///
    /// 1. if the block above is empty (and has no children), it is removed:
    ///    the block moves up and keeps its type. It undoes Enter at the
    ///    start of a block;
    /// 2. a typed block (list item, heading, quote…) turns back into a
    ///    plain paragraph, keeping its text;
    /// 3. a nested paragraph moves one level up;
    /// 4. a top-level paragraph merges into the visible block above it, and
    ///    its children follow it there.
    ///
    /// Page blocks and tables are never deleted this way: below one,
    /// Backspace only moves the cursor to the end of the nearest text block
    /// above, jumping over any other in between (ADR 0004, ADR 0074).
    pub fn backspace_at_start(&mut self, block_index: usize) -> Option<Caret> {
        let kind = self.blocks[block_index].kind;
        if kind.has_text() && kind != BlockKind::Title && self.empty_block_above(block_index) {
            self.blocks.remove(block_index - 1);
            return Some(Caret::new(block_index - 1, 0));
        }
        match kind {
            BlockKind::Title
            | BlockKind::Page { .. }
            | BlockKind::DatabaseView { .. }
            | BlockKind::Image { .. }
            | BlockKind::LinkedImage { .. }
            | BlockKind::File { .. }
            | BlockKind::WhiteboardEmbed { .. }
            | BlockKind::Table => None,
            // Lines of code can't go into a paragraph: only an empty code
            // block turns back into text.
            BlockKind::Code | BlockKind::Equation if !self.blocks[block_index].text.is_empty() => {
                None
            }
            BlockKind::Paragraph if self.outdent(block_index) => Some(Caret::new(block_index, 0)),
            BlockKind::Paragraph | BlockKind::Divider => self.merge_into_previous(block_index),
            _ => {
                self.blocks[block_index].kind = BlockKind::Paragraph;
                Some(Caret::new(block_index, 0))
            }
        }
    }

    /// Whether the block right above is an empty text block with no
    /// children (never the title), which Backspace can remove without
    /// losing anything. A hidden block is never right above a visible one
    /// without its closed toggle, which has children.
    fn empty_block_above(&self, block_index: usize) -> bool {
        let Some(above_index) = block_index.checked_sub(1) else {
            return false;
        };
        let above = &self.blocks[above_index];
        above_index > 0
            && above.kind.has_text()
            && above.text.is_empty()
            && !self.has_children(above_index)
    }

    /// Delete key pressed at the very end of a block: pulls the next visible
    /// block's text into this one. Returns `None` on the last block.
    pub fn delete_at_end(&mut self, block_index: usize) -> Option<Caret> {
        let next_index = self.next_visible(block_index)?;
        let length_before = self.blocks[block_index].text.len();
        self.merge_into_previous(next_index).map(|_| {
            let offset = length_before.min(self.blocks[block_index].text.len());
            Caret::new(block_index, offset)
        })
    }

    /// Appends the text of a block to the visible block above it, removes
    /// it, and returns the cursor at the junction. Dividers have no text, so
    /// they are simply removed instead. The children of a removed block
    /// become children of the block it merged into (or move up, if that
    /// block can't have children).
    ///
    /// Page blocks and tables are protected: they are never merged away, and
    /// when the block above is one, nothing changes and the cursor jumps
    /// to the nearest text block above.
    fn merge_into_previous(&mut self, block_index: usize) -> Option<Caret> {
        if block_index == 0 || self.blocks[block_index].kind.survives_typing() {
            return None;
        }
        // The block above on screen: blocks inside a closed toggle are skipped.
        let previous_index = self.previous_visible(block_index)?;

        if self.blocks[previous_index].kind.survives_typing() {
            // The title holds text, so there is always a block to land on.
            let landing_index = (0..previous_index)
                .rev()
                .find(|&index| self.blocks[index].kind.has_text())?;
            let end_of_landing = self.blocks[landing_index].text.len();
            return Some(Caret::new(landing_index, end_of_landing));
        }

        // Text cannot be merged into a divider: remove the divider instead.
        if !self.blocks[previous_index].kind.has_text() {
            self.blocks.remove(previous_index);
            self.normalize_depths();
            let caret_block = block_index - 1;
            return Some(Caret::new(caret_block, 0));
        }
        // A divider being merged just disappears; the cursor goes to the end
        // of the block above.
        if !self.blocks[block_index].kind.has_text() {
            self.blocks.remove(block_index);
            self.normalize_depths();
            let end_of_previous = self.blocks[previous_index].text.len();
            return Some(Caret::new(previous_index, end_of_previous));
        }

        // The children of the merged block are re-attached under the block
        // it merges into.
        let children_end = self.subtree_end(block_index);
        let removed_depth = self.blocks[block_index].depth;
        let new_parent_depth = self.blocks[previous_index].depth;
        for child in &mut self.blocks[block_index + 1..children_end] {
            child.depth = child.depth - removed_depth + new_parent_depth;
        }
        let mut removed_block = self.blocks.remove(block_index);
        let junction = self.blocks[previous_index].text.len();
        // Merged into the title or code, the text loses its styles, and
        // its mentions.
        if !self.blocks[previous_index].kind.holds_styles() {
            removed_block.clear_styles();
        }
        // Lines of code merged into another type, or anything merged into
        // the title (one line), are joined by spaces.
        let target_kind = self.blocks[previous_index].kind;
        let keeps_lines = target_kind.holds_line_breaks()
            && (!removed_block.kind.holds_source() || target_kind.holds_source());
        let merged_text = if keeps_lines {
            removed_block.text
        } else {
            removed_block.text.replace('\n', " ")
        };
        let target = &mut self.blocks[previous_index];
        target.text.push_str(&merged_text);
        // The styles come along, where the target can have styles.
        if target.kind.holds_styles() {
            marks::append(&mut target.marks, removed_block.marks, junction);
        }
        self.normalize_depths();
        Some(Caret::new(previous_index, junction))
    }

    /// Enter inside a code block: a new line, at the cursor. On an empty
    /// last line, the code block ends instead: that line goes, and a
    /// paragraph follows the block, with the cursor in it.
    fn enter_in_code(&mut self, caret: Caret) -> Caret {
        let text = &self.blocks[caret.block].text;
        let on_empty_last_line = caret.offset == text.len() && text.ends_with('\n');
        if on_empty_last_line {
            self.blocks[caret.block].text.pop();
            let (new_index, depth) = self.position_after(caret.block);
            self.blocks.insert(
                new_index,
                Block::new(BlockKind::Paragraph, "").at_depth(depth),
            );
            return Caret::new(new_index, 0);
        }
        self.blocks[caret.block].text.insert(caret.offset, '\n');
        Caret::new(caret.block, caret.offset + 1)
    }

    /// Shift+Enter: a line break at the cursor, the text staying in the
    /// same block (a new line of a paragraph, of a list item…). The text
    /// typed after it keeps the styles around, as typing does. Returns the
    /// cursor after the break, or `None` (nothing changed) in a block that
    /// can't hold one (the title, a divider).
    ///
    /// ```
    /// use atelier_core::{Caret, Page};
    ///
    /// let mut page = Page::new("Notes");
    /// page.replace_text(1, 0..0, "roses violets");
    /// let caret = page.insert_line_break(Caret::new(1, 5)).unwrap();
    /// assert_eq!(page.blocks[1].text, "roses\n violets");
    /// assert_eq!(caret, Caret::new(1, 6));
    /// ```
    pub fn insert_line_break(&mut self, caret: Caret) -> Option<Caret> {
        let block = &mut self.blocks[caret.block];
        if !block.kind.holds_line_breaks() || caret.offset > block.text.len() {
            return None;
        }
        block.text.insert(caret.offset, '\n');
        marks::shift_for_replacement(&mut block.marks, caret.offset..caret.offset, 1);
        Some(Caret::new(caret.block, caret.offset + 1))
    }

    /// Tab inside a code block: four spaces at the cursor. Returns `None`,
    /// and changes nothing, outside code (Tab then nests the block, see
    /// [`Page::tab`]).
    pub fn tab_in_code(&mut self, caret: Caret) -> Option<Caret> {
        if !self.blocks[caret.block].kind.holds_source() {
            return None;
        }
        self.replace_text(caret.block, caret.offset..caret.offset, "    ")
    }

    /// Code just turned into another type (`was_code`), or a block whose
    /// type can't hold line breaks: it becomes one block per line, of the
    /// same type and depth, as the lines of code were meant. A paragraph's
    /// Shift+Enter line breaks stay when it changes type. Returns how many
    /// blocks it now takes.
    pub(crate) fn split_lines_into_blocks(&mut self, block_index: usize, was_code: bool) -> usize {
        let block = &self.blocks[block_index];
        let splits = (was_code && !block.kind.holds_source()) || !block.kind.holds_line_breaks();
        if !splits || !block.text.contains('\n') {
            return 1;
        }
        let (kind, depth) = (block.kind, block.depth);
        let mut lines: Vec<String> = block.text.split('\n').map(str::to_string).collect();
        self.blocks[block_index].text = lines.remove(0);
        let line_count = lines.len();
        self.blocks.splice(
            block_index + 1..block_index + 1,
            lines
                .into_iter()
                .map(|line| Block::new(kind, line).at_depth(depth)),
        );
        1 + line_count
    }

    /// Markdown shortcuts, checked by the app after every insertion (each
    /// keystroke, each paste).
    ///
    /// If the text before the cursor of a paragraph is exactly a shortcut
    /// (see [`BlockKind::markdown_shortcut`]), the shortcut is removed and the
    /// block changes type. `---` turns the block into a divider and moves the
    /// rest of its text to a new paragraph below. Returns the new cursor
    /// position if a shortcut was applied, `None` otherwise.
    pub fn apply_markdown_shortcut(&mut self, caret: Caret) -> Option<Caret> {
        let block = &self.blocks[caret.block];
        if block.kind != BlockKind::Paragraph {
            return None;
        }
        let typed_prefix = &block.text[..caret.offset];

        if Some(typed_prefix) == BlockKind::Divider.markdown_shortcut() {
            self.replace_text(caret.block, 0..caret.offset, "");
            let block = &mut self.blocks[caret.block];
            block.kind = BlockKind::Divider;
            let text_after_shortcut = std::mem::take(&mut block.text);
            let marks_after_shortcut = std::mem::take(&mut block.marks);
            // The paragraph below takes the text, and the children: a
            // divider can't have any.
            let depth = block.depth;
            self.blocks.insert(
                caret.block + 1,
                Block::new(BlockKind::Paragraph, text_after_shortcut)
                    .at_depth(depth)
                    .with_marks(marks_after_shortcut),
            );
            return Some(Caret::new(caret.block + 1, 0));
        }

        if Some(typed_prefix) == BlockKind::Code.markdown_shortcut() {
            self.replace_text(caret.block, 0..caret.offset, "");
            let block = &mut self.blocks[caret.block];
            block.kind = BlockKind::Code;
            block.clear_styles();
            // A code block can't have children: they move up.
            self.normalize_depths();
            return Some(Caret::new(caret.block, 0));
        }

        let new_kind = BlockKind::from_markdown_prefix(typed_prefix)?;
        self.replace_text(caret.block, 0..caret.offset, "");
        self.blocks[caret.block].kind = new_kind;
        Some(Caret::new(caret.block, 0))
    }

    /// "Turn into…": changes a block's type and keeps its text. Returns the
    /// cursor at the end of the block.
    ///
    /// Turning a block into a divider moves its text into a new paragraph
    /// below (a divider has no text), and the returned cursor points there.
    ///
    /// Returns `None`, and changes nothing, if the title or a page block is
    /// involved: the title cannot change type and no other block can become a
    /// title; a page block stays a page block, and only the
    /// [`Workspace`](crate::Workspace) creates them (they need a page). A
    /// table is refused too: text has no cells, and its cells are more than
    /// a text ([`Page::place_table_block`] adds one).
    pub fn turn_into(&mut self, block_index: usize, new_kind: BlockKind) -> Option<Caret> {
        let current_kind = self.blocks[block_index].kind;
        let involves_title = current_kind == BlockKind::Title || new_kind == BlockKind::Title;
        let involves_page_block = current_kind.needs_a_document() || new_kind.needs_a_document();
        let involves_table = current_kind == BlockKind::Table || new_kind == BlockKind::Table;
        if involves_title || involves_page_block || involves_table {
            return None;
        }
        let was_code = self.blocks[block_index].kind.holds_source();
        if new_kind == BlockKind::Divider {
            let block = &mut self.blocks[block_index];
            let moved_text = std::mem::take(&mut block.text);
            let moved_marks = std::mem::take(&mut block.marks);
            block.kind = BlockKind::Divider;
            // The paragraph below takes the text, and the children.
            let depth = block.depth;
            self.blocks.insert(
                block_index + 1,
                Block::new(BlockKind::Paragraph, moved_text)
                    .at_depth(depth)
                    .with_marks(moved_marks),
            );
            // Lines of code become one paragraph each.
            self.split_lines_into_blocks(block_index + 1, was_code);
            return Some(Caret::new(block_index + 1, 0));
        }
        let block = &mut self.blocks[block_index];
        block.kind = new_kind;
        // Only an image or a file keeps a layout and an origin (ADR 0080).
        if !matches!(
            new_kind,
            BlockKind::Image { .. } | BlockKind::LinkedImage { .. } | BlockKind::File { .. }
        ) {
            block.media = None;
        }
        // A title or a code block has no styles.
        if !new_kind.holds_styles() {
            block.clear_styles();
        }
        // A URL is one line.
        if new_kind == BlockKind::Url && !was_code {
            block.text = block.text.replace('\n', " ");
        }
        self.split_lines_into_blocks(block_index, was_code);
        // A code block can't have children: they move up.
        self.normalize_depths();
        Some(Caret::new(block_index, self.blocks[block_index].text.len()))
    }

    /// Inserts an empty block of the given type below a block, and returns
    /// the cursor inside it. Used by the `/` menu when the current block
    /// already has text. A divider is followed by an empty paragraph, so the
    /// cursor always lands in a block that can hold text.
    ///
    /// Returns `None`, and changes nothing, for a title (a page has exactly
    /// one; found by the property tests), for a page block (only the
    /// [`Workspace`](crate::Workspace) creates them) and for a table
    /// ([`Page::place_table_block`] adds one).
    pub fn insert_block_after(&mut self, block_index: usize, kind: BlockKind) -> Option<Caret> {
        if matches!(kind, BlockKind::Title | BlockKind::Table) || kind.needs_a_document() {
            return None;
        }
        let (new_index, depth) = self.position_after(block_index);
        self.blocks
            .insert(new_index, Block::new(kind, "").at_depth(depth));
        if kind == BlockKind::Divider {
            self.blocks.insert(
                new_index + 1,
                Block::new(BlockKind::Paragraph, "").at_depth(depth),
            );
            return Some(Caret::new(new_index + 1, 0));
        }
        Some(Caret::new(new_index, 0))
    }

    /// Puts the block of a new sub-page at `block_index`, and returns the
    /// index where it landed. `page_block_kind` is the block linking it, a
    /// [`BlockKind::Page`]. Like the `/page` command, it replaces an
    /// empty paragraph there; any other block is kept and the new block goes
    /// right below it. Only the workspace calls this, as it also creates the
    /// page.
    pub(crate) fn place_page_block(
        &mut self,
        block_index: usize,
        page_block_kind: BlockKind,
    ) -> usize {
        debug_assert!(page_block_kind.linked_page().is_some());
        self.place_block(block_index, page_block_kind)
    }

    /// Puts a new block of a type without text at `block_index` (an empty
    /// paragraph there is replaced, any other block is kept and the new one
    /// goes right below it), and returns where it landed.
    pub(crate) fn place_block(&mut self, block_index: usize, page_block_kind: BlockKind) -> usize {
        let target = &self.blocks[block_index];
        if target.kind == BlockKind::Paragraph
            && target.text.is_empty()
            && !self.has_children(block_index)
        {
            let block = &mut self.blocks[block_index];
            block.kind = page_block_kind;
            block.table = new_table_of(page_block_kind);
            return block_index;
        }
        let (new_index, depth) = self.position_after(block_index);
        self.blocks
            .insert(new_index, Block::new(page_block_kind, "").at_depth(depth));
        new_index
    }

    /// Adds a page block for `sub_page` at the very end of the page, at the
    /// top level: where a page restored from the trash comes back. Only the
    /// workspace calls this, as it also restores the sub-page.
    pub(crate) fn append_page_block(&mut self, sub_page: DocumentId) {
        self.blocks
            .push(Block::new(BlockKind::Page { page: sub_page }, ""));
    }

    /// Removes the page block of `sub_page` and returns the index it had, or
    /// `None` if this page has no block for it. Only the workspace calls
    /// this, as it also deletes the sub-page.
    pub(crate) fn remove_page_block(&mut self, sub_page: DocumentId) -> Option<usize> {
        let block_index = self.page_block_index(sub_page)?;
        self.blocks.remove(block_index);
        self.normalize_depths();
        Some(block_index)
    }

    /// The index of the page block of `sub_page`.
    pub(crate) fn page_block_index(&self, sub_page: DocumentId) -> Option<usize> {
        self.blocks
            .iter()
            .position(|block| block.kind.linked_page() == Some(sub_page))
    }

    /// Takes out the page block of `sub_page`, to put it elsewhere. Only the
    /// workspace calls this, as it also moves the sub-page.
    pub(crate) fn take_page_block(&mut self, sub_page: DocumentId) -> Option<Block> {
        let block_index = self.page_block_index(sub_page)?;
        let page_block = self.blocks.remove(block_index);
        self.normalize_depths();
        Some(page_block)
    }

    /// Puts a page block taken from a page next to the page block of
    /// `neighbor` (the id, and whether it goes after it), at its depth, or
    /// at the very end at the top level without a neighbor. Only the
    /// workspace calls this.
    pub(crate) fn insert_page_block(
        &mut self,
        mut page_block: Block,
        neighbor: Option<(DocumentId, bool)>,
    ) {
        let place = neighbor.and_then(|(neighbor_page, goes_after)| {
            let neighbor_index = self.page_block_index(neighbor_page)?;
            let index = if goes_after {
                self.subtree_end(neighbor_index)
            } else {
                neighbor_index
            };
            Some((index, self.blocks[neighbor_index].depth))
        });
        let (index, depth) = place.unwrap_or((self.blocks.len(), 0));
        page_block.depth = depth;
        self.blocks.insert(index, page_block);
    }

    /// Ticks or unticks a to-do. Does nothing on other block types.
    pub fn toggle_todo(&mut self, block_index: usize) {
        if let BlockKind::Todo { checked } = &mut self.blocks[block_index].kind {
            *checked = !*checked;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page::InvariantError;
    use crate::test_support::{kinds, page_with, texts};

    // --- Code blocks ----------------------------------------------------------

    const CODE: BlockKind = BlockKind::Code;
    const TEXT: BlockKind = BlockKind::Paragraph;

    #[test]
    fn only_the_title_never_holds_line_breaks() {
        let code = page_with(&[(BlockKind::Title, "T"), (CODE, "a\nb")]);
        assert_eq!(code.validate(), Ok(()));
        let text = page_with(&[(BlockKind::Title, "T"), (TEXT, "a\nb")]);
        assert_eq!(text.validate(), Ok(()), "Shift+Enter");
        let title = page_with(&[(BlockKind::Title, "a\nb")]);
        assert_eq!(title.validate(), Err(InvariantError::LineBreak(0)));
        let carriage_return = page_with(&[(BlockKind::Title, "T"), (CODE, "a\rb")]);
        assert_eq!(
            carriage_return.validate(),
            Err(InvariantError::LineBreak(1))
        );
    }

    #[test]
    fn shift_enter_breaks_the_line_inside_the_block() {
        let mut page = page_with(&[(BlockKind::Title, "T"), (TEXT, "roses violets")]);
        page.set_style(1, 0..5, &crate::block::TextStyle::Bold, true);
        let caret = page.insert_line_break(Caret::new(1, 5)).unwrap();
        assert_eq!(page.blocks.len(), 2, "still one paragraph");
        assert_eq!(page.blocks[1].text, "roses\n violets");
        assert_eq!(caret, Caret::new(1, 6));
        assert_eq!(page.blocks[1].marks[0].range, 0..6, "bold continues");
        assert_eq!(page.validate(), Ok(()));
        assert_eq!(page.insert_line_break(Caret::new(0, 1)), None, "the title");
    }

    #[test]
    fn a_paragraph_keeps_its_line_breaks_when_it_changes_type() {
        let mut page = page_with(&[(BlockKind::Title, "T"), (TEXT, "a\nb")]);
        page.turn_into(1, BlockKind::Quote);
        assert_eq!(page.blocks.len(), 2);
        assert_eq!(page.blocks[1].text, "a\nb");
    }

    #[test]
    fn three_backticks_start_a_code_block() {
        let mut page = page_with(&[(BlockKind::Title, "T"), (TEXT, "```")]);
        let caret = page.apply_markdown_shortcut(Caret::new(1, 3));
        assert_eq!(caret, Some(Caret::new(1, 0)));
        assert_eq!(kinds(&page), [BlockKind::Title, CODE]);
        assert_eq!(texts(&page), ["T", ""]);
    }

    #[test]
    fn enter_in_code_adds_a_line() {
        let mut page = page_with(&[(BlockKind::Title, "T"), (CODE, "ab")]);
        let caret = page.split(Caret::new(1, 1));
        assert_eq!(texts(&page), ["T", "a\nb"]);
        assert_eq!(caret, Caret::new(1, 2));
        // At the start too: a line above, not a block.
        let caret = page.split(Caret::new(1, 0));
        assert_eq!(texts(&page), ["T", "\na\nb"]);
        assert_eq!(caret, Caret::new(1, 1));
    }

    #[test]
    fn enter_on_an_empty_last_line_leaves_the_code_block() {
        let mut page = page_with(&[(BlockKind::Title, "T"), (CODE, "ab\n")]);
        let caret = page.split(Caret::new(1, 3));
        assert_eq!(kinds(&page), [BlockKind::Title, CODE, TEXT]);
        assert_eq!(texts(&page), ["T", "ab", ""]);
        assert_eq!(caret, Caret::new(2, 0));
    }

    #[test]
    fn text_pasted_in_code_keeps_its_lines() {
        let mut page = page_with(&[(BlockKind::Title, "T"), (CODE, ""), (TEXT, "")]);
        let caret = page.replace_text(1, 0..0, "x\r\ny\rz");
        assert_eq!(
            texts(&page)[1],
            "x\ny\nz",
            "Windows and old Mac line ends too"
        );
        assert_eq!(caret, Some(Caret::new(1, 5)));
        page.replace_text(2, 0..0, "x\ny");
        assert_eq!(texts(&page)[2], "x y", "other blocks stay one line");
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn tab_in_code_inserts_four_spaces() {
        let mut page = page_with(&[(BlockKind::Title, "T"), (CODE, "ab"), (TEXT, "c")]);
        assert_eq!(page.tab_in_code(Caret::new(1, 1)), Some(Caret::new(1, 5)));
        assert_eq!(texts(&page)[1], "a    b");
        assert_eq!(page.tab_in_code(Caret::new(2, 0)), None, "not code");
    }

    #[test]
    fn backspace_at_the_start_of_code_only_empties_it_into_text() {
        let mut page = page_with(&[(BlockKind::Title, "T"), (TEXT, "p"), (CODE, "a\nb")]);
        assert_eq!(
            page.backspace_at_start(2),
            None,
            "code with lines stays as it is"
        );
        assert_eq!(texts(&page), ["T", "p", "a\nb"]);
        let mut empty = page_with(&[(BlockKind::Title, "T"), (TEXT, "p"), (CODE, "")]);
        assert_eq!(empty.backspace_at_start(2), Some(Caret::new(2, 0)));
        assert_eq!(kinds(&empty)[2], TEXT);
    }

    #[test]
    fn code_turned_into_another_type_puts_each_line_in_its_own_block() {
        let mut page = page_with(&[(BlockKind::Title, "T"), (CODE, "a\nb\nc"), (TEXT, "after")]);
        page.turn_into(1, BlockKind::Bulleted);
        assert_eq!(texts(&page), ["T", "a", "b", "c", "after"]);
        assert_eq!(kinds(&page)[1..4], [BlockKind::Bulleted; 3]);
        assert_eq!(page.validate(), Ok(()));
        let mut divider = page_with(&[(BlockKind::Title, "T"), (CODE, "a\nb")]);
        divider.turn_into(1, BlockKind::Divider);
        assert_eq!(texts(&divider), ["T", "", "a", "b"]);
        assert_eq!(divider.validate(), Ok(()));
    }

    #[test]
    fn a_block_turned_into_code_hands_its_children_up() {
        let mut page = page_with(&[(BlockKind::Title, "T"), (TEXT, "p"), (TEXT, "child")]);
        page.blocks[2].depth = 1;
        page.turn_into(1, CODE);
        assert_eq!(page.blocks[2].depth, 0);
        assert_eq!(page.validate(), Ok(()));
        let mut shortcut = page_with(&[(BlockKind::Title, "T"), (TEXT, "```"), (TEXT, "child")]);
        shortcut.blocks[2].depth = 1;
        shortcut.apply_markdown_shortcut(Caret::new(1, 3));
        assert_eq!(shortcut.validate(), Ok(()));
    }

    #[test]
    fn code_merged_into_text_joins_its_lines_with_spaces() {
        let mut page = page_with(&[(BlockKind::Title, "T"), (TEXT, "p"), (CODE, "a\nb")]);
        page.delete_at_end(1);
        assert_eq!(texts(&page), ["T", "pa b"]);
        assert_eq!(page.validate(), Ok(()));
        let mut into_code = page_with(&[(BlockKind::Title, "T"), (CODE, "x\ny"), (CODE, "a\nb")]);
        into_code.delete_at_end(1);
        assert_eq!(
            texts(&into_code),
            ["T", "x\nya\nb"],
            "code into code keeps its lines"
        );
    }

    #[test]
    fn enter_in_the_title_of_a_database_does_nothing() {
        let mut page = Page::new_database("Books");
        let caret = Caret::new(0, 2);
        assert_eq!(page.split(caret), caret);
        assert_eq!(page.blocks.len(), 1);
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn split_paragraph_in_the_middle() {
        let mut page = page_with(&[(BlockKind::Title, "T"), (BlockKind::Paragraph, "Bonjour")]);
        let caret = page.split(Caret::new(1, 3));
        assert_eq!(texts(&page), ["T", "Bon", "jour"]);
        assert_eq!(caret, Caret::new(2, 0));
    }

    #[test]
    fn split_title_creates_paragraph() {
        let mut page = page_with(&[(BlockKind::Title, "Ma page")]);
        page.split(Caret::new(0, 7));
        assert_eq!(kinds(&page), [BlockKind::Title, BlockKind::Paragraph]);
    }

    #[test]
    fn split_heading_creates_paragraph_but_list_continues() {
        let mut page = page_with(&[
            (BlockKind::Title, ""),
            (BlockKind::Heading1, "H"),
            (BlockKind::Todo { checked: true }, "fait"),
        ]);
        page.split(Caret::new(1, 1));
        assert_eq!(page.blocks[2].kind, BlockKind::Paragraph);
        page.split(Caret::new(3, 4));
        assert_eq!(page.blocks[4].kind, BlockKind::Todo { checked: false });
    }

    #[test]
    fn enter_at_the_start_of_a_block_pushes_it_down_under_an_empty_paragraph() {
        let mut page = page_with(&[
            (BlockKind::Title, "T"),
            (BlockKind::Heading1, "Chapter"),
            (BlockKind::Paragraph, "child"),
        ]);
        page.blocks[2].depth = 1;
        let caret = page.split(Caret::new(1, 0));
        assert_eq!(
            kinds(&page),
            [
                BlockKind::Title,
                BlockKind::Paragraph,
                BlockKind::Heading1,
                BlockKind::Paragraph
            ]
        );
        assert_eq!(texts(&page), ["T", "", "Chapter", "child"]);
        assert_eq!(caret, Caret::new(2, 0), "the cursor stays on the heading");
        assert_eq!(page.blocks[3].depth, 1, "the heading keeps its children");
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn backspace_under_an_empty_block_moves_the_block_up_with_its_type() {
        let mut page = page_with(&[
            (BlockKind::Title, "T"),
            (BlockKind::Heading1, "Chapter"),
            (BlockKind::Paragraph, "child"),
        ]);
        page.blocks[2].depth = 1;
        let original = page.clone();
        let caret = page.split(Caret::new(1, 0));
        // Backspace undoes Enter: the heading comes back up, still a heading.
        assert_eq!(page.backspace_at_start(caret.block), Some(Caret::new(1, 0)));
        assert_eq!(page.blocks, original.blocks);
    }

    #[test]
    fn backspace_does_not_remove_an_empty_block_that_has_children() {
        let mut page = page_with(&[
            (BlockKind::Title, "T"),
            (BlockKind::Bulleted, ""),
            (BlockKind::Bulleted, "child"),
        ]);
        page.blocks[2].depth = 1;
        page.backspace_at_start(2);
        assert_eq!(texts(&page), ["T", "", "child"]);
    }

    #[test]
    fn enter_at_the_start_of_the_title_still_adds_a_paragraph_below() {
        let mut page = page_with(&[(BlockKind::Title, "Ma page")]);
        let caret = page.split(Caret::new(0, 0));
        assert_eq!(texts(&page), ["", "Ma page"]);
        assert_eq!(kinds(&page), [BlockKind::Title, BlockKind::Paragraph]);
        assert_eq!(caret, Caret::new(1, 0));
    }

    #[test]
    fn enter_in_an_open_toggle_writes_inside_it() {
        let mut page = page_with(&[
            (BlockKind::Title, ""),
            (BlockKind::Toggle { open: true }, "Details"),
            (BlockKind::Callout, "Note"),
        ]);
        let caret = page.split(Caret::new(1, 7));
        assert_eq!(caret, Caret::new(2, 0));
        assert_eq!(page.blocks[2].kind, BlockKind::Paragraph);
        assert_eq!(page.blocks[2].depth, 1, "first child of the toggle");
        page.split(Caret::new(3, 4));
        assert_eq!(page.blocks[4].kind, BlockKind::Paragraph);
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn enter_on_a_closed_toggle_adds_a_toggle_after_its_branch() {
        let mut page = page_with(&[
            (BlockKind::Title, ""),
            (BlockKind::Toggle { open: false }, "Details"),
            (BlockKind::Paragraph, "hidden"),
        ]);
        page.blocks[2].depth = 1;
        let caret = page.split(Caret::new(1, 7));
        assert_eq!(caret, Caret::new(3, 0));
        assert_eq!(page.blocks[3].kind, BlockKind::Toggle { open: true });
        assert_eq!(page.blocks[3].depth, 0);
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn enter_in_an_open_toggle_heading_writes_a_paragraph_inside_it() {
        let mut page = page_with(&[
            (BlockKind::Title, ""),
            (BlockKind::ToggleHeading2 { open: true }, "Chapter"),
        ]);
        let caret = page.split(Caret::new(1, 7));
        assert_eq!(caret, Caret::new(2, 0));
        assert_eq!(page.blocks[2].kind, BlockKind::Paragraph);
        assert_eq!(page.blocks[2].depth, 1, "first child of the heading");
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn enter_on_a_closed_toggle_heading_adds_a_paragraph_after_its_branch() {
        let mut page = page_with(&[
            (BlockKind::Title, ""),
            (BlockKind::ToggleHeading1 { open: false }, "Chapter"),
            (BlockKind::Paragraph, "hidden"),
        ]);
        page.blocks[2].depth = 1;
        let caret = page.split(Caret::new(1, 7));
        assert_eq!(caret, Caret::new(3, 0));
        assert_eq!(
            page.blocks[3].kind,
            BlockKind::Paragraph,
            "a heading is not continued like a toggle list"
        );
        assert_eq!(page.blocks[3].depth, 0);
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn turning_a_heading_into_a_toggle_heading_keeps_its_children() {
        let mut page = page_with(&[
            (BlockKind::Title, ""),
            (BlockKind::Heading3, "Chapter"),
            (BlockKind::Paragraph, "child"),
        ]);
        page.blocks[2].depth = 1;
        page.turn_into(1, BlockKind::ToggleHeading3 { open: true });
        assert_eq!(
            page.blocks[1].kind,
            BlockKind::ToggleHeading3 { open: true }
        );
        assert_eq!(page.blocks[1].text, "Chapter");
        assert_eq!(page.blocks[2].depth, 1);
        page.turn_into(1, BlockKind::Heading1);
        assert_eq!(page.blocks[2].depth, 1, "a heading keeps children too");
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn tab_never_nests_a_toggle_heading() {
        let mut page = page_with(&[
            (BlockKind::Title, ""),
            (BlockKind::Paragraph, "above"),
            (BlockKind::ToggleHeading2 { open: true }, "Chapter"),
        ]);
        assert!(!page.tab(2));
        assert_eq!(page.blocks[2].depth, 0);
    }

    #[test]
    fn enter_at_the_end_of_a_bullet_with_children_adds_its_first_child() {
        let mut page = page_with(&[
            (BlockKind::Title, ""),
            (BlockKind::Bulleted, "parent"),
            (BlockKind::Bulleted, "child"),
        ]);
        page.blocks[2].depth = 1;
        let caret = page.split(Caret::new(1, 6));
        assert_eq!(caret, Caret::new(2, 0));
        assert_eq!(page.blocks[2].depth, 1);
        assert_eq!(page.blocks[2].kind, BlockKind::Bulleted);
    }

    #[test]
    fn enter_on_an_empty_nested_item_moves_it_up_first() {
        let mut page = page_with(&[
            (BlockKind::Title, ""),
            (BlockKind::Bulleted, "parent"),
            (BlockKind::Bulleted, ""),
        ]);
        page.blocks[2].depth = 1;
        page.split(Caret::new(2, 0));
        assert_eq!(page.blocks[2].depth, 0);
        assert_eq!(page.blocks[2].kind, BlockKind::Bulleted);
        page.split(Caret::new(2, 0));
        assert_eq!(page.blocks[2].kind, BlockKind::Paragraph);
    }

    #[test]
    fn backspace_moves_a_nested_paragraph_up_before_merging() {
        let mut page = page_with(&[
            (BlockKind::Title, ""),
            (BlockKind::Bulleted, "parent"),
            (BlockKind::Paragraph, "child"),
        ]);
        page.blocks[2].depth = 1;
        assert_eq!(page.backspace_at_start(2), Some(Caret::new(2, 0)));
        assert_eq!(page.blocks[2].depth, 0);
        assert_eq!(page.backspace_at_start(2), Some(Caret::new(1, 6)));
        assert_eq!(texts(&page), ["", "parentchild"]);
    }

    #[test]
    fn merged_blocks_hand_their_children_to_the_block_above() {
        let mut page = page_with(&[
            (BlockKind::Title, ""),
            (BlockKind::Paragraph, "above"),
            (BlockKind::Paragraph, "merged"),
            (BlockKind::Bulleted, "child"),
        ]);
        page.blocks[3].depth = 1;
        page.backspace_at_start(2);
        assert_eq!(texts(&page), ["", "abovemerged", "child"]);
        assert_eq!(page.parent_of(2), Some(1));
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn backspace_skips_the_hidden_children_of_a_closed_toggle() {
        let mut page = page_with(&[
            (BlockKind::Title, ""),
            (BlockKind::Toggle { open: false }, "toggle"),
            (BlockKind::Paragraph, "hidden"),
            (BlockKind::Paragraph, "below"),
        ]);
        page.blocks[2].depth = 1;
        assert_eq!(page.backspace_at_start(3), Some(Caret::new(1, 6)));
        assert_eq!(texts(&page), ["", "togglebelow", "hidden"]);
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn numbered_lists_count_each_level_on_its_own() {
        let mut page = page_with(&[
            (BlockKind::Title, ""),
            (BlockKind::Numbered, "one"),
            (BlockKind::Numbered, "one.one"),
            (BlockKind::Numbered, "one.two"),
            (BlockKind::Numbered, "two"),
        ]);
        page.blocks[2].depth = 1;
        page.blocks[3].depth = 1;
        let numbers: Vec<usize> = (1..5).map(|index| page.list_number(index)).collect();
        assert_eq!(numbers, [1, 1, 2, 2]);
    }

    #[test]
    fn enter_on_empty_list_item_turns_it_into_text() {
        let mut page = page_with(&[(BlockKind::Title, ""), (BlockKind::Bulleted, "")]);
        let caret = page.split(Caret::new(1, 0));
        assert_eq!(kinds(&page), [BlockKind::Title, BlockKind::Paragraph]);
        assert_eq!(caret, Caret::new(1, 0));
    }

    #[test]
    fn backspace_on_list_item_first_converts_then_merges() {
        let mut page = page_with(&[
            (BlockKind::Title, ""),
            (BlockKind::Paragraph, "Avant"),
            (BlockKind::Bulleted, "puce"),
        ]);
        assert_eq!(page.backspace_at_start(2), Some(Caret::new(2, 0)));
        assert_eq!(page.blocks[2].kind, BlockKind::Paragraph);
        assert_eq!(page.backspace_at_start(2), Some(Caret::new(1, 5)));
        assert_eq!(texts(&page), ["", "Avantpuce"]);
    }

    #[test]
    fn backspace_at_title_start_does_nothing() {
        let mut page = page_with(&[(BlockKind::Title, "T")]);
        assert_eq!(page.backspace_at_start(0), None);
    }

    #[test]
    fn backspace_after_divider_removes_it() {
        let mut page = page_with(&[
            (BlockKind::Title, ""),
            (BlockKind::Divider, ""),
            (BlockKind::Paragraph, "x"),
        ]);
        assert_eq!(page.backspace_at_start(2), Some(Caret::new(1, 0)));
        assert_eq!(kinds(&page), [BlockKind::Title, BlockKind::Paragraph]);
    }

    /// A page with a sub-page block in the middle:
    /// `[Title "T", Paragraph "above", Page, Page, Paragraph "below"]`.
    fn page_with_two_page_blocks() -> Page {
        page_with(&[
            (BlockKind::Title, "T"),
            (BlockKind::Paragraph, "above"),
            (
                BlockKind::Page {
                    page: DocumentId::new(),
                },
                "",
            ),
            (
                BlockKind::Page {
                    page: DocumentId::new(),
                },
                "",
            ),
            (BlockKind::Paragraph, "below"),
        ])
    }

    #[test]
    fn backspace_below_page_blocks_jumps_over_them() {
        let mut page = page_with_two_page_blocks();
        let before = page.clone();
        assert_eq!(page.backspace_at_start(4), Some(Caret::new(1, 5)));
        assert_eq!(page, before, "nothing is deleted or merged");
    }

    #[test]
    fn backspace_below_page_block_lands_on_title_if_nothing_else() {
        let mut page = page_with(&[
            (BlockKind::Title, "Notes"),
            (
                BlockKind::Page {
                    page: DocumentId::new(),
                },
                "",
            ),
            (BlockKind::Paragraph, ""),
        ]);
        assert_eq!(page.backspace_at_start(2), Some(Caret::new(0, 5)));
        assert_eq!(page.blocks.len(), 3);
    }

    #[test]
    fn delete_before_page_block_does_nothing() {
        let mut page = page_with_two_page_blocks();
        let before = page.clone();
        assert_eq!(page.delete_at_end(1), None);
        assert_eq!(page, before);
    }

    #[test]
    fn page_blocks_cannot_be_turned_into_or_created_by_editing() {
        let mut page = page_with_two_page_blocks();
        let page_kind = page.blocks[2].kind;
        let before = page.clone();
        assert_eq!(page.turn_into(2, BlockKind::Paragraph), None);
        assert_eq!(page.turn_into(1, page_kind), None);
        assert_eq!(page.insert_block_after(1, page_kind), None);
        assert_eq!(page.backspace_at_start(2), None);
        assert_eq!(page, before);
    }

    #[test]
    fn page_block_replaces_an_empty_paragraph_or_goes_below() {
        let mut page = page_with(&[
            (BlockKind::Title, "T"),
            (BlockKind::Paragraph, ""),
            (BlockKind::Paragraph, "text"),
        ]);
        let first_sub_page = DocumentId::new();
        assert_eq!(
            page.place_page_block(
                1,
                BlockKind::Page {
                    page: first_sub_page
                }
            ),
            1
        );
        assert_eq!(page.blocks[1].kind.linked_page(), Some(first_sub_page));
        assert_eq!(
            page.place_page_block(
                2,
                BlockKind::Page {
                    page: DocumentId::new()
                }
            ),
            3
        );
        assert_eq!(page.blocks[2].text, "text");
        assert_eq!(page.blocks.len(), 4);
    }

    #[test]
    fn removing_a_page_block_returns_where_it_was() {
        let sub_page = DocumentId::new();
        let mut page = page_with(&[
            (BlockKind::Title, "T"),
            (BlockKind::Paragraph, "above"),
            (BlockKind::Page { page: sub_page }, ""),
        ]);
        assert_eq!(page.remove_page_block(sub_page), Some(2));
        assert_eq!(texts(&page), ["T", "above"]);
        assert_eq!(page.remove_page_block(sub_page), None);
    }

    #[test]
    fn delete_at_end_merges_next() {
        let mut page = page_with(&[
            (BlockKind::Title, ""),
            (BlockKind::Paragraph, "ab"),
            (BlockKind::Paragraph, "cd"),
        ]);
        assert_eq!(page.delete_at_end(1), Some(Caret::new(1, 2)));
        assert_eq!(texts(&page), ["", "abcd"]);
        assert_eq!(page.delete_at_end(1), None);
    }

    #[test]
    fn markdown_shortcuts() {
        for (prefix, kind) in [
            ("# ", BlockKind::Heading1),
            ("## ", BlockKind::Heading2),
            ("### ", BlockKind::Heading3),
            ("#### ", BlockKind::Heading4),
            ("- ", BlockKind::Bulleted),
            ("1. ", BlockKind::Numbered),
            ("| ", BlockKind::Callout),
            ("> ", BlockKind::Toggle { open: true }),
            ("[] ", BlockKind::Todo { checked: false }),
            ("\" ", BlockKind::Quote),
        ] {
            let mut page = page_with(&[(BlockKind::Title, ""), (BlockKind::Paragraph, prefix)]);
            let caret = page.apply_markdown_shortcut(Caret::new(1, prefix.len()));
            assert_eq!(caret, Some(Caret::new(1, 0)), "{prefix}");
            assert_eq!(page.blocks[1].kind, kind, "{prefix}");
            assert_eq!(page.blocks[1].text, "", "{prefix}");
        }
    }

    #[test]
    fn markdown_shortcut_keeps_following_text() {
        let mut page = page_with(&[(BlockKind::Title, ""), (BlockKind::Paragraph, "# Bonjour")]);
        page.apply_markdown_shortcut(Caret::new(1, 2));
        assert_eq!(page.blocks[1].text, "Bonjour");
    }

    #[test]
    fn markdown_shortcut_only_at_block_start_of_paragraph() {
        let mut page = page_with(&[(BlockKind::Title, ""), (BlockKind::Paragraph, "a # ")]);
        assert_eq!(page.apply_markdown_shortcut(Caret::new(1, 4)), None);
        let mut page = page_with(&[(BlockKind::Title, ""), (BlockKind::Heading1, "# ")]);
        assert_eq!(page.apply_markdown_shortcut(Caret::new(1, 2)), None);
    }

    #[test]
    fn triple_dash_creates_divider() {
        let mut page = page_with(&[(BlockKind::Title, ""), (BlockKind::Paragraph, "---")]);
        let caret = page.apply_markdown_shortcut(Caret::new(1, 3));
        assert_eq!(
            kinds(&page),
            [BlockKind::Title, BlockKind::Divider, BlockKind::Paragraph]
        );
        assert_eq!(caret, Some(Caret::new(2, 0)));
    }

    #[test]
    fn turn_into_keeps_text_and_never_touches_title() {
        let mut page = page_with(&[(BlockKind::Title, "T"), (BlockKind::Paragraph, "x")]);
        page.turn_into(1, BlockKind::Quote);
        assert_eq!(page.blocks[1].kind, BlockKind::Quote);
        assert_eq!(page.blocks[1].text, "x");
        assert_eq!(page.turn_into(0, BlockKind::Heading1), None);
        assert_eq!(page.blocks[0].kind, BlockKind::Title);
        assert_eq!(page.turn_into(1, BlockKind::Title), None);
        assert_eq!(page.blocks[1].kind, BlockKind::Quote);
    }

    #[test]
    fn insert_block_after_divider_adds_paragraph() {
        let mut page = page_with(&[(BlockKind::Title, ""), (BlockKind::Paragraph, "x")]);
        assert_eq!(
            page.insert_block_after(1, BlockKind::Heading2),
            Some(Caret::new(2, 0))
        );
        let caret = page.insert_block_after(2, BlockKind::Divider);
        assert_eq!(
            kinds(&page),
            [
                BlockKind::Title,
                BlockKind::Paragraph,
                BlockKind::Heading2,
                BlockKind::Divider,
                BlockKind::Paragraph
            ]
        );
        assert_eq!(caret, Some(Caret::new(4, 0)));
        assert_eq!(page.insert_block_after(0, BlockKind::Title), None);
    }

    #[test]
    fn toggle_todo_flips_only_todos() {
        let mut page = page_with(&[
            (BlockKind::Title, ""),
            (BlockKind::Todo { checked: false }, "a"),
            (BlockKind::Paragraph, "b"),
        ]);
        page.toggle_todo(1);
        page.toggle_todo(2);
        assert_eq!(page.blocks[1].kind, BlockKind::Todo { checked: true });
        assert_eq!(page.blocks[2].kind, BlockKind::Paragraph);
    }

    #[test]
    fn replace_text_flattens_newlines() {
        let mut page = page_with(&[(BlockKind::Title, ""), (BlockKind::Paragraph, "ac")]);
        let caret = page.replace_text(1, 1..1, "b\nb");
        assert_eq!(page.blocks[1].text, "ab bc");
        assert_eq!(caret, Some(Caret::new(1, 4)));
    }

    #[test]
    fn replace_text_refuses_dividers() {
        let mut page = page_with(&[(BlockKind::Title, ""), (BlockKind::Divider, "")]);
        assert_eq!(page.replace_text(1, 0..0, "x"), None);
        assert_eq!(page.blocks[1].text, "");
    }

    #[test]
    fn enter_in_an_equation_adds_a_line_and_an_empty_last_line_leaves_it() {
        let mut page = Page::new("Maths");
        page.blocks.truncate(1);
        page.blocks
            .push(crate::block::Block::new(BlockKind::Equation, r"a &= b \\"));
        let end = page.blocks[1].text.len();
        let caret = page.split(Caret::new(1, end));
        assert_eq!(caret, Caret::new(1, end + 1));
        assert_eq!(page.blocks.len(), 2, "still one equation");
        // Enter on the empty last line: a paragraph below, the line gone.
        let caret = page.split(caret);
        assert_eq!(page.blocks[1].text, r"a &= b \\");
        assert_eq!(page.blocks[2].kind, BlockKind::Paragraph);
        assert_eq!(caret, Caret::new(2, 0));
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn a_paragraph_turns_into_an_equation_and_keeps_its_text_without_styles() {
        let mut page = Page::new("Maths");
        page.blocks.truncate(1);
        page.blocks.push(
            crate::block::Block::new(BlockKind::Paragraph, "x^2").with_marks(vec![
                crate::block::TextMark::new(0..1, crate::block::TextStyle::Bold),
            ]),
        );
        page.turn_into(1, BlockKind::Equation).unwrap();
        assert_eq!(page.blocks[1].kind, BlockKind::Equation);
        assert_eq!(page.blocks[1].text, "x^2");
        assert!(page.blocks[1].marks.is_empty());
        assert_eq!(page.validate(), Ok(()));
    }
}
