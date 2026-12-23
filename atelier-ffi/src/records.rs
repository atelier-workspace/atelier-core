//! The records that cross the boundary: small, plain copies of the core's
//! values that the generated Swift code copies field by field. Only what
//! is small crosses as records (elements, the tree); strokes cross as bytes
//! ([`stroke_bytes`](crate::stroke_bytes)).
//!
//! Rectangles are `[x, y, width, height]` and paths `x, y` pairs, in
//! board units: flat lists of floats are the cheapest to copy.

use atelier_core::{
    CanvasPoint, CanvasRect, ConnectorRoute, DocumentId, DocumentKind, ElementRecord,
    ElementRecordKind, ShapeForm, arrowhead,
};

/// What a document is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum DocumentTag {
    /// A page.
    Page,
    /// A database.
    Database,
    /// A whiteboard.
    Whiteboard,
}

impl From<DocumentKind> for DocumentTag {
    fn from(kind: DocumentKind) -> Self {
        match kind {
            DocumentKind::Page => Self::Page,
            DocumentKind::Database => Self::Database,
            DocumentKind::Whiteboard => Self::Whiteboard,
        }
    }
}

/// One document of the workspace's tree, as the sidebar lists it.
#[derive(Clone, Debug, uniffi::Record)]
pub struct TreeEntry {
    /// Its id.
    pub id: String,
    /// Its parent's id, `None` at the top level.
    pub parent: Option<String>,
    /// How deep it is: 0 at the top level.
    pub depth: u32,
    /// What it is.
    pub kind: DocumentTag,
    /// Its title, as typed (may be empty: show "Untitled").
    pub title: String,
}

/// A whiteboard of the workspace, for a list of boards.
#[derive(Clone, Debug, uniffi::Record)]
pub struct BoardSummary {
    /// Its document id.
    pub id: String,
    /// Its title.
    pub title: String,
}

/// What opening a board found.
#[derive(Clone, Debug, uniffi::Record)]
pub struct BoardReport {
    /// Its id.
    pub id: String,
    /// Its title.
    pub title: String,
    /// Elements on it (arrows included).
    pub element_count: u64,
    /// Strokes on it.
    pub stroke_count: u64,
    /// The time to open the board in the core (reading its tiles), in
    /// milliseconds.
    pub open_ms: f64,
    /// The rectangle holding everything, empty for an empty board.
    pub content_bounds: Vec<f32>,
}

/// What an element is, for the app to pick how to draw it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum ElementTag {
    /// A sub-document's card.
    Document,
    /// A link to a document.
    Link,
    /// A shape with text (a sticky note is a filled yellow square).
    Shape,
    /// Free text.
    Text,
    /// A titled frame under other elements.
    Section,
    /// An arrow or a line.
    Connector,
    /// A table of text.
    Table,
    /// An image.
    Image,
    /// A file card.
    File,
}

impl From<ElementRecordKind> for ElementTag {
    fn from(kind: ElementRecordKind) -> Self {
        match kind {
            ElementRecordKind::Document => Self::Document,
            ElementRecordKind::Link => Self::Link,
            ElementRecordKind::Shape => Self::Shape,
            ElementRecordKind::Text => Self::Text,
            ElementRecordKind::Section => Self::Section,
            ElementRecordKind::Connector => Self::Connector,
            ElementRecordKind::Table => Self::Table,
            ElementRecordKind::Image => Self::Image,
            ElementRecordKind::File => Self::File,
        }
    }
}

/// One element of the board, ready to draw (the core's
/// `ElementRecord`).
#[derive(Clone, Debug, uniffi::Record)]
pub struct BoardElement {
    /// Its id (also the id of the layer that draws it).
    pub id: String,
    /// What covers what (shared with the strokes).
    pub layer: i64,
    /// Its kind.
    pub tag: ElementTag,
    /// Its frame. For an arrow, the bounds of its path.
    pub frame: Vec<f32>,
    /// Its text: a shape's or a free text's, a section's title, a card's
    /// document title, a file's name, an arrow's label; a table's cells,
    /// one row a line, cells apart by tabs.
    pub text: String,
    /// Its colour, as the index of the board's palette (0 = default, the
    /// order of the ten option colours).
    pub color: u8,
    /// A shape's form, as the index of the core's `ShapeForm::ALL`
    /// (rectangle, ellipse, diamond, triangle up, triangle down, pill,
    /// cylinder); 0 otherwise, and for a sticky note.
    pub form: u8,
    /// Whether a shape is tinted inside.
    pub filled: bool,
    /// Whether it is a sticky note (a shape of the core's
    /// `ShapeForm::StickyNote`, not a filled rectangle); its `form` is
    /// then 0, as it is drawn like a rectangle.
    pub is_sticky_note: bool,
    /// The height of its text's letters, in board units.
    pub font_size: f32,
    /// The font: 0 sans, 1 serif, 2 mono.
    pub font: u8,
    /// An arrow's path, worked out by the core; empty for other kinds. Its
    /// ends are the exact points it is joined to: where its handles go.
    pub path: Vec<f32>,
    /// The path to draw an arrow along: `path`, except that a held end
    /// stops just outside of the edge of what holds it; empty for other
    /// kinds.
    pub drawn_path: Vec<f32>,
    /// A shape's edge as the desktop draws it (round corners and tips),
    /// closed: its last point joins its first; x, y pairs in board units.
    /// Empty for other kinds.
    pub outline: Vec<f32>,
    /// A line drawn inside a shape, open (the front of a cylinder's lid);
    /// empty when it has none.
    pub inner_line: Vec<f32>,
    /// The arrowhead at the start of an arrow's `drawn_path`, an open V
    /// (side, tip, side); empty when it has none.
    pub start_head: Vec<f32>,
    /// The arrowhead at an arrow's end, like `start_head`.
    pub end_head: Vec<f32>,
    /// How an arrow goes from one end to the other; `None` for other kinds.
    pub route: Option<ArrowRoute>,
    /// An arrowhead at the start.
    pub start_arrow: bool,
    /// An arrowhead at the end.
    pub end_arrow: bool,
    /// The elements or strokes holding an arrow (start, end; empty strings
    /// for free ends); empty for other kinds.
    pub held: Vec<String>,
    /// The document a card or a link shows.
    pub document: Option<String>,
}

impl From<ElementRecord> for BoardElement {
    fn from(record: ElementRecord) -> Self {
        let text = match &record.table {
            Some(table) => table
                .rows()
                .iter()
                .map(|row| row.join("\t"))
                .collect::<Vec<_>>()
                .join("\n"),
            None => record.text,
        };
        let arrow = record.arrow.as_ref();
        let outline = record.shape_form.map(|form| form.outline(record.frame));
        let head = |at_start: bool| -> Vec<f32> {
            let Some(arrow) = arrow else {
                return Vec::new();
            };
            if !(if at_start {
                arrow.start_arrow
            } else {
                arrow.end_arrow
            }) {
                return Vec::new();
            }
            let head = if at_start {
                let backwards: Vec<CanvasPoint> = arrow.drawn_path.iter().rev().copied().collect();
                arrowhead(&backwards)
            } else {
                arrowhead(&arrow.drawn_path)
            };
            head.map(|points| point_values(&points)).unwrap_or_default()
        };
        Self {
            id: record.id.0.to_string(),
            layer: record.layer,
            tag: record.kind.into(),
            frame: rect_values(record.frame),
            text,
            color: record.color.map_or(0, |color| color as u8),
            form: record
                .shape_form
                .and_then(|form| ShapeForm::ALL.iter().position(|known| *known == form))
                .unwrap_or(0) as u8,
            filled: record.filled,
            is_sticky_note: record.shape_form == Some(ShapeForm::StickyNote),
            font_size: record.font_size,
            font: record.font.map_or(0, |font| font as u8),
            path: arrow
                .map(|arrow| point_values(&arrow.path))
                .unwrap_or_default(),
            drawn_path: arrow
                .map(|arrow| point_values(&arrow.drawn_path))
                .unwrap_or_default(),
            outline: outline
                .as_ref()
                .map(|outline| point_values(&outline.edge))
                .unwrap_or_default(),
            inner_line: outline
                .as_ref()
                .and_then(|outline| outline.inner_line.as_deref())
                .map(point_values)
                .unwrap_or_default(),
            start_head: head(true),
            end_head: head(false),
            route: arrow.map(|arrow| arrow.route.into()),
            start_arrow: arrow.is_some_and(|arrow| arrow.start_arrow),
            end_arrow: arrow.is_some_and(|arrow| arrow.end_arrow),
            held: arrow
                .map(|arrow| {
                    [arrow.start, arrow.end]
                        .iter()
                        .map(|end| end.map(|id| id.0.to_string()).unwrap_or_default())
                        .collect()
                })
                .unwrap_or_default(),
            document: record.document.map(|id: DocumentId| id.0.to_string()),
        }
    }
}

/// `points` as x, y pairs.
fn point_values(points: &[CanvasPoint]) -> Vec<f32> {
    points.iter().flat_map(|point| [point.x, point.y]).collect()
}

/// A scene of the board.
#[derive(Clone, Debug, uniffi::Record)]
pub struct SceneInfo {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// What it frames.
    pub bounds: Vec<f32>,
    /// The elements and strokes it frames.
    pub element_ids: Vec<String>,
}

/// How an arrow goes from one end to the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum ArrowRoute {
    /// Horizontal and vertical pieces, with round corners.
    Elbow,
    /// A curve.
    Curved,
    /// Straight to the other end.
    Straight,
}

impl From<ConnectorRoute> for ArrowRoute {
    fn from(route: ConnectorRoute) -> Self {
        match route {
            ConnectorRoute::Elbow => Self::Elbow,
            ConnectorRoute::Curved => Self::Curved,
            ConnectorRoute::Straight => Self::Straight,
        }
    }
}

impl From<ArrowRoute> for ConnectorRoute {
    fn from(route: ArrowRoute) -> Self {
        match route {
            ArrowRoute::Elbow => Self::Elbow,
            ArrowRoute::Curved => Self::Curved,
            ArrowRoute::Straight => Self::Straight,
        }
    }
}

/// What a document's menu shows in small print.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct DocumentDetails {
    /// When it was last saved (seconds since 1970, UTC), `None` if that is
    /// not known.
    pub saved_at: Option<u64>,
    /// What it holds, in bytes, its images and files included.
    pub size_in_bytes: u64,
}

/// One line of an element's text as the app shows it, for a picture in
/// SVG (the core has no fonts to lay text out).
#[derive(Clone, Debug, uniffi::Record)]
pub struct PlacedText {
    /// The element it belongs to.
    pub element: String,
    /// The line.
    pub text: String,
    /// Its left end, in board units.
    pub x: f32,
    /// Its baseline, in board units.
    pub baseline: f32,
    /// The height of its letters, in board units.
    pub font_size: f32,
}

/// What one change of the drawing did.
#[derive(Clone, Debug, uniffi::Record)]
pub struct ChangeReport {
    /// Strokes added.
    pub added: u64,
    /// Strokes replaced (same id).
    pub replaced: u64,
    /// Strokes removed.
    pub removed: u64,
    /// The layer of each stroke put, in order: the core picks it for a
    /// stroke sent "in front".
    pub layers: Vec<i64>,
    /// Whether an arrow held by one of these strokes followed it, was freed
    /// or went: the app then reads the elements again.
    pub arrows_changed: bool,
    /// The time to change the board, in microseconds.
    pub edit_micros: u64,
    /// The time to save (SQLite, encrypted), in microseconds.
    pub save_micros: u64,
}

/// What a drag moves, known before it starts: the app moves the ink live.
#[derive(Clone, Debug, uniffi::Record)]
pub struct MoveCarry {
    /// The elements that move: those dragged and what their sections hold.
    pub element_ids: Vec<String>,
    /// The strokes that move: in a section dragged, or written on an
    /// element dragged.
    pub stroke_ids: Vec<String>,
}

/// What a step of a move did, for the app to redraw.
#[derive(Clone, Debug, uniffi::Record)]
pub struct MoveReport {
    /// The elements moved and the arrows that follow them, as they are now.
    pub changed: Vec<BoardElement>,
    /// The strokes moved with them.
    pub moved_stroke_ids: Vec<String>,
    /// The time the core took, in microseconds.
    pub micros: u64,
}

/// What colouring a selection changed.
#[derive(Clone, Debug, uniffi::Record)]
pub struct ColourReport {
    /// The elements that have a colour (shapes, texts, sections, arrows),
    /// as drawn now.
    pub elements: Vec<BoardElement>,
    /// The strokes of the selection, now of the new colour: the app reads
    /// them again (`strokes_in`).
    pub stroke_ids: Vec<String>,
}

/// What can be undone and redone now.
#[derive(Clone, Copy, Debug, uniffi::Record)]
pub struct UndoState {
    /// Whether undo would change something.
    pub can_undo: bool,
    /// Whether redo would change something.
    pub can_redo: bool,
}

/// `rect` as `[x, y, width, height]`.
pub(crate) fn rect_values(rect: CanvasRect) -> Vec<f32> {
    vec![
        rect.origin.x,
        rect.origin.y,
        rect.size.width,
        rect.size.height,
    ]
}

/// A side of an element, where an arrow holds (the core's
/// `ElementSide`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum Side {
    /// The top edge.
    Top,
    /// The right edge.
    Right,
    /// The bottom edge.
    Bottom,
    /// The left edge.
    Left,
}

impl From<Side> for atelier_core::ElementSide {
    fn from(side: Side) -> Self {
        match side {
            Side::Top => Self::Top,
            Side::Right => Self::Right,
            Side::Bottom => Self::Bottom,
            Side::Left => Self::Left,
        }
    }
}

impl From<atelier_core::ElementSide> for Side {
    fn from(side: atelier_core::ElementSide) -> Self {
        use atelier_core::ElementSide;
        match side {
            ElementSide::Top => Self::Top,
            ElementSide::Right => Self::Right,
            ElementSide::Bottom => Self::Bottom,
            ElementSide::Left => Self::Left,
        }
    }
}

/// One of the two ends of an arrow (the core's `ConnectorTip`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum ArrowTip {
    /// The end it starts from.
    Start,
    /// The end it goes to.
    End,
}

impl From<ArrowTip> for atelier_core::ConnectorTip {
    fn from(tip: ArrowTip) -> Self {
        match tip {
            ArrowTip::Start => Self::Start,
            ArrowTip::End => Self::End,
        }
    }
}

impl From<atelier_core::ConnectorTip> for ArrowTip {
    fn from(tip: atelier_core::ConnectorTip) -> Self {
        match tip {
            atelier_core::ConnectorTip::Start => Self::Start,
            atelier_core::ConnectorTip::End => Self::End,
        }
    }
}

/// An end of an arrow held at a connection point: what a pull from there
/// takes hold of.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct HeldArrow {
    /// The arrow's id.
    pub connector: String,
    /// Which of its ends is held there.
    pub tip: ArrowTip,
}

/// Where the app puts the end of an arrow.
#[derive(Clone, Debug, PartialEq, uniffi::Enum)]
pub enum ArrowTarget {
    /// Held by an element or a stroke.
    Held {
        /// The element's or the stroke's id.
        id: String,
        /// The side it holds on; `None` lets the core pick the side facing
        /// the other end.
        side: Option<Side>,
    },
    /// Free, at a point of the board.
    Point {
        /// In board units, to the right.
        x: f32,
        /// In board units, downwards.
        y: f32,
    },
}

/// A connection point near a place of the board: where an arrow can hold.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ConnectionPoint {
    /// The element's or the stroke's id.
    pub holder: String,
    /// The side it is the middle of.
    pub side: Side,
    /// Where it is, in board units.
    pub x: f32,
    /// Where it is, in board units.
    pub y: f32,
}

/// What kind of element the app asks to add.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum NewElementKind {
    /// A shape of `form`, outlined in `color`.
    Shape,
    /// A sticky note: a square shape filled with `color` (yellow by
    /// default).
    StickyNote,
    /// Free text.
    Text,
    /// A new page, shown as its card.
    Page,
    /// A new database, shown as its card.
    Database,
    /// A new whiteboard, shown as its card.
    Whiteboard,
    /// A link card to the existing document `document_id`.
    Link,
}

/// An element the app asks to add, centred on a board point.
#[derive(Clone, Debug, uniffi::Record)]
pub struct NewElement {
    /// What to add.
    pub kind: NewElementKind,
    /// Where its middle goes, in board units.
    pub centre_x: f32,
    /// Where its middle goes, in board units.
    pub centre_y: f32,
    /// Its width; 0 takes the kind's default size.
    pub width: f32,
    /// Its height; 0 takes the kind's default size.
    pub height: f32,
    /// A shape's form, as the index of the core's `ShapeForm::ALL`.
    pub form: u8,
    /// Its colour, as the index of the ten option colours.
    pub color: u8,
    /// Its text, or a new document's title.
    pub text: String,
    /// For a link card: the document it opens (empty otherwise).
    pub document_id: String,
}

/// The ten option colours, by their index across the boundary (the order
/// of `OptionColor`).
pub const OPTION_COLORS: [atelier_core::OptionColor; 10] = {
    use atelier_core::OptionColor;
    [
        OptionColor::Default,
        OptionColor::Gray,
        OptionColor::Brown,
        OptionColor::Orange,
        OptionColor::Yellow,
        OptionColor::Green,
        OptionColor::Blue,
        OptionColor::Purple,
        OptionColor::Pink,
        OptionColor::Red,
    ]
};

/// The colour of `index`; the default colour for an index out of range.
pub fn option_color(index: u8) -> atelier_core::OptionColor {
    OPTION_COLORS
        .get(usize::from(index))
        .copied()
        .unwrap_or(atelier_core::OptionColor::Default)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_indices_are_the_order_of_the_option_colours() {
        for (index, color) in OPTION_COLORS.iter().enumerate() {
            assert_eq!(*color as usize, index);
            assert_eq!(option_color(index as u8), *color);
        }
        assert_eq!(option_color(200), atelier_core::OptionColor::Default);
    }
}
