//! Layout 17 to 18: images shown from a web address, and the layout and
//! origin of images and files (ADR 0080). Every page and database goes
//! from page format 17 to the current one: each block gains `media`,
//! empty, and the page gains `cover_address`, empty. The linked image and
//! URL blocks are new types added **last**, so format 17 pages need
//! nothing else.
//!
//! A development build once made both changes as one layout 17. A
//! workspace it made has its pages in the current format (left alone) and
//! lacks the page history's columns and table: this step adds them.

use rusqlite::{Transaction, params};
use serde::{Deserialize, Serialize};

use super::layout_17;
use crate::block::{Block, BlockFont, BlockKind, TextMark};
use crate::database::{Database, View};
use crate::ids::{BlockId, DocumentId};
use crate::page::{Page, PageCover, PageIcon};
use crate::storage::sqlite::{database_error, document_id_from_bytes};
use crate::storage::{PAGE_FORMAT_VERSION, PageFormatError, encode_page};
use crate::text_table::TextTable;
use crate::workspace::StoreError;

/// The format of the pages this step reads.
const OLD_FORMAT: u16 = 17;

/// A page as saved in format 17, without its property values (saved
/// apart). The order of the fields is the saved one: never change it.
#[derive(Serialize, Deserialize)]
struct PageV17 {
    id: DocumentId,
    parent: Option<DocumentId>,
    icon: Option<PageIcon>,
    blocks: Vec<BlockV17>,
    database: Option<Database>,
    trashed_at: Option<u64>,
    cover: Option<PageCover>,
}

/// A block as saved in format 17.
#[derive(Serialize, Deserialize)]
struct BlockV17 {
    id: BlockId,
    kind: BlockKind,
    text: String,
    depth: usize,
    marks: Vec<TextMark>,
    font: BlockFont,
    views: Vec<View>,
    table: Option<TextTable>,
}

impl From<BlockV17> for Block {
    fn from(old: BlockV17) -> Self {
        Self {
            id: old.id,
            kind: old.kind,
            text: old.text,
            depth: old.depth,
            marks: old.marks,
            font: old.font,
            views: old.views,
            table: old.table,
            media: None,
        }
    }
}

impl From<PageV17> for Page {
    fn from(old: PageV17) -> Self {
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

/// The page in `bytes`, as bytes of the current format. A page already in
/// the current format is returned as it is: the step before this one
/// (layout 15 to 16) writes the current format directly. `None` if they
/// aren't a whole page of format 17 or of the current one.
fn upgraded(bytes: &[u8]) -> Option<Vec<u8>> {
    let (version, page) = bytes.split_first_chunk::<2>()?;
    match u16::from_le_bytes(*version) {
        PAGE_FORMAT_VERSION => Some(bytes.to_vec()),
        OLD_FORMAT => {
            let (old, extra) = postcard::take_from_bytes::<PageV17>(page).ok()?;
            extra.is_empty().then(|| encode_page(&Page::from(old)))
        }
        _ => None,
    }
}

/// Runs the step.
pub(super) fn run(transaction: &Transaction<'_>) -> Result<(), StoreError> {
    if !has_page_history(transaction)? {
        layout_17::run(transaction)?;
    }
    rewrite_pages(transaction)
}

/// Whether layout 17's page history is there: a workspace of the
/// development build that made both changes as one layout 17 lacks it.
fn has_page_history(transaction: &Transaction<'_>) -> Result<bool, StoreError> {
    transaction
        .query_row(
            "SELECT count(*) FROM pragma_table_info('pages') WHERE name = 'saved_at'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .map(|count| count > 0)
        .map_err(database_error)
}

/// Rewrites every page and database in the current format.
fn rewrite_pages(transaction: &Transaction<'_>) -> Result<(), StoreError> {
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
    use crate::storage::decode_page;

    /// What format 17 saved for `page`, which has no media and no cover
    /// address.
    pub(in crate::storage::migrations) fn old_bytes(page: &Page) -> Vec<u8> {
        let old = PageV17 {
            id: page.id,
            parent: page.parent,
            icon: page.icon.clone(),
            blocks: page
                .blocks
                .iter()
                .map(|block| BlockV17 {
                    id: block.id,
                    kind: block.kind,
                    text: block.text.clone(),
                    depth: block.depth,
                    marks: block.marks.clone(),
                    font: block.font,
                    views: block.views.clone(),
                    table: block.table.clone(),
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

    /// A page of every kind a format 17 page could hold, with a table.
    fn full_page() -> Page {
        let mut page = Page::from_blocks(vec![
            Block::new(BlockKind::Title, "Trip"),
            Block::new(BlockKind::Toggle { open: false }, "Day one"),
            Block::new(BlockKind::Table, ""),
            Block::new(BlockKind::Paragraph, "Temples"),
        ]);
        page.parent = Some(DocumentId::new());
        page.icon = Some(PageIcon::emoji("✈️"));
        page.trashed_at = Some(1_795_000_000);
        page
    }

    #[test]
    fn a_page_of_format_17_keeps_everything() {
        for page in [full_page(), Page::new_database("Reading list")] {
            let bytes = old_bytes(&page);
            assert_ne!(bytes, encode_page(&page));
            let new = upgraded(&bytes).unwrap();
            assert_eq!(decode_page(&new), Ok(page));
            assert_eq!(upgraded(&bytes[..bytes.len() - 1]), None);
        }
    }

    #[test]
    fn a_page_already_in_the_current_format_is_left_alone() {
        let page = full_page();
        let bytes = encode_page(&page);
        assert_eq!(upgraded(&bytes), Some(bytes));
    }

    #[test]
    fn other_formats_are_not_read() {
        let mut bytes = encode_page(&full_page());
        for version in [0u16, 16, PAGE_FORMAT_VERSION + 1] {
            bytes[..2].copy_from_slice(&version.to_le_bytes());
            assert_eq!(upgraded(&bytes), None, "{version}");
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
        let versions: i64 = transaction
            .query_row("SELECT count(*) FROM page_versions", [], |row| row.get(0))
            .unwrap();
        assert_eq!(versions, 0, "the page history added, empty");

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
