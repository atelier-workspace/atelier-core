//! # atelier-core
//!
//! The core of Atelier. For now it holds the data model: a **page** is an ordered list of **blocks**
//! (paragraphs, headings, list items, to-dos…), and this crate defines every
//! editing operation that can be applied to a page.
//!
//! ## Place in the architecture
//!
//! This is the core library: it has no user interface and no dependency on
//! GPUI. The desktop app (the `atelier-desktop` repository) calls these
//! functions when the user types, and only draws the result. Keeping the editing rules here means:
//!
//! - they can be tested without opening a window (see the tests at the bottom);
//! - the future mobile apps will reuse exactly the same behavior;
//! - later, each operation will be translated into a CRDT operation for sync
//!   (see `ARCHITECTURE.md` in the `atelier-docs` repository), without
//!   touching the UI.
//!
//! ## Main types
//!
//! - [`Page`]: the document, with all editing operations as methods.
//! - [`Block`]: one block, with a stable [`BlockId`], a [`BlockKind`] and text.
//! - [`Caret`]: a cursor position (which block, and where in its text).
//!
//! ## A note on text positions
//!
//! Rust strings are UTF-8. A position in a string is a **byte offset**, not a
//! character count: `"é"` is 2 bytes, `"👍🏽"` is 8. Every `offset` in this crate
//! is a byte offset, and must always fall on a character boundary (slicing a
//! string in the middle of a character panics). The helpers at the end of this
//! file ([`previous_boundary`], [`next_boundary`]…) compute safe positions.

#![warn(missing_docs)]

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;
use uuid::Uuid;

/// Stable identifier of a block.
///
/// It is a UUIDv7: 128 random-looking bits whose first part is a timestamp,
/// so ids sort by creation time and can be generated offline on any device
/// without ever colliding. This matters for sync: two devices can create
/// blocks at the same time without coordinating.
///
/// The `derive` line asks the compiler to generate common behaviors for us:
/// copying (`Clone`, `Copy`), printing for debugging (`Debug`), comparing
/// (`PartialEq`, `Eq`) and use as a key in a hash map (`Hash`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BlockId(pub Uuid);

impl BlockId {
    /// Creates a new, unique identifier.
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }
}

impl Default for BlockId {
    /// Same as [`BlockId::new`]. Implementing `Default` lets other code write
    /// `BlockId::default()`, and lets Clippy stop warning about `new()`.
    fn default() -> Self {
        Self::new()
    }
}

/// The type of a block.
///
/// In Rust, an `enum` is a value that is exactly *one* of several variants.
/// A variant can carry data: `Todo { checked }` stores whether the box is
/// ticked. The compiler forces every `match` on a `BlockKind` to handle all
/// variants, so adding a new block type later shows us every place to update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockKind {
    /// Title of the page. Always the first block, and only the first block.
    Title,
    /// Plain text.
    Paragraph,
    /// Large section heading (`# ` shortcut).
    Heading1,
    /// Medium section heading (`## ` shortcut).
    Heading2,
    /// Small section heading (`### ` shortcut).
    Heading3,
    /// Bulleted list item (`- ` shortcut).
    Bulleted,
    /// Numbered list item (`1. ` shortcut). The number is computed when
    /// drawing, see [`Page::list_number`].
    Numbered,
    /// To-do item with a checkbox (`[] ` shortcut).
    Todo {
        /// Whether the checkbox is ticked.
        checked: bool,
    },
    /// Quotation (`> ` shortcut).
    Quote,
    /// Horizontal line (`---` shortcut). The only block without text.
    Divider,
}

impl BlockKind {
    /// Block types offered in the `/` menu and in "Turn into…", in display
    /// order. `Title` is excluded: a page has exactly one title.
    pub const MENU: [BlockKind; 9] = [
        BlockKind::Paragraph,
        BlockKind::Heading1,
        BlockKind::Heading2,
        BlockKind::Heading3,
        BlockKind::Bulleted,
        BlockKind::Numbered,
        BlockKind::Todo { checked: false },
        BlockKind::Quote,
        BlockKind::Divider,
    ];

    /// Name shown to the user (in English; translations will come with i18n).
    ///
    /// Note: user-facing text will probably move to the apps when we add
    /// translations, since the core shouldn't decide how things are worded.
    pub fn label(self) -> &'static str {
        match self {
            BlockKind::Title => "Page title",
            BlockKind::Paragraph => "Text",
            BlockKind::Heading1 => "Heading 1",
            BlockKind::Heading2 => "Heading 2",
            BlockKind::Heading3 => "Heading 3",
            BlockKind::Bulleted => "Bulleted list",
            BlockKind::Numbered => "Numbered list",
            BlockKind::Todo { .. } => "To-do",
            BlockKind::Quote => "Quote",
            BlockKind::Divider => "Divider",
        }
    }

    /// Extra search words for the `/` menu, on top of [`label`](Self::label).
    /// They include common short names so `/todo` or `/h1` work as in Notion.
    pub fn keywords(self) -> &'static str {
        match self {
            BlockKind::Title => "",
            BlockKind::Paragraph => "paragraph plain",
            BlockKind::Heading1 => "h1 heading",
            BlockKind::Heading2 => "h2 heading",
            BlockKind::Heading3 => "h3 heading",
            BlockKind::Bulleted => "bullet ul",
            BlockKind::Numbered => "ol",
            BlockKind::Todo { .. } => "todo checkbox task",
            BlockKind::Quote => "blockquote citation",
            BlockKind::Divider => "hr line separator",
        }
    }

    /// Whether blocks of this type hold editable text. Only a divider doesn't;
    /// the cursor never stops on it.
    pub fn has_text(self) -> bool {
        !matches!(self, BlockKind::Divider)
    }

    /// List items "continue" when pressing Enter: the new block has the same
    /// type, like in every text editor.
    fn continues_on_enter(self) -> bool {
        matches!(
            self,
            BlockKind::Bulleted | BlockKind::Numbered | BlockKind::Todo { .. }
        )
    }

    /// Whether two kinds are the same type, ignoring the data they carry
    /// (a ticked and an unticked to-do are the same type).
    pub fn same_type(self, other: BlockKind) -> bool {
        std::mem::discriminant(&self) == std::mem::discriminant(&other)
    }
}

/// One block of a page.
#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    /// Stable identifier: survives edits, moves and sync.
    pub id: BlockId,
    /// What kind of block this is.
    pub kind: BlockKind,
    /// The block's text, on a single logical line: it never contains `\n`.
    /// Long text wraps visually when drawn, but stays one line here.
    pub text: String,
}

impl Block {
    /// Creates a block with a fresh id.
    ///
    /// `text: impl Into<String>` accepts anything convertible into a `String`,
    /// so callers can pass either `"literal"` or an owned `String`.
    pub fn new(kind: BlockKind, text: impl Into<String>) -> Self {
        Self {
            id: BlockId::new(),
            kind,
            text: text.into(),
        }
    }
}

/// A cursor position: a block index and a byte offset in that block's text.
///
/// Most editing methods take a `Caret` and return the new `Caret`, so the
/// caller (the UI) always knows where the cursor should go next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caret {
    /// Index of the block in [`Page::blocks`].
    pub block: usize,
    /// Byte offset in the block's text. Always on a character boundary.
    pub offset: usize,
}

impl Caret {
    /// Shorthand constructor: `Caret::new(2, 0)` is the start of block 2.
    pub fn new(block: usize, offset: usize) -> Self {
        Self { block, offset }
    }
}

/// A broken page invariant, reported by [`Page::validate`].
///
/// Each variant is one rule of [`Page`]. Variants carrying a `usize` say
/// which block breaks the rule. If this ever shows up outside a test, there is
/// a bug in an editing operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvariantError {
    /// The page has no blocks at all.
    Empty,
    /// The first block is not a [`BlockKind::Title`].
    FirstBlockNotTitle,
    /// A second title was found at this block index.
    ExtraTitle(usize),
    /// The text of the block at this index contains a line break.
    LineBreak(usize),
    /// The divider at this index has text (dividers must be empty).
    DividerWithText(usize),
}

// `Display` is the trait behind `{}` in `format!` and `println!`: it turns the
// error into a sentence a human can read.
impl std::fmt::Display for InvariantError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            InvariantError::Empty => write!(f, "the page has no blocks"),
            InvariantError::FirstBlockNotTitle => write!(f, "the first block is not the title"),
            InvariantError::ExtraTitle(i) => write!(f, "block {i} is a second title"),
            InvariantError::LineBreak(i) => write!(f, "block {i} contains a line break"),
            InvariantError::DividerWithText(i) => write!(f, "divider {i} has text"),
        }
    }
}

// Implementing `std::error::Error` makes our type a "real" error that works
// with the rest of the Rust ecosystem (for example the `?` operator).
impl std::error::Error for InvariantError {}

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
/// Methods take block indices and byte offsets; passing an index out of
/// bounds, or an offset that is not on a character boundary, is a bug in the
/// caller and panics.
#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    /// The blocks, in display order. Public for now to keep the prototype
    /// simple; it will become private once the CRDT layer exists, so that
    /// every change goes through an operation that can be synced.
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

    /// Checks every invariant of the page (see [`Page`]).
    ///
    /// Returns `Ok(())` when the page is valid, or the first broken rule.
    /// `Result<(), InvariantError>` reads "either nothing (success) or an
    /// `InvariantError`". The caller must handle both cases: Rust has no
    /// exceptions, errors are ordinary values.
    ///
    /// ```
    /// use atelier_core::{Block, BlockKind, InvariantError, Page};
    ///
    /// let page = Page::new("Notes");
    /// assert_eq!(page.validate(), Ok(()));
    ///
    /// let broken = Page { blocks: vec![Block::new(BlockKind::Paragraph, "no title")] };
    /// assert_eq!(broken.validate(), Err(InvariantError::FirstBlockNotTitle));
    /// ```
    pub fn validate(&self) -> Result<(), InvariantError> {
        let Some(first) = self.blocks.first() else {
            return Err(InvariantError::Empty);
        };
        if first.kind != BlockKind::Title {
            return Err(InvariantError::FirstBlockNotTitle);
        }
        // `enumerate` pairs each block with its index; `skip(1)` jumps over
        // the title we just checked.
        for (i, block) in self.blocks.iter().enumerate().skip(1) {
            if block.kind == BlockKind::Title {
                return Err(InvariantError::ExtraTitle(i));
            }
        }
        for (i, block) in self.blocks.iter().enumerate() {
            if block.text.contains(['\n', '\r']) {
                return Err(InvariantError::LineBreak(i));
            }
            if !block.kind.has_text() && !block.text.is_empty() {
                return Err(InvariantError::DividerWithText(i));
            }
        }
        Ok(())
    }

    /// Whether `caret` is a position where the cursor can be: an existing
    /// block that holds text, and an offset inside that text that falls on a
    /// character boundary.
    pub fn is_valid_caret(&self, caret: Caret) -> bool {
        match self.blocks.get(caret.block) {
            Some(block) => block.kind.has_text() && block.text.is_char_boundary(caret.offset),
            None => false,
        }
    }

    /// Replaces the bytes in `range` of a block's text with `text`, and
    /// returns the cursor position right after the inserted text.
    ///
    /// This is the single entry point for typing, deleting and pasting.
    /// Line breaks in `text` are replaced by spaces, because a block holds a
    /// single line (pasting several paragraphs as several blocks will come
    /// later).
    ///
    /// Returns `None`, and changes nothing, when the block cannot hold text
    /// (a divider). Found by the property tests: without this check, typing
    /// on a divider gave it text and put the cursor on it.
    pub fn replace_text(&mut self, block: usize, range: Range<usize>, text: &str) -> Option<Caret> {
        let b = &mut self.blocks[block];
        if !b.kind.has_text() {
            return None;
        }
        let clean = text.replace(['\n', '\r'], " ");
        b.text.replace_range(range.clone(), &clean);
        Some(Caret::new(block, range.start + clean.len()))
    }

    /// Enter key: splits the block at the cursor, and returns the new cursor
    /// position (start of the new block).
    ///
    /// The text after the cursor moves to a new block below. Its type follows
    /// Notion's rules:
    ///
    /// - a list item or to-do continues the list (a to-do starts unticked);
    /// - anything else (title, heading, quote) is followed by a paragraph;
    /// - Enter on an **empty** list item ends the list: the item turns into a
    ///   paragraph instead of creating another empty item.
    ///
    /// ```
    /// use atelier_core::{BlockKind, Caret, Page};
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
    pub fn split(&mut self, at: Caret) -> Caret {
        let kind = self.blocks[at.block].kind;

        if kind.continues_on_enter() && self.blocks[at.block].text.is_empty() {
            self.blocks[at.block].kind = BlockKind::Paragraph;
            return Caret::new(at.block, 0);
        }

        if !kind.has_text() {
            self.blocks
                .insert(at.block + 1, Block::new(BlockKind::Paragraph, ""));
            return Caret::new(at.block + 1, 0);
        }

        // `split_off` cuts the string in two: the block keeps the part before
        // the cursor, and we get back the part after it.
        let tail = self.blocks[at.block].text.split_off(at.offset);
        let new_kind = match kind {
            BlockKind::Todo { .. } => BlockKind::Todo { checked: false },
            k if k.continues_on_enter() => k,
            _ => BlockKind::Paragraph,
        };
        self.blocks.insert(at.block + 1, Block::new(new_kind, tail));
        Caret::new(at.block + 1, 0)
    }

    /// Backspace pressed at the very start of a block. Returns the new cursor
    /// position, or `None` when there is nothing to do (start of the title).
    ///
    /// Like Notion, this happens in two steps:
    ///
    /// 1. a typed block (list item, heading, quote…) first turns back into a
    ///    plain paragraph, keeping its text;
    /// 2. a paragraph merges into the block above it.
    pub fn backspace_at_start(&mut self, block: usize) -> Option<Caret> {
        let kind = self.blocks[block].kind;
        match kind {
            BlockKind::Title => None,
            BlockKind::Paragraph | BlockKind::Divider => self.merge_into_previous(block),
            _ => {
                self.blocks[block].kind = BlockKind::Paragraph;
                Some(Caret::new(block, 0))
            }
        }
    }

    /// Appends the text of `block` to the block above it, removes `block`,
    /// and returns the cursor at the junction. Dividers have no text, so they
    /// are simply removed instead.
    fn merge_into_previous(&mut self, block: usize) -> Option<Caret> {
        if block == 0 {
            return None;
        }
        let prev = block - 1;

        // Text cannot be merged into a divider: remove the divider instead.
        if !self.blocks[prev].kind.has_text() {
            self.blocks.remove(prev);
            return Some(Caret::new(prev, 0));
        }
        // A divider being merged just disappears; the cursor goes to the end
        // of the block above.
        if !self.blocks[block].kind.has_text() {
            self.blocks.remove(block);
            return Some(Caret::new(prev, self.blocks[prev].text.len()));
        }

        let removed = self.blocks.remove(block);
        let join = self.blocks[prev].text.len();
        self.blocks[prev].text.push_str(&removed.text);
        Some(Caret::new(prev, join))
    }

    /// Delete key pressed at the very end of a block: pulls the next block's
    /// text into this one. Returns `None` on the last block.
    pub fn delete_at_end(&mut self, block: usize) -> Option<Caret> {
        if block + 1 >= self.blocks.len() {
            return None;
        }
        let len = self.blocks[block].text.len();
        self.merge_into_previous(block + 1)
            .map(|_| Caret::new(block, len.min(self.blocks[block].text.len())))
    }

    /// Markdown shortcuts, checked right after the user types a space.
    ///
    /// If the text before the cursor of a paragraph is exactly one of the
    /// prefixes below, the prefix is removed and the block changes type:
    ///
    /// | Prefix              | Becomes        |
    /// |---------------------|----------------|
    /// | `# ` `## ` `### `   | Heading 1/2/3  |
    /// | `- ` `* `           | Bulleted list  |
    /// | `1. `               | Numbered list  |
    /// | `[] ` `[ ] ` `[x] ` | To-do          |
    /// | `> ` `" `           | Quote          |
    ///
    /// `---` (checked without the space) inserts a divider. Returns the new
    /// cursor position if a shortcut was applied, `None` otherwise.
    pub fn apply_markdown_shortcut(&mut self, at: Caret) -> Option<Caret> {
        let b = &self.blocks[at.block];
        if b.kind != BlockKind::Paragraph {
            return None;
        }
        let prefix = &b.text[..at.offset];

        if prefix == "---" {
            self.blocks[at.block].text.replace_range(..at.offset, "");
            self.blocks[at.block].kind = BlockKind::Divider;
            // A divider has no text: what followed `---` moves to a new
            // paragraph below.
            let rest = std::mem::take(&mut self.blocks[at.block].text);
            self.blocks
                .insert(at.block + 1, Block::new(BlockKind::Paragraph, rest));
            return Some(Caret::new(at.block + 1, 0));
        }

        let kind = match prefix {
            "# " => BlockKind::Heading1,
            "## " => BlockKind::Heading2,
            "### " => BlockKind::Heading3,
            "- " | "* " => BlockKind::Bulleted,
            "1. " => BlockKind::Numbered,
            "[] " | "[ ] " => BlockKind::Todo { checked: false },
            "[x] " => BlockKind::Todo { checked: true },
            "> " | "\" " => BlockKind::Quote,
            _ => return None,
        };
        let b = &mut self.blocks[at.block];
        b.text.replace_range(..at.offset, "");
        b.kind = kind;
        Some(Caret::new(at.block, 0))
    }

    /// "Turn into…": changes a block's type and keeps its text. Returns the
    /// cursor at the end of the block.
    ///
    /// Turning a block into a divider moves its text into a new paragraph
    /// below (a divider has no text), and the returned cursor points there.
    ///
    /// Returns `None`, and changes nothing, if the title is involved: the
    /// title cannot change type, and no other block can become a title (a
    /// page has exactly one).
    pub fn turn_into(&mut self, block: usize, kind: BlockKind) -> Option<Caret> {
        if self.blocks[block].kind == BlockKind::Title || kind == BlockKind::Title {
            return None;
        }
        if kind == BlockKind::Divider {
            let text = std::mem::take(&mut self.blocks[block].text);
            self.blocks[block].kind = BlockKind::Divider;
            self.blocks
                .insert(block + 1, Block::new(BlockKind::Paragraph, text));
            return Some(Caret::new(block + 1, 0));
        }
        self.blocks[block].kind = kind;
        Some(Caret::new(block, self.blocks[block].text.len()))
    }

    /// Inserts an empty block of the given type below `block`, and returns
    /// the cursor inside it. Used by the `/` menu when the current block
    /// already has text. A divider is followed by an empty paragraph, so the
    /// cursor always lands in a block that can hold text.
    ///
    /// Returns `None`, and changes nothing, for a title: a page has exactly
    /// one. (Found by the property tests.)
    pub fn insert_block_after(&mut self, block: usize, kind: BlockKind) -> Option<Caret> {
        if kind == BlockKind::Title {
            return None;
        }
        self.blocks.insert(block + 1, Block::new(kind, ""));
        if kind == BlockKind::Divider {
            self.blocks
                .insert(block + 2, Block::new(BlockKind::Paragraph, ""));
            return Some(Caret::new(block + 2, 0));
        }
        Some(Caret::new(block + 1, 0))
    }

    /// Ticks or unticks a to-do. Does nothing on other block types.
    pub fn toggle_todo(&mut self, block: usize) {
        // `if let` runs the body only if the pattern matches; `&mut` gives us
        // a mutable reference to the `checked` field inside the enum.
        if let BlockKind::Todo { checked } = &mut self.blocks[block].kind {
            *checked = !*checked;
        }
    }

    /// Number displayed in front of a numbered list item: 1 plus the number
    /// of numbered items directly above it. Any other block in between
    /// restarts the count, like in Notion.
    pub fn list_number(&self, block: usize) -> usize {
        self.blocks[..block]
            .iter()
            .rev()
            .take_while(|b| b.kind == BlockKind::Numbered)
            .count()
            + 1
    }
}

// --- Text navigation helpers ------------------------------------------------
//
// A "grapheme" is what a user sees as one character. It can be several Unicode
// code points: "👍🏽" is a thumbs-up plus a skin tone, "é" can be "e" plus an
// accent. Arrow keys and Backspace must move by graphemes, never split one.

/// Byte offset of the grapheme boundary before `offset` (Left arrow,
/// Backspace). Returns 0 at the start of the text.
pub fn previous_boundary(text: &str, offset: usize) -> usize {
    text.grapheme_indices(true)
        .rev()
        .find_map(|(i, _)| (i < offset).then_some(i))
        .unwrap_or(0)
}

/// Byte offset of the grapheme boundary after `offset` (Right arrow,
/// Delete). Returns the text length at the end.
pub fn next_boundary(text: &str, offset: usize) -> usize {
    text.grapheme_indices(true)
        .find_map(|(i, _)| (i > offset).then_some(i))
        .unwrap_or(text.len())
}

/// Start of the word before `offset` (Option+Left on macOS, Ctrl+Left
/// elsewhere). Spaces and punctuation between words are skipped.
pub fn previous_word_start(text: &str, offset: usize) -> usize {
    text.split_word_bound_indices()
        .rev()
        .find(|(i, w)| *i < offset && !w.trim().is_empty())
        .map(|(i, _)| i)
        .unwrap_or(0)
}

/// End of the word after `offset` (Option+Right on macOS, Ctrl+Right
/// elsewhere).
pub fn next_word_end(text: &str, offset: usize) -> usize {
    text.split_word_bound_indices()
        .find(|(i, w)| i + w.len() > offset && !w.trim().is_empty())
        .map(|(i, w)| i + w.len())
        .unwrap_or(text.len())
}

// `#[cfg(test)]` means this module is only compiled when running `cargo test`:
// tests never end up in the app.
#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a page from `(kind, text)` pairs, to keep tests short.
    fn page(blocks: &[(BlockKind, &str)]) -> Page {
        Page {
            blocks: blocks.iter().map(|(k, t)| Block::new(*k, *t)).collect(),
        }
    }

    fn kinds(p: &Page) -> Vec<BlockKind> {
        p.blocks.iter().map(|b| b.kind).collect()
    }

    fn texts(p: &Page) -> Vec<&str> {
        p.blocks.iter().map(|b| b.text.as_str()).collect()
    }

    #[test]
    fn split_paragraph_in_the_middle() {
        let mut p = page(&[(BlockKind::Title, "T"), (BlockKind::Paragraph, "Bonjour")]);
        let c = p.split(Caret::new(1, 3));
        assert_eq!(texts(&p), ["T", "Bon", "jour"]);
        assert_eq!(c, Caret::new(2, 0));
    }

    #[test]
    fn split_title_creates_paragraph() {
        let mut p = page(&[(BlockKind::Title, "Ma page")]);
        p.split(Caret::new(0, 7));
        assert_eq!(kinds(&p), [BlockKind::Title, BlockKind::Paragraph]);
    }

    #[test]
    fn split_heading_creates_paragraph_but_list_continues() {
        let mut p = page(&[
            (BlockKind::Title, ""),
            (BlockKind::Heading1, "H"),
            (BlockKind::Todo { checked: true }, "fait"),
        ]);
        p.split(Caret::new(1, 1));
        assert_eq!(p.blocks[2].kind, BlockKind::Paragraph);
        p.split(Caret::new(3, 4));
        assert_eq!(p.blocks[4].kind, BlockKind::Todo { checked: false });
    }

    #[test]
    fn enter_on_empty_list_item_turns_it_into_text() {
        let mut p = page(&[(BlockKind::Title, ""), (BlockKind::Bulleted, "")]);
        let c = p.split(Caret::new(1, 0));
        assert_eq!(kinds(&p), [BlockKind::Title, BlockKind::Paragraph]);
        assert_eq!(c, Caret::new(1, 0));
    }

    #[test]
    fn backspace_on_list_item_first_converts_then_merges() {
        let mut p = page(&[
            (BlockKind::Title, ""),
            (BlockKind::Paragraph, "Avant"),
            (BlockKind::Bulleted, "puce"),
        ]);
        assert_eq!(p.backspace_at_start(2), Some(Caret::new(2, 0)));
        assert_eq!(p.blocks[2].kind, BlockKind::Paragraph);
        assert_eq!(p.backspace_at_start(2), Some(Caret::new(1, 5)));
        assert_eq!(texts(&p), ["", "Avantpuce"]);
    }

    #[test]
    fn backspace_at_title_start_does_nothing() {
        let mut p = page(&[(BlockKind::Title, "T")]);
        assert_eq!(p.backspace_at_start(0), None);
    }

    #[test]
    fn backspace_after_divider_removes_it() {
        let mut p = page(&[
            (BlockKind::Title, ""),
            (BlockKind::Divider, ""),
            (BlockKind::Paragraph, "x"),
        ]);
        assert_eq!(p.backspace_at_start(2), Some(Caret::new(1, 0)));
        assert_eq!(kinds(&p), [BlockKind::Title, BlockKind::Paragraph]);
    }

    #[test]
    fn delete_at_end_merges_next() {
        let mut p = page(&[
            (BlockKind::Title, ""),
            (BlockKind::Paragraph, "ab"),
            (BlockKind::Paragraph, "cd"),
        ]);
        assert_eq!(p.delete_at_end(1), Some(Caret::new(1, 2)));
        assert_eq!(texts(&p), ["", "abcd"]);
        assert_eq!(p.delete_at_end(1), None);
    }

    #[test]
    fn markdown_shortcuts() {
        for (prefix, kind) in [
            ("# ", BlockKind::Heading1),
            ("## ", BlockKind::Heading2),
            ("- ", BlockKind::Bulleted),
            ("1. ", BlockKind::Numbered),
            ("[] ", BlockKind::Todo { checked: false }),
            ("> ", BlockKind::Quote),
        ] {
            let mut p = page(&[(BlockKind::Title, ""), (BlockKind::Paragraph, prefix)]);
            let c = p.apply_markdown_shortcut(Caret::new(1, prefix.len()));
            assert_eq!(c, Some(Caret::new(1, 0)), "{prefix}");
            assert_eq!(p.blocks[1].kind, kind, "{prefix}");
            assert_eq!(p.blocks[1].text, "", "{prefix}");
        }
    }

    #[test]
    fn markdown_shortcut_keeps_following_text() {
        let mut p = page(&[(BlockKind::Title, ""), (BlockKind::Paragraph, "# Bonjour")]);
        p.apply_markdown_shortcut(Caret::new(1, 2));
        assert_eq!(p.blocks[1].text, "Bonjour");
    }

    #[test]
    fn markdown_shortcut_only_at_block_start_of_paragraph() {
        let mut p = page(&[(BlockKind::Title, ""), (BlockKind::Paragraph, "a # ")]);
        assert_eq!(p.apply_markdown_shortcut(Caret::new(1, 4)), None);
        let mut p = page(&[(BlockKind::Title, ""), (BlockKind::Heading1, "# ")]);
        assert_eq!(p.apply_markdown_shortcut(Caret::new(1, 2)), None);
    }

    #[test]
    fn triple_dash_creates_divider() {
        let mut p = page(&[(BlockKind::Title, ""), (BlockKind::Paragraph, "---")]);
        let c = p.apply_markdown_shortcut(Caret::new(1, 3));
        assert_eq!(
            kinds(&p),
            [BlockKind::Title, BlockKind::Divider, BlockKind::Paragraph]
        );
        assert_eq!(c, Some(Caret::new(2, 0)));
    }

    #[test]
    fn turn_into_keeps_text_and_never_touches_title() {
        let mut p = page(&[(BlockKind::Title, "T"), (BlockKind::Paragraph, "x")]);
        p.turn_into(1, BlockKind::Quote);
        assert_eq!(p.blocks[1].kind, BlockKind::Quote);
        assert_eq!(p.blocks[1].text, "x");
        assert_eq!(p.turn_into(0, BlockKind::Heading1), None);
        assert_eq!(p.blocks[0].kind, BlockKind::Title);
        assert_eq!(p.turn_into(1, BlockKind::Title), None);
        assert_eq!(p.blocks[1].kind, BlockKind::Quote);
    }

    #[test]
    fn insert_block_after_divider_adds_paragraph() {
        let mut p = page(&[(BlockKind::Title, ""), (BlockKind::Paragraph, "x")]);
        assert_eq!(
            p.insert_block_after(1, BlockKind::Heading2),
            Some(Caret::new(2, 0))
        );
        let c = p.insert_block_after(2, BlockKind::Divider);
        assert_eq!(
            kinds(&p),
            [
                BlockKind::Title,
                BlockKind::Paragraph,
                BlockKind::Heading2,
                BlockKind::Divider,
                BlockKind::Paragraph
            ]
        );
        assert_eq!(c, Some(Caret::new(4, 0)));
        assert_eq!(p.insert_block_after(0, BlockKind::Title), None);
    }

    #[test]
    fn numbered_list_numbering_restarts_after_other_block() {
        let p = page(&[
            (BlockKind::Title, ""),
            (BlockKind::Numbered, "a"),
            (BlockKind::Numbered, "b"),
            (BlockKind::Paragraph, ""),
            (BlockKind::Numbered, "c"),
        ]);
        assert_eq!(p.list_number(2), 2);
        assert_eq!(p.list_number(4), 1);
    }

    #[test]
    fn replace_text_flattens_newlines() {
        let mut p = page(&[(BlockKind::Title, ""), (BlockKind::Paragraph, "ac")]);
        let c = p.replace_text(1, 1..1, "b\nb");
        assert_eq!(p.blocks[1].text, "ab bc");
        assert_eq!(c, Some(Caret::new(1, 4)));
    }

    #[test]
    fn replace_text_refuses_dividers() {
        let mut p = page(&[(BlockKind::Title, ""), (BlockKind::Divider, "")]);
        assert_eq!(p.replace_text(1, 0..0, "x"), None);
        assert_eq!(p.blocks[1].text, "");
    }

    #[test]
    fn grapheme_and_word_navigation() {
        let s = "a👍🏽b";
        assert_eq!(next_boundary(s, 1), 1 + "👍🏽".len());
        assert_eq!(previous_boundary(s, s.len() - 1), 1);
        let s = "Bonjour le monde";
        assert_eq!(previous_word_start(s, 16), 11);
        assert_eq!(next_word_end(s, 7), 10);
    }
}
