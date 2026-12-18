//! Layout 18 to 19: the Loro copy of every page and database, for sync
//! (ADR 0082). The `crdt_snapshots` and `crdt_updates` tables are created,
//! and each page and database gets its copy, written from its saved
//! content and property values. Whiteboards get theirs later.
//!
//! It keeps older readers: it only adds tables and rows, and an older
//! Atelier still reads every page from `page_content`.
//!
//! It reads the pages with this build's decoders, so the saved pages must
//! be in the current format when it runs: every step before writes them
//! so. **A future step that changes the page format must make this one
//! read format 18 with a frozen copy**, as `layout_18` reads format 17.

use rusqlite::{Transaction, params};

use crate::page::Page;
use crate::storage::crdt_copies::{self, CopyWriter};
use crate::storage::sqlite::{database_error, document_id_from_bytes};
use crate::storage::{decode_page, decode_property_values};
use crate::workspace::StoreError;

/// The copies' tables as layout 19 made them: layout 23 adds
/// `crdt_snapshots.writer_draw`.
const CREATE_CRDT_COPIES_19: &str = "
    CREATE TABLE crdt_snapshots (
        document BLOB PRIMARY KEY,
        snapshot BLOB NOT NULL
    ) WITHOUT ROWID;
    CREATE TABLE crdt_updates (
        document BLOB NOT NULL,
        sequence INTEGER NOT NULL,
        changes BLOB NOT NULL,
        PRIMARY KEY (document, sequence)
    ) WITHOUT ROWID;
";

/// Runs the step.
pub(super) fn run(transaction: &Transaction<'_>) -> Result<(), StoreError> {
    transaction
        .execute_batch(CREATE_CRDT_COPIES_19)
        .map_err(database_error)?;
    write_copies(transaction)
}

/// Writes the Loro copy of every page and database.
fn write_copies(transaction: &Transaction<'_>) -> Result<(), StoreError> {
    let ids: Vec<Vec<u8>> = transaction
        .prepare("SELECT id FROM pages WHERE kind <> 'whiteboard'")
        .and_then(|mut statement| statement.query_map([], |row| row.get(0))?.collect())
        .map_err(database_error)?;
    let mut writer = CopyWriter::for_upgrade();
    // One page at a time: a workspace's text never sits whole in memory.
    for id in ids {
        let page = read_saved_page(transaction, &id)?;
        crdt_copies::write_page(transaction, &mut writer, &page)?;
    }
    Ok(())
}

/// The saved page (or database) `id`: its content and property values.
/// Layout 22 reads them the same way.
pub(super) fn read_saved_page(
    transaction: &Transaction<'_>,
    id: &[u8],
) -> Result<Page, StoreError> {
    let page_id = document_id_from_bytes(id)?;
    let content: Vec<u8> = transaction
        .prepare_cached("SELECT content FROM page_content WHERE id = ?1")
        .and_then(|mut statement| statement.query_row(params![id], |row| row.get(0)))
        .map_err(database_error)?;
    let mut page =
        decode_page(&content).map_err(|error| StoreError::DamagedPage(page_id, error))?;
    let property_values: Option<Vec<u8>> = transaction
        .prepare_cached("SELECT property_values FROM page_properties_values WHERE id = ?1")
        .and_then(|mut statement| statement.query_row(params![id], |row| row.get(0)))
        .map(Some)
        .or_else(|error| match error {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            other => Err(database_error(other)),
        })?;
    if let Some(property_values) = property_values {
        page.properties = decode_property_values(&property_values)
            .map_err(|error| StoreError::DamagedPage(page_id, error))?;
    }
    Ok(page)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::{Block, BlockKind};
    use crate::database::{Property, PropertyType, PropertyValue};
    use crate::page::Page;
    use crate::storage::SqlitePageStore;
    use crate::workspace::{PageStore, StoreChanges};

    #[test]
    fn every_page_gets_a_loro_copy_equal_to_it() {
        let page = Page::from_blocks(vec![
            Block::new(BlockKind::Title, "Garden"),
            Block::new(BlockKind::Paragraph, "Tomatoes"),
        ]);
        let mut row = Page::new("Basil");
        row.properties.set(
            &Property::new("Status", PropertyType::Text),
            PropertyValue::Text("Sown".into()),
        );
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("workspace.db");
        SqlitePageStore::open(&path)
            .unwrap()
            .save_changes(&StoreChanges {
                saved_pages: vec![&page, &row],
                ..StoreChanges::default()
            })
            .unwrap();
        let mut connection = rusqlite::Connection::open(&path).unwrap();
        // As layout 18 left it: no copies.
        connection
            .execute_batch("DROP TABLE crdt_snapshots; DROP TABLE crdt_updates;")
            .unwrap();

        let transaction = connection.transaction().unwrap();
        run(&transaction).unwrap();

        for saved in [page, row] {
            assert_eq!(
                crdt_copies::load_page(&transaction, saved.id),
                Ok(Some(saved))
            );
        }
    }
}
