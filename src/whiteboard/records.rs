//! What a renderer needs to draw a whiteboard's elements, worked out once
//! by the core (ADR 0093).
//!
//! An app that draws a board with its own toolkit (the iPad's layers) gets
//! one [`ElementRecord`] per element, in drawing order: where it is, what
//! it is, its text, colour, form and font, and for an arrow the path the
//! core routes. No app routes an arrow or lays out a card by itself, so
//! every app draws the same board.

use std::collections::HashSet;

use super::Whiteboard;
use super::connector::ConnectorRoute;
use super::editing::{Drawn, bounds_of_element};
use super::element::{DocumentDisplay, ElementKind, ShapeForm, WhiteboardElement};
use super::geometry::{CanvasPoint, CanvasRect};
use super::holding::ArrowPaths;
use crate::block::BlockFont;
use crate::database::OptionColor;
use crate::ids::{AssetId, DocumentId, ElementId};
use crate::text_table::TextTable;

/// The height of the letters of a shape's, a section's, a card's or an
/// arrow's text, in canvas units: the size of a page's text.
const ELEMENT_FONT_SIZE: f32 = 16.0;

/// What an element is, for a renderer to pick how to draw it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElementRecordKind {
    /// A sub-document's card.
    Document,
    /// A link to a document that lives elsewhere.
    Link,
    /// A shape with text inside (a sticky note is a shape of the form
    /// `ShapeForm::StickyNote`).
    Shape,
    /// Text written right on the board.
    Text,
    /// A titled frame, drawn under everything else.
    Section,
    /// An arrow or a line.
    Connector,
    /// A simple table of text.
    Table,
    /// An image.
    Image,
    /// A file, as a card.
    File,
}

/// What an arrow's record adds: its path and what it holds.
#[derive(Clone, Debug, PartialEq)]
pub struct ArrowRecord {
    /// The path the core routes, from start to end, as straight pieces
    /// (curves and round corners already cut into pieces). Its ends are the
    /// exact points it is joined to: where an app puts its handles.
    pub path: Vec<CanvasPoint>,
    /// The path to draw: [`path`](Self::path), except that an end held by
    /// something stops just outside of its edge (see
    /// [`Whiteboard::drawn_connector_paths`]). The arrowheads go at its
    /// ends.
    pub drawn_path: Vec<CanvasPoint>,
    /// How it goes from one end to the other.
    pub route: ConnectorRoute,
    /// Whether its start has an arrowhead.
    pub start_arrow: bool,
    /// Whether its end has an arrowhead.
    pub end_arrow: bool,
    /// The element or the stroke holding its start, `None` for a free end.
    pub start: Option<ElementId>,
    /// The element or the stroke holding its end, `None` for a free end.
    pub end: Option<ElementId>,
}

/// One element of a whiteboard, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct ElementRecord {
    /// Its id.
    pub id: ElementId,
    /// What covers what, shared with the strokes.
    pub layer: i64,
    /// What it is.
    pub kind: ElementRecordKind,
    /// Where it is drawn. For an arrow, the rectangle around its path.
    pub frame: CanvasRect,
    /// The text it shows: a shape's or a free text's, a section's title, a
    /// card's document title, an arrow's label, a file's name. Empty for a
    /// table (see [`table`](Self::table)) and an image.
    pub text: String,
    /// Its colour, `None` for a kind that has none (cards, tables, images,
    /// files).
    pub color: Option<OptionColor>,
    /// A shape's outline.
    pub shape_form: Option<ShapeForm>,
    /// Whether a shape is tinted inside.
    pub filled: bool,
    /// The font of its text, `None` for a kind that has no choice of font.
    pub font: Option<BlockFont>,
    /// The height of its text's letters, in canvas units.
    pub font_size: f32,
    /// The document a card or a link shows.
    pub document: Option<DocumentId>,
    /// How a card shows its document.
    pub display: Option<DocumentDisplay>,
    /// An image's or a file's content, in the workspace's assets.
    pub asset: Option<AssetId>,
    /// A table's cells.
    pub table: Option<TextTable>,
    /// An arrow's path and ends.
    pub arrow: Option<ArrowRecord>,
}

impl Whiteboard {
    /// The record of every element, in the order they are drawn (sections
    /// first, then by layer), strokes left out. `document_title` gives the
    /// title of a card's or a link's document (the workspace knows it; the
    /// board doesn't): `None` shows an empty title.
    pub fn element_records(
        &self,
        document_title: impl Fn(DocumentId) -> Option<String>,
    ) -> Vec<ElementRecord> {
        let paths = self.connector_paths();
        let drawn_paths = self.drawn_connector_paths();
        self.drawing_order()
            .into_iter()
            .filter_map(|drawn| match drawn {
                Drawn::Element(element) => {
                    Some(record_of(element, &paths, &drawn_paths, &document_title))
                }
                Drawn::Stroke(_) => None,
            })
            .collect()
    }

    /// The record of the element `id` (see [`element_records`](Self::element_records)),
    /// `None` if the board has no such element.
    pub fn element_record(
        &self,
        id: ElementId,
        document_title: impl Fn(DocumentId) -> Option<String>,
    ) -> Option<ElementRecord> {
        self.element_records_among(&[id], document_title).pop()
    }

    /// The records of the elements among `ids`, in the board's order: what
    /// an app draws again after a change. Goes over the strokes once at
    /// most for each of an arrow's two paths, whatever the number of arrows
    /// held by one.
    pub fn element_records_among(
        &self,
        ids: &[ElementId],
        document_title: impl Fn(DocumentId) -> Option<String>,
    ) -> Vec<ElementRecord> {
        let ids: HashSet<ElementId> = ids.iter().copied().collect();
        let chosen: Vec<&WhiteboardElement> = self
            .elements
            .iter()
            .filter(|element| ids.contains(&element.id))
            .collect();
        let paths = self.paths_among(chosen.iter().copied());
        let drawn_paths = self.drawn_paths_among(chosen.iter().copied());
        chosen
            .into_iter()
            .map(|element| record_of(element, &paths, &drawn_paths, &document_title))
            .collect()
    }
}

/// The record of `element`, with what drawing it needs from the board
/// (`paths` and `drawn_paths`: an arrow's).
fn record_of(
    element: &WhiteboardElement,
    paths: &ArrowPaths,
    drawn_paths: &ArrowPaths,
    document_title: &impl Fn(DocumentId) -> Option<String>,
) -> ElementRecord {
    let mut record = ElementRecord {
        id: element.id,
        layer: element.layer,
        kind: ElementRecordKind::Shape,
        frame: bounds_of_element(element, paths).unwrap_or(element.frame),
        text: element.text().unwrap_or_default().to_string(),
        color: element.color(),
        shape_form: None,
        filled: false,
        font: element.font(),
        font_size: ELEMENT_FONT_SIZE,
        document: None,
        display: None,
        asset: None,
        table: None,
        arrow: None,
    };
    match &element.kind {
        ElementKind::Document(card) | ElementKind::Link(card) => {
            record.kind = if matches!(element.kind, ElementKind::Document(_)) {
                ElementRecordKind::Document
            } else {
                ElementRecordKind::Link
            };
            record.text = document_title(card.document).unwrap_or_default();
            record.document = Some(card.document);
            record.display = Some(card.display);
        }
        ElementKind::Shape(shape) => {
            record.shape_form = Some(shape.form);
            record.filled = shape.filled;
        }
        ElementKind::Text(text) => {
            record.kind = ElementRecordKind::Text;
            record.font_size = text.size.in_canvas_units();
        }
        ElementKind::Section { .. } => record.kind = ElementRecordKind::Section,
        ElementKind::Connector(connector) => {
            record.kind = ElementRecordKind::Connector;
            record.arrow = Some(ArrowRecord {
                path: paths.get(&element.id).cloned().unwrap_or_default(),
                drawn_path: drawn_paths.get(&element.id).cloned().unwrap_or_default(),
                route: connector.route,
                start_arrow: connector.start_arrow,
                end_arrow: connector.end_arrow,
                start: connector.start.element(),
                end: connector.end.element(),
            });
        }
        ElementKind::Table(table) => {
            record.kind = ElementRecordKind::Table;
            record.table = Some(table.clone());
        }
        ElementKind::Image { image } => {
            record.kind = ElementRecordKind::Image;
            record.asset = Some(*image);
        }
        ElementKind::File { file, name, .. } => {
            record.kind = ElementRecordKind::File;
            record.text = name.clone();
            record.asset = Some(*file);
        }
    }
    record
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::whiteboard::element::{BoardText, BoardTextSize, Shape};
    use crate::whiteboard::geometry::CanvasSize;
    use crate::whiteboard::{Connector, ConnectorEnd};

    fn rect(x: f32, y: f32, width: f32, height: f32) -> CanvasRect {
        CanvasRect::new(CanvasPoint::new(x, y), CanvasSize::new(width, height))
    }

    #[test]
    fn records_come_in_drawing_order_with_what_each_kind_needs() {
        let mut board = Whiteboard::new("Plan");
        let mut note = Shape::new(ShapeForm::Diamond);
        note.text = "Decide?".into();
        note.color = OptionColor::Yellow;
        let shape = board.add_element(WhiteboardElement::new(
            ElementKind::Shape(note),
            rect(0.0, 0.0, 100.0, 100.0),
        ));
        let section = board.add_element(WhiteboardElement::new(
            ElementKind::Section {
                title: "This week".into(),
                color: OptionColor::Blue,
            },
            rect(-50.0, -50.0, 600.0, 400.0),
        ));
        let title = board.add_element(WhiteboardElement::new(
            ElementKind::Text(BoardText {
                text: "Week plan".into(),
                size: BoardTextSize::Huge,
                color: OptionColor::Default,
                font: BlockFont::Serif,
            }),
            rect(300.0, 0.0, 200.0, 60.0),
        ));
        let page = DocumentId::new();
        board.place_document_card(page, CanvasPoint::new(0.0, 200.0));
        let card = board.elements[board.card_of(page).unwrap()].id;

        let records =
            board.element_records(|document| (document == page).then(|| "Groceries".to_string()));

        let ids: Vec<ElementId> = records.iter().map(|record| record.id).collect();
        assert_eq!(ids[0], section, "a section is drawn under everything");
        assert_eq!(ids.len(), 4);
        let of = |id| records.iter().find(|record| record.id == id).unwrap();
        assert_eq!(of(shape).shape_form, Some(ShapeForm::Diamond));
        assert_eq!(of(shape).text, "Decide?");
        assert_eq!(of(shape).color, Some(OptionColor::Yellow));
        assert!(of(shape).filled);
        assert_eq!(of(title).kind, ElementRecordKind::Text);
        assert_eq!(of(title).font, Some(BlockFont::Serif));
        assert_eq!(of(title).font_size, 48.0);
        assert_eq!(of(card).kind, ElementRecordKind::Document);
        assert_eq!(of(card).text, "Groceries");
        assert_eq!(of(card).document, Some(page));
        assert_eq!(of(section).text, "This week");
    }

    #[test]
    fn an_arrow_record_holds_the_path_the_core_routes() {
        let mut board = Whiteboard::new("Plan");
        let shape = |x| {
            WhiteboardElement::new(
                ElementKind::Shape(Shape::new(ShapeForm::Rectangle)),
                rect(x, 0.0, 100.0, 100.0),
            )
        };
        let first = board.add_element(shape(0.0));
        let second = board.add_element(shape(400.0));
        let held = |element| ConnectorEnd::Attached {
            element,
            side: None,
        };
        let arrow = board.add_element(WhiteboardElement::new(
            ElementKind::Connector(Connector::new(
                held(first),
                held(second),
                ConnectorRoute::Straight,
                true,
            )),
            CanvasRect::default(),
        ));

        let record = board.element_record(arrow, |_| None).unwrap();

        let arrow_record = record.arrow.unwrap();
        assert_eq!(Some(arrow_record.path.clone()), board.connector_path(arrow));
        assert!(arrow_record.path.len() >= 2);
        assert_eq!(arrow_record.start, Some(first));
        assert_eq!(arrow_record.end, Some(second));
        assert!(arrow_record.end_arrow);
        assert_eq!(record.frame, board.bounds_of(arrow).unwrap());
    }

    #[test]
    fn an_arrow_record_is_drawn_outside_of_what_holds_it() {
        let mut board = Whiteboard::new("Plan");
        let ellipse = board.add_element(WhiteboardElement::new(
            ElementKind::Shape(Shape::new(ShapeForm::Ellipse)),
            rect(400.0, 0.0, 100.0, 100.0),
        ));
        let start = CanvasPoint::new(0.0, 50.0);
        let arrow = board.add_element(WhiteboardElement::new(
            ElementKind::Connector(Connector::new(
                ConnectorEnd::Free(start),
                ConnectorEnd::Attached {
                    element: ellipse,
                    side: None,
                },
                ConnectorRoute::Straight,
                true,
            )),
            CanvasRect::default(),
        ));

        let alone = board.element_record(arrow, |_| None).unwrap();

        let record = alone.arrow.clone().unwrap();
        assert_eq!(record.path.last(), Some(&CanvasPoint::new(400.0, 50.0)));
        assert!(
            record.drawn_path.last().unwrap().x < 400.0,
            "the tip stops before the edge"
        );
        assert_eq!(record.drawn_path[0], start, "a free end doesn't move");
        assert_eq!(Some(record.drawn_path), board.drawn_connector_path(arrow));
        let among_all = board.element_records(|_| None);
        assert!(among_all.contains(&alone), "both ways give the same record");
    }
}
