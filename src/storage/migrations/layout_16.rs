//! Layout 15 to 16: simple tables in pages (ADR 0074). Every page and
//! database goes from page format 16 to the current one: each block gains
//! `table`, empty, since no table block existed.

use rusqlite::{Transaction, params};
use serde::{Deserialize, Serialize};

use crate::block::{Block, BlockFont, BlockKind, TextMark};
use crate::database::{Database, View};
use crate::ids::{BlockId, DocumentId};
use crate::page::{Page, PageCover, PageIcon};
use crate::storage::sqlite::{database_error, document_id_from_bytes};
use crate::storage::{PageFormatError, encode_page};
use crate::workspace::StoreError;

/// The format of the pages this step reads.
const OLD_FORMAT: u16 = 16;

/// A page as saved in format 16, without its property values (saved
/// apart). The order of the fields is the saved one: never change it.
#[derive(Serialize, Deserialize)]
struct PageV16 {
    id: DocumentId,
    parent: Option<DocumentId>,
    icon: Option<PageIcon>,
    blocks: Vec<BlockV16>,
    database: Option<Database>,
    trashed_at: Option<u64>,
    cover: Option<PageCover>,
}

/// A block as saved in format 16. Its type kept its saved numbers: the
/// table came last.
#[derive(Serialize, Deserialize)]
struct BlockV16 {
    id: BlockId,
    kind: BlockKind,
    text: String,
    depth: usize,
    marks: Vec<TextMark>,
    font: BlockFont,
    views: Vec<View>,
}

impl From<BlockV16> for Block {
    fn from(old: BlockV16) -> Self {
        Self {
            id: old.id,
            kind: old.kind,
            text: old.text,
            depth: old.depth,
            marks: old.marks,
            font: old.font,
            views: old.views,
            table: None,
            media: None,
        }
    }
}

impl From<PageV16> for Page {
    fn from(old: PageV16) -> Self {
        let mut page = Page::from_blocks(old.blocks.into_iter().map(Block::from).collect());
        page.id = old.id;
        page.parent = old.parent;
        page.icon = old.icon;
        page.database = old.database;
        page.trashed_at = old.trashed_at;
        page.cover = old.cover;
        page
    }
}

/// The page in `bytes`, saved in format 16, as bytes of the current format.
/// `None` if they aren't a whole format 16 page.
fn upgraded(bytes: &[u8]) -> Option<Vec<u8>> {
    let (version, page) = bytes.split_first_chunk::<2>()?;
    if u16::from_le_bytes(*version) != OLD_FORMAT {
        return None;
    }
    let (old, extra) = postcard::take_from_bytes::<PageV16>(page).ok()?;
    extra.is_empty().then(|| encode_page(&Page::from(old)))
}

/// Rewrites every page and database in the current format.
pub(super) fn run(transaction: &Transaction<'_>) -> Result<(), StoreError> {
    let ids: Vec<Vec<u8>> = transaction
        .prepare("SELECT id FROM pages WHERE kind <> 'whiteboard'")
        .and_then(|mut statement| statement.query_map([], |row| row.get(0))?.collect())
        .map_err(database_error)?;
    let mut read = transaction
        .prepare("SELECT content FROM page_content WHERE id = ?1")
        .map_err(database_error)?;
    let mut update = transaction
        .prepare("UPDATE page_content SET content = ?2 WHERE id = ?1")
        .map_err(database_error)?;
    // One page at a time: a workspace's text never sits whole in memory.
    for id in ids {
        let bytes: Vec<u8> = read
            .query_row(params![id], |row| row.get(0))
            .map_err(database_error)?;
        let new_bytes = upgraded(&bytes).ok_or_else(|| match document_id_from_bytes(&id) {
            Ok(page) => StoreError::DamagedPage(
                page,
                PageFormatError::Damaged("unreadable page".to_string()),
            ),
            Err(error) => error,
        })?;
        update
            .execute(params![id, new_bytes])
            .map_err(database_error)?;
    }
    Ok(())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::block::TextStyle;
    use crate::storage::decode_page;

    /// What format 16 saved for `page`, which has no table.
    pub(in crate::storage::migrations) fn old_bytes(page: &Page) -> Vec<u8> {
        let old = PageV16 {
            id: page.id,
            parent: page.parent,
            icon: page.icon.clone(),
            blocks: page
                .blocks
                .iter()
                .cloned()
                .map(|block| BlockV16 {
                    id: block.id,
                    kind: block.kind,
                    text: block.text,
                    depth: block.depth,
                    marks: block.marks,
                    font: block.font,
                    views: block.views,
                })
                .collect(),
            database: page.database.clone(),
            trashed_at: page.trashed_at,
            cover: page.cover,
        };
        let mut bytes = OLD_FORMAT.to_le_bytes().to_vec();
        bytes.extend(postcard::to_allocvec(&old).unwrap());
        bytes
    }

    /// A page using every field of a page and of a block.
    fn full_page() -> Page {
        let mut page = Page::from_blocks(vec![
            Block::new(BlockKind::Title, "Trip"),
            Block::new(BlockKind::Toggle { open: false }, "Day one").in_font(BlockFont::Serif),
            Block::new(BlockKind::Paragraph, "Temples")
                .at_depth(1)
                .with_marks(vec![TextMark::new(0..4, TextStyle::Bold)]),
            Block::new(BlockKind::ToggleHeading4 { open: true }, "Last type"),
        ]);
        page.parent = Some(DocumentId::new());
        page.icon = Some(PageIcon::emoji("✈️"));
        page.trashed_at = Some(1_795_000_000);
        page
    }

    #[test]
    fn a_page_of_format_16_keeps_everything() {
        for page in [full_page(), Page::new_database("Reading list")] {
            let bytes = old_bytes(&page);
            let new = upgraded(&bytes).unwrap();
            assert_eq!(decode_page(&new), Ok(page));
            assert_eq!(upgraded(&bytes[..bytes.len() - 1]), None);
            assert_eq!(upgraded(&new), None, "only format 16 is read");
        }
    }

    #[test]
    fn the_step_rewrites_the_pages_and_leaves_the_whiteboards() {
        let mut connection = rusqlite::Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE pages (id BLOB PRIMARY KEY, kind TEXT NOT NULL);
                 CREATE TABLE page_content (id BLOB PRIMARY KEY, content BLOB NOT NULL);",
            )
            .unwrap();
        let [page, database] = [full_page(), Page::new_database("Reading list")];
        let board = DocumentId::new();
        let rows = [
            (page.id, "page", old_bytes(&page)),
            (database.id, "database", old_bytes(&database)),
            (board, "whiteboard", vec![1, 2, 3]),
        ];
        for (id, kind, content) in &rows {
            connection
                .execute(
                    "INSERT INTO pages VALUES (?1, ?2)",
                    params![id.0.as_bytes(), kind],
                )
                .unwrap();
            connection
                .execute(
                    "INSERT INTO page_content VALUES (?1, ?2)",
                    params![id.0.as_bytes(), content],
                )
                .unwrap();
        }
        let transaction = connection.transaction().unwrap();
        assert_eq!(run(&transaction), Ok(()));

        let content = |id: DocumentId| -> Vec<u8> {
            transaction
                .query_row(
                    "SELECT content FROM page_content WHERE id = ?1",
                    params![id.0.as_bytes()],
                    |row| row.get(0),
                )
                .unwrap()
        };
        assert_eq!(decode_page(&content(page.id)), Ok(page));
        assert_eq!(decode_page(&content(database.id)), Ok(database));
        assert_eq!(content(board), [1, 2, 3]);
    }
}
