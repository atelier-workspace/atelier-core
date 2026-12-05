//! The manual order of a database's rows: moving some of them elsewhere in
//! the list (the table's drag handle), together, and taking the order a
//! sorted view shows (a row moved by hand in a sorted view: the sort gives
//! way to the manual order, which first takes the order the view showed).

use std::collections::HashSet;

use super::{DataSource, DatabaseError};
use crate::ids::DocumentId;

impl DataSource {
    /// Moves `moved` rows to the gap before the row at `gap` in the current
    /// order (`rows().len()` or more: after the last row). The moved rows
    /// end up next to each other, in the order they had; the other rows
    /// keep their order. Refused, changing nothing, if one of `moved` is
    /// not a row of the database.
    ///
    /// ```
    /// use atelier_core::Workspace;
    ///
    /// let mut workspace = Workspace::new();
    /// let books = workspace.create_database("Books");
    /// let [dune, emma, sapiens] =
    ///     ["Dune", "Emma", "Sapiens"].map(|title| workspace.add_database_row(books, title).unwrap());
    /// workspace.edit_database(books, |database, _| database.source_mut().move_rows(&[dune], 3))?;
    /// assert_eq!(workspace.database(books).unwrap().source().rows(), [emma, sapiens, dune]);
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

    /// Puts the rows of `shown` in that order, in the places they hold in
    /// the manual order: the other rows (those a filter hides) keep their
    /// places. Used when a sorted view stops being sorted because a row is
    /// moved by hand: the rows stay where the user saw them. Refused,
    /// changing nothing, if one of `shown` is not a row of the database
    /// or appears twice.
    ///
    /// ```
    /// use atelier_core::Workspace;
    ///
    /// let mut workspace = Workspace::new();
    /// let books = workspace.create_database("Books");
    /// let [dune, emma, sapiens] =
    ///     ["Dune", "Emma", "Sapiens"].map(|title| workspace.add_database_row(books, title).unwrap());
    /// // A view shows Sapiens then Dune; Emma is filtered out.
    /// workspace.edit_database(books, |database, _| {
    ///     database.source_mut().take_shown_order(&[sapiens, dune])
    /// })?;
    /// assert_eq!(workspace.database(books).unwrap().source().rows(), [sapiens, emma, dune]);
    /// # Ok::<(), atelier_core::DatabaseError>(())
    /// ```
    pub fn take_shown_order(&mut self, shown: &[DocumentId]) -> Result<(), DatabaseError> {
        if let Some(&stranger) = shown.iter().find(|row| !self.rows.contains(row)) {
            return Err(DatabaseError::NotARow(stranger));
        }
        let mut seen = HashSet::new();
        if let Some(&twice) = shown.iter().find(|&&row| !seen.insert(row)) {
            return Err(DatabaseError::DuplicateRow(twice));
        }
        let mut shown_in_order = shown.iter().copied();
        for place in &mut self.rows {
            if seen.contains(place) {
                // As many places as shown rows: the iterator never runs out.
                if let Some(row) = shown_in_order.next() {
                    *place = row;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use proptest::sample::Index;

    use super::*;

    /// A data source with `count` rows, and their ids in order.
    fn source_with_rows(count: usize) -> (DataSource, Vec<DocumentId>) {
        let mut source = DataSource::new();
        let rows: Vec<DocumentId> = (0..count).map(|_| DocumentId::new()).collect();
        for &row in &rows {
            source.add_row(row);
        }
        (source, rows)
    }

    #[test]
    fn a_row_moves_up_and_down() {
        let (mut source, rows) = source_with_rows(4);
        source.move_rows(&[rows[3]], 1).unwrap();
        assert_eq!(source.rows(), [rows[0], rows[3], rows[1], rows[2]]);
        source.move_rows(&[rows[0]], 4).unwrap();
        assert_eq!(source.rows(), [rows[3], rows[1], rows[2], rows[0]]);
    }

    #[test]
    fn several_rows_move_together_in_their_order() {
        let (mut source, rows) = source_with_rows(5);
        // Given in any order, they keep the order they had.
        source.move_rows(&[rows[3], rows[0]], 5).unwrap();
        assert_eq!(source.rows(), [rows[1], rows[2], rows[4], rows[0], rows[3]]);
    }

    #[test]
    fn a_gap_inside_the_moved_rows_keeps_them_there() {
        let (mut source, rows) = source_with_rows(4);
        source.move_rows(&[rows[1], rows[2]], 2).unwrap();
        assert_eq!(source.rows(), rows);
    }

    #[test]
    fn a_page_that_is_not_a_row_is_refused() {
        let (mut source, rows) = source_with_rows(2);
        let stranger = DocumentId::new();
        assert_eq!(
            source.move_rows(&[rows[0], stranger], 0),
            Err(DatabaseError::NotARow(stranger))
        );
        assert_eq!(source.rows(), rows);
    }

    #[test]
    fn the_shown_order_fills_the_shown_rows_places() {
        let (mut source, rows) = source_with_rows(5);
        // Rows 1 and 3 are hidden by a filter; the view shows 4, 0, 2.
        source
            .take_shown_order(&[rows[4], rows[0], rows[2]])
            .unwrap();
        assert_eq!(source.rows(), [rows[4], rows[1], rows[0], rows[3], rows[2]]);
    }

    #[test]
    fn a_shown_order_with_a_stranger_or_a_row_twice_is_refused() {
        let (mut source, rows) = source_with_rows(3);
        let stranger = DocumentId::new();
        assert_eq!(
            source.take_shown_order(&[rows[2], stranger]),
            Err(DatabaseError::NotARow(stranger))
        );
        assert_eq!(
            source.take_shown_order(&[rows[2], rows[2]]),
            Err(DatabaseError::DuplicateRow(rows[2]))
        );
        assert_eq!(source.rows(), rows);
    }

    proptest! {
        /// Whatever a view shows, the rows stay the same set, the shown ones
        /// come in the shown order, and the hidden ones keep their places.
        #[test]
        fn taking_a_shown_order_keeps_the_hidden_rows_in_place(
            row_count in 0usize..12,
            shown_picks in prop::collection::vec(any::<Index>(), 0..12),
        ) {
            let (mut source, rows) = source_with_rows(row_count);
            let mut shown: Vec<DocumentId> = Vec::new();
            if !rows.is_empty() {
                for pick in &shown_picks {
                    let row = *pick.get(&rows);
                    if !shown.contains(&row) {
                        shown.push(row);
                    }
                }
            }
            source.take_shown_order(&shown).unwrap();
            prop_assert_eq!(source.validate(), Ok(()));
            let shown_after: Vec<DocumentId> =
                source.rows().iter().copied().filter(|row| shown.contains(row)).collect();
            prop_assert_eq!(shown_after, shown.clone());
            for (place, row) in rows.iter().enumerate() {
                if !shown.contains(row) {
                    prop_assert_eq!(source.rows()[place], *row);
                }
            }
        }

        /// Whatever moves where, the rows stay the same set, the moved ones
        /// end up together in their order, and the others keep theirs.
        #[test]
        fn moving_rows_only_reorders_them(
            row_count in 1usize..12,
            picks in prop::collection::vec(any::<Index>(), 0..6),
            gap in 0usize..14,
        ) {
            let (mut source, rows) = source_with_rows(row_count);
            let moved: Vec<DocumentId> = picks.iter().map(|pick| *pick.get(&rows)).collect();
            source.move_rows(&moved, gap).unwrap();
            prop_assert_eq!(source.validate(), Ok(()));

            let mut sorted_before = rows.clone();
            let mut sorted_after = source.rows().to_vec();
            sorted_before.sort();
            sorted_after.sort();
            prop_assert_eq!(sorted_after, sorted_before);

            let moved_in_order: Vec<DocumentId> =
                rows.iter().copied().filter(|row| moved.contains(row)).collect();
            let staying_in_order: Vec<DocumentId> =
                rows.iter().copied().filter(|row| !moved.contains(row)).collect();
            let staying_after: Vec<DocumentId> =
                source.rows().iter().copied().filter(|row| !moved.contains(row)).collect();
            prop_assert_eq!(staying_after, staying_in_order);
            if let Some(first) = source.rows().iter().position(|row| moved.contains(row)) {
                let together = &source.rows()[first..first + moved_in_order.len()];
                prop_assert_eq!(together, moved_in_order.as_slice());
            }
        }
    }
}
