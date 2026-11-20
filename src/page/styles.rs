//! Styling the text of a page (ADR 0013): Cmd+B and the other shortcuts
//! put a style on the selected text, or take it off, and the editor asks
//! which styles the text typed at the cursor would take.
//!
//! The styles themselves are marks beside each block's text (see
//! `block::marks`); every edit of the page keeps them in step.

use std::ops::Range;

use super::Page;
use crate::block::TextStyle;
use crate::block::marks;

impl Page {
    /// Cmd+B, Cmd+I…: if every byte of `range` already has `style`, takes
    /// it off; otherwise puts it on the whole range. Returns whether the
    /// range has the style now, or `None` (nothing changes) for an empty
    /// range or a block whose text can't have styles (the title, code).
    ///
    /// # Panics
    ///
    /// If `range` is outside the block's text or inside a character.
    ///
    /// ```
    /// use atelier_core::{Block, BlockKind, Page, TextStyle};
    ///
    /// let mut page = Page::from_blocks(vec![
    ///     Block::new(BlockKind::Title, "Notes"),
    ///     Block::new(BlockKind::Paragraph, "very important"),
    /// ]);
    /// assert_eq!(page.toggle_style(1, 0..4, &TextStyle::Bold), Some(true));
    /// assert_eq!(page.toggle_style(1, 0..4, &TextStyle::Bold), Some(false));
    /// ```
    pub fn toggle_style(
        &mut self,
        block_index: usize,
        range: Range<usize>,
        style: &TextStyle,
    ) -> Option<bool> {
        let block = &mut self.blocks[block_index];
        if range.is_empty() || !block.kind.holds_styles() {
            return None;
        }
        assert!(
            range.end <= block.text.len()
                && block.text.is_char_boundary(range.start)
                && block.text.is_char_boundary(range.end),
            "a style goes on whole characters of the text"
        );
        let has_style = !marks::covers(&block.marks, &range, style);
        marks::set_style(&mut block.marks, range, style, has_style);
        Some(has_style)
    }

    /// Cmd+B, Cmd+I… on selected blocks: if all their text already has
    /// `style`, takes it off everywhere; otherwise puts it on all of it.
    /// Blocks whose text can't have styles (code) or is empty are left out.
    /// Returns whether their text has the style now, `None` when no block
    /// of `range` can take it.
    pub fn toggle_style_on_blocks(
        &mut self,
        range: Range<usize>,
        style: &TextStyle,
    ) -> Option<bool> {
        let styled_blocks: Vec<usize> = range
            .filter(|&index| {
                let block = &self.blocks[index];
                block.kind.holds_styles() && !block.text.is_empty()
            })
            .collect();
        if styled_blocks.is_empty() {
            return None;
        }
        let all_have_it = styled_blocks.iter().all(|&index| {
            let block = &self.blocks[index];
            marks::covers(&block.marks, &(0..block.text.len()), style)
        });
        for &index in &styled_blocks {
            let whole_text = 0..self.blocks[index].text.len();
            marks::set_style(
                &mut self.blocks[index].marks,
                whole_text,
                style,
                !all_have_it,
            );
        }
        Some(!all_have_it)
    }

    /// Puts `style` on `range` of a block's text, or takes it off, whatever
    /// it was: what the editor does to text typed after Cmd+B without a
    /// selection. Does nothing in a block that can't have styles, or for an
    /// empty range.
    pub fn set_style(
        &mut self,
        block_index: usize,
        range: Range<usize>,
        style: &TextStyle,
        on: bool,
    ) {
        let block = &mut self.blocks[block_index];
        if !range.is_empty() && block.kind.holds_styles() && range.end <= block.text.len() {
            marks::set_style(&mut block.marks, range, style, on);
        }
    }

    /// The styles that text typed at `offset` of a block takes: those
    /// around the cursor (or ending right before it, if they continue when
    /// typing). The editor shows them as active.
    pub fn styles_at(&self, block_index: usize, offset: usize) -> Vec<TextStyle> {
        marks::styles_at(&self.blocks[block_index].marks, offset)
    }

    /// Whether every byte of `range` of a block has `style`: the editor
    /// shows a style as active over a selection.
    pub fn has_style(&self, block_index: usize, range: &Range<usize>, style: &TextStyle) -> bool {
        marks::covers(&self.blocks[block_index].marks, range, style)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::{Block, BlockKind, TextMark};
    use crate::caret::Caret;

    use TextStyle::{Bold, Code, Italic};

    fn page(text: &str, kind: BlockKind) -> Page {
        Page::from_blocks(vec![
            Block::new(BlockKind::Title, "T"),
            Block::new(kind, text),
        ])
    }

    fn marks_of(page: &Page, index: usize) -> &[TextMark] {
        &page.blocks[index].marks
    }

    fn mark(range: Range<usize>, style: TextStyle) -> TextMark {
        TextMark::new(range, style)
    }

    #[test]
    fn a_style_is_put_on_a_selection_then_taken_off() {
        let mut page = page("one two three", BlockKind::Paragraph);
        assert_eq!(page.toggle_style(1, 4..7, &Bold), Some(true));
        assert_eq!(marks_of(&page, 1), [mark(4..7, Bold)]);
        // A wider selection that is only partly bold becomes all bold.
        assert_eq!(page.toggle_style(1, 0..7, &Bold), Some(true));
        assert_eq!(marks_of(&page, 1), [mark(0..7, Bold)]);
        assert_eq!(page.toggle_style(1, 2..5, &Bold), Some(false));
        assert_eq!(marks_of(&page, 1), [mark(0..2, Bold), mark(5..7, Bold)]);
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn a_style_on_selected_blocks_goes_on_all_their_text_then_off() {
        let mut page = page("one", BlockKind::Paragraph);
        page.blocks.push(Block::new(BlockKind::Code, "code"));
        page.blocks.push(Block::new(BlockKind::Bulleted, "two"));
        page.toggle_style(3, 0..1, &Bold);
        assert_eq!(page.toggle_style_on_blocks(1..4, &Bold), Some(true));
        assert_eq!(marks_of(&page, 1), [mark(0..3, Bold)]);
        assert!(marks_of(&page, 2).is_empty(), "code takes no style");
        assert_eq!(marks_of(&page, 3), [mark(0..3, Bold)]);
        assert_eq!(page.toggle_style_on_blocks(1..4, &Bold), Some(false));
        assert!(marks_of(&page, 1).is_empty());
        assert_eq!(page.toggle_style_on_blocks(2..3, &Bold), None);
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn titles_code_and_empty_ranges_take_no_style() {
        let mut title = page("x", BlockKind::Paragraph);
        assert_eq!(title.toggle_style(0, 0..1, &Bold), None);
        let mut code = page("let a", BlockKind::Code);
        assert_eq!(code.toggle_style(1, 0..3, &Italic), None);
        let mut empty = page("abc", BlockKind::Paragraph);
        assert_eq!(empty.toggle_style(1, 1..1, &Bold), None);
    }

    #[test]
    fn typing_moves_and_continues_the_styles() {
        let mut page = page("abc", BlockKind::Paragraph);
        page.toggle_style(1, 0..2, &Bold);
        page.replace_text(1, 2..2, "X");
        assert_eq!(page.blocks[1].text, "abXc");
        assert_eq!(
            marks_of(&page, 1),
            [mark(0..3, Bold)],
            "typed after bold text"
        );
        assert_eq!(page.styles_at(1, 3), [Bold]);
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn enter_splits_the_styles_with_the_text() {
        let mut page = page("abcdef", BlockKind::Paragraph);
        page.toggle_style(1, 1..5, &Italic);
        page.split(Caret::new(1, 3));
        assert_eq!(marks_of(&page, 1), [mark(1..3, Italic)]);
        assert_eq!(marks_of(&page, 2), [mark(0..2, Italic)]);
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn a_merged_block_brings_its_styles() {
        let mut page = page("ab", BlockKind::Paragraph);
        page.blocks.push(Block::new(BlockKind::Paragraph, "cd"));
        page.toggle_style(1, 0..2, &Bold);
        page.toggle_style(2, 0..1, &Bold);
        page.toggle_style(2, 1..2, &Code);
        page.backspace_at_start(2);
        assert_eq!(page.blocks[1].text, "abcd");
        assert_eq!(marks_of(&page, 1), [mark(0..3, Bold), mark(3..4, Code)]);
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn a_markdown_shortcut_keeps_the_styles_of_the_rest_of_the_text() {
        // "# " typed before bold text: the heading keeps it bold.
        let mut page = page("# title", BlockKind::Paragraph);
        page.toggle_style(1, 2..7, &Bold);
        page.apply_markdown_shortcut(Caret::new(1, 2));
        assert_eq!(page.blocks[1].kind, BlockKind::Heading1);
        assert_eq!(marks_of(&page, 1), [mark(0..5, Bold)]);
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn turning_text_into_code_drops_its_styles_and_a_divider_hands_them_down() {
        let mut code = page("abc", BlockKind::Paragraph);
        code.toggle_style(1, 0..3, &Bold);
        code.turn_into(1, BlockKind::Code);
        assert!(marks_of(&code, 1).is_empty());
        assert_eq!(code.validate(), Ok(()));
        let mut divider = page("abc", BlockKind::Paragraph);
        divider.toggle_style(1, 0..3, &Bold);
        divider.turn_into(1, BlockKind::Divider);
        assert_eq!(
            marks_of(&divider, 2),
            [mark(0..3, Bold)],
            "the paragraph below"
        );
        assert_eq!(divider.validate(), Ok(()));
    }

    #[test]
    fn duplicated_and_pasted_blocks_keep_their_styles() {
        let mut page = page("abc", BlockKind::Paragraph);
        page.toggle_style(1, 0..2, &Italic);
        page.duplicate_blocks(1..2);
        assert_eq!(marks_of(&page, 2), [mark(0..2, Italic)]);
        let copied = page.blocks[1..2].to_vec();
        page.paste_blocks(2, copied);
        assert_eq!(marks_of(&page, 3), [mark(0..2, Italic)]);
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn broken_styles_make_the_page_invalid() {
        let mut outside = page("abc", BlockKind::Paragraph);
        outside.blocks[1].marks = vec![mark(0..9, Bold)];
        assert_eq!(
            outside.validate(),
            Err(crate::page::InvariantError::InvalidStyles(1))
        );
        let mut in_code = page("abc", BlockKind::Code);
        in_code.blocks[1].marks = vec![mark(0..1, Bold)];
        assert_eq!(
            in_code.validate(),
            Err(crate::page::InvariantError::InvalidStyles(1))
        );
    }
}
