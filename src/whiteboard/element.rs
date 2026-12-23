//! What is placed on a whiteboard: cards of documents, shapes, text,
//! sections, arrows, tables, images and files (ADR 0067).
//!
//! Everything but the strokes of the pen (see `strokes`) is a
//! [`WhiteboardElement`]: an id, a place, a size, and an [`ElementKind`].

use serde::{Deserialize, Serialize};

use super::connector::Connector;
use super::geometry::{CanvasPoint, CanvasRect, CanvasSize};
use crate::block::BlockFont;
use crate::database::{OptionColor, View};
use crate::ids::{AssetId, DocumentId, ElementId};
use crate::text_table::TextTable;

/// The size of a document's card: its icon and its title on one line.
pub const DOCUMENT_CARD_SIZE: CanvasSize = CanvasSize::new(252.0, 54.0);

/// The size a page or a database takes when the board starts showing its
/// content.
pub const DOCUMENT_PREVIEW_SIZE: CanvasSize = CanvasSize::new(486.0, 594.0);

/// The size of a new shape.
pub const SHAPE_SIZE: CanvasSize = CanvasSize::new(144.0, 144.0);

/// The size of a new pill: as wide as a shape, a few grid steps high.
pub const PILL_SIZE: CanvasSize = CanvasSize::new(144.0, 54.0);

/// The size of a new sticky note.
pub const STICKY_NOTE_SIZE: CanvasSize = CanvasSize::new(180.0, 180.0);

/// The size of a cell of a new table, and of the rows and columns added.
/// The element's frame is shared out: its rows have the same height.
pub const TABLE_CELL_SIZE: CanvasSize = CanvasSize::new(144.0, 36.0);

/// The size of a database shown by its content.
pub const DATABASE_PREVIEW_SIZE: CanvasSize = CanvasSize::new(720.0, 486.0);

/// The size of a new free text: its height follows its lines.
pub const TEXT_SIZE: CanvasSize = CanvasSize::new(252.0, 36.0);

/// The size of a new section.
pub const SECTION_SIZE: CanvasSize = CanvasSize::new(612.0, 486.0);

/// The size of a file's card.
pub const FILE_CARD_SIZE: CanvasSize = CanvasSize::new(252.0, 54.0);

/// The smallest width and height an element can be resized to.
pub const MIN_ELEMENT_SIZE: f32 = 18.0;

/// One thing placed on a whiteboard.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WhiteboardElement {
    /// Stable identifier: arrows and scenes point to it.
    pub id: ElementId,
    /// What covers what: an element with a higher layer is drawn over the
    /// ones below. Sections are always drawn under everything else (see
    /// `Whiteboard::drawing_order`). Apart from the order of the elements,
    /// which is the order of the board's sub-documents in the sidebar:
    /// bringing a card to the front never reorders the sidebar.
    pub layer: i64,
    /// Where it is and how large. Not used for an arrow, whose place comes
    /// from its ends (see `Whiteboard::bounds_of`): an empty rectangle.
    pub frame: CanvasRect,
    /// What it is.
    pub kind: ElementKind,
}

/// What an element of a whiteboard is.
///
/// Saved by its variant number: a new kind goes **last** (see the
/// `storage::format` module).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ElementKind {
    /// A sub-page, sub-database or sub-whiteboard. This element is what
    /// makes the document a child of the whiteboard.
    Document(DocumentCard),
    /// A link to a document that lives elsewhere: removing it never touches
    /// the document.
    Link(DocumentCard),
    /// A basic shape, with text inside.
    Shape(Shape),
    /// Text written right on the board.
    Text(BoardText),
    /// A titled frame: what lies inside moves with it.
    Section {
        /// Its title, over its top edge.
        title: String,
        /// The tint of its background.
        color: OptionColor,
    },
    /// An arrow or a line, between two elements or two points.
    Connector(Connector),
    /// A simple table of text.
    Table(TextTable),
    /// An image, kept in the workspace.
    Image {
        /// The image shown.
        image: AssetId,
    },
    /// A file, kept in the workspace, shown as a card.
    File {
        /// The file's content.
        file: AssetId,
        /// Its name.
        name: String,
        /// Its size in bytes, shown without reading the file.
        size: u64,
    },
}

/// A document shown on a board: a sub-document, or a link to one that
/// lives elsewhere.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DocumentCard {
    /// The document shown.
    pub document: DocumentId,
    /// How it is shown.
    pub display: DocumentDisplay,
    /// The views a database is shown through, when its content is shown:
    /// copies, never synced with the database's own, like a view block's
    /// (ADR 0023). Empty otherwise.
    pub views: Vec<View>,
}

impl DocumentCard {
    /// `document` as a card: its icon and title.
    pub fn new(document: DocumentId) -> Self {
        Self {
            document,
            display: DocumentDisplay::Card,
            views: Vec::new(),
        }
    }
}

/// How a board shows a document.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DocumentDisplay {
    /// Its icon and its title. The only way to show a whiteboard: a board
    /// is never drawn inside a board.
    #[default]
    Card,
    /// Its content: a page's blocks, a database's view.
    Content,
}

/// A basic shape.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Shape {
    /// Its outline.
    pub form: ShapeForm,
    /// The colour of its outline and of the tint inside.
    pub color: OptionColor,
    /// Whether the inside is tinted, or lets the board show through.
    pub filled: bool,
    /// The text inside, possibly on several lines.
    pub text: String,
    /// The font of its text: one of the blocks' fonts.
    pub font: BlockFont,
}

impl Shape {
    /// An empty shape of `form`, in the default colour.
    pub fn new(form: ShapeForm) -> Self {
        Self {
            form,
            color: OptionColor::Default,
            filled: true,
            text: String::new(),
            font: BlockFont::Sans,
        }
    }
}

/// The outline of a shape.
///
/// Saved by its variant number: a new form goes **last**.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ShapeForm {
    /// A square, or any rectangle once resized.
    Rectangle,
    /// A circle, or any ellipse once resized.
    Ellipse,
    /// A square standing on its corner.
    Diamond,
    /// A triangle pointing up.
    TriangleUp,
    /// A triangle pointing down.
    TriangleDown,
    /// A rectangle with round ends.
    Pill,
    /// A cylinder: a store of data in a diagram.
    Cylinder,
    /// A sticky note: a square of colour holding a few words, drawn like
    /// a rectangle and told apart from a filled one (ADR 0093). Not in
    /// [`ALL`](Self::ALL): notes have their own tool.
    StickyNote,
}

impl ShapeForm {
    /// Every form, in the order of the toolbar.
    pub const ALL: [ShapeForm; 7] = [
        ShapeForm::Rectangle,
        ShapeForm::Ellipse,
        ShapeForm::Diamond,
        ShapeForm::TriangleUp,
        ShapeForm::TriangleDown,
        ShapeForm::Pill,
        ShapeForm::Cylinder,
    ];

    /// The size of a new shape of this form: [`SHAPE_SIZE`], but a pill
    /// is wider than tall ([`PILL_SIZE`]), or it would look like a circle,
    /// and a sticky note is a little larger ([`STICKY_NOTE_SIZE`]).
    pub fn default_size(self) -> CanvasSize {
        match self {
            ShapeForm::Pill => PILL_SIZE,
            ShapeForm::StickyNote => STICKY_NOTE_SIZE,
            _ => SHAPE_SIZE,
        }
    }

    /// The frame a shape in `frame` takes when it goes from this form to
    /// `new_form`: the natural proportions of the new form (those of
    /// [`default_size`](Self::default_size)), around the same centre, as
    /// large compared with its default size as `frame` was compared with
    /// this form's. No side gets under [`MIN_ELEMENT_SIZE`].
    fn frame_as(self, frame: CanvasRect, new_form: ShapeForm) -> CanvasRect {
        let surface = |size: CanvasSize| size.width * size.height;
        let natural = new_form.default_size();
        let scale = (frame.area() / surface(self.default_size())).sqrt();
        let shortest_side = natural.width.min(natural.height);
        let scale = scale.max(MIN_ELEMENT_SIZE / shortest_side);
        let size = CanvasSize::new(natural.width * scale, natural.height * scale);
        let centre = frame.centre();
        CanvasRect::new(
            CanvasPoint::new(centre.x - size.width / 2.0, centre.y - size.height / 2.0),
            size,
        )
    }

    /// The part of `frame` where the shape's text fits: a diamond or a
    /// triangle has less room than its frame.
    ///
    /// ```
    /// use atelier_core::{CanvasPoint, CanvasRect, CanvasSize, ShapeForm};
    ///
    /// let frame = CanvasRect::new(CanvasPoint::default(), CanvasSize::new(100.0, 100.0));
    /// let text = ShapeForm::Diamond.text_area(frame);
    /// assert_eq!(text.origin, CanvasPoint::new(25.0, 25.0));
    /// assert_eq!(text.size, CanvasSize::new(50.0, 50.0));
    /// ```
    pub fn text_area(self, frame: CanvasRect) -> CanvasRect {
        // Left, top, width and height of the area, as shares of the frame.
        let (left, top, width, height) = match self {
            ShapeForm::Rectangle | ShapeForm::StickyNote => (0.06, 0.06, 0.88, 0.88),
            ShapeForm::Ellipse => (0.15, 0.15, 0.7, 0.7),
            ShapeForm::Diamond => (0.25, 0.25, 0.5, 0.5),
            ShapeForm::TriangleUp => (0.25, 0.5, 0.5, 0.45),
            ShapeForm::TriangleDown => (0.25, 0.05, 0.5, 0.45),
            ShapeForm::Pill => (0.12, 0.06, 0.76, 0.88),
            ShapeForm::Cylinder => (0.06, 0.25, 0.88, 0.65),
        };
        CanvasRect::new(
            CanvasPoint::new(
                frame.origin.x + frame.size.width * left,
                frame.origin.y + frame.size.height * top,
            ),
            CanvasSize::new(frame.size.width * width, frame.size.height * height),
        )
    }
}

/// Text written right on the board.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BoardText {
    /// The text, possibly on several lines.
    pub text: String,
    /// How large its letters are.
    pub size: BoardTextSize,
    /// Its colour.
    pub color: OptionColor,
    /// Its font: one of the blocks' fonts.
    pub font: BlockFont,
}

/// How large the letters of a free text are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum BoardTextSize {
    /// Notes beside a drawing.
    Small,
    /// The size of a page's text.
    #[default]
    Medium,
    /// A heading.
    Large,
    /// The title of a whole area.
    Huge,
}

impl BoardTextSize {
    /// Every size, from the smallest.
    pub const ALL: [BoardTextSize; 4] = [
        BoardTextSize::Small,
        BoardTextSize::Medium,
        BoardTextSize::Large,
        BoardTextSize::Huge,
    ];

    /// The height of the letters, in canvas units.
    pub fn in_canvas_units(self) -> f32 {
        match self {
            BoardTextSize::Small => 12.0,
            BoardTextSize::Medium => 16.0,
            BoardTextSize::Large => 28.0,
            BoardTextSize::Huge => 48.0,
        }
    }
}

impl WhiteboardElement {
    /// An element of `kind` in `frame`, on the lowest layer: the board puts
    /// it in front when it is added (`Whiteboard::add_element`).
    pub fn new(kind: ElementKind, frame: CanvasRect) -> Self {
        Self {
            id: ElementId::new(),
            layer: 0,
            frame,
            kind,
        }
    }

    /// The sub-document this element places on the board, if it places one
    /// (a link places none).
    pub fn document(&self) -> Option<DocumentId> {
        match &self.kind {
            ElementKind::Document(card) => Some(card.document),
            _ => None,
        }
    }

    /// The document this element shows: a sub-document or a linked one.
    pub fn shown_document(&self) -> Option<DocumentId> {
        self.document_card().map(|card| card.document)
    }

    /// How this element shows a document, if it shows one.
    pub fn document_card(&self) -> Option<&DocumentCard> {
        match &self.kind {
            ElementKind::Document(card) | ElementKind::Link(card) => Some(card),
            _ => None,
        }
    }

    /// [`document_card`](Self::document_card), to change it.
    pub fn document_card_mut(&mut self) -> Option<&mut DocumentCard> {
        match &mut self.kind {
            ElementKind::Document(card) | ElementKind::Link(card) => Some(card),
            _ => None,
        }
    }

    /// Whether this is a section.
    pub fn is_section(&self) -> bool {
        matches!(self.kind, ElementKind::Section { .. })
    }

    /// The arrow or line, if this is one.
    pub fn connector(&self) -> Option<&Connector> {
        match &self.kind {
            ElementKind::Connector(connector) => Some(connector),
            _ => None,
        }
    }

    /// The text typed in this element (a shape's, a section's title, an
    /// arrow's label…), `None` for one that holds none of its own. A
    /// table's text is in its cells.
    pub fn text(&self) -> Option<&str> {
        match &self.kind {
            ElementKind::Shape(shape) => Some(&shape.text),
            ElementKind::Text(text) => Some(&text.text),
            ElementKind::Section { title, .. } => Some(title),
            ElementKind::Connector(connector) => Some(&connector.label),
            _ => None,
        }
    }

    /// Replaces the text of [`text`](Self::text), and says whether the
    /// element holds one. A section's title and an arrow's label stay on
    /// one line: a line break becomes a space.
    pub fn set_text(&mut self, new_text: &str) -> bool {
        let on_one_line = || new_text.replace(['\n', '\r'], " ");
        match &mut self.kind {
            ElementKind::Shape(shape) => shape.text = new_text.to_string(),
            ElementKind::Text(text) => text.text = new_text.to_string(),
            ElementKind::Section { title, .. } => *title = on_one_line(),
            ElementKind::Connector(connector) => connector.label = on_one_line(),
            _ => return false,
        }
        true
    }

    /// The font of this element's text, `None` for one that has no choice
    /// of font.
    pub fn font(&self) -> Option<BlockFont> {
        match &self.kind {
            ElementKind::Shape(shape) => Some(shape.font),
            ElementKind::Text(text) => Some(text.font),
            ElementKind::Connector(connector) => Some(connector.font),
            _ => None,
        }
    }

    /// Changes the font of [`font`](Self::font); an element that has none
    /// stays as it is.
    pub fn set_font(&mut self, new_font: BlockFont) {
        match &mut self.kind {
            ElementKind::Shape(shape) => shape.font = new_font,
            ElementKind::Text(text) => text.font = new_font,
            ElementKind::Connector(connector) => connector.font = new_font,
            _ => {}
        }
    }

    /// Changes the outline of a shape, and says whether it changed. Only
    /// a basic shape takes a new form: any other element, a sticky note
    /// (a note stays a note, ADR 0093) and a form already worn change
    /// nothing, and a shape never becomes a sticky note.
    ///
    /// The frame follows the form: the shape takes the natural proportions
    /// of `new_form` around the same centre, at about the size it had, even
    /// if it had been stretched.
    pub fn set_shape_form(&mut self, new_form: ShapeForm) -> bool {
        match &mut self.kind {
            ElementKind::Shape(shape)
                if shape.form != ShapeForm::StickyNote
                    && new_form != ShapeForm::StickyNote
                    && shape.form != new_form =>
            {
                self.frame = shape.form.frame_as(self.frame, new_form);
                shape.form = new_form;
                true
            }
            _ => false,
        }
    }

    /// Tints the inside of a shape or lets the board show through, and
    /// says whether it changed. Any other element changes nothing; a
    /// sticky note takes it like any shape.
    pub fn set_shape_filled(&mut self, filled: bool) -> bool {
        match &mut self.kind {
            ElementKind::Shape(shape) if shape.filled != filled => {
                shape.filled = filled;
                true
            }
            _ => false,
        }
    }

    /// The colour chosen for this element, `None` for one that has none.
    pub fn color(&self) -> Option<OptionColor> {
        match &self.kind {
            ElementKind::Shape(shape) => Some(shape.color),
            ElementKind::Text(text) => Some(text.color),
            ElementKind::Section { color, .. } => Some(*color),
            ElementKind::Connector(connector) => Some(connector.color),
            _ => None,
        }
    }

    /// Changes the colour of [`color`](Self::color); an element that has
    /// none stays as it is.
    pub fn set_color(&mut self, new_color: OptionColor) {
        match &mut self.kind {
            ElementKind::Shape(shape) => shape.color = new_color,
            ElementKind::Text(text) => text.color = new_color,
            ElementKind::Section { color, .. } => *color = new_color,
            ElementKind::Connector(connector) => connector.color = new_color,
            _ => {}
        }
    }
}
