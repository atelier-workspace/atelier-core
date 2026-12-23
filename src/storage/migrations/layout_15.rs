//! Layout 14 to 15: the fonts of a whiteboard's texts, and the scenes by
//! name (ADR 0069).
//!
//! - the whiteboards go from format 2 to the current one: a shape's text
//!   and a free text gain their font, the interface's;
//! - `pages.scenes` is added: the names of each whiteboard's scenes, which
//!   a page shows without loading the board.

use rusqlite::{Transaction, params};
use serde::{Deserialize, Serialize};

use crate::block::BlockFont;
use crate::database::OptionColor;
use crate::ids::{AssetId, DocumentId, ElementId};
use crate::page::PageIcon;
use crate::storage::sqlite::{NO_SCENES, database_error, document_id_from_bytes};
use crate::storage::{PageFormatError, WHITEBOARD_FORMAT_VERSION, encode_whiteboard};
use crate::text_table::TextTable;
use crate::whiteboard::saved::ConnectorV3;
use crate::whiteboard::{
    BoardText, BoardTextSize, CanvasRect, DocumentCard, ElementKind, Scene, SceneName, Shape,
    ShapeForm, Whiteboard, WhiteboardElement,
};
use crate::workspace::StoreError;

/// The format of the whiteboards this step reads.
const OLD_FORMAT: u16 = 2;

/// A whiteboard as saved in format 2, without its strokes. The order of the
/// fields is the saved one: never change it.
#[derive(Serialize, Deserialize)]
struct WhiteboardV2 {
    id: DocumentId,
    parent: Option<DocumentId>,
    title: String,
    icon: Option<PageIcon>,
    trashed_at: Option<u64>,
    elements: Vec<ElementV2>,
    scenes: Vec<Scene>,
}

/// An element as saved in format 2.
#[derive(Serialize, Deserialize)]
struct ElementV2 {
    id: ElementId,
    layer: i64,
    frame: CanvasRect,
    kind: ElementKindV2,
}

/// What an element was in format 2, in the saved order.
#[derive(Serialize, Deserialize)]
enum ElementKindV2 {
    Document(DocumentCard),
    Link(DocumentCard),
    Shape(ShapeV2),
    Text(BoardTextV2),
    Section {
        title: String,
        color: OptionColor,
    },
    Connector(ConnectorV3),
    Table(TextTable),
    Image {
        image: AssetId,
    },
    File {
        file: AssetId,
        name: String,
        size: u64,
    },
}

/// A shape as saved in format 2.
#[derive(Serialize, Deserialize)]
struct ShapeV2 {
    form: ShapeForm,
    color: OptionColor,
    filled: bool,
    text: String,
}

/// A free text as saved in format 2.
#[derive(Serialize, Deserialize)]
struct BoardTextV2 {
    text: String,
    size: BoardTextSize,
    color: OptionColor,
}

impl From<ElementKindV2> for ElementKind {
    fn from(old: ElementKindV2) -> Self {
        match old {
            ElementKindV2::Document(card) => ElementKind::Document(card),
            ElementKindV2::Link(card) => ElementKind::Link(card),
            ElementKindV2::Shape(shape) => ElementKind::Shape(Shape {
                form: shape.form,
                color: shape.color,
                filled: shape.filled,
                text: shape.text,
                font: BlockFont::Sans,
            }),
            ElementKindV2::Text(text) => ElementKind::Text(BoardText {
                text: text.text,
                size: text.size,
                color: text.color,
                font: BlockFont::Sans,
            }),
            ElementKindV2::Section { title, color } => ElementKind::Section { title, color },
            ElementKindV2::Connector(connector) => ElementKind::Connector(connector.into()),
            ElementKindV2::Table(table) => ElementKind::Table(table),
            ElementKindV2::Image { image } => ElementKind::Image { image },
            ElementKindV2::File { file, name, size } => ElementKind::File { file, name, size },
        }
    }
}

impl From<WhiteboardV2> for Whiteboard {
    fn from(old: WhiteboardV2) -> Self {
        let mut board = Whiteboard::new(old.title);
        board.id = old.id;
        board.parent = old.parent;
        board.icon = old.icon;
        board.trashed_at = old.trashed_at;
        board.elements = old
            .elements
            .into_iter()
            .map(|element| WhiteboardElement {
                id: element.id,
                layer: element.layer,
                frame: element.frame,
                kind: element.kind.into(),
            })
            .collect();
        board.scenes = old.scenes;
        board
    }
}

/// What this step saves for a whiteboard.
#[derive(Debug, PartialEq)]
struct Upgraded {
    /// The whiteboard, in the current format.
    content: Vec<u8>,
    /// Its scenes by name.
    scenes: Vec<SceneName>,
}

/// The whiteboard in `bytes`, saved in format 2, in the current format.
/// `None` if they aren't a whole format 2 whiteboard.
fn upgraded(bytes: &[u8]) -> Option<Upgraded> {
    let (version, whiteboard) = bytes.split_first_chunk::<2>()?;
    if u16::from_le_bytes(*version) != OLD_FORMAT {
        return None;
    }
    let (old, extra) = postcard::take_from_bytes::<WhiteboardV2>(whiteboard).ok()?;
    if !extra.is_empty() {
        return None;
    }
    let board = Whiteboard::from(old);
    Some(Upgraded {
        content: encode_whiteboard(&board),
        scenes: board.scene_names(),
    })
}

/// Whether `bytes` hold a whiteboard already in the current format: the
/// step before writes it, for a workspace of an older release.
fn is_current(bytes: &[u8]) -> bool {
    bytes.starts_with(&WHITEBOARD_FORMAT_VERSION.to_le_bytes())
}

/// Adds the column, then rewrites every whiteboard in the current format
/// and fills in its scenes.
pub(super) fn run(transaction: &Transaction<'_>) -> Result<(), StoreError> {
    transaction
        .execute_batch(&format!(
            "ALTER TABLE pages ADD COLUMN scenes BLOB NOT NULL DEFAULT {NO_SCENES};"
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
    let mut update_content = transaction
        .prepare("UPDATE page_content SET content = ?2 WHERE id = ?1")
        .map_err(database_error)?;
    let mut update_scenes = transaction
        .prepare("UPDATE pages SET scenes = ?2 WHERE id = ?1")
        .map_err(database_error)?;
    for (id, bytes) in rows {
        // Boards had no scene before format 2: nothing to fill in.
        if is_current(&bytes) {
            continue;
        }
        let new = upgraded(&bytes).ok_or_else(|| match document_id_from_bytes(&id) {
            Ok(whiteboard) => StoreError::DamagedPage(
                whiteboard,
                PageFormatError::Damaged("unreadable whiteboard".to_string()),
            ),
            Err(error) => error,
        })?;
        update_content
            .execute(params![id, new.content])
            .map_err(database_error)?;
        let scenes =
            postcard::to_allocvec(&new.scenes).expect("scene names hold only ids and text");
        update_scenes
            .execute(params![id, scenes])
            .map_err(database_error)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::SceneId;
    use crate::storage::decode_whiteboard;
    use crate::whiteboard::{CanvasPoint, CanvasSize, Strokes};

    /// A board of format 2, with a shape, a text and a scene.
    fn old_board() -> WhiteboardV2 {
        let element = |kind| ElementV2 {
            id: ElementId::new(),
            layer: 4,
            frame: CanvasRect::new(CanvasPoint::new(-9.0, 18.0), CanvasSize::new(90.0, 36.0)),
            kind,
        };
        let elements = vec![
            element(ElementKindV2::Shape(ShapeV2 {
                form: ShapeForm::Diamond,
                color: OptionColor::Green,
                filled: false,
                text: "Choose".to_string(),
            })),
            element(ElementKindV2::Text(BoardTextV2 {
                text: "Beside it".to_string(),
                size: BoardTextSize::Large,
                color: OptionColor::Red,
            })),
            element(ElementKindV2::File {
                file: AssetId::new(),
                name: "plan.pdf".to_string(),
                size: 12,
            }),
        ];
        WhiteboardV2 {
            id: DocumentId::new(),
            parent: None,
            title: "Ideas".to_string(),
            icon: None,
            trashed_at: None,
            scenes: vec![Scene {
                id: SceneId::new(),
                name: "Start".to_string(),
                elements: vec![elements[0].id],
            }],
            elements,
        }
    }

    fn bytes_of(old: &WhiteboardV2) -> Vec<u8> {
        let mut bytes = OLD_FORMAT.to_le_bytes().to_vec();
        bytes.extend(postcard::to_allocvec(old).unwrap());
        bytes
    }

    #[test]
    fn a_board_of_format_2_keeps_everything_and_gains_its_fonts() {
        let old = old_board();
        let bytes = bytes_of(&old);
        let new = upgraded(&bytes).unwrap();
        let board = decode_whiteboard(&new.content, Strokes::default()).unwrap();
        assert_eq!((board.id, board.title), (old.id, old.title));
        assert_eq!(board.scenes, old.scenes);
        assert_eq!(new.scenes[0].name, "Start");
        for (element, old) in board.elements.iter().zip(&old.elements) {
            assert_eq!((element.id, element.layer), (old.id, old.layer));
            assert_eq!(element.frame, old.frame);
        }
        assert_eq!(board.elements[0].text(), Some("Choose"));
        assert_eq!(board.elements[0].color(), Some(OptionColor::Green));
        assert_eq!(board.elements[1].font(), Some(BlockFont::Sans));
        assert!(matches!(
            &board.elements[2].kind,
            ElementKind::File { name, size: 12, .. } if name == "plan.pdf"
        ));
        assert_eq!(upgraded(&bytes[..bytes.len() - 1]), None);
    }

    #[test]
    fn the_step_fills_in_the_scenes_and_leaves_current_boards_and_pages() {
        let mut connection = rusqlite::Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE pages (id BLOB PRIMARY KEY, kind TEXT NOT NULL);
                 CREATE TABLE page_content (id BLOB PRIMARY KEY, content BLOB NOT NULL);",
            )
            .unwrap();
        let old = old_board();
        let current = Whiteboard::new("Made by the step before");
        let page = DocumentId::new();
        let rows = [
            (old.id, "whiteboard", bytes_of(&old)),
            (current.id, "whiteboard", encode_whiteboard(&current)),
            (page, "page", vec![1, 2, 3]),
        ];
        for (id, kind, content) in &rows {
            connection
                .execute(
                    "INSERT INTO pages VALUES (?1, ?2)",
                    params![id.0.as_bytes(), kind],
                )
                .unwrap();
            connection
                .execute(
                    "INSERT INTO page_content VALUES (?1, ?2)",
                    params![id.0.as_bytes(), content],
                )
                .unwrap();
        }
        let transaction = connection.transaction().unwrap();
        assert_eq!(run(&transaction), Ok(()));

        let read = |id: DocumentId, sql: &str| -> Vec<u8> {
            transaction
                .query_row(sql, params![id.0.as_bytes()], |row| row.get(0))
                .unwrap()
        };
        let content = |id| read(id, "SELECT content FROM page_content WHERE id = ?1");
        let scenes = |id| -> Vec<SceneName> {
            postcard::from_bytes(&read(id, "SELECT scenes FROM pages WHERE id = ?1")).unwrap()
        };
        assert!(decode_whiteboard(&content(old.id), Strokes::default()).is_ok());
        assert_eq!(scenes(old.id)[0].name, "Start");
        assert_eq!(content(current.id), rows[1].2);
        assert!(scenes(current.id).is_empty());
        assert_eq!(content(page), [1, 2, 3]);
    }
}
