//! Layout 13 to 14: whiteboards hold elements and strokes (ADR 0067, ADR
//! 0068).
//!
//! - the whiteboards go from format 1 to the current one: each card becomes
//!   an element, at the same place and in the same order. No layout 14 was
//!   released: writing format 2 only for the next step to read it again
//!   would do nothing;
//! - `whiteboard_strokes` is added, empty: nothing was drawn before;
//! - `pages.connections` is added, empty: there were no arrows.

use rusqlite::{Transaction, params};
use serde::{Deserialize, Serialize};

use crate::ids::{DocumentId, ElementId};
use crate::page::PageIcon;
use crate::storage::sqlite::{
    CREATE_WHITEBOARD_STROKES, NO_CONNECTIONS, database_error, document_id_from_bytes,
};
use crate::storage::{PageFormatError, encode_whiteboard};
use crate::whiteboard::{
    CanvasPoint, CanvasRect, DOCUMENT_CARD_SIZE, DocumentCard, ElementKind, Whiteboard,
    WhiteboardElement,
};
use crate::workspace::StoreError;

/// The format of the whiteboards this step reads.
const OLD_FORMAT: u16 = 1;

/// A whiteboard as saved in format 1. The order of the fields is the saved
/// one: never change it.
#[derive(Serialize, Deserialize)]
struct WhiteboardV1 {
    id: DocumentId,
    parent: Option<DocumentId>,
    title: String,
    icon: Option<PageIcon>,
    trashed_at: Option<u64>,
    cards: Vec<CardV1>,
}

/// A card as saved in format 1.
#[derive(Serialize, Deserialize)]
struct CardV1 {
    x: f32,
    y: f32,
    kind: CardKindV1,
}

/// What a card showed in format 1.
#[derive(Serialize, Deserialize)]
enum CardKindV1 {
    Document { document: DocumentId },
}

impl From<WhiteboardV1> for Whiteboard {
    fn from(old: WhiteboardV1) -> Self {
        let mut board = Whiteboard::new(old.title);
        board.id = old.id;
        board.parent = old.parent;
        board.icon = old.icon;
        board.trashed_at = old.trashed_at;
        for card in old.cards {
            let CardKindV1::Document { document } = card.kind;
            let mut element = WhiteboardElement::new(
                ElementKind::Document(DocumentCard::new(document)),
                CanvasRect::new(CanvasPoint::new(card.x, card.y), DOCUMENT_CARD_SIZE),
            );
            // A document has one card: its id also names the element, so
            // upgrading the same workspace twice gives the same result.
            element.id = ElementId(document.0);
            // In front of the ones before it, as cards were drawn.
            board.add_element(element);
        }
        board
    }
}

/// The whiteboard in `bytes`, saved in format 1, as bytes of the current
/// format. `None` if they aren't a whole format 1 whiteboard.
fn upgraded(bytes: &[u8]) -> Option<Vec<u8>> {
    let (version, whiteboard) = bytes.split_first_chunk::<2>()?;
    if u16::from_le_bytes(*version) != OLD_FORMAT {
        return None;
    }
    let (old, extra) = postcard::take_from_bytes::<WhiteboardV1>(whiteboard).ok()?;
    extra
        .is_empty()
        .then(|| encode_whiteboard(&Whiteboard::from(old)))
}

/// Adds the table and the column, then rewrites every whiteboard in the
/// current format.
pub(super) fn run(transaction: &Transaction<'_>) -> Result<(), StoreError> {
    transaction
        .execute_batch(&format!(
            "{CREATE_WHITEBOARD_STROKES}
             ALTER TABLE pages ADD COLUMN connections BLOB NOT NULL DEFAULT {NO_CONNECTIONS};"
        ))
        .map_err(database_error)?;
    let rows: Vec<(Vec<u8>, Vec<u8>)> = transaction
        .prepare(
            "SELECT page_content.id, page_content.content \
             FROM page_content JOIN pages ON pages.id = page_content.id \
             WHERE pages.kind = 'whiteboard'",
        )
        .and_then(|mut statement| {
            statement
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect()
        })
        .map_err(database_error)?;
    let mut update = transaction
        .prepare("UPDATE page_content SET content = ?2 WHERE id = ?1")
        .map_err(database_error)?;
    for (id, bytes) in rows {
        let new_bytes = upgraded(&bytes).ok_or_else(|| match document_id_from_bytes(&id) {
            Ok(whiteboard) => StoreError::DamagedPage(
                whiteboard,
                PageFormatError::Damaged("unreadable whiteboard".to_string()),
            ),
            Err(error) => error,
        })?;
        update
            .execute(params![id, new_bytes])
            .map_err(database_error)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::decode_whiteboard;
    use crate::whiteboard::{Drawn, Strokes};

    #[test]
    fn the_step_rewrites_the_whiteboards_and_leaves_the_pages() {
        let mut connection = rusqlite::Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE pages (id BLOB PRIMARY KEY, kind TEXT NOT NULL);
                 CREATE TABLE page_content (id BLOB PRIMARY KEY, content BLOB NOT NULL);",
            )
            .unwrap();
        let old = WhiteboardV1 {
            id: DocumentId::new(),
            parent: None,
            title: "Ideas".to_string(),
            icon: None,
            trashed_at: None,
            cards: Vec::new(),
        };
        let mut board_bytes = OLD_FORMAT.to_le_bytes().to_vec();
        board_bytes.extend(postcard::to_allocvec(&old).unwrap());
        let page_id = DocumentId::new();
        for (id, kind, content) in [
            (old.id, "whiteboard", board_bytes),
            (page_id, "page", vec![1, 2, 3]),
        ] {
            let id = id.0.as_bytes();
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

        let transaction = connection.transaction().unwrap();
        assert_eq!(run(&transaction), Ok(()));

        let content = |id: DocumentId| -> Vec<u8> {
            transaction
                .query_row(
                    "SELECT content FROM page_content WHERE id = ?1",
                    params![id.0.as_bytes()],
                    |row| row.get(0),
                )
                .unwrap()
        };
        let board = decode_whiteboard(&content(old.id), Strokes::default()).unwrap();
        assert_eq!(board.title, "Ideas");
        assert_eq!(content(page_id), [1, 2, 3]);
        let connections: Vec<u8> = transaction
            .query_row("SELECT connections FROM pages LIMIT 1", [], |row| {
                row.get(0)
            })
            .unwrap();
        let none: Vec<crate::whiteboard::DocumentConnection> =
            postcard::from_bytes(&connections).unwrap();
        assert!(none.is_empty());
    }

    #[test]
    fn the_cards_of_format_1_keep_their_places_and_their_order() {
        let [kyoto, osaka] = [DocumentId::new(), DocumentId::new()];
        let card = |document, x, y| CardV1 {
            x,
            y,
            kind: CardKindV1::Document { document },
        };
        let old = WhiteboardV1 {
            id: DocumentId::new(),
            parent: Some(DocumentId::new()),
            title: "Trip ideas".to_string(),
            icon: Some(PageIcon::emoji("🗺️")),
            trashed_at: Some(1_800_000_000),
            cards: vec![card(kyoto, -12.5, 40.0), card(osaka, 300.0, 0.0)],
        };
        let mut bytes = OLD_FORMAT.to_le_bytes().to_vec();
        bytes.extend(postcard::to_allocvec(&old).unwrap());

        let board = decode_whiteboard(&upgraded(&bytes).unwrap(), Strokes::default()).unwrap();
        assert_eq!((board.id, board.parent), (old.id, old.parent));
        assert_eq!(board.title, old.title);
        assert_eq!(board.icon, old.icon);
        assert_eq!(board.trashed_at, old.trashed_at);
        assert_eq!(board.sub_documents(), [kyoto, osaka]);
        assert_eq!(
            board.elements[0].frame.origin,
            CanvasPoint::new(-12.5, 40.0)
        );
        let drawn: Vec<_> = board.drawing_order().iter().map(Drawn::id).collect();
        assert_eq!(drawn, [board.elements[0].id, board.elements[1].id]);
        assert_eq!(upgraded(&bytes[..bytes.len() - 1]), None);
    }
}
