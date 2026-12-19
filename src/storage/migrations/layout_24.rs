//! Layout 23 to 24: strokes format 2 (ADR 0093). Every saved tile of
//! strokes is written again in format 2, which keeps what an inking engine
//! computes (the ink, a free colour, each point's tip, the transform, the
//! eraser's mask). A format 1 stroke becomes the same line in today's
//! units, without engine values.
//!
//! The Loro copies keep their format 1 stroke values: they are still read
//! as strokes of today, and a stroke changed later is written in format 2.
//! Writing every stroke again into the copies would only add history.
//!
//! It doesn't keep older readers: an older Atelier can't read a tile of
//! format 2.

use std::sync::Arc;

use rusqlite::{Transaction, params};

use crate::storage::sqlite::{database_error, document_id_from_bytes};
use crate::storage::{decode_strokes, encode_strokes};
use crate::workspace::StoreError;

/// Runs the step.
pub(super) fn run(transaction: &Transaction<'_>) -> Result<(), StoreError> {
    let tiles: Vec<(Vec<u8>, i64, i64)> = transaction
        .prepare("SELECT whiteboard, tile_column, tile_row FROM whiteboard_strokes")
        .and_then(|mut statement| {
            statement
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                .collect()
        })
        .map_err(database_error)?;
    let mut read_tile = transaction
        .prepare(
            "SELECT content FROM whiteboard_strokes
             WHERE whiteboard = ?1 AND tile_column = ?2 AND tile_row = ?3",
        )
        .map_err(database_error)?;
    let mut write_tile = transaction
        .prepare(
            "UPDATE whiteboard_strokes SET content = ?4
             WHERE whiteboard = ?1 AND tile_column = ?2 AND tile_row = ?3",
        )
        .map_err(database_error)?;
    // One tile at a time: a workspace's drawings never sit whole in memory.
    for (whiteboard, column, row) in tiles {
        let content: Vec<u8> = read_tile
            .query_row(params![whiteboard, column, row], |found| found.get(0))
            .map_err(database_error)?;
        let whiteboard_id = document_id_from_bytes(&whiteboard)?;
        let strokes: Vec<Arc<_>> = decode_strokes(&content)
            .map_err(|error| StoreError::DamagedPage(whiteboard_id, error))?
            .into_iter()
            .map(Arc::new)
            .collect();
        write_tile
            .execute(params![whiteboard, column, row, encode_strokes(&strokes)])
            .map_err(database_error)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::STROKES_FORMAT_VERSION;

    /// A tile as Atelier 0.1.0 saved it: one highlighter stroke of two
    /// points, at the place (10, -2).
    const TILE_OF_FORMAT_1: &str = concat!(
        "0100",                               // strokes format 1
        "01",                                 // one stroke
        "100000000000000000000000000000000c", // id (16 bytes)
        "06",                                 // layer 3
        "01",                                 // highlighter
        "04",                                 // yellow
        "c801",                               // 200 sixteenths wide
        "e807",                               // started at 1000 ms
        "02",                                 // two points
        "c0023f0001ac02013c2d",               // 160 right, 32 up, at 0 ms
        "02040801ac02013c2d",                 // 1 right, 2 down, 8 ms later
    );

    fn bytes_of(hex: &str) -> Vec<u8> {
        (0..hex.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn every_tile_is_written_again_in_format_2_with_the_same_strokes() {
        let mut connection = rusqlite::Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE whiteboard_strokes (
                     whiteboard BLOB NOT NULL,
                     tile_column INTEGER NOT NULL,
                     tile_row INTEGER NOT NULL,
                     content BLOB NOT NULL,
                     PRIMARY KEY (whiteboard, tile_column, tile_row)
                 ) WITHOUT ROWID;",
            )
            .unwrap();
        let old_tile = bytes_of(TILE_OF_FORMAT_1);
        connection
            .execute(
                "INSERT INTO whiteboard_strokes VALUES (zeroblob(16), 0, -1, ?1)",
                params![old_tile],
            )
            .unwrap();

        let transaction = connection.transaction().unwrap();
        run(&transaction).unwrap();

        let content: Vec<u8> = transaction
            .query_row("SELECT content FROM whiteboard_strokes", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(content[..2], STROKES_FORMAT_VERSION.to_le_bytes());
        assert_eq!(
            decode_strokes(&content).unwrap(),
            decode_strokes(&old_tile).unwrap()
        );
    }

    #[test]
    fn a_damaged_tile_cancels_the_step() {
        let mut connection = rusqlite::Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE whiteboard_strokes (
                     whiteboard BLOB NOT NULL, tile_column INTEGER NOT NULL,
                     tile_row INTEGER NOT NULL, content BLOB NOT NULL);
                 INSERT INTO whiteboard_strokes VALUES (zeroblob(16), 0, 0, x'0100ff');",
            )
            .unwrap();
        let transaction = connection.transaction().unwrap();
        assert!(matches!(
            run(&transaction),
            Err(StoreError::DamagedPage(..))
        ));
    }
}
