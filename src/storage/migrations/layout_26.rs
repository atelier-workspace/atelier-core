//! Layout 25 to 26: whiteboard format 4, the font of an arrow's text (ADR
//! 0108). Every whiteboard of format 3 is written again in format 4, its
//! arrows' text in the interface's font, as it was drawn.
//!
//! The Loro copies are left as they are: an arrow in that font is still
//! written there as before (see `crdt::whiteboard`), so upgrading adds
//! nothing to their history.
//!
//! It doesn't keep older readers: an older Atelier can't read a whiteboard
//! of format 4.

use rusqlite::{Transaction, params};

use crate::storage::sqlite::{database_error, document_id_from_bytes, load_strokes};
use crate::storage::{WHITEBOARD_FORMAT_VERSION, decode_whiteboard, encode_whiteboard};
use crate::workspace::StoreError;

/// Runs the step.
pub(super) fn run(transaction: &Transaction<'_>) -> Result<(), StoreError> {
    let ids: Vec<Vec<u8>> = transaction
        .prepare("SELECT id FROM pages WHERE kind = 'whiteboard'")
        .and_then(|mut statement| statement.query_map([], |row| row.get(0))?.collect())
        .map_err(database_error)?;
    let mut read_content = transaction
        .prepare("SELECT content FROM page_content WHERE id = ?1")
        .map_err(database_error)?;
    let mut write_content = transaction
        .prepare("UPDATE page_content SET content = ?2 WHERE id = ?1")
        .map_err(database_error)?;
    for id in ids {
        let content: Vec<u8> = read_content
            .query_row(params![id], |row| row.get(0))
            .map_err(database_error)?;
        // Layouts 14 and 15 already write today's format, for a workspace
        // of an older release.
        if content.starts_with(&WHITEBOARD_FORMAT_VERSION.to_le_bytes()) {
            continue;
        }
        let whiteboard_id = document_id_from_bytes(&id)?;
        // The strokes are saved apart and don't change: an arrow held by
        // one of them would break a rule without them.
        let strokes = load_strokes(transaction, whiteboard_id)?;
        let whiteboard = decode_whiteboard(&content, strokes)
            .map_err(|error| StoreError::DamagedPage(whiteboard_id, error))?;
        write_content
            .execute(params![id, encode_whiteboard(&whiteboard)])
            .map_err(database_error)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::STEPS;
    use super::*;
    use crate::storage::format::tests::{WHITEBOARD_OF_FORMAT_3, bytes_of};
    use crate::whiteboard::{Strokes, Whiteboard};

    /// The tables the step reads, with these documents: id, kind, content.
    fn database_with(documents: &[(u8, &str, Vec<u8>)]) -> rusqlite::Connection {
        let connection = rusqlite::Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE pages (id BLOB PRIMARY KEY, kind TEXT NOT NULL);
                 CREATE TABLE page_content (id BLOB PRIMARY KEY, content BLOB NOT NULL);
                 CREATE TABLE whiteboard_strokes (
                     whiteboard BLOB NOT NULL, tile_column INTEGER NOT NULL,
                     tile_row INTEGER NOT NULL, content BLOB NOT NULL);",
            )
            .unwrap();
        for (id, kind, content) in documents {
            let id = [*id; 16];
            connection
                .execute("INSERT INTO pages VALUES (?1, ?2)", params![id, kind])
                .unwrap();
            connection
                .execute(
                    "INSERT INTO page_content VALUES (?1, ?2)",
                    params![id, content],
                )
                .unwrap();
        }
        connection
    }

    fn content_of(transaction: &Transaction<'_>, id: u8) -> Vec<u8> {
        transaction
            .query_row(
                "SELECT content FROM page_content WHERE id = ?1",
                params![[id; 16]],
                |row| row.get(0),
            )
            .unwrap()
    }

    #[test]
    fn whiteboards_of_format_3_are_written_again_and_nothing_else_changes() {
        let old = bytes_of(WHITEBOARD_OF_FORMAT_3);
        let current = encode_whiteboard(&Whiteboard::new("Already current"));
        let mut connection = database_with(&[
            (1, "whiteboard", old.clone()),
            (2, "whiteboard", current.clone()),
            (3, "page", vec![1, 2, 3]),
        ]);
        let transaction = connection.transaction().unwrap();
        run(&transaction).unwrap();

        let new = content_of(&transaction, 1);
        assert_eq!(new[..2], WHITEBOARD_FORMAT_VERSION.to_le_bytes());
        assert_eq!(
            decode_whiteboard(&new, Strokes::default()),
            decode_whiteboard(&old, Strokes::default())
        );
        assert_eq!(content_of(&transaction, 2), current);
        assert_eq!(content_of(&transaction, 3), [1, 2, 3]);
    }

    #[test]
    fn a_damaged_whiteboard_cancels_the_step() {
        let mut damaged = bytes_of(WHITEBOARD_OF_FORMAT_3);
        damaged.pop();
        let mut connection = database_with(&[(1, "whiteboard", damaged)]);
        let transaction = connection.transaction().unwrap();
        assert!(matches!(
            run(&transaction),
            Err(StoreError::DamagedPage(..))
        ));
    }

    #[test]
    fn an_older_atelier_can_t_read_what_the_step_leaves() {
        let step = STEPS.iter().find(|step| step.from == 25).unwrap();
        assert!(!step.keeps_older_readers);
    }
}
