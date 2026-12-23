//! Whiteboards as saved in format 3, still read (ADR 0108): by the upgrade
//! of a workspace, by the import of an Atelier file, and from the Loro
//! copies, where an arrow whose text is in the interface's font is still
//! written this way.
//!
//! Only [`ConnectorV3`] differs from today's shapes: an arrow had no font.
//! The day another type held here changes, it gets its own frozen copy;
//! the known bytes in the tests of `storage::format` say so.

use serde::{Deserialize, Serialize};

use super::{
    BoardText, CanvasRect, Connector, ConnectorEnd, ConnectorRoute, DocumentCard, ElementKind,
    Scene, Shape, Whiteboard, WhiteboardElement,
};
use crate::block::BlockFont;
use crate::database::OptionColor;
use crate::ids::{AssetId, DocumentId, ElementId};
use crate::page::PageIcon;
use crate::text_table::TextTable;

/// A whiteboard of format 3, without its strokes. The order of the fields
/// is the saved one: never change it.
#[derive(Deserialize)]
pub(crate) struct WhiteboardV3 {
    id: DocumentId,
    parent: Option<DocumentId>,
    title: String,
    icon: Option<PageIcon>,
    trashed_at: Option<u64>,
    elements: Vec<ElementV3>,
    scenes: Vec<Scene>,
}

/// An element of format 3.
#[derive(Serialize, Deserialize)]
pub(crate) struct ElementV3 {
    id: ElementId,
    layer: i64,
    frame: CanvasRect,
    kind: ElementKindV3,
}

/// What an element was in format 3, in the saved order.
#[derive(Serialize, Deserialize)]
enum ElementKindV3 {
    Document(DocumentCard),
    Link(DocumentCard),
    Shape(Shape),
    Text(BoardText),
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

/// An arrow of format 3 (and of format 2, whose arrows were the same).
#[derive(Serialize, Deserialize)]
pub(crate) struct ConnectorV3 {
    start: ConnectorEnd,
    end: ConnectorEnd,
    route: ConnectorRoute,
    start_arrow: bool,
    end_arrow: bool,
    color: OptionColor,
    label: String,
}

impl ElementV3 {
    /// `element` as format 3 wrote it, when it is an arrow format 3 holds
    /// whole: one whose text is in the interface's font. `None` for any
    /// other arrow, and for every other kind of element, whose bytes are
    /// the same in both formats.
    pub(crate) fn of_plain_arrow(element: &WhiteboardElement) -> Option<Self> {
        let connector = element.connector()?;
        if connector.font != BlockFont::Sans {
            return None;
        }
        Some(Self {
            id: element.id,
            layer: element.layer,
            frame: element.frame,
            kind: ElementKindV3::Connector(ConnectorV3 {
                start: connector.start,
                end: connector.end,
                route: connector.route,
                start_arrow: connector.start_arrow,
                end_arrow: connector.end_arrow,
                color: connector.color,
                label: connector.label.clone(),
            }),
        })
    }
}

impl From<ConnectorV3> for Connector {
    fn from(old: ConnectorV3) -> Self {
        Self {
            start: old.start,
            end: old.end,
            route: old.route,
            start_arrow: old.start_arrow,
            end_arrow: old.end_arrow,
            color: old.color,
            label: old.label,
            font: BlockFont::Sans,
        }
    }
}

impl From<ElementKindV3> for ElementKind {
    fn from(old: ElementKindV3) -> Self {
        match old {
            ElementKindV3::Document(card) => ElementKind::Document(card),
            ElementKindV3::Link(card) => ElementKind::Link(card),
            ElementKindV3::Shape(shape) => ElementKind::Shape(shape),
            ElementKindV3::Text(text) => ElementKind::Text(text),
            ElementKindV3::Section { title, color } => ElementKind::Section { title, color },
            ElementKindV3::Connector(connector) => ElementKind::Connector(connector.into()),
            ElementKindV3::Table(table) => ElementKind::Table(table),
            ElementKindV3::Image { image } => ElementKind::Image { image },
            ElementKindV3::File { file, name, size } => ElementKind::File { file, name, size },
        }
    }
}

impl From<ElementV3> for WhiteboardElement {
    fn from(old: ElementV3) -> Self {
        Self {
            id: old.id,
            layer: old.layer,
            frame: old.frame,
            kind: old.kind.into(),
        }
    }
}

impl From<WhiteboardV3> for Whiteboard {
    /// The same board, its arrows' text in the interface's font, as it was
    /// drawn. Its strokes are saved apart.
    fn from(old: WhiteboardV3) -> Self {
        Self {
            id: old.id,
            parent: old.parent,
            title: old.title,
            icon: old.icon,
            trashed_at: old.trashed_at,
            elements: old.elements.into_iter().map(Into::into).collect(),
            scenes: old.scenes,
            strokes: Default::default(),
        }
    }
}
