//! Layout 12 to 13: the favourite documents (ADR 0061), a new `meta` row
//! named `favourites`. A workspace upgraded from layout 12 has none yet,
//! and a missing row means no favourites: the step writes nothing.
//!
//! It keeps older readers: Atelier 0.0.7 (layout 12) can still read the
//! workspace, read-only, and doesn't see the favourites.

use rusqlite::Transaction;

use crate::workspace::StoreError;

/// Runs the step: nothing to change in the tables or the rows.
pub(super) fn run(_transaction: &Transaction<'_>) -> Result<(), StoreError> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_step_changes_nothing() {
        let mut connection = rusqlite::Connection::open_in_memory().unwrap();
        connection
            .execute_batch("CREATE TABLE meta (name TEXT PRIMARY KEY, value BLOB NOT NULL)")
            .unwrap();
        let transaction = connection.transaction().unwrap();
        assert_eq!(run(&transaction), Ok(()));
        let rows: i64 = transaction
            .query_row("SELECT count(*) FROM meta", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 0);
    }
}
