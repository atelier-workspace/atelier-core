//! Whiteboards: an infinite canvas holding cards, shapes, text, arrows,
//! sections, tables, images and strokes (ADR 0025, ADR 0067, ADR 0068).
//!
//! A whiteboard is a document of its own, next to pages and databases: it
//! has a title, an icon and a place in the workspace's tree. Its children
//! are the sub-pages, sub-databases and sub-whiteboards placed on it as
//! cards, the way a page's children are its page blocks.
//!
//! - `element`: everything placed on it ([`WhiteboardElement`]);
//! - `connector`: arrows, and the path they take;
//! - `holding`: what holds the ends of the arrows (ADR 0095);
//! - `outline`: the lines shapes and arrowheads are drawn with;
//! - `strokes`: what is drawn by hand, kept in tiles;
//! - `editing`: moving, resizing, ordering, copying, scenes;
//! - `geometry`: points, sizes and rectangles of the canvas;
//! - `records`: what a renderer needs to draw the elements (ADR 0093);
//! - `picking`: what a lasso, a finger or a move takes (ADR 0093);
//! - `recognise`: a shape drawn by hand becoming a real shape (ADR 0093);
//! - `refine`: an open stroke cleaned up: line, wave, arrow (ADR 0094);
//! - `siblings`: another element like one, beside it, joined by an arrow
//!   (ADR 0102).

mod connector;
mod editing;
mod element;
mod geometry;
mod holding;
mod outline;
mod picking;
mod recognise;
mod records;
mod refine;
pub(crate) mod saved;
mod siblings;
mod strokes;

use std::collections::{HashMap, HashSet};
use std::fmt;

use serde::{Deserialize, Serialize};

pub use connector::{Connector, ConnectorEnd, ConnectorRoute, ElementSide};
pub use editing::{
    BoardClip, Drawn, LayerMove, NearbyAnchor, ResizeHandle, SECTION_TITLE_HEIGHT, Scene,
};
pub use element::{
    BoardText, BoardTextSize, DATABASE_PREVIEW_SIZE, DOCUMENT_CARD_SIZE, DOCUMENT_PREVIEW_SIZE,
    DocumentCard, DocumentDisplay, ElementKind, FILE_CARD_SIZE, MIN_ELEMENT_SIZE, PILL_SIZE,
    SECTION_SIZE, SHAPE_SIZE, STICKY_NOTE_SIZE, Shape, ShapeForm, TABLE_CELL_SIZE, TEXT_SIZE,
    WhiteboardElement,
};
pub use geometry::{CanvasOffset, CanvasPoint, CanvasRect, CanvasSize, GRID_STEP};
pub use holding::{ConnectorTip, HeldTip};
pub use outline::{ShapeOutline, arrowhead, path_middle};
pub use picking::{INK_OVERHANG, INK_SHARE_ON_ELEMENT, polygon_contains};
pub use recognise::recognise_shape;
pub use records::{ArrowRecord, ElementRecord, ElementRecordKind};
pub use refine::{
    ArrowHead, RefinedStroke, StrokeKind, Wave, classify_stroke, refine_stroke, wave_path,
};
pub use siblings::SIBLING_GAP;
pub(crate) use strokes::saved::StrokeV1;
pub use strokes::{
    BrushPoint, EngineState, FULL_PRESSURE_FORCE, INKING_ENGINE_EDGE, MaskStep, PenTilt, Stroke,
    StrokeColor, StrokePoint, StrokeTool, StrokeTransform, Strokes, TILE_SIZE, Tile, TileId,
    UNITS_PER_CANVAS_UNIT,
};

use crate::ids::{AssetId, DocumentId, ElementId, SceneId};
use crate::page::PageIcon;

/// How far apart, in canvas units, cards are placed when no place on the
/// canvas was chosen (a document moved onto the board from the sidebar,
/// or restored from the Bin): each new card goes this far to the right of
/// the frontmost one.
pub const CARD_SPACING: f32 = 288.0;

/// Size, in canvas units, of the patches a whiteboard is cut into to find
/// its centre (see [`Whiteboard::centre`]): four of them, two by two, make
/// about a window at 100 %.
pub const CENTRE_PATCH_SIZE: CanvasOffset = CanvasOffset { x: 600.0, y: 400.0 };

/// A whiteboard: a title, and what is placed and drawn on an infinite
/// canvas.
///
/// # Invariants
///
/// Checked by [`Whiteboard::validate`]:
///
/// - the title holds no line break;
/// - a sub-document has at most one card on the board (it has one place in
///   the tree), and the board shows neither its own card nor a link to
///   itself;
/// - every element has an id of its own, a finite place and size, and every
///   table is whole;
/// - every arrow's end that is held names an element of the board that
///   isn't an arrow, or a stroke of the board;
/// - every scene holds elements or strokes of the board, each once, and at
///   least one;
/// - the strokes are in their tiles (see `strokes`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Whiteboard {
    /// Stable identifier of this whiteboard in its workspace.
    pub id: DocumentId,
    /// The document that contains this whiteboard, `None` at the top level.
    pub parent: Option<DocumentId>,
    /// Its title, as typed (may be empty: the apps show "Untitled").
    pub title: String,
    /// Icon shown before the title, in the sidebar and on cards.
    pub icon: Option<PageIcon>,
    /// When it was moved to the Bin (seconds since 1970, UTC), `None` if
    /// it isn't there (ADR 0011).
    pub trashed_at: Option<u64>,
    /// What is placed on the canvas. Their order is the one of the board's
    /// sub-documents in the sidebar; what covers what is in their layers.
    pub elements: Vec<WhiteboardElement>,
    /// The scenes, in the order of their list.
    pub scenes: Vec<Scene>,
    /// What is drawn by hand. Saved apart, tile by tile: the whiteboard's
    /// own saved bytes leave it out (ADR 0068).
    #[serde(skip)]
    pub strokes: Strokes,
}

impl Whiteboard {
    /// Creates an empty top-level whiteboard with a fresh id.
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            id: DocumentId::new(),
            parent: None,
            title: title.into(),
            icon: None,
            trashed_at: None,
            elements: Vec::new(),
            scenes: Vec::new(),
            strokes: Strokes::default(),
        }
    }

    /// The documents placed on the board, in the order of their elements:
    /// the whiteboard's children in the workspace's tree.
    pub fn sub_documents(&self) -> Vec<DocumentId> {
        self.elements
            .iter()
            .filter_map(WhiteboardElement::document)
            .collect()
    }

    /// The documents the board links to without holding them, once each:
    /// its part in the backlinks.
    pub fn linked_documents(&self) -> Vec<DocumentId> {
        let mut linked = Vec::new();
        for element in &self.elements {
            if let ElementKind::Link(card) = &element.kind
                && !linked.contains(&card.document)
            {
                linked.push(card.document);
            }
        }
        linked
    }

    /// Takes out the links to the documents of `deleted`, gone for good.
    pub(crate) fn remove_links_to(&mut self, deleted: &[DocumentId]) {
        let links: Vec<ElementId> = self
            .elements
            .iter()
            .filter(|element| {
                matches!(&element.kind, ElementKind::Link(card) if deleted.contains(&card.document))
            })
            .map(|element| element.id)
            .collect();
        self.remove(&links);
    }

    /// The images and files the board shows, once each: what must be kept
    /// when unused ones are deleted.
    pub fn assets(&self) -> Vec<AssetId> {
        let mut assets = Vec::new();
        for element in &self.elements {
            if let ElementKind::Image { image: asset } | ElementKind::File { file: asset, .. } =
                &element.kind
                && !assets.contains(asset)
            {
                assets.push(*asset);
            }
        }
        assets
    }

    /// The arrows joining two different documents shown on the board: what
    /// the pages list as "Linked pages". An arrow without an arrowhead at
    /// its end but with one at its start goes the other way.
    pub fn document_connections(&self) -> Vec<DocumentConnection> {
        let shown_by: HashMap<ElementId, DocumentId> = self
            .elements
            .iter()
            .filter_map(|element| Some((element.id, element.shown_document()?)))
            .collect();
        self.elements
            .iter()
            .filter_map(|element| {
                let connector = element.connector()?;
                let start = *shown_by.get(&connector.start.element()?)?;
                let end = *shown_by.get(&connector.end.element()?)?;
                let goes_back = connector.start_arrow && !connector.end_arrow;
                let goes_both_ways = connector.start_arrow == connector.end_arrow;
                let (from, to) = if goes_back {
                    (end, start)
                } else {
                    (start, end)
                };
                (from != to).then_some(DocumentConnection {
                    connector: element.id,
                    from,
                    to,
                    goes_both_ways,
                    label: connector.label.clone(),
                })
            })
            .collect()
    }

    /// The scenes by name, in the order of their list: what the workspace
    /// keeps in its index, so a page can name a scene without loading the
    /// board.
    pub fn scene_names(&self) -> Vec<SceneName> {
        self.scenes
            .iter()
            .map(|scene| SceneName {
                id: scene.id,
                name: scene.name.clone(),
            })
            .collect()
    }

    /// The element `id`, if the board has it. A stroke is none.
    pub fn element(&self, id: ElementId) -> Option<&WhiteboardElement> {
        self.elements.iter().find(|element| element.id == id)
    }

    /// The index of the card placing `document`, `None` if the board has
    /// none. Links don't count.
    pub fn card_of(&self, document: DocumentId) -> Option<usize> {
        self.elements
            .iter()
            .position(|element| element.document() == Some(document))
    }

    /// Places a card for `document` at `position`, in front of everything,
    /// and returns its index. A document already on the board keeps its
    /// element, which moves there, to the front and last in the order.
    pub fn place_document_card(&mut self, document: DocumentId, position: CanvasPoint) -> usize {
        let layer = self.front_layer() + 1;
        let mut element = match self.card_of(document) {
            Some(index) => self.elements.remove(index),
            None => new_card(document),
        };
        element.frame.origin = position;
        element.layer = layer;
        self.elements.push(element);
        self.elements.len() - 1
    }

    /// Where a card goes when no place was chosen: to the right of the last
    /// card, or at the canvas's origin on a board without any.
    pub fn free_position(&self) -> CanvasPoint {
        let last_card = self
            .elements
            .iter()
            .rev()
            .find(|element| element.document().is_some());
        match last_card {
            Some(card) => CanvasPoint::new(
                card.frame.origin.x
                    + card.frame.size.width.max(DOCUMENT_CARD_SIZE.width)
                    + (CARD_SPACING - DOCUMENT_CARD_SIZE.width),
                card.frame.origin.y,
            ),
            None => CanvasPoint::default(),
        }
    }

    /// The board's centre: the middle of the part of the canvas holding the
    /// most elements, where the apps bring the view back so nobody gets
    /// lost. Their middles count, and the strokes' too.
    ///
    /// The canvas is cut into patches of [`CENTRE_PATCH_SIZE`]; the square
    /// of two by two patches holding the most of them wins (on a tie, the one
    /// found first, going through the elements in order), and its centre
    /// is the average of their middles. A few elements far away
    /// don't pull it into the void, unlike an average of everything. An
    /// empty board's centre is the canvas's origin. Each one is looked at
    /// a few times only, so a busy board costs little.
    pub fn centre(&self) -> CanvasPoint {
        let middles: Vec<CanvasPoint> = self
            .elements
            .iter()
            .filter(|element| element.connector().is_none())
            .map(|element| element.frame.centre())
            .chain(self.strokes.iter().map(|stroke| stroke.bounds().centre()))
            .filter(|middle| middle.is_finite())
            .collect();
        let patch_of = |middle: CanvasPoint| {
            (
                (middle.x / CENTRE_PATCH_SIZE.x).floor() as i64,
                (middle.y / CENTRE_PATCH_SIZE.y).floor() as i64,
            )
        };
        let mut cards_per_patch: HashMap<(i64, i64), usize> = HashMap::new();
        for middle in &middles {
            *cards_per_patch.entry(patch_of(*middle)).or_insert(0) += 1;
        }
        let cards_in_square = |(left, top): (i64, i64)| -> usize {
            [(0, 0), (1, 0), (0, 1), (1, 1)]
                .iter()
                .map(|(right, down)| cards_per_patch.get(&(left + right, top + down)))
                .map(|count| count.copied().unwrap_or(0))
                .sum()
        };
        // The squares worth trying are the four that hold each card.
        let mut busiest: Option<((i64, i64), usize)> = None;
        for middle in &middles {
            let (column, row) = patch_of(*middle);
            for square in [
                (column - 1, row - 1),
                (column, row - 1),
                (column - 1, row),
                (column, row),
            ] {
                let count = cards_in_square(square);
                if busiest.is_none_or(|(_, best_count)| count > best_count) {
                    busiest = Some((square, count));
                }
            }
        }
        let Some(((left, top), _)) = busiest else {
            return CanvasPoint::default();
        };
        let in_square: Vec<&CanvasPoint> = middles
            .iter()
            .filter(|middle| {
                let (column, row) = patch_of(**middle);
                (left..=left + 1).contains(&column) && (top..=top + 1).contains(&row)
            })
            .collect();
        let count = in_square.len() as f32;
        CanvasPoint::new(
            in_square.iter().map(|middle| middle.x).sum::<f32>() / count,
            in_square.iter().map(|middle| middle.y).sum::<f32>() / count,
        )
    }

    /// Puts a card for `document` next to the card of `neighbor` in the
    /// order of the cards (the id, and whether it goes after it, in front
    /// of it), or in front of every card without a neighbor (or with a
    /// neighbor that isn't on the board). A document already on the board
    /// keeps a single card. Its place on the canvas is `position`.
    pub fn insert_document_card(
        &mut self,
        document: DocumentId,
        position: CanvasPoint,
        neighbor: Option<(DocumentId, bool)>,
    ) {
        let layer = self.front_layer() + 1;
        let mut element = match self.card_of(document) {
            Some(index) => self.elements.remove(index),
            None => new_card(document),
        };
        element.frame.origin = position;
        element.layer = layer;
        self.insert_element_beside(element, neighbor);
    }

    /// Puts `element` in the order of the elements, next to the card of
    /// `neighbor` (see [`insert_document_card`](Self::insert_document_card)).
    pub(crate) fn insert_element_beside(
        &mut self,
        element: WhiteboardElement,
        neighbor: Option<(DocumentId, bool)>,
    ) {
        let index = neighbor
            .and_then(|(neighbor_document, goes_after)| {
                let neighbor_index = self.card_of(neighbor_document)?;
                Some(if goes_after {
                    neighbor_index + 1
                } else {
                    neighbor_index
                })
            })
            .unwrap_or(self.elements.len());
        self.elements.insert(index, element);
    }

    /// Moves the card of `document` next to the one of `neighbor` in the
    /// order of the elements (last without one): reordering the sidebar.
    /// It keeps its place on the canvas, its arrows and its scenes.
    pub(crate) fn reorder_document_card(
        &mut self,
        document: DocumentId,
        neighbor: Option<(DocumentId, bool)>,
    ) {
        if let Some(index) = self.card_of(document) {
            let card = self.elements.remove(index);
            self.insert_element_beside(card, neighbor);
        }
    }

    /// Takes out the card placing `document`, with what depends on it (see
    /// [`remove`](Self::remove)). Returns whether there was one.
    pub fn remove_document_card(&mut self, document: DocumentId) -> bool {
        self.remove_document_cards(&[document])
    }

    /// Takes out the cards placing `documents`, all at once: an arrow
    /// between two of them loses both its ends together (see
    /// [`remove`](Self::remove)). Returns whether there was one.
    pub fn remove_document_cards(&mut self, documents: &[DocumentId]) -> bool {
        let cards: Vec<ElementId> = self
            .elements
            .iter()
            .filter(|element| {
                element
                    .document()
                    .is_some_and(|document| documents.contains(&document))
            })
            .map(|card| card.id)
            .collect();
        self.remove(&cards);
        !cards.is_empty()
    }

    /// Checks every rule of a whiteboard (see [`Whiteboard`]) and returns
    /// the first one broken, if any.
    pub fn validate(&self) -> Result<(), WhiteboardError> {
        if self.title.contains(['\n', '\r']) {
            return Err(WhiteboardError::LineBreakInTitle);
        }
        let mut documents_seen = HashSet::new();
        let mut ids_seen = HashSet::new();
        let mut arrows = HashSet::new();
        for (index, element) in self.elements.iter().enumerate() {
            let is_whole =
                match &element.kind {
                    ElementKind::Table(table) => table.is_valid(),
                    ElementKind::Connector(connector) => [connector.start, connector.end]
                        .iter()
                        .all(|end| match end {
                            ConnectorEnd::Free(point) => point.is_finite(),
                            ConnectorEnd::Attached { .. } => true,
                        }),
                    _ => true,
                };
            if !element.frame.is_drawable() || !is_whole {
                return Err(WhiteboardError::ElementOutOfTheCanvas(index));
            }
            if !ids_seen.insert(element.id) {
                return Err(WhiteboardError::IdUsedTwice(element.id));
            }
            if element.connector().is_some() {
                arrows.insert(element.id);
            }
            if element.shown_document() == Some(self.id) {
                return Err(WhiteboardError::CardOfItself(index));
            }
            if let Some(document) = element.document()
                && !documents_seen.insert(document)
            {
                return Err(WhiteboardError::DocumentPlacedTwice(document));
            }
        }
        if !self.strokes.is_valid() {
            return Err(WhiteboardError::MisplacedStroke);
        }
        for stroke in self.strokes.iter() {
            if !ids_seen.insert(stroke.id) {
                return Err(WhiteboardError::IdUsedTwice(stroke.id));
            }
        }
        for connector in self
            .elements
            .iter()
            .filter_map(WhiteboardElement::connector)
        {
            for end in [connector.start, connector.end] {
                if let Some(holder) = end.element()
                    && (!ids_seen.contains(&holder) || arrows.contains(&holder))
                {
                    return Err(WhiteboardError::MissingElement(holder));
                }
            }
        }
        for scene in &self.scenes {
            let mut seen_in_scene = HashSet::new();
            if scene.elements.is_empty() {
                return Err(WhiteboardError::EmptyScene);
            }
            for &element in &scene.elements {
                if !ids_seen.contains(&element) {
                    return Err(WhiteboardError::MissingElement(element));
                }
                if !seen_in_scene.insert(element) {
                    return Err(WhiteboardError::IdUsedTwice(element));
                }
            }
        }
        Ok(())
    }
}

/// An arrow of a board joining two documents: each page lists the other
/// under "Linked pages", and a click shows the arrow on the board.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentConnection {
    /// The arrow.
    pub connector: ElementId,
    /// The document it leaves.
    pub from: DocumentId,
    /// The document it points to.
    pub to: DocumentId,
    /// Whether it has no single direction: an arrowhead at both ends, or at
    /// none.
    pub goes_both_ways: bool,
    /// Its label (may be empty).
    pub label: String,
}

/// A scene of a board by its name: what a page needs to name it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SceneName {
    /// The scene.
    pub id: SceneId,
    /// Its name.
    pub name: String,
}

/// A card for `document`, at the canvas's origin.
fn new_card(document: DocumentId) -> WhiteboardElement {
    WhiteboardElement::new(
        ElementKind::Document(DocumentCard::new(document)),
        CanvasRect::new(CanvasPoint::default(), DOCUMENT_CARD_SIZE),
    )
}

/// A broken whiteboard rule, reported by [`Whiteboard::validate`]. Outside
/// the tests, it means damaged data or a bug in an operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhiteboardError {
    /// The title holds a line break.
    LineBreakInTitle,
    /// Two cards open the same document.
    DocumentPlacedTwice(DocumentId),
    /// The card at this index opens the whiteboard itself.
    CardOfItself(usize),
    /// The element at this index can't be drawn: an infinite or undefined
    /// place or size, or a table with uneven rows.
    ElementOutOfTheCanvas(usize),
    /// Two elements or strokes share this id, or a scene holds it twice.
    IdUsedTwice(ElementId),
    /// An arrow or a scene names this element, which isn't on the board (or
    /// can't hold an arrow).
    MissingElement(ElementId),
    /// A stroke is in another tile than its own, or has no point.
    MisplacedStroke,
    /// A scene holds nothing.
    EmptyScene,
}

impl fmt::Display for WhiteboardError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WhiteboardError::LineBreakInTitle => {
                write!(formatter, "the title holds a line break")
            }
            WhiteboardError::DocumentPlacedTwice(document) => write!(
                formatter,
                "document {} has two cards on the board",
                document.0
            ),
            WhiteboardError::CardOfItself(index) => {
                write!(formatter, "card {index} opens the whiteboard itself")
            }
            WhiteboardError::ElementOutOfTheCanvas(index) => {
                write!(formatter, "element {index} can't be drawn on the canvas")
            }
            WhiteboardError::IdUsedTwice(id) => {
                write!(formatter, "the id {} is used twice on the board", id.0)
            }
            WhiteboardError::MissingElement(id) => {
                write!(formatter, "element {} is named but not on the board", id.0)
            }
            WhiteboardError::MisplacedStroke => {
                write!(formatter, "a stroke is not in its tile")
            }
            WhiteboardError::EmptyScene => write!(formatter, "a scene holds nothing"),
        }
    }
}

impl std::error::Error for WhiteboardError {}

/// A stroke through some places, for the tests of other modules.
#[cfg(test)]
pub(crate) use strokes::tests::stroke_through;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_whiteboard_is_empty_and_valid() {
        let board = Whiteboard::new("Trip ideas");
        assert_eq!(board.title, "Trip ideas");
        assert!(board.elements.is_empty());
        assert!(board.sub_documents().is_empty());
        assert_eq!(board.validate(), Ok(()));
    }

    /// A board with a card for a new document at each of `positions`.
    fn board_with_cards_at(positions: &[(f32, f32)]) -> Whiteboard {
        let mut board = Whiteboard::new("Moodboard");
        for (x, y) in positions {
            board.place_document_card(DocumentId::new(), CanvasPoint::new(*x, *y));
        }
        board
    }

    #[test]
    fn an_empty_board_is_centred_on_the_origin() {
        assert_eq!(Whiteboard::new("Empty").centre(), CanvasPoint::default());
    }

    #[test]
    fn a_single_card_is_the_centre() {
        let board = board_with_cards_at(&[(1000.0, -500.0)]);
        assert_eq!(board.centre(), CanvasPoint::new(1126.0, -473.0));
    }

    #[test]
    fn a_group_of_cards_is_centred_on_its_middle() {
        let board = board_with_cards_at(&[(0.0, 0.0), (300.0, 0.0), (0.0, 100.0), (300.0, 100.0)]);
        assert_eq!(board.centre(), CanvasPoint::new(276.0, 77.0));
    }

    #[test]
    fn a_far_away_card_does_not_pull_the_centre_into_the_void() {
        let board = board_with_cards_at(&[
            (0.0, 0.0),
            (300.0, 0.0),
            (0.0, 100.0),
            (300.0, 100.0),
            (50_000.0, 30_000.0),
        ]);
        assert_eq!(board.centre(), CanvasPoint::new(276.0, 77.0));
    }

    #[test]
    fn the_busier_of_two_groups_holds_the_centre() {
        let board = board_with_cards_at(&[
            // Two cards on the left...
            (-5000.0, 0.0),
            (-4700.0, 0.0),
            // ...three on the right.
            (5000.0, 0.0),
            (5300.0, 0.0),
            (5000.0, 100.0),
        ]);
        let centre = board.centre();
        assert!(centre.x > 5000.0, "{centre:?}");
    }

    #[test]
    fn a_group_split_across_patches_still_counts_as_one() {
        // Cards on both sides of a patch's edge, on negative coordinates.
        let board = board_with_cards_at(&[(-150.0, -27.0), (40.0, -27.0), (-150.0, 33.0)]);
        let centre = board.centre();
        // Middles at (-24, 0), (166, 0) and (-24, 60).
        assert!((centre.x - 118.0 / 3.0).abs() < 0.01, "{centre:?}");
        assert!((centre.y - 20.0).abs() < 0.01, "{centre:?}");
    }

    #[test]
    fn a_new_pill_is_wider_than_tall_and_other_forms_are_square() {
        assert_eq!(ShapeForm::StickyNote.default_size(), STICKY_NOTE_SIZE);
        let pill = ShapeForm::Pill.default_size();
        assert!(pill.width > pill.height);
        for form in ShapeForm::ALL {
            if form != ShapeForm::Pill {
                assert_eq!(form.default_size(), SHAPE_SIZE);
            }
        }
    }

    #[test]
    fn the_default_sizes_fall_on_the_grid() {
        for size in [
            DOCUMENT_CARD_SIZE,
            DOCUMENT_PREVIEW_SIZE,
            SHAPE_SIZE,
            PILL_SIZE,
            STICKY_NOTE_SIZE,
            DATABASE_PREVIEW_SIZE,
            TEXT_SIZE,
            SECTION_SIZE,
            FILE_CARD_SIZE,
            TABLE_CELL_SIZE,
            CanvasSize::new(MIN_ELEMENT_SIZE, SECTION_TITLE_HEIGHT),
        ] {
            let corner = CanvasPoint::new(size.width, size.height);
            assert_eq!(corner.on_grid(), corner);
        }
    }

    #[test]
    fn placed_documents_are_the_sub_documents_back_to_front() {
        let mut board = Whiteboard::new("Trip ideas");
        let kyoto = DocumentId::new();
        let budget = DocumentId::new();
        board.place_document_card(kyoto, CanvasPoint::new(0.0, 0.0));
        board.place_document_card(budget, CanvasPoint::new(300.0, 40.0));
        assert_eq!(board.sub_documents(), [kyoto, budget]);
        assert_eq!(board.card_of(budget), Some(1));
        assert_eq!(board.validate(), Ok(()));
    }

    #[test]
    fn placing_a_document_again_moves_its_card_to_the_front() {
        let mut board = Whiteboard::new("Trip ideas");
        let kyoto = DocumentId::new();
        let budget = DocumentId::new();
        board.place_document_card(kyoto, CanvasPoint::new(0.0, 0.0));
        board.place_document_card(budget, CanvasPoint::new(300.0, 40.0));

        let index = board.place_document_card(kyoto, CanvasPoint::new(-50.0, 120.0));

        assert_eq!(index, 1);
        assert_eq!(board.sub_documents(), [budget, kyoto]);
        assert_eq!(
            board.elements[1].frame.origin,
            CanvasPoint::new(-50.0, 120.0)
        );
        assert_eq!(board.validate(), Ok(()));
    }

    #[test]
    fn a_card_is_removed_once() {
        let mut board = Whiteboard::new("Trip ideas");
        let kyoto = DocumentId::new();
        board.place_document_card(kyoto, CanvasPoint::default());
        assert!(board.remove_document_card(kyoto));
        assert!(!board.remove_document_card(kyoto));
        assert!(board.elements.is_empty());
    }

    #[test]
    fn a_free_position_is_right_of_the_front_card() {
        let mut board = Whiteboard::new("Trip ideas");
        assert_eq!(board.free_position(), CanvasPoint::default());
        board.place_document_card(DocumentId::new(), CanvasPoint::new(10.0, 20.0));
        assert_eq!(
            board.free_position(),
            CanvasPoint::new(10.0 + CARD_SPACING, 20.0)
        );
    }

    #[test]
    fn a_card_is_inserted_before_or_after_its_neighbor() {
        let mut board = Whiteboard::new("Trip ideas");
        let [kyoto, osaka, nara] = [DocumentId::new(), DocumentId::new(), DocumentId::new()];
        board.place_document_card(kyoto, CanvasPoint::default());
        board.place_document_card(osaka, CanvasPoint::default());

        board.insert_document_card(nara, CanvasPoint::default(), Some((osaka, false)));
        assert_eq!(board.sub_documents(), [kyoto, nara, osaka]);

        board.insert_document_card(nara, CanvasPoint::default(), Some((osaka, true)));
        assert_eq!(board.sub_documents(), [kyoto, osaka, nara]);

        board.insert_document_card(kyoto, CanvasPoint::default(), None);
        assert_eq!(board.sub_documents(), [osaka, nara, kyoto]);
        assert_eq!(board.validate(), Ok(()));
    }

    #[test]
    fn validate_refuses_a_document_placed_twice() {
        let mut board = Whiteboard::new("Trip ideas");
        let kyoto = DocumentId::new();
        board.elements = vec![new_card(kyoto), new_card(kyoto)];
        assert_eq!(
            board.validate(),
            Err(WhiteboardError::DocumentPlacedTwice(kyoto))
        );
    }

    #[test]
    fn validate_refuses_a_card_of_the_board_itself() {
        let mut board = Whiteboard::new("Trip ideas");
        board.elements.push(new_card(board.id));
        assert_eq!(board.validate(), Err(WhiteboardError::CardOfItself(0)));
    }

    #[test]
    fn validate_refuses_a_card_at_no_position() {
        let mut board = Whiteboard::new("Trip ideas");
        board.place_document_card(DocumentId::new(), CanvasPoint::new(f32::NAN, 0.0));
        assert_eq!(
            board.validate(),
            Err(WhiteboardError::ElementOutOfTheCanvas(0))
        );
    }

    #[test]
    fn validate_refuses_a_line_break_in_the_title() {
        let board = Whiteboard::new("Trip\nideas");
        assert_eq!(board.validate(), Err(WhiteboardError::LineBreakInTitle));
    }

    #[test]
    fn an_arrow_between_two_documents_connects_them_its_way() {
        let mut board = Whiteboard::new("Trip ideas");
        let [kyoto, osaka] = [DocumentId::new(), DocumentId::new()];
        for document in [kyoto, osaka] {
            board.place_document_card(document, CanvasPoint::default());
        }
        let held = |index: usize| ConnectorEnd::Attached {
            element: board.elements[index].id,
            side: None,
        };
        let mut arrow = Connector::new(held(0), held(1), ConnectorRoute::Elbow, true);
        let connector = board.add_element(WhiteboardElement::new(
            ElementKind::Connector(arrow.clone()),
            CanvasRect::default(),
        ));
        let joined = |from, to| DocumentConnection {
            connector,
            from,
            to,
            goes_both_ways: false,
            label: String::new(),
        };
        assert_eq!(board.document_connections(), [joined(kyoto, osaka)]);

        arrow.start_arrow = true;
        arrow.end_arrow = false;
        board.elements[2].kind = ElementKind::Connector(arrow);
        assert_eq!(board.document_connections(), [joined(osaka, kyoto)]);
        assert_eq!(board.validate(), Ok(()));
    }

    #[test]
    fn validate_refuses_an_arrow_held_by_nothing_and_an_empty_scene() {
        let mut board = Whiteboard::new("Trip ideas");
        let missing = ElementId::new();
        board.add_element(WhiteboardElement::new(
            ElementKind::Connector(Connector::new(
                ConnectorEnd::Free(CanvasPoint::default()),
                ConnectorEnd::Attached {
                    element: missing,
                    side: None,
                },
                ConnectorRoute::Straight,
                true,
            )),
            CanvasRect::default(),
        ));
        assert_eq!(
            board.validate(),
            Err(WhiteboardError::MissingElement(missing))
        );
        board.elements.clear();
        board.scenes.push(Scene {
            id: crate::ids::SceneId::new(),
            name: "Scene 1".to_string(),
            elements: Vec::new(),
        });
        assert_eq!(board.validate(), Err(WhiteboardError::EmptyScene));
    }
}
