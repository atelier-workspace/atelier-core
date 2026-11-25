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
use crate::caret::Caret;

/// The Markdown markers that style text while typing, the longer ones
/// first (`**` before `*`).
const INLINE_SHORTCUTS: [(&str, TextStyle); 5] = [
    ("**", TextStyle::Bold),
    ("~~", TextStyle::Strikethrough),
    ("`", TextStyle::Code),
    ("*", TextStyle::Italic),
    ("_", TextStyle::Italic),
];

/// Where the opening marker is, if `before` (the text before the cursor)
/// ends with a closing `marker` that pairs with one: the nearest opening
/// marker with text between them that follows the Markdown rules.
fn inline_opening(before: &str, marker: &str, style: &TextStyle) -> Option<usize> {
    if !before.ends_with(marker) {
        return None;
    }
    let closing_start = before.len() - marker.len();
    // A lone `*` or `_` must not be part of a doubled one (`**`).
    let lone_marker = marker.len() == 1 && marker != "`";
    let doubled = |position: usize| {
        let character = marker.as_bytes()[0];
        (position > 0 && before.as_bytes()[position - 1] == character)
            || before.as_bytes().get(position + 1) == Some(&character)
    };
    if lone_marker && doubled(closing_start) {
        return None;
    }
    let mut search_end = closing_start;
    while let Some(opening_start) = before[..search_end].rfind(marker) {
        search_end = opening_start;
        let content = &before[opening_start + marker.len()..closing_start];
        let spaced =
            content.starts_with(char::is_whitespace) || content.ends_with(char::is_whitespace);
        let inside_a_word = marker == "_"
            && before[..opening_start]
                .chars()
                .next_back()
                .is_some_and(char::is_alphanumeric);
        if content.is_empty()
            || (lone_marker && doubled(opening_start))
            || (*style != TextStyle::Code && spaced)
            || inside_a_word
        {
            continue;
        }
        return Some(opening_start);
    }
    None
}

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
        // Mentions and equations are made by their own functions only.
        if range.is_empty() || !block.kind.holds_styles() || style.is_inline_object() {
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

    /// Markdown style shortcuts while typing, checked by the editor after
    /// each insertion: when the text before the cursor ends with a closing
    /// marker that pairs with an opening one in the same block
    /// (`**bold**`, `*italic*`, `_italic_`, `~~struck~~`, `` `code` ``),
    /// both markers go and the text between them takes the style, as in
    /// Notion. As in Markdown, the styled text can't start or end with a
    /// space (code can), and `_` doesn't open inside a word. Returns the
    /// cursor after the styled text, or `None` (nothing changes).
    pub fn apply_inline_shortcut(&mut self, caret: Caret) -> Option<Caret> {
        let block = &self.blocks[caret.block];
        if !block.kind.holds_styles() {
            return None;
        }
        let before = &block.text[..caret.offset];
        let (marker, style, opening_start) =
            INLINE_SHORTCUTS.iter().find_map(|(marker, style)| {
                inline_opening(before, marker, style)
                    .map(|opening| (*marker, style.clone(), opening))
            })?;
        let closing_start = caret.offset - marker.len();
        // Inside inline code, markers are code.
        if style != TextStyle::Code
            && marks::covers(
                &block.marks,
                &(opening_start..opening_start + 1),
                &TextStyle::Code,
            )
        {
            return None;
        }
        self.replace_text(caret.block, closing_start..caret.offset, "");
        self.replace_text(caret.block, opening_start..opening_start + marker.len(), "");
        let styled = opening_start..closing_start - marker.len();
        marks::set_style(
            &mut self.blocks[caret.block].marks,
            styled.clone(),
            &style,
            true,
        );
        Some(Caret::new(caret.block, styled.end))
    }

    /// Cmd+K: makes `range` of a block's text a link to `url`, replacing
    /// any link there; `None` takes the links off the range. Returns
    /// `false`, and changes nothing, for an empty range or a block whose
    /// text can't have styles.
    pub fn set_link(
        &mut self,
        block_index: usize,
        range: Range<usize>,
        url: Option<String>,
    ) -> bool {
        let block = &mut self.blocks[block_index];
        if range.is_empty() || !block.kind.holds_styles() || range.end > block.text.len() {
            return false;
        }
        let links_there: Vec<TextStyle> = block
            .marks
            .iter()
            .filter(|mark| {
                mark.style.is_link() && mark.range.start < range.end && range.start < mark.range.end
            })
            .map(|mark| mark.style.clone())
            .collect();
        for link in &links_there {
            marks::set_style(&mut block.marks, range.clone(), link, false);
        }
        if let Some(url) = url {
            marks::set_style(&mut block.marks, range, &TextStyle::Link { url }, true);
        }
        true
    }

    /// The link at `offset` of a block's text, if any: its range and its
    /// address (Cmd+K on a link edits it, Cmd+click opens it).
    pub fn link_at(&self, block_index: usize, offset: usize) -> Option<(Range<usize>, String)> {
        self.blocks[block_index]
            .marks
            .iter()
            .find_map(|mark| match &mark.style {
                TextStyle::Link { url }
                    if mark.range.start <= offset && offset < mark.range.end =>
                {
                    Some((mark.range.clone(), url.clone()))
                }
                _ => None,
            })
    }

    /// The block menu's "Font": draws every block of `range` that holds
    /// text in `font`. Returns whether any block changed.
    pub fn set_font(&mut self, range: Range<usize>, font: crate::block::BlockFont) -> bool {
        let mut changed = false;
        for block in &mut self.blocks[range] {
            if block.kind.has_text() && block.font != font {
                block.font = font;
                changed = true;
            }
        }
        changed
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
        if !style.is_inline_object()
            && !range.is_empty()
            && block.kind.holds_styles()
            && range.end <= block.text.len()
        {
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

    /// "Clear formatting" on selected text: takes every style off `range`
    /// of a block (bold, italic, inline code, links…). Mentions, equations
    /// and dates stay: they are objects in the text, not styles. Returns
    /// whether anything changed.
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
    /// page.toggle_style(1, 0..14, &TextStyle::Bold);
    /// assert!(page.clear_styles_in(1, 5..14));
    /// assert!(page.has_style(1, &(0..4), &TextStyle::Bold), "outside, kept");
    /// assert!(!page.has_style(1, &(5..14), &TextStyle::Bold));
    /// ```
    pub fn clear_styles_in(&mut self, block_index: usize, range: Range<usize>) -> bool {
        let block = &mut self.blocks[block_index];
        assert!(
            range.end <= block.text.len()
                && block.text.is_char_boundary(range.start)
                && block.text.is_char_boundary(range.end),
            "styles come off whole characters of the text"
        );
        let styles_to_clear: Vec<TextStyle> = block
            .marks
            .iter()
            .filter(|mark| {
                !mark.style.is_inline_object()
                    && mark.range.start < range.end
                    && range.start < mark.range.end
            })
            .map(|mark| mark.style.clone())
            .collect();
        for style in &styles_to_clear {
            marks::set_style(&mut block.marks, range.clone(), style, false);
        }
        !styles_to_clear.is_empty()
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
    fn clearing_formatting_removes_links_but_keeps_objects() {
        let mut page = page("see docs", BlockKind::Paragraph);
        let link = TextStyle::Link {
            url: "https://a.org".to_string(),
        };
        page.toggle_style(1, 4..8, &link);
        page.toggle_style(1, 0..8, &Italic);
        let today = crate::dates::CalendarDate::new(2026, 11, 24).unwrap();
        page.insert_date(Caret::new(1, 8), today).unwrap();
        let text_length = page.blocks[1].text.len();
        assert!(page.clear_styles_in(1, 0..text_length));
        let left: Vec<&TextStyle> = marks_of(&page, 1).iter().map(|mark| &mark.style).collect();
        assert_eq!(
            left,
            [&TextStyle::Date { date: today }],
            "only the date stays"
        );
    }

    #[test]
    fn clearing_plain_text_changes_nothing() {
        let mut page = page("plain", BlockKind::Paragraph);
        assert!(!page.clear_styles_in(1, 0..5));
        assert!(!page.clear_styles_in(1, 2..2), "an empty range");
        page.toggle_style(1, 0..2, &Bold);
        assert!(!page.clear_styles_in(1, 3..5), "the style is elsewhere");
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

#[cfg(test)]
mod inline_shortcut_tests {
    use super::*;
    use crate::block::{Block, BlockKind, TextMark};
    use crate::caret::Caret;

    /// Types `typed` at the end of a paragraph holding `before`, one
    /// character at a time, checking the inline shortcut after each, as the
    /// editor does. Returns the text, its styles and the cursor.
    fn type_into(before: &str, typed: &str) -> (String, Vec<TextMark>, Caret) {
        let mut page = Page::from_blocks(vec![
            Block::new(BlockKind::Title, "T"),
            Block::new(BlockKind::Paragraph, before),
        ]);
        let mut caret = Caret::new(1, before.len());
        for character in typed.chars() {
            let mut buffer = [0; 4];
            caret = page
                .replace_text(
                    1,
                    caret.offset..caret.offset,
                    character.encode_utf8(&mut buffer),
                )
                .unwrap();
            caret = page.apply_inline_shortcut(caret).unwrap_or(caret);
        }
        assert_eq!(page.validate(), Ok(()));
        let block = page.blocks.swap_remove(1);
        (block.text, block.marks, caret)
    }

    fn styled(text: &str, range: Range<usize>, style: TextStyle) -> (String, Vec<TextMark>) {
        (text.to_string(), vec![TextMark::new(range, style)])
    }

    #[test]
    fn closing_markers_turn_the_text_into_its_style() {
        let cases = [
            ("**bold**", styled("bold", 0..4, TextStyle::Bold)),
            ("*it*", styled("it", 0..2, TextStyle::Italic)),
            ("_it_", styled("it", 0..2, TextStyle::Italic)),
            ("~~gone~~", styled("gone", 0..4, TextStyle::Strikethrough)),
            ("`a b `", styled("a b ", 0..4, TextStyle::Code)),
        ];
        for (typed, (text, marks)) in cases {
            let (result_text, result_marks, caret) = type_into("say ", typed);
            assert_eq!(result_text, format!("say {text}"), "{typed}");
            let shifted: Vec<TextMark> = marks
                .iter()
                .map(|mark| {
                    TextMark::new(mark.range.start + 4..mark.range.end + 4, mark.style.clone())
                })
                .collect();
            assert_eq!(result_marks, shifted, "{typed}");
            assert_eq!(
                caret.offset,
                result_text.len(),
                "{typed}: cursor after the text"
            );
        }
    }

    #[test]
    fn markers_around_spaces_or_inside_words_stay_text() {
        for typed in [
            "2 * 3 *",
            "a ** b **",
            "snake_case_",
            "**",
            "``",
            "* x*",
            "*x *",
        ] {
            let (text, marks, _) = type_into("", typed);
            assert_eq!(text, typed, "{typed}");
            assert!(marks.is_empty(), "{typed}");
        }
    }

    #[test]
    fn bold_markers_are_not_read_as_two_italics() {
        let (text, marks, _) = type_into("", "**a**");
        assert_eq!(text, "a");
        assert_eq!(marks, [TextMark::new(0..1, TextStyle::Bold)]);
    }

    #[test]
    fn no_shortcut_in_a_title_or_code() {
        let mut page = Page::from_blocks(vec![
            Block::new(BlockKind::Title, "*a*"),
            Block::new(BlockKind::Code, "*a*"),
        ]);
        assert_eq!(page.apply_inline_shortcut(Caret::new(0, 3)), None);
        assert_eq!(page.apply_inline_shortcut(Caret::new(1, 3)), None);
    }
}

/// Whether `text` is a web address that the app may open: `http://`,
/// `https://` or `mailto:`, and nothing else (a link to `file://` or to a
/// script never opens). Also what the editor accepts as "a link was pasted
/// over the selection".
///
/// ```
/// use atelier_core::is_openable_address;
///
/// assert!(is_openable_address("https://atelier.app"));
/// assert!(!is_openable_address("file:///etc/passwd"));
/// assert!(!is_openable_address("https://a b"));
/// ```
pub fn is_openable_address(text: &str) -> bool {
    let lowercase = text.to_ascii_lowercase();
    let scheme_length = ["https://", "http://", "mailto:"]
        .iter()
        .find(|scheme| lowercase.starts_with(**scheme))
        .map(|scheme| scheme.len());
    scheme_length.is_some_and(|length| text.len() > length && !text.contains(char::is_whitespace))
}

#[cfg(test)]
mod link_tests {
    use super::*;
    use crate::block::{Block, BlockKind, TextMark};

    fn link(url: &str) -> TextStyle {
        TextStyle::Link {
            url: url.to_string(),
        }
    }

    fn page() -> Page {
        Page::from_blocks(vec![
            Block::new(BlockKind::Title, "T"),
            Block::new(BlockKind::Paragraph, "see the docs here"),
        ])
    }

    #[test]
    fn a_link_goes_on_a_range_replaces_another_and_comes_off() {
        let mut page = page();
        assert!(page.set_link(1, 8..12, Some("https://a.org".into())));
        assert_eq!(
            page.link_at(1, 9),
            Some((8..12, "https://a.org".to_string()))
        );
        assert_eq!(page.link_at(1, 12), None, "after the link");
        // Another address over part of it: only the new one there.
        page.set_link(1, 4..10, Some("https://b.org".into()));
        assert_eq!(
            page.blocks[1].marks,
            [
                TextMark::new(4..10, link("https://b.org")),
                TextMark::new(10..12, link("https://a.org"))
            ]
        );
        page.set_link(1, 0..17, None);
        assert!(page.blocks[1].marks.is_empty());
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn typing_right_after_a_link_is_plain_text() {
        let mut page = page();
        page.set_link(1, 4..7, Some("https://a.org".into()));
        page.replace_text(1, 7..7, "X");
        assert_eq!(
            page.blocks[1].marks,
            [TextMark::new(4..7, link("https://a.org"))]
        );
    }

    #[test]
    fn only_web_and_mail_addresses_open() {
        for address in [
            "https://a.org/x?y=1",
            "http://a.org",
            "HTTPS://A.ORG",
            "mailto:me@a.org",
        ] {
            assert!(is_openable_address(address), "{address}");
        }
        for address in [
            "file:///etc",
            "javascript:alert(1)",
            "https://",
            "a.org",
            "https://a .org",
            "",
        ] {
            assert!(!is_openable_address(address), "{address}");
        }
    }
}

#[cfg(test)]
mod font_tests {
    use super::*;
    use crate::block::{Block, BlockFont, BlockKind};
    use crate::caret::Caret;

    fn serif_page() -> Page {
        Page::from_blocks(vec![
            Block::new(BlockKind::Title, "T"),
            Block::new(BlockKind::Paragraph, "serif text").in_font(BlockFont::Serif),
            Block::new(BlockKind::Paragraph, "sans text"),
        ])
    }

    #[test]
    fn enter_continues_the_font_of_the_block() {
        let mut page = serif_page();
        page.split(Caret::new(1, 5));
        assert_eq!(page.blocks[2].text, " text");
        assert_eq!(page.blocks[2].font, BlockFont::Serif);
        // At the start of the block: the new empty block above too.
        page.split(Caret::new(1, 0));
        assert_eq!(page.blocks[1].font, BlockFont::Serif);
    }

    #[test]
    fn a_merged_block_takes_the_font_of_the_block_it_joins() {
        let mut page = serif_page();
        page.backspace_at_start(2);
        assert_eq!(page.blocks[1].text, "serif textsans text");
        assert_eq!(page.blocks[1].font, BlockFont::Serif);
    }

    #[test]
    fn a_font_goes_on_every_text_block_of_a_range() {
        let mut page = serif_page();
        page.blocks.push(Block::new(BlockKind::Divider, ""));
        assert!(page.set_font(1..4, BlockFont::Sans));
        assert_eq!(page.blocks[1].font, BlockFont::Sans);
        assert!(!page.set_font(1..3, BlockFont::Sans), "nothing to change");
        assert!(page.set_font(2..3, BlockFont::Serif));
        assert_eq!(page.blocks[2].font, BlockFont::Serif);
        assert_eq!(page.blocks[1].font, BlockFont::Sans);
    }

    #[test]
    fn the_font_is_saved_with_the_page() {
        let page = serif_page();
        let read_back = crate::storage::decode_page(&crate::storage::encode_page(&page)).unwrap();
        assert_eq!(read_back.blocks[1].font, BlockFont::Serif);
    }

    #[test]
    fn a_mono_block_is_saved_with_its_font() {
        let mut page = serif_page();
        assert!(page.set_font(1..2, BlockFont::Mono));
        let read_back = crate::storage::decode_page(&crate::storage::encode_page(&page)).unwrap();
        assert_eq!(read_back.blocks[1].font, BlockFont::Mono);
    }
}
