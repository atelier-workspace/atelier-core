//! Layout 22 to 23: `crdt_snapshots` gains `writer_draw`, the number this
//! device drew for a copy: it writes the copy under its own peer id XOR
//! that number (see `storage::crdt_copies`). Every copy starts without
//! one, and draws it the next time this device writes into it.
//!
//! It keeps older readers: it only adds a column, which no older build
//! reads.

use rusqlite::Transaction;

use crate::storage::sqlite::database_error;
use crate::workspace::StoreError;

/// Runs the step.
pub(super) fn run(transaction: &Transaction<'_>) -> Result<(), StoreError> {
    transaction
        .execute_batch("ALTER TABLE crdt_snapshots ADD COLUMN writer_draw INTEGER;")
        .map_err(database_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_step_adds_an_empty_draw_to_every_copy() {
        let mut connection = rusqlite::Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE crdt_snapshots (
                     document BLOB PRIMARY KEY,
                     snapshot BLOB NOT NULL
                 ) WITHOUT ROWID;
                 INSERT INTO crdt_snapshots VALUES (x'01', x'02');",
            )
            .unwrap();

        let transaction = connection.transaction().unwrap();
        run(&transaction).unwrap();

        let draw: Option<i64> = transaction
            .query_row("SELECT writer_draw FROM crdt_snapshots", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(draw, None);
    }
}
