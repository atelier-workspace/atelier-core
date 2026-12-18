//! Layout 19 to 20: the Loro copy of every whiteboard, for sync (ADR
//! 0082). Each whiteboard gets its copy, written from its saved content
//! and strokes, in the tables layout 19 added.
//!
//! It keeps older readers: it only adds rows, and an older Atelier still
//! reads every whiteboard from `page_content` and `whiteboard_strokes`.
//!
//! It reads the whiteboards with this build's decoders, so the saved
//! whiteboards must be in the current format when it runs: every step
//! before writes them so. **A future step that changes the whiteboard or
//! strokes format must make this one read whiteboard format 3 with a
//! frozen copy.**

use rusqlite::{Transaction, params};

use crate::storage::crdt_copies::{self, CopyWriter};
use crate::storage::decode_whiteboard;
use crate::storage::sqlite::{database_error, document_id_from_bytes, load_strokes};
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
    let mut writer = CopyWriter::for_upgrade();
    // One whiteboard at a time: a workspace's drawings never sit whole in
    // memory.
    for id in ids {
        let whiteboard_id = document_id_from_bytes(&id)?;
        let content: Vec<u8> = read_content
            .query_row(params![id], |row| row.get(0))
            .map_err(database_error)?;
        let strokes = load_strokes(transaction, whiteboard_id)?;
        let whiteboard = decode_whiteboard(&content, strokes)
            .map_err(|error| StoreError::DamagedPage(whiteboard_id, error))?;
        crdt_copies::write_whiteboard(transaction, &mut writer, &whiteboard, None)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::DocumentId;
    use crate::storage::SqlitePageStore;
    use crate::whiteboard::{CanvasPoint, Whiteboard};
    use crate::workspace::{PageStore, SavedWhiteboard, StoreChanges, compare_whiteboard_copy};

    #[test]
    fn every_whiteboard_gets_a_loro_copy_equal_to_it() {
        let mut board = Whiteboard::new("Trip ideas");
        board.place_document_card(DocumentId::new(), CanvasPoint::new(0.0, 0.0));
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("workspace.db");
        SqlitePageStore::open(&path)
            .unwrap()
            .save_changes(&StoreChanges {
                saved_whiteboards: vec![SavedWhiteboard {
                    whiteboard: &board,
                    strokes_before: None,
                }],
                ..StoreChanges::default()
            })
            .unwrap();
        let mut connection = rusqlite::Connection::open(&path).unwrap();
        // As layout 19 left it: no whiteboard copies.
        connection
            .execute_batch("DELETE FROM crdt_snapshots; DELETE FROM crdt_updates;")
            .unwrap();

        let transaction = connection.transaction().unwrap();
        run(&transaction).unwrap();

        let copy = crdt_copies::load_whiteboard(&transaction, board.id)
            .unwrap()
            .expect("the whiteboard has a copy");
        assert_eq!(compare_whiteboard_copy(&board, &copy), None);
    }
}
