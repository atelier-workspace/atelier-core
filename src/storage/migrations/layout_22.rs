//! Layout 21 to 22: the Loro copies of databases and of the pages holding
//! property values, written again in the shape that merges them by
//! property, by view and by value (ADR 0082). Layout 19 wrote each of
//! them as one value; those copies are started again from the saved
//! database or page (nothing reads them yet, so their short history goes).
//!
//! It keeps older readers: an older Atelier reads every page from
//! `page_content`, and no older build reads the copies.
//!
//! It reads the pages like layout 19 does (`layout_19::read_saved_page`),
//! with the same coupling to the current page format.

use rusqlite::Transaction;

use super::layout_19::read_saved_page;
use crate::storage::crdt_copies::{self, CopyWriter};
use crate::storage::sqlite::{database_error, document_id_from_bytes};
use crate::workspace::StoreError;

/// Runs the step.
pub(super) fn run(transaction: &Transaction<'_>) -> Result<(), StoreError> {
    let ids: Vec<Vec<u8>> = transaction
        .prepare(
            "SELECT id FROM pages WHERE kind = 'database'
             OR id IN (SELECT id FROM page_properties_values)",
        )
        .and_then(|mut statement| statement.query_map([], |row| row.get(0))?.collect())
        .map_err(database_error)?;
    let mut writer = CopyWriter::for_upgrade();
    for id in ids {
        let page = read_saved_page(transaction, &id)?;
        crdt_copies::remove_document(transaction, &mut writer, document_id_from_bytes(&id)?)?;
        crdt_copies::write_page(transaction, &mut writer, &page)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::{PropertyType, PropertyValue};
    use crate::storage::SqlitePageStore;
    use crate::workspace::Workspace;

    #[test]
    fn databases_and_rows_get_copies_equal_to_them() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("workspace.db");
        let mut workspace = Workspace::open(SqlitePageStore::open(&path).unwrap()).unwrap();
        let seeds = workspace.create_database("Seeds");
        let row = workspace.add_database_row(seeds, "Tomatoes").unwrap();
        let status = workspace
            .add_property(seeds, "Status", PropertyType::Text)
            .unwrap();
        workspace
            .set_property_value(row, status, PropertyValue::Text("Sown".into()))
            .unwrap();
        workspace.save_changes_at(1_800_000_000).unwrap();
        let saved_database = workspace.page(seeds).unwrap().clone();
        let saved_row = workspace.page(row).unwrap().clone();
        drop(workspace);
        let mut connection = rusqlite::Connection::open(&path).unwrap();
        // As layout 21 left them: no copies (the old shape can't be written
        // any more; any copy is started again the same way).
        connection
            .execute_batch(
                "DELETE FROM crdt_snapshots WHERE document <> zeroblob(16);
                 DELETE FROM crdt_updates WHERE document <> zeroblob(16);",
            )
            .unwrap();

        let transaction = connection.transaction().unwrap();
        run(&transaction).unwrap();

        for saved in [saved_database, saved_row] {
            assert_eq!(
                crdt_copies::load_page(&transaction, saved.id).unwrap(),
                Some(saved)
            );
        }
    }
}
