//! Pages: a title followed by blocks.
//!
//! The page owns its blocks, so everything that involves several blocks goes
//! through it:
//!
//! - `editing`: what the keyboard does (typing, Enter, Backspace, Markdown
//!   shortcuts, "Turn into…");
//! - `tree`: blocks nested in blocks (depths, toggles, Tab and Shift+Tab);
//! - `styles`: bold, italic… on the text (Cmd+B and the others);
//! - `mentions`: `@Page` mentions in the text;
//! - `equations`: inline equations (Cmd+Shift+E, `$$x^2$$`);
//! - `dates`: dates in the text (`@tomorrow`);
//! - `inline_objects`: what mentions, equations and dates share;
//! - `groups`: several selected blocks at once (delete, duplicate, move,
//!   indent, "Turn into…");
//! - `appearance`: the page's icon and cover;
//! - `whiteboard_embeds`: previews of whiteboards and scenes (ADR 0078);
//! - `invariants`: the rules a page always respects, and how to check them.

mod appearance;
mod database_views;
mod dates;
mod editing;
mod equations;
mod groups;
mod images;
mod inline_objects;
mod invariants;
mod linked_images;
mod media;
mod mentions;
mod styles;
mod tables;
mod tree;
mod whiteboard_embeds;

pub use appearance::{COVER_POSITION_MAX, CoverPattern, PageCover, PageIcon};
pub use database_views::ViewBlock;
pub use groups::BlockPlace;
pub use invariants::InvariantError;
pub use linked_images::{
    ImageAddressError, MAX_IMAGE_ADDRESS_BYTES, check_image_address, image_address_in_text,
};
pub use styles::is_openable_address;

use serde::{Deserialize, Serialize};

use crate::block::{Block, BlockKind};
use crate::caret::Caret;
use crate::database::{Database, PagePropertiesValues};
use crate::ids::DocumentId;

/// A page: a title block followed by content blocks.
///
/// A page is one document of a workspace (see [`Workspace`](crate::Workspace)):
/// it knows its own id and the page it lives in, so it can be saved, loaded
/// and synced on its own.
///
/// # Invariants
///
/// These rules always hold, and every method preserves them. They are
/// checked by [`Page::validate`], which the tests call after every edit:
///
/// - `blocks` is never empty, and `blocks[0]` is the only [`BlockKind::Title`].
/// - No carriage return anywhere, and no line break in the title.
/// - Blocks that hold no text (dividers, page blocks) have no text.
/// - A table block holds its cells, and no other block holds a table.
/// - Every block has its own id: no two blocks share one.
/// - The blocks form a tree (see the `tree` module): the title is at depth
///   0, and a block is at most one level deeper than the block above it,
///   which must then be able to have children.
/// - A database page holds only its title block (its rows are listed by the
///   database, not by page blocks), and its database is valid.
/// - The property values are valid.
///
/// Methods take block indices and byte offsets. Passing an index out of
/// bounds, or an offset that is not on a character boundary, is a bug in the
/// caller and panics.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Page {
    /// Stable identifier of this page in its workspace.
    pub id: DocumentId,
    /// The page that contains this one, or `None` for a top-level page. The
    /// parent holds a [`BlockKind::Page`] block pointing here.
    pub parent: Option<DocumentId>,
    /// Icon shown before the title, in the sidebar and in page blocks.
    pub icon: Option<PageIcon>,
    /// The blocks, in display order. Public for now to keep the prototype
    /// simple; it will become private once edits go through commands that
    /// can be undone and synced.
    pub blocks: Vec<Block>,
    /// The database this page is, `None` for an ordinary page. A database
    /// page shows a table of its rows instead of blocks (ADR 0008).
    pub database: Option<Database>,
    /// When the page was moved to the trash (seconds since 1970, UTC),
    /// `None` if it isn't there (ADR 0011). A trashed page keeps its
    /// `parent`, where it is restored to, but its parent no longer lists it.
    /// Its sub-pages are in the trash with it, without a date of their own.
    pub trashed_at: Option<u64>,
    /// The cover image above the title, if any.
    pub cover: Option<PageCover>,
    /// The web address the cover image comes from, when it was added from
    /// a link (ADR 0080): the cover is then the light copy kept in the
    /// workspace, shown until the picture from the address arrives.
    /// `None` for any other cover, and never set without an image cover.
    /// Added after `cover`: saved pages keep the order of the other fields.
    pub cover_address: Option<String>,
    /// The values of the page's database properties, visible or hidden
    /// (ADR 0008). Saved apart from the blocks (`page_properties_values`
    /// table), so a database can show its rows without loading their
    /// content: [`encode_page`](crate::encode_page) leaves them out.
    #[serde(skip)]
    pub properties: PagePropertiesValues,
}

impl Page {
    /// Creates an empty top-level page with a fresh id: a title and one empty
    /// paragraph to type in.
    pub fn new(title: impl Into<String>) -> Self {
        Self::from_blocks(vec![
            Block::new(BlockKind::Title, title),
            Block::new(BlockKind::Paragraph, ""),
        ])
    }

    /// Creates a top-level page with a fresh id from existing blocks. The
    /// blocks are taken as they are: call [`Page::validate`] if they don't
    /// come from a trusted source.
    pub fn from_blocks(blocks: Vec<Block>) -> Self {
        Self {
            id: DocumentId::new(),
            parent: None,
            icon: None,
            blocks,
            database: None,
            trashed_at: None,
            cover: None,
            cover_address: None,
            properties: PagePropertiesValues::new(),
        }
    }

    /// Creates an empty top-level database page with a fresh id: a title and
    /// a database with no rows.
    pub fn new_database(title: impl Into<String>) -> Self {
        let mut page = Self::from_blocks(vec![Block::new(BlockKind::Title, title)]);
        page.database = Some(Database::new());
        page
    }

    /// Whether this page is a database.
    pub fn is_database(&self) -> bool {
        self.database.is_some()
    }

    /// The page title (the text of the first block).
    pub fn title(&self) -> &str {
        &self.blocks[0].text
    }

    /// Number displayed in front of a numbered list item: 1 plus the number
    /// of numbered siblings directly above it (their children are skipped).
    /// Any other sibling in between restarts the count, and each level of a
    /// nested list counts on its own.
    pub fn list_number(&self, block_index: usize) -> usize {
        let depth = self.blocks[block_index].depth;
        let mut numbered_siblings_above = 0;
        for block in self.blocks[..block_index].iter().rev() {
            if block.depth > depth {
                continue;
            }
            if block.depth < depth || block.kind != BlockKind::Numbered {
                break;
            }
            numbered_siblings_above += 1;
        }
        numbered_siblings_above + 1
    }

    /// `caret` brought back inside the page: on its last block if it was
    /// past it, at the end of its block's text if it was past it, and on
    /// a character boundary. Used when the page changed under the cursor
    /// (changes received from another device).
    pub fn caret_within(&self, caret: Caret) -> Caret {
        let block = caret.block.min(self.blocks.len() - 1);
        let text = &self.blocks[block].text;
        let mut offset = caret.offset.min(text.len());
        while !text.is_char_boundary(offset) {
            offset -= 1;
        }
        Caret::new(block, offset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_caret_past_the_page_comes_back_inside() {
        let page = Page::new("Garden");
        assert_eq!(page.caret_within(Caret::new(5, 3)), Caret::new(1, 0));
        assert_eq!(page.caret_within(Caret::new(0, 40)), Caret::new(0, 6));
        assert_eq!(page.caret_within(Caret::new(0, 2)), Caret::new(0, 2));
    }

    #[test]
    fn a_caret_inside_a_character_moves_to_its_start() {
        let page = Page::from_blocks(vec![Block::new(BlockKind::Title, "Thé")]);
        // "é" takes bytes 2 and 3.
        assert_eq!(page.caret_within(Caret::new(0, 3)), Caret::new(0, 2));
    }
    use crate::test_support::page_with;

    #[test]
    fn a_new_page_has_a_title_and_an_empty_paragraph() {
        let page = Page::new("Notes");
        assert_eq!(page.title(), "Notes");
        assert_eq!(page.blocks.len(), 2);
        assert_eq!(page.blocks[1].kind, BlockKind::Paragraph);
        assert_eq!(page.blocks[1].text, "");
        assert_eq!(page.parent, None);
    }

    #[test]
    fn each_new_page_gets_its_own_id() {
        assert_ne!(Page::new("A").id, Page::new("A").id);
    }

    #[test]
    fn a_new_database_page_has_only_a_title_and_no_rows() {
        let page = Page::new_database("Reading list");
        assert!(page.is_database());
        assert_eq!(page.title(), "Reading list");
        assert_eq!(page.blocks.len(), 1);
        assert_eq!(
            page.database
                .as_ref()
                .map(|database| database.source().rows().len()),
            Some(0)
        );
        assert_eq!(page.validate(), Ok(()));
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
