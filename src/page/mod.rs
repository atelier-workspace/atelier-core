//! Pages: a title followed by blocks.
//!
//! The page owns its blocks, so everything that involves several blocks goes
//! through it:
//!
//! - `editing`: what the keyboard does (typing, Enter, Backspace, Markdown
//!   shortcuts, "Turn into…");
//! - `invariants`: the rules a page always respects, and how to check them.

mod editing;
mod invariants;

pub use invariants::InvariantError;

use crate::block::{Block, BlockKind};

/// A page: a title block followed by content blocks.
///
/// # Invariants
///
/// These rules always hold, and every method preserves them. They are
/// checked by [`Page::validate`], which the tests call after every edit:
///
/// - `blocks` is never empty, and `blocks[0]` is the only [`BlockKind::Title`].
/// - No block text contains a line break.
/// - Dividers have no text.
///
/// Methods take block indices and byte offsets. Passing an index out of
/// bounds, or an offset that is not on a character boundary, is a bug in the
/// caller and panics.
#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    /// The blocks, in display order. Public for now to keep the prototype
    /// simple; it will become private once edits go through commands that
    /// can be undone and synced.
    pub blocks: Vec<Block>,
}

impl Page {
    /// Creates an empty page: a title and one empty paragraph to type in.
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            blocks: vec![
                Block::new(BlockKind::Title, title),
                Block::new(BlockKind::Paragraph, ""),
            ],
        }
    }

    /// The page title (the text of the first block).
    pub fn title(&self) -> &str {
        &self.blocks[0].text
    }

    /// Number displayed in front of a numbered list item: 1 plus the number
    /// of numbered items directly above it. Any other block in between
    /// restarts the count, like in Notion.
    pub fn list_number(&self, block_index: usize) -> usize {
        let numbered_items_above = self.blocks[..block_index]
            .iter()
            .rev()
            .take_while(|block| block.kind == BlockKind::Numbered)
            .count();
        numbered_items_above + 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::page_with;

    #[test]
    fn a_new_page_has_a_title_and_an_empty_paragraph() {
        let page = Page::new("Notes");
        assert_eq!(page.title(), "Notes");
        assert_eq!(page.blocks.len(), 2);
        assert_eq!(page.blocks[1].kind, BlockKind::Paragraph);
        assert_eq!(page.blocks[1].text, "");
    }

    #[test]
    fn numbered_list_numbering_restarts_after_other_block() {
        let page = page_with(&[
            (BlockKind::Title, ""),
            (BlockKind::Numbered, "a"),
            (BlockKind::Numbered, "b"),
            (BlockKind::Paragraph, ""),
            (BlockKind::Numbered, "c"),
        ]);
        assert_eq!(page.list_number(1), 1);
        assert_eq!(page.list_number(2), 2);
        assert_eq!(page.list_number(4), 1);
    }
}
