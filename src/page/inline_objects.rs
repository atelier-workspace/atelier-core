//! Inline objects (ADR 0013): a page mention, an equation, a date or a
//! scene of a whiteboard, standing in the text as one [`INLINE_OBJECT_CHARACTER`] with a mark
//! saying what it is. This module puts them in the text; `mentions`,
//! `equations` and `dates` are the kinds.

use super::Page;
use crate::block::{INLINE_OBJECT_CHARACTER, TextStyle, marks};
use crate::caret::Caret;

impl Page {
    /// Puts an object of `style` (a mention, an equation, a date) at the cursor,
    /// and returns the cursor right after it. Returns `None`, and changes
    /// nothing, in a block whose text can't have styles (the title, code).
    pub(super) fn insert_inline_object(&mut self, caret: Caret, style: TextStyle) -> Option<Caret> {
        debug_assert!(style.is_inline_object());
        if !self.blocks[caret.block].kind.holds_styles() {
            return None;
        }
        let block = &mut self.blocks[caret.block];
        let mut character = [0; 4];
        let inserted: &str = INLINE_OBJECT_CHARACTER.encode_utf8(&mut character);
        // Inserted directly: `replace_text` removes object characters.
        block.text.insert_str(caret.offset, inserted);
        let object = caret.offset..caret.offset + inserted.len();
        marks::shift_for_replacement(&mut block.marks, caret.offset..caret.offset, inserted.len());
        // A style continuing over the object (bold before it) stays on it.
        marks::set_style(&mut block.marks, object.clone(), &style, true);
        Some(Caret::new(caret.block, object.end))
    }
}
