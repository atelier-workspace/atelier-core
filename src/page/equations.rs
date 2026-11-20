//! Inline equations (Cmd+Shift+E, ADR 0013 step 4).
//!
//! An equation is an inline object (see `inline_objects`): one
//! [`INLINE_OBJECT_CHARACTER`] with a `TextStyle::Equation` mark holding
//! its LaTeX source. The cursor steps over it at once; the app draws it,
//! and opens a field to change its source. Typing `$$x^2$$` makes one, as
//! in Notion.

use std::ops::Range;

use super::Page;
use crate::block::{INLINE_OBJECT_CHARACTER, TextStyle};
use crate::caret::Caret;

/// The marker typed around a source to make an equation (`$$x^2$$`).
const EQUATION_MARKER: &str = "$$";

impl Page {
    /// Puts an equation of `latex` at the cursor, and returns the cursor
    /// right after it. Returns `None`, and changes nothing, when the source
    /// is blank or the block's text can't have styles (the title, code).
    pub fn insert_equation(&mut self, caret: Caret, latex: &str) -> Option<Caret> {
        let latex = equation_source(latex)?;
        self.insert_inline_object(caret, TextStyle::Equation { latex })
    }

    /// Cmd+Shift+E on selected text: the text becomes an equation of that
    /// source. Returns the cursor after the equation, or `None` (nothing
    /// changed) when the selection is blank or can't have styles.
    pub fn turn_into_equation(&mut self, block_index: usize, range: Range<usize>) -> Option<Caret> {
        let block = &self.blocks[block_index];
        if !block.kind.holds_styles() || range.end > block.text.len() {
            return None;
        }
        let latex = equation_source(&block.text[range.clone()])?;
        self.replace_text(block_index, range.clone(), "");
        self.insert_inline_object(
            Caret::new(block_index, range.start),
            TextStyle::Equation { latex },
        )
    }

    /// The equation whose character is at `offset` of a block, with its
    /// range there and its source: what the app opens to edit.
    pub fn equation_at(&self, block_index: usize, offset: usize) -> Option<(Range<usize>, String)> {
        self.blocks[block_index].marks.iter().find_map(|mark| {
            let latex = mark.style.equation_source()?;
            (mark.range.start == offset).then(|| (mark.range.clone(), latex.to_string()))
        })
    }

    /// Changes the source of the equation at `offset` of a block. A blank
    /// source removes the equation. Returns the cursor right after the
    /// equation (or where it was), `None` if there is no equation there.
    pub fn set_equation(
        &mut self,
        block_index: usize,
        offset: usize,
        latex: &str,
    ) -> Option<Caret> {
        let (range, _) = self.equation_at(block_index, offset)?;
        let Some(latex) = equation_source(latex) else {
            self.replace_text(block_index, range.clone(), "");
            return Some(Caret::new(block_index, range.start));
        };
        let block = &mut self.blocks[block_index];
        let mark = block
            .marks
            .iter_mut()
            .find(|mark| mark.range == range && mark.style.equation_source().is_some())?;
        mark.style = TextStyle::Equation { latex };
        Some(Caret::new(block_index, range.end))
    }

    /// After typing: when the text before the cursor ends with
    /// `$$source$$`, it becomes an equation of that source. Returns the
    /// cursor after the equation, `None` (nothing changed) otherwise.
    pub fn apply_equation_shortcut(&mut self, caret: Caret) -> Option<Caret> {
        let block = &self.blocks[caret.block];
        if !block.kind.holds_styles() {
            return None;
        }
        let before_caret = block.text.get(..caret.offset)?;
        let before_closing = before_caret.strip_suffix(EQUATION_MARKER)?;
        let opening = before_closing.rfind(EQUATION_MARKER)?;
        let source = &before_closing[opening + EQUATION_MARKER.len()..];
        // `$$$$` or `$$ $$` stay text.
        let latex = equation_source(source)?;
        self.replace_text(caret.block, opening..caret.offset, "");
        self.insert_inline_object(
            Caret::new(caret.block, opening),
            TextStyle::Equation { latex },
        )
    }
}

/// The source an equation keeps of typed text: on one line, without object
/// characters, trimmed. `None` when nothing is left.
fn equation_source(typed: &str) -> Option<String> {
    let source = typed
        .replace(INLINE_OBJECT_CHARACTER, "")
        .replace(['\n', '\r'], " ");
    let source = source.trim();
    (!source.is_empty()).then(|| source.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::{Block, BlockKind, TextMark};

    fn page_with_text(text: &str) -> Page {
        Page::from_blocks(vec![
            Block::new(BlockKind::Title, "T"),
            Block::new(BlockKind::Paragraph, text),
        ])
    }

    fn equation(at: usize, latex: &str) -> TextMark {
        TextMark::new(
            at..at + INLINE_OBJECT_CHARACTER.len_utf8(),
            TextStyle::Equation {
                latex: latex.to_string(),
            },
        )
    }

    #[test]
    fn an_equation_is_one_character_with_its_source() {
        let mut page = page_with_text("so  holds");
        let caret = page.insert_equation(Caret::new(1, 3), " x^2 ").unwrap();
        assert_eq!(
            page.blocks[1].text,
            format!("so {INLINE_OBJECT_CHARACTER} holds")
        );
        assert_eq!(page.blocks[1].marks, [equation(3, "x^2")]);
        assert_eq!(caret, Caret::new(1, 6));
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn a_blank_equation_is_not_made() {
        let mut page = page_with_text("");
        assert_eq!(page.insert_equation(Caret::new(1, 0), "  "), None);
        assert_eq!(page.turn_into_equation(1, 0..0), None);
        assert!(page.blocks[1].marks.is_empty());
    }

    #[test]
    fn selected_text_turns_into_an_equation() {
        let mut page = page_with_text("so x^2 holds");
        let caret = page.turn_into_equation(1, 3..6).unwrap();
        assert_eq!(
            page.blocks[1].text,
            format!("so {INLINE_OBJECT_CHARACTER} holds")
        );
        assert_eq!(page.blocks[1].marks, [equation(3, "x^2")]);
        assert_eq!(caret, Caret::new(1, 6));
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn an_equation_source_is_changed_or_removed() {
        let mut page = page_with_text("ab");
        page.insert_equation(Caret::new(1, 1), "x").unwrap();
        assert_eq!(page.equation_at(1, 1), Some((1..4, "x".to_string())));
        assert_eq!(page.set_equation(1, 1, "y + 1"), Some(Caret::new(1, 4)));
        assert_eq!(page.blocks[1].marks, [equation(1, "y + 1")]);
        assert_eq!(page.set_equation(1, 1, " "), Some(Caret::new(1, 1)));
        assert_eq!(page.blocks[1].text, "ab");
        assert!(page.blocks[1].marks.is_empty());
        assert_eq!(page.set_equation(1, 1, "z"), None, "no equation left");
    }

    #[test]
    fn typing_dollar_markers_around_a_source_makes_an_equation() {
        let mut page = page_with_text("so $$x^2$");
        let caret = page.replace_text(1, 9..9, "$").unwrap();
        let caret = page.apply_equation_shortcut(caret).unwrap();
        assert_eq!(page.blocks[1].text, format!("so {INLINE_OBJECT_CHARACTER}"));
        assert_eq!(page.blocks[1].marks, [equation(3, "x^2")]);
        assert_eq!(caret, Caret::new(1, 6));
    }

    #[test]
    fn dollar_markers_around_nothing_stay_text() {
        for typed in ["$$$$", "$$ $$", "costs $$"] {
            let mut page = page_with_text(typed);
            let caret = Caret::new(1, typed.len());
            assert_eq!(page.apply_equation_shortcut(caret), None, "{typed}");
            assert_eq!(page.blocks[1].text, typed);
        }
    }

    #[test]
    fn no_equation_in_a_title_or_code() {
        let mut page = Page::from_blocks(vec![
            Block::new(BlockKind::Title, "$$x$$"),
            Block::new(BlockKind::Code, "x"),
        ]);
        assert_eq!(page.insert_equation(Caret::new(1, 0), "x"), None);
        assert_eq!(page.apply_equation_shortcut(Caret::new(0, 5)), None);
    }

    #[test]
    fn an_equation_turned_into_code_or_merged_into_the_title_keeps_its_source() {
        let mut page = page_with_text("so  holds");
        page.insert_equation(Caret::new(1, 3), "x^2").unwrap();
        let mut merged = page.clone();
        page.turn_into(1, BlockKind::Code);
        assert_eq!(page.blocks[1].text, "so x^2 holds");
        assert_eq!(page.validate(), Ok(()));
        merged.delete_at_end(0);
        assert_eq!(merged.blocks[0].text, "Tso x^2 holds");
        assert_eq!(merged.validate(), Ok(()));
    }

    #[test]
    fn styles_never_make_an_equation() {
        let mut page = page_with_text("x");
        let style = TextStyle::Equation {
            latex: "x".to_string(),
        };
        assert_eq!(page.toggle_style(1, 0..1, &style), None);
        page.set_style(1, 0..1, &style, true);
        assert!(page.blocks[1].marks.is_empty());
    }

    #[test]
    fn a_blank_or_multiline_source_is_refused() {
        let mut page = page_with_text("");
        page.insert_equation(Caret::new(1, 0), "x").unwrap();
        page.blocks[1].marks[0].style = TextStyle::Equation {
            latex: "a\nb".to_string(),
        };
        assert_eq!(
            page.validate(),
            Err(crate::page::InvariantError::InvalidStyles(1))
        );
    }
}
