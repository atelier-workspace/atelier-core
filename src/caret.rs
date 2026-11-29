//! The cursor position in a page.

/// A cursor position: which block, and where in that block's text.
///
/// Editing operations take a `Caret` and return the next one, so the app
/// always knows where to put the cursor after an action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caret {
    /// Index of the block in [`Page::blocks`](crate::Page::blocks).
    pub block: usize,
    /// Byte offset in the block's text. Always on a character boundary.
    pub offset: usize,
}

impl Caret {
    /// Creates a cursor position: `Caret::new(2, 0)` is the start of block 2.
    pub fn new(block: usize, offset: usize) -> Self {
        Self { block, offset }
    }
}
