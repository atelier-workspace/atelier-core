//! The rules every page respects, and how to check them.
//!
//! The editing operations are written to preserve these rules; the tests call
//! [`Page::validate`] after every single edit to prove it.

use std::collections::HashSet;
use std::fmt;

use super::{Page, PageCover, check_image_address};
use crate::block::BlockKind;
use crate::block::marks;
use crate::caret::Caret;
use crate::database::DatabaseError;

/// A broken page invariant, reported by [`Page::validate`].
///
/// Each variant is one rule of [`Page`]. Variants carrying a `usize` say which
/// block breaks the rule. If this ever shows up outside a test, there is a bug
/// in an editing operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvariantError {
    /// The page has no blocks at all.
    Empty,
    /// The first block is not a [`BlockKind::Title`].
    FirstBlockNotTitle,
    /// A second title was found at this block index.
    ExtraTitle(usize),
    /// The text of the block at this index contains a line break: a
    /// carriage return, or a line feed in the title.
    LineBreak(usize),
    /// The block at this index has text, but its type holds none (a divider
    /// or a page block).
    UnexpectedText(usize),
    /// The block at this index has the same id as a block above it. Ids must
    /// be unique: sync and the block tree find blocks by id.
    DuplicateBlockId(usize),
    /// The block at this index is deeper than the tree allows: the title is
    /// at depth 0, and a block is at most one level deeper than the block
    /// above it, which must then be able to have children.
    MisplacedDepth(usize),
    /// The styles of the block at this index are broken (outside its text,
    /// inside a character, not normalized), or the block can't have any (a
    /// title, a code block).
    InvalidStyles(usize),
    /// A database page has blocks besides its title.
    DatabaseWithContent,
    /// The database of a database page breaks one of its rules.
    InvalidDatabase(DatabaseError),
    /// The property values of the page break one of their rules.
    InvalidPropertyValues(DatabaseError),
    /// The icon is a blank emoji, or a symbol with an invalid name.
    InvalidIcon,
    /// The cover's framing is out of its range.
    InvalidCover,
    /// The block at this index is a database view without views, or
    /// another block holding views (ADR 0023).
    MisplacedViews(usize),
    /// The block at this index is a table without its cells (or with
    /// broken ones), or another block holding a table (ADR 0074).
    InvalidTable(usize),
    /// The block at this index keeps a layout or an origin but isn't an
    /// image or a file, or its width or names are out of range
    /// (ADR 0079).
    InvalidMedia(usize),
    /// The block at this index is a whiteboard preview whose frame is
    /// outside the limits (ADR 0078).
    InvalidEmbedFrame(usize),
}

impl fmt::Display for InvariantError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InvariantError::Empty => write!(formatter, "the page has no blocks"),
            InvariantError::FirstBlockNotTitle => {
                write!(formatter, "the first block is not the title")
            }
            InvariantError::ExtraTitle(index) => {
                write!(formatter, "block {index} is a second title")
            }
            InvariantError::LineBreak(index) => {
                write!(formatter, "block {index} contains a line break")
            }
            InvariantError::UnexpectedText(index) => {
                write!(formatter, "block {index} has text but its type holds none")
            }
            InvariantError::DuplicateBlockId(index) => {
                write!(
                    formatter,
                    "block {index} has the same id as a block above it"
                )
            }
            InvariantError::MisplacedDepth(index) => {
                write!(formatter, "block {index} is deeper than the tree allows")
            }
            InvariantError::InvalidStyles(index) => {
                write!(formatter, "the text styles of block {index} are broken")
            }
            InvariantError::DatabaseWithContent => {
                write!(formatter, "a database page has blocks besides its title")
            }
            InvariantError::InvalidDatabase(error) => {
                write!(formatter, "the database is invalid: {error}")
            }
            InvariantError::InvalidPropertyValues(error) => {
                write!(formatter, "the property values are invalid: {error}")
            }
            InvariantError::InvalidIcon => write!(formatter, "the page icon is invalid"),
            InvariantError::InvalidCover => write!(formatter, "the page cover is invalid"),
            InvariantError::MisplacedViews(index) => write!(
                formatter,
                "block {index} has views but is not a database view, or is one without views"
            ),
            InvariantError::InvalidEmbedFrame(index) => write!(
                formatter,
                "block {index} is a whiteboard preview with a frame outside the limits"
            ),
            InvariantError::InvalidMedia(index) => write!(
                formatter,
                "block {index} has a layout or an origin that doesn't fit it"
            ),
            InvariantError::InvalidTable(index) => write!(
                formatter,
                "block {index} is a table with broken cells, or holds one without being a table"
            ),
        }
    }
}

impl std::error::Error for InvariantError {}

impl Page {
    /// Checks every invariant of the page (see [`Page`]), and returns the
    /// first broken rule, if any.
    ///
    /// ```
    /// use atelier_core::{Block, BlockKind, InvariantError, Page};
    ///
    /// let page = Page::new("Notes");
    /// assert_eq!(page.validate(), Ok(()));
    ///
    /// let broken = Page::from_blocks(vec![Block::new(BlockKind::Paragraph, "no title")]);
    /// assert_eq!(broken.validate(), Err(InvariantError::FirstBlockNotTitle));
    /// ```
    pub fn validate(&self) -> Result<(), InvariantError> {
        let Some(first_block) = self.blocks.first() else {
            return Err(InvariantError::Empty);
        };
        if first_block.kind != BlockKind::Title {
            return Err(InvariantError::FirstBlockNotTitle);
        }
        if self.icon.as_ref().is_some_and(|icon| !icon.is_valid()) {
            return Err(InvariantError::InvalidIcon);
        }
        if self.cover.is_some_and(|cover| !cover.is_valid()) {
            return Err(InvariantError::InvalidCover);
        }
        if let Some(address) = &self.cover_address {
            let is_address_of_an_image_cover = matches!(self.cover, Some(PageCover::Image { .. }))
                && check_image_address(address).is_ok_and(|checked| checked == *address);
            if !is_address_of_an_image_cover {
                return Err(InvariantError::InvalidCover);
            }
        }
        let mut seen_ids = HashSet::with_capacity(self.blocks.len());
        for (index, block) in self.blocks.iter().enumerate() {
            if !seen_ids.insert(block.id) {
                return Err(InvariantError::DuplicateBlockId(index));
            }
            if index > 0 && block.kind == BlockKind::Title {
                return Err(InvariantError::ExtraTitle(index));
            }
            let misplaced_line_break = block.text.contains('\n') && !block.kind.holds_line_breaks();
            if misplaced_line_break || block.text.contains('\r') {
                return Err(InvariantError::LineBreak(index));
            }
            if !block.kind.has_text()
                && !block.kind.holds_file_name()
                && !block.kind.holds_address()
                && !block.text.is_empty()
            {
                return Err(InvariantError::UnexpectedText(index));
            }
            let styles_allowed = block.kind.holds_styles() || block.marks.is_empty();
            if !styles_allowed || !marks::are_valid(&block.marks, &block.text) {
                return Err(InvariantError::InvalidStyles(index));
            }
            let is_view_block = matches!(block.kind, BlockKind::DatabaseView { .. });
            if is_view_block == block.views.is_empty() {
                return Err(InvariantError::MisplacedViews(index));
            }
            let table_is_valid = match &block.table {
                Some(table) => block.kind == BlockKind::Table && table.is_valid(),
                None => block.kind != BlockKind::Table,
            };
            if !table_is_valid {
                return Err(InvariantError::InvalidTable(index));
            }
            let media_is_valid = match &block.media {
                Some(media) => {
                    matches!(
                        block.kind,
                        BlockKind::Image { .. }
                            | BlockKind::LinkedImage { .. }
                            | BlockKind::File { .. }
                    ) && media.is_valid()
                        && !media.is_default()
                }
                None => true,
            };
            if !media_is_valid {
                return Err(InvariantError::InvalidMedia(index));
            }
            if let BlockKind::WhiteboardEmbed { frame, .. } = block.kind
                && !frame.is_valid()
            {
                return Err(InvariantError::InvalidEmbedFrame(index));
            }
            let deepest_allowed = match index.checked_sub(1).map(|above| &self.blocks[above]) {
                None => 0,
                Some(above) if above.kind.can_have_children() => above.depth + 1,
                Some(above) => above.depth,
            };
            if block.depth > deepest_allowed {
                return Err(InvariantError::MisplacedDepth(index));
            }
        }
        if let Some(database) = &self.database {
            if self.blocks.len() > 1 {
                return Err(InvariantError::DatabaseWithContent);
            }
            database
                .validate()
                .map_err(InvariantError::InvalidDatabase)?;
        }
        self.properties
            .validate()
            .map_err(InvariantError::InvalidPropertyValues)?;
        Ok(())
    }

    /// Whether the cursor can be at `caret`: an existing block that holds
    /// text, and an offset inside that text on a character boundary.
    pub fn is_valid_caret(&self, caret: Caret) -> bool {
        match self.blocks.get(caret.block) {
            Some(block) => block.kind.has_text() && block.text.is_char_boundary(caret.offset),
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::page_with;

    #[test]
    fn a_new_page_is_valid() {
        assert_eq!(Page::new("Notes").validate(), Ok(()));
    }

    #[test]
    fn each_broken_rule_is_reported() {
        let cases = [
            (page_with(&[]), InvariantError::Empty),
            (
                page_with(&[(BlockKind::Paragraph, "")]),
                InvariantError::FirstBlockNotTitle,
            ),
            (
                page_with(&[(BlockKind::Title, ""), (BlockKind::Title, "")]),
                InvariantError::ExtraTitle(1),
            ),
            (
                page_with(&[(BlockKind::Title, "a\nb"), (BlockKind::Paragraph, "a")]),
                InvariantError::LineBreak(0),
            ),
            (
                page_with(&[(BlockKind::Title, ""), (BlockKind::Divider, "x")]),
                InvariantError::UnexpectedText(1),
            ),
        ];
        for (page, expected) in cases {
            assert_eq!(page.validate(), Err(expected));
        }
        let mut too_deep = page_with(&[(BlockKind::Title, ""), (BlockKind::Paragraph, "a")]);
        too_deep.blocks[1].depth = 1;
        assert_eq!(
            too_deep.validate(),
            Err(InvariantError::MisplacedDepth(1)),
            "the title can't have children"
        );
    }

    #[test]
    fn errors_read_as_sentences() {
        assert_eq!(
            InvariantError::ExtraTitle(3).to_string(),
            "block 3 is a second title"
        );
    }

    #[test]
    fn two_blocks_with_the_same_id_break_the_page() {
        let mut page = page_with(&[
            (BlockKind::Title, "T"),
            (BlockKind::Paragraph, "a"),
            (BlockKind::Paragraph, "b"),
        ]);
        page.blocks[2].id = page.blocks[0].id;
        assert_eq!(page.validate(), Err(InvariantError::DuplicateBlockId(2)));
    }

    #[test]
    fn caret_positions_are_checked() {
        let page = page_with(&[(BlockKind::Title, "é"), (BlockKind::Divider, "")]);
        assert!(page.is_valid_caret(Caret::new(0, 0)));
        assert!(page.is_valid_caret(Caret::new(0, 2)));
        assert!(!page.is_valid_caret(Caret::new(0, 1)), "inside the é");
        assert!(!page.is_valid_caret(Caret::new(1, 0)), "on a divider");
        assert!(
            !page.is_valid_caret(Caret::new(2, 0)),
            "past the last block"
        );
    }
}
