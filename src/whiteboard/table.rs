//! Simple tables on a whiteboard: rows of plain text. No properties and no
//! types: a database stays the tool for structured data.

use serde::{Deserialize, Serialize};

use super::geometry::CanvasSize;

/// The rows and columns of a new table.
pub const NEW_TABLE_SIZE: (usize, usize) = (3, 3);

/// The most rows or columns a board's table can have: it is drawn whole.
pub const MAX_TABLE_SIDE: usize = 50;

/// The size of a cell of a new table, and of the rows and columns added.
pub const TABLE_CELL_SIZE: CanvasSize = CanvasSize::new(144.0, 36.0);

/// A simple table of text. Its columns have the same width and its rows the
/// same height: its element's frame, shared out.
///
/// Invariant: at least one row and one column, every row as long as the
/// first, at most [`MAX_TABLE_SIDE`] of each.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardTable {
    /// The text of each cell, row after row.
    rows: Vec<Vec<String>>,
    /// Whether the first row stands out as a heading.
    pub has_header: bool,
}

impl BoardTable {
    /// An empty table of `row_count` by `column_count`, brought within the
    /// limits, its first row a heading.
    pub fn new(row_count: usize, column_count: usize) -> Self {
        let side = |count: usize| count.clamp(1, MAX_TABLE_SIDE);
        Self {
            rows: vec![vec![String::new(); side(column_count)]; side(row_count)],
            has_header: true,
        }
    }

    /// The text of each cell, row after row.
    pub fn rows(&self) -> &[Vec<String>] {
        &self.rows
    }

    /// How many rows it has, its heading included.
    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    /// How many columns it has.
    pub fn column_count(&self) -> usize {
        self.rows.first().map_or(0, Vec::len)
    }

    /// The text of a cell, `None` outside the table.
    pub fn cell(&self, row: usize, column: usize) -> Option<&str> {
        self.rows.get(row)?.get(column).map(String::as_str)
    }

    /// Writes in a cell, and says whether the table has it.
    pub fn set_cell(&mut self, row: usize, column: usize, text: &str) -> bool {
        let Some(cell) = self.rows.get_mut(row).and_then(|row| row.get_mut(column)) else {
            return false;
        };
        *cell = text.to_string();
        true
    }

    /// Adds an empty row before the row at `index` (or last), and says
    /// whether there was room for it.
    pub fn insert_row(&mut self, index: usize) -> bool {
        if self.row_count() >= MAX_TABLE_SIDE {
            return false;
        }
        let new_row = vec![String::new(); self.column_count()];
        self.rows.insert(index.min(self.row_count()), new_row);
        true
    }

    /// Adds an empty column before the column at `index` (or last), and
    /// says whether there was room for it.
    pub fn insert_column(&mut self, index: usize) -> bool {
        if self.column_count() >= MAX_TABLE_SIDE {
            return false;
        }
        for row in &mut self.rows {
            row.insert(index.min(row.len()), String::new());
        }
        true
    }

    /// Removes a row, and says whether it did: a table keeps at least one.
    pub fn remove_row(&mut self, index: usize) -> bool {
        if self.row_count() <= 1 || index >= self.row_count() {
            return false;
        }
        self.rows.remove(index);
        true
    }

    /// Removes a column, and says whether it did: a table keeps at least
    /// one.
    pub fn remove_column(&mut self, index: usize) -> bool {
        if self.column_count() <= 1 || index >= self.column_count() {
            return false;
        }
        for row in &mut self.rows {
            row.remove(index);
        }
        true
    }

    /// Whether it respects its invariant.
    pub fn is_valid(&self) -> bool {
        let columns = self.column_count();
        (1..=MAX_TABLE_SIDE).contains(&self.row_count())
            && (1..=MAX_TABLE_SIDE).contains(&columns)
            && self.rows.iter().all(|row| row.len() == columns)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_and_columns_are_added_and_removed_around_the_text() {
        let mut table = BoardTable::new(2, 2);
        assert!(table.set_cell(1, 1, "Kyoto"));
        assert!(table.insert_row(0));
        assert!(table.insert_column(1));
        assert_eq!(table.cell(2, 2), Some("Kyoto"));
        assert!(table.remove_row(0));
        assert!(table.remove_column(0));
        assert_eq!(table.cell(1, 1), Some("Kyoto"));
        assert!(table.is_valid());
    }

    #[test]
    fn a_table_keeps_a_cell_and_never_grows_past_its_limit() {
        let mut table = BoardTable::new(0, 0);
        assert_eq!((table.row_count(), table.column_count()), (1, 1));
        assert!(!table.remove_row(0));
        assert!(!table.remove_column(0));
        assert!(!table.set_cell(1, 0, "outside"));
        while table.insert_row(0) {}
        assert_eq!(table.row_count(), MAX_TABLE_SIDE);
        assert!(table.is_valid());
    }
}
