//! Blocks: the building pieces of a page.
//!
//! A [`Block`] holds an id, a type ([`BlockKind`]), its text, the styles
//! of its text ([`TextMark`]) and its depth in the page's tree of blocks
//! (see [`Page`](crate::Page)). Rules that depend only on the type (its
//! label, its Markdown shortcut, whether Enter continues it) live in
//! `kind`; how styles follow the text lives in `marks`; rules that involve
//! several blocks (splitting, merging) belong to the page.

mod kind;
pub(crate) mod marks;

pub use kind::BlockKind;
pub use marks::{TextMark, TextStyle};

use serde::{Deserialize, Serialize};

use crate::ids::BlockId;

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
}

impl Block {
    /// Creates a block with a fresh id. `text` can be a `&str` or a `String`.
    pub fn new(kind: BlockKind, text: impl Into<String>) -> Self {
        Self {
            id: BlockId::new(),
            kind,
            text: text.into(),
            depth: 0,
            marks: Vec::new(),
        }
    }

    /// A copy of this block with a fresh id: same type, text, styles and
    /// depth (duplicating or pasting blocks).
    pub fn copy_with_new_id(&self) -> Self {
        Self {
            id: BlockId::new(),
            ..self.clone()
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
