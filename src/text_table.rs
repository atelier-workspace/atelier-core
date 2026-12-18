//! Simple tables: rows of plain text, in a page (a table block) or on a
//! whiteboard. No properties and no types: a database stays the tool for
//! structured data (ADR 0074).

use serde::{Deserialize, Serialize};

/// The rows and columns of a new table.
pub const NEW_TABLE_SIZE: (usize, usize) = (3, 3);

/// The most rows or columns a table can have: it is drawn whole.
pub const MAX_TABLE_SIDE: usize = 50;

/// What joins the texts of the columns past [`MAX_TABLE_SIDE`] in the last
/// one, when rows come from elsewhere.
const JOINED_COLUMNS: &str = " | ";

/// A simple table of text. Its columns have the same width.
///
/// Invariant: at least one row and one column, every row as long as the
/// first, at most [`MAX_TABLE_SIDE`] of each. A line break in a cell is a
/// line feed, as in a block's text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextTable {
    /// The text of each cell, row after row.
    rows: Vec<Vec<String>>,
    /// Whether the first row stands out as a heading.
    pub has_header: bool,
}

impl TextTable {
    /// An empty table of `row_count` by `column_count`, brought within the
    /// limits, its first row a heading.
    pub fn new(row_count: usize, column_count: usize) -> Self {
        let side = |count: usize| count.clamp(1, MAX_TABLE_SIDE);
        Self {
            rows: vec![vec![String::new(); side(column_count)]; side(row_count)],
            has_header: true,
        }
    }

    /// Tables holding `rows` written elsewhere (an import, pasted text):
    /// short rows are completed with empty cells. Nothing is lost past the
    /// limits: the rows that don't fit go in more tables, each repeating
    /// the heading when there is one, and the columns that don't fit are
    /// joined in the last one. Empty when `rows` hold no cell.
    ///
    /// ```
    /// use atelier_core::TextTable;
    ///
    /// let rows = vec![vec!["City".to_string(), "Days".to_string()], vec!["Kyoto".to_string()]];
    /// let tables = TextTable::from_rows(rows, true);
    /// assert_eq!(tables.len(), 1);
    /// assert_eq!(tables[0].cell(1, 1), Some(""));
    /// ```
    pub fn from_rows(mut rows: Vec<Vec<String>>, has_header: bool) -> Vec<Self> {
        let column_count = rows.iter().map(Vec::len).max().unwrap_or(0);
        if column_count == 0 {
            return Vec::new();
        }
        for row in &mut rows {
            for cell in row.iter_mut() {
                *cell = with_line_feeds(cell);
            }
            if row.len() > MAX_TABLE_SIDE {
                let joined = row.split_off(MAX_TABLE_SIDE - 1).join(JOINED_COLUMNS);
                row.push(joined);
            }
            row.resize(column_count.min(MAX_TABLE_SIDE), String::new());
        }
        if !has_header || rows.len() <= MAX_TABLE_SIDE {
            return rows
                .chunks(MAX_TABLE_SIDE)
                .map(|rows| Self {
                    rows: rows.to_vec(),
                    has_header,
                })
                .collect();
        }
        let heading = rows.remove(0);
        rows.chunks(MAX_TABLE_SIDE - 1)
            .map(|rows| Self {
                rows: std::iter::once(heading.clone())
                    .chain(rows.iter().cloned())
                    .collect(),
                has_header,
            })
            .collect()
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
        *cell = with_line_feeds(text);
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

/// `text` with every kind of line break written as a line feed.
fn with_line_feeds(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_and_columns_are_added_and_removed_around_the_text() {
        let mut table = TextTable::new(2, 2);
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
        let mut table = TextTable::new(0, 0);
        assert_eq!((table.row_count(), table.column_count()), (1, 1));
        assert!(!table.remove_row(0));
        assert!(!table.remove_column(0));
        assert!(!table.set_cell(1, 0, "outside"));
        while table.insert_row(0) {}
        assert_eq!(table.row_count(), MAX_TABLE_SIDE);
        assert!(table.is_valid());
    }

    #[test]
    fn line_breaks_in_a_cell_are_line_feeds() {
        let mut table = TextTable::new(1, 1);
        table.set_cell(0, 0, "a\r\nb\rc");
        assert_eq!(table.cell(0, 0), Some("a\nb\nc"));
        assert!(table.is_valid());
    }

    #[test]
    fn rows_from_elsewhere_lose_nothing_past_the_limits() {
        let row = |row: usize, columns: usize| -> Vec<String> {
            (0..columns)
                .map(|column| format!("{row}.{column}"))
                .collect()
        };
        let long = (0..120).map(|index| row(index, 2)).collect();
        let tables = TextTable::from_rows(long, true);
        assert_eq!(
            tables.iter().map(TextTable::row_count).collect::<Vec<_>>(),
            [50, 50, 22]
        );
        assert!(
            tables
                .iter()
                .all(|table| table.is_valid() && table.has_header)
        );
        assert!(tables.iter().all(|table| table.cell(0, 0) == Some("0.0")));
        assert_eq!(tables[2].cell(21, 1), Some("119.1"));

        let wide = TextTable::from_rows(vec![row(0, 52), row(1, 1)], false);
        assert_eq!((wide.len(), wide[0].column_count()), (1, MAX_TABLE_SIDE));
        assert_eq!(wide[0].cell(0, 49), Some("0.49 | 0.50 | 0.51"));
        assert_eq!(wide[0].cell(1, 49), Some(""));
        assert!(wide[0].is_valid());

        assert!(TextTable::from_rows(vec![Vec::new()], true).is_empty());
    }
}
