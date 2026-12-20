//! Layout 24 to 25: sticky notes are shapes of their own form,
//! `ShapeForm::StickyNote` (ADR 0093). The form is a new last variant, so
//! every whiteboard and Loro copy saved before reads as it is: the step
//! changes no row.
//!
//! It doesn't keep older readers: an older Atelier can't read a
//! whiteboard holding a sticky note, and would take it for damaged. Its
//! only work is to say so (`readable_from_layout`).

use rusqlite::Transaction;

use crate::workspace::StoreError;

/// Runs the step: nothing to convert.
pub(super) fn run(_transaction: &Transaction<'_>) -> Result<(), StoreError> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::STEPS;

    #[test]
    fn the_step_changes_nothing_but_drops_older_readers() {
        let step = STEPS.last().unwrap();
        assert_eq!(step.from, 24);
        assert!(!step.keeps_older_readers);

        let mut connection = rusqlite::Connection::open_in_memory().unwrap();
        connection
            .execute_batch("CREATE TABLE kept (value INTEGER); INSERT INTO kept VALUES (7);")
            .unwrap();
        let transaction = connection.transaction().unwrap();
        (step.run)(&transaction).unwrap();
        let value: i64 = transaction
            .query_row("SELECT value FROM kept", [], |row| row.get(0))
            .unwrap();
        assert_eq!(value, 7);
    }
}
