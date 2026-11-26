//! The manual order of a database's rows: moving some of them elsewhere in
//! the list (the table's drag handle), together.

use super::{Database, DatabaseError};
use crate::ids::DocumentId;

impl Database {
    /// Moves `moved` rows to the gap before the row at `gap` in the current
    /// order (`rows().len()` or more: after the last row). The moved rows
    /// end up next to each other, in the order they had; the other rows
    /// keep their order. Refused, changing nothing, if one of `moved` is
    /// not a row of the database.
    ///
    /// ```
    /// use atelier_core::{Database, DocumentId, Workspace};
    ///
    /// let mut workspace = Workspace::new();
    /// let books = workspace.create_database("Books");
    /// let [dune, emma, sapiens] =
    ///     ["Dune", "Emma", "Sapiens"].map(|title| workspace.add_database_row(books, title).unwrap());
    /// workspace.edit_database(books, |database, _| database.move_rows(&[dune], 3))?;
    /// assert_eq!(workspace.database(books).unwrap().rows(), [emma, sapiens, dune]);
    /// # Ok::<(), atelier_core::DatabaseError>(())
    /// ```
    pub fn move_rows(&mut self, moved: &[DocumentId], gap: usize) -> Result<(), DatabaseError> {
        if let Some(&stranger) = moved.iter().find(|row| !self.rows.contains(row)) {
            return Err(DatabaseError::NotARow(stranger));
        }
        let gap = gap.min(self.rows.len());
        // The gap, counted among the rows that stay.
        let insertion = self.rows[..gap]
            .iter()
            .filter(|row| !moved.contains(row))
            .count();
        let (moving, staying): (Vec<DocumentId>, Vec<DocumentId>) =
            self.rows.iter().partition(|row| moved.contains(row));
        let mut new_order = staying;
        new_order.splice(insertion..insertion, moving);
        self.rows = new_order;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use proptest::sample::Index;

    use super::*;

    /// A database with `count` rows, and their ids in order.
    fn database_with_rows(count: usize) -> (Database, Vec<DocumentId>) {
        let mut database = Database::new();
        let rows: Vec<DocumentId> = (0..count).map(|_| DocumentId::new()).collect();
        for &row in &rows {
            database.add_row(row);
        }
        (database, rows)
    }

    #[test]
    fn a_row_moves_up_and_down() {
        let (mut database, rows) = database_with_rows(4);
        database.move_rows(&[rows[3]], 1).unwrap();
        assert_eq!(database.rows(), [rows[0], rows[3], rows[1], rows[2]]);
        database.move_rows(&[rows[0]], 4).unwrap();
        assert_eq!(database.rows(), [rows[3], rows[1], rows[2], rows[0]]);
    }

    #[test]
    fn several_rows_move_together_in_their_order() {
        let (mut database, rows) = database_with_rows(5);
        // Given in any order, they keep the order they had.
        database.move_rows(&[rows[3], rows[0]], 5).unwrap();
        assert_eq!(
            database.rows(),
            [rows[1], rows[2], rows[4], rows[0], rows[3]]
        );
    }

    #[test]
    fn a_gap_inside_the_moved_rows_keeps_them_there() {
        let (mut database, rows) = database_with_rows(4);
        database.move_rows(&[rows[1], rows[2]], 2).unwrap();
        assert_eq!(database.rows(), rows);
    }

    #[test]
    fn a_page_that_is_not_a_row_is_refused() {
        let (mut database, rows) = database_with_rows(2);
        let stranger = DocumentId::new();
        assert_eq!(
            database.move_rows(&[rows[0], stranger], 0),
            Err(DatabaseError::NotARow(stranger))
        );
        assert_eq!(database.rows(), rows);
    }

    proptest! {
        /// Whatever moves where, the rows stay the same set, the moved ones
        /// end up together in their order, and the others keep theirs.
        #[test]
        fn moving_rows_only_reorders_them(
            row_count in 1usize..12,
            picks in prop::collection::vec(any::<Index>(), 0..6),
            gap in 0usize..14,
        ) {
            let (mut database, rows) = database_with_rows(row_count);
            let moved: Vec<DocumentId> = picks.iter().map(|pick| *pick.get(&rows)).collect();
            database.move_rows(&moved, gap).unwrap();
            prop_assert_eq!(database.validate(), Ok(()));

            let mut sorted_before = rows.clone();
            let mut sorted_after = database.rows().to_vec();
            sorted_before.sort();
            sorted_after.sort();
            prop_assert_eq!(sorted_after, sorted_before);

            let moved_in_order: Vec<DocumentId> =
                rows.iter().copied().filter(|row| moved.contains(row)).collect();
            let staying_in_order: Vec<DocumentId> =
                rows.iter().copied().filter(|row| !moved.contains(row)).collect();
            let staying_after: Vec<DocumentId> =
                database.rows().iter().copied().filter(|row| !moved.contains(row)).collect();
            prop_assert_eq!(staying_after, staying_in_order);
            if let Some(first) = database.rows().iter().position(|row| moved.contains(row)) {
                let together = &database.rows()[first..first + moved_in_order.len()];
                prop_assert_eq!(together, moved_in_order.as_slice());
            }
        }
    }
}
