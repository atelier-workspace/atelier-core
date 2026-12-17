//! Layout 16 to 17: the page history (ADR 0079). `pages` gains `saved_at`
//! and `saved_by`, and the `page_versions` table is created, empty.
//!
//! A page upgraded from layout 16 has `saved_at` 0 ("unknown"): the page
//! history does not archive it, since its age is unknown, and starts with
//! its next save.
//!
//! It keeps older readers: it only adds columns with defaults and a table.
//!
//! **Future steps that change the page format must also convert the
//! `content` of `page_versions`**, as they do `page_content`: a version is
//! a page as it was saved, in the format of its day.

use rusqlite::Transaction;

use crate::storage::page_versions::CREATE_PAGE_VERSIONS;
use crate::storage::sqlite::database_error;
use crate::workspace::StoreError;

/// Runs the step.
pub(super) fn run(transaction: &Transaction<'_>) -> Result<(), StoreError> {
    transaction
        .execute_batch(&format!(
            "ALTER TABLE pages ADD COLUMN saved_at INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE pages ADD COLUMN saved_by TEXT NOT NULL DEFAULT 'user';
             {CREATE_PAGE_VERSIONS}"
        ))
        .map_err(database_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_step_adds_the_columns_and_an_empty_table_and_keeps_the_rows() {
        let mut connection = rusqlite::Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE pages (id BLOB PRIMARY KEY, kind TEXT NOT NULL);
                 INSERT INTO pages VALUES (x'01', 'page');",
            )
            .unwrap();
        let transaction = connection.transaction().unwrap();
        run(&transaction).unwrap();
        let (saved_at, saved_by): (i64, String) = transaction
            .query_row("SELECT saved_at, saved_by FROM pages", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap();
        assert_eq!((saved_at, saved_by.as_str()), (0, "user"));
        let versions: i64 = transaction
            .query_row("SELECT count(*) FROM page_versions", [], |row| row.get(0))
            .unwrap();
        assert_eq!(versions, 0);
    }
}
