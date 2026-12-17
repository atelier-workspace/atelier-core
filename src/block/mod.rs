//! Blocks: the building pieces of a page.
//!
//! A [`Block`] holds an id, a type ([`BlockKind`]), its text, the styles
//! of its text ([`TextMark`]) and its depth in the page's tree of blocks
//! (see [`Page`](crate::Page)). Rules that depend only on the type (its
//! label, its Markdown shortcut, whether Enter continues it) live in
//! `kind`; how styles follow the text lives in `marks`; rules that involve
//! several blocks (splitting, merging) belong to the page.

mod embed;
mod kind;
pub(crate) mod marks;
mod media;

pub use embed::{EmbedAlign, EmbedFrame};
pub use kind::BlockKind;
pub use marks::{INLINE_OBJECT_CHARACTER, TextMark, TextStyle};
pub use media::BlockMedia;

use serde::{Deserialize, Serialize};

use crate::database::View;
use crate::ids::BlockId;
use crate::text_table::{NEW_TABLE_SIZE, TextTable};

/// One block of a page.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Block {
    /// Stable identifier: survives edits, moves and sync.
    pub id: BlockId,
    /// What kind of block this is.
    pub kind: BlockKind,
    /// The block's text, on a single logical line: it never contains a line
    /// break, except in a code block. Long text wraps visually when drawn.
    pub text: String,
    /// How deep the block is in the page's tree: 0 at the top level, 1 for
    /// the children of a top-level block, and so on. A block's children are
    /// the blocks right after it with a greater depth (ADR 0004).
    pub depth: usize,
    /// The styles of the text (bold, italic…), normalized (see the `marks`
    /// module). Always empty in a title or a code block.
    pub marks: Vec<TextMark>,
    /// The font family the block's text is drawn in (ADR 0013, step 2). A
    /// code block is always drawn in a fixed-width font, whatever this is.
    pub font: BlockFont,
    /// The views a [`BlockKind::DatabaseView`] block shows its database
    /// through, in tab order: copies, never synced with the database's own
    /// views (ADR 0023). Kept in the block so copies, moves, the clipboard
    /// and undo carry them. Empty for every other block, and never empty
    /// for a database view.
    pub views: Vec<View>,
    /// The cells of a [`BlockKind::Table`] block (ADR 0074). Kept in the
    /// block so copies, moves, the clipboard and undo carry them. `None`
    /// for every other block, and never for a table.
    pub table: Option<TextTable>,
    /// How an image, a linked image or a file is laid out in the page, and
    /// where it comes from (ADR 0080). `None` for every other block, and
    /// for a media block left as it was added.
    pub media: Option<BlockMedia>,
}

/// The font family of a block's text. New fonts go last: saved pages store
/// a font by its position in this list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BlockFont {
    /// The interface's sans-serif font (Inter in the desktop app).
    #[default]
    Sans,
    /// A serif font, for reading long text (Source Serif in the desktop
    /// app).
    Serif,
    /// A fixed-width font, for text that lines up (Lilex in the desktop
    /// app). Unlike a code block, the text keeps its styles, mentions and
    /// links.
    Mono,
}

impl BlockFont {
    /// Every font, in menu order.
    pub const ALL: [BlockFont; 3] = [BlockFont::Sans, BlockFont::Serif, BlockFont::Mono];

    /// Name shown to the user.
    pub fn label(self) -> &'static str {
        match self {
            BlockFont::Sans => "Sans serif",
            BlockFont::Serif => "Serif",
            BlockFont::Mono => "Mono",
        }
    }
}

impl Block {
    /// Creates a block with a fresh id. `text` can be a `&str` or a `String`.
    /// A table starts with empty cells.
    pub fn new(kind: BlockKind, text: impl Into<String>) -> Self {
        Self {
            id: BlockId::new(),
            kind,
            text: text.into(),
            depth: 0,
            marks: Vec::new(),
            font: BlockFont::Sans,
            views: Vec::new(),
            table: new_table_of(kind),
            media: None,
        }
    }

    /// A table block holding `table`.
    pub fn of_table(table: TextTable) -> Self {
        Self {
            table: Some(table),
            ..Self::new(BlockKind::Table, "")
        }
    }

    /// The same block, drawn in `font`.
    pub fn in_font(mut self, font: BlockFont) -> Self {
        self.font = font;
        self
    }

    /// A copy of this block with a fresh id: same type, text, styles and
    /// depth (duplicating or pasting blocks).
    pub fn copy_with_new_id(&self) -> Self {
        Self {
            id: BlockId::new(),
            ..self.clone()
        }
    }

    /// Removes every style from the text, for a block becoming a kind that
    /// can't have any (code, or text merged into the title). An equation
    /// becomes its LaTeX source and a date its ISO form; a mention goes
    /// entirely, since its page's title isn't known here.
    pub fn clear_styles(&mut self) {
        let marks = std::mem::take(&mut self.marks);
        // From the end, so the objects still to replace don't move.
        for mark in marks.iter().rev() {
            if mark.style.is_inline_object() {
                let text = mark.style.text_without_object().unwrap_or_default();
                self.text.replace_range(mark.range.clone(), &text);
            }
        }
    }

    /// The same block, with these styles on its text.
    pub fn with_marks(mut self, marks: Vec<TextMark>) -> Self {
        self.marks = marks;
        self
    }

    /// The same block, at `depth` in the tree.
    pub fn at_depth(mut self, depth: usize) -> Self {
        self.depth = depth;
        self
    }
}

/// The cells a new block of type `kind` starts with: empty ones for a
/// table, none for every other type.
pub(crate) fn new_table_of(kind: BlockKind) -> Option<TextTable> {
    let (row_count, column_count) = NEW_TABLE_SIZE;
    (kind == BlockKind::Table).then(|| TextTable::new(row_count, column_count))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_new_block_gets_its_own_id() {
        let first = Block::new(BlockKind::Paragraph, "same text");
        let second = Block::new(BlockKind::Paragraph, "same text");
        assert_ne!(first.id, second.id);
    }
}
