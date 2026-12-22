//! Siblings: another element like one of the board, placed beside it and
//! joined to it by an arrow, in one go. Building a diagram is then a matter
//! of asking for the next box.

use super::Whiteboard;
use super::connector::{Connector, ConnectorEnd, ConnectorRoute, ElementSide};
use super::element::{ElementKind, TEXT_SIZE, WhiteboardElement};
use super::geometry::{CanvasOffset, CanvasPoint, CanvasRect, CanvasSize, GRID_STEP};
use crate::ids::ElementId;
use crate::text_table::TextTable;

/// The space between an element and its sibling, in canvas units: enough for
/// the arrow to be read, and for a short label on it.
pub const SIBLING_GAP: f32 = 5.0 * GRID_STEP;

/// The space between two siblings side by side, in canvas units.
const SPACE_BETWEEN_SIBLINGS: f32 = 2.0 * GRID_STEP;

/// How many places are tried on each side of the first one before giving up
/// on a free one.
const PLACES_ON_EACH_SIDE: i32 = 20;

/// What a sibling of a source element is made of, and its size. `None` for
/// what has no sibling.
fn sibling_of(source: &WhiteboardElement) -> Option<(ElementKind, CanvasSize)> {
    let mut size = source.frame.size;
    let kind = match &source.kind {
        ElementKind::Shape(shape) => {
            let mut shape = shape.clone();
            shape.text.clear();
            ElementKind::Shape(shape)
        }
        ElementKind::Text(text) => {
            let mut text = text.clone();
            text.text.clear();
            // Its box follows what is written in it: nothing yet.
            size = TEXT_SIZE;
            ElementKind::Text(text)
        }
        ElementKind::Table(table) => {
            let mut empty = TextTable::new(table.row_count(), table.column_count());
            empty.has_header = table.has_header;
            ElementKind::Table(empty)
        }
        ElementKind::Document(_)
        | ElementKind::Link(_)
        | ElementKind::Section { .. }
        | ElementKind::Connector(_)
        | ElementKind::Image { .. }
        | ElementKind::File { .. } => return None,
    };
    Some((kind, size))
}

/// Where an element of `size` goes, a gap away from the `side` of `source`,
/// their middles aligned so that the arrow between them is straight.
fn frame_beside(source: CanvasRect, side: ElementSide, size: CanvasSize) -> CanvasRect {
    let centre = source.centre();
    let corner = match side {
        ElementSide::Top => (
            centre.x - size.width / 2.0,
            source.origin.y - SIBLING_GAP - size.height,
        ),
        ElementSide::Right => (source.right() + SIBLING_GAP, centre.y - size.height / 2.0),
        ElementSide::Bottom => (centre.x - size.width / 2.0, source.bottom() + SIBLING_GAP),
        ElementSide::Left => (
            source.origin.x - SIBLING_GAP - size.width,
            centre.y - size.height / 2.0,
        ),
    };
    CanvasRect::new(CanvasPoint::new(corner.0, corner.1), size)
}

impl Whiteboard {
    /// Whether [`add_sibling`](Self::add_sibling) can make a sibling of
    /// `id`: a shape, a sticky note, a free text or a table. A document, an
    /// image or a file has none: an empty one would show nothing.
    pub fn can_have_sibling(&self, id: ElementId) -> bool {
        self.element(id).and_then(sibling_of).is_some()
    }

    /// Adds an element like `id` next to its `side`, and an arrow of `route`
    /// from one to the other. Returns the ids of the sibling and of the
    /// arrow; `None`, with nothing changed, if `id`
    /// [has no sibling](Self::can_have_sibling).
    ///
    /// The sibling has the kind, the form, the size and the look of `id`,
    /// and no text. It goes [`SIBLING_GAP`] away. When something is there
    /// already (sections and arrows don't count), it slides along the side,
    /// one place after, one place before, two after… until it finds room:
    /// asked for several times from the same side, the siblings line up.
    ///
    /// ```
    /// use atelier_core::{
    ///     CanvasPoint, CanvasRect, ConnectorRoute, ElementKind, ElementSide, SHAPE_SIZE,
    ///     SIBLING_GAP, Shape, ShapeForm, Whiteboard, WhiteboardElement,
    /// };
    ///
    /// let mut board = Whiteboard::new("Plan");
    /// let shape = ElementKind::Shape(Shape::new(ShapeForm::Rectangle));
    /// let frame = CanvasRect::new(CanvasPoint::new(0.0, 0.0), SHAPE_SIZE);
    /// let first = board.add_element(WhiteboardElement::new(shape, frame));
    ///
    /// let (sibling, _arrow) = board
    ///     .add_sibling(first, ElementSide::Right, ConnectorRoute::Curved)
    ///     .unwrap();
    /// let placed = board.element(sibling).unwrap().frame;
    /// assert_eq!(placed.size, SHAPE_SIZE);
    /// assert_eq!(placed.origin.x, frame.right() + SIBLING_GAP);
    /// ```
    pub fn add_sibling(
        &mut self,
        id: ElementId,
        side: ElementSide,
        route: ConnectorRoute,
    ) -> Option<(ElementId, ElementId)> {
        let source = self.element(id)?;
        let (kind, size) = sibling_of(source)?;
        let frame = self.free_frame_along(frame_beside(source.frame, side, size), side);
        let sibling = self.add_element(WhiteboardElement::new(kind, frame));
        let held = |element, side| ConnectorEnd::Attached {
            element,
            side: Some(side),
        };
        let arrow = self.add_connector(Connector::new(
            held(id, side),
            held(sibling, side.opposite()),
            route,
            true,
        ))?;
        Some((sibling, arrow))
    }

    /// `first`, or the nearest place with room along `side`; `first` when
    /// there is none for a long way.
    fn free_frame_along(&self, first: CanvasRect, side: ElementSide) -> CanvasRect {
        let step = match side {
            ElementSide::Top | ElementSide::Bottom => {
                CanvasOffset::new(first.size.width + SPACE_BETWEEN_SIBLINGS, 0.0)
            }
            ElementSide::Left | ElementSide::Right => {
                CanvasOffset::new(0.0, first.size.height + SPACE_BETWEEN_SIBLINGS)
            }
        };
        let places = std::iter::once(0)
            .chain((1..=PLACES_ON_EACH_SIDE).flat_map(|distance| [distance, -distance]))
            .map(|place| {
                let place = place as f32;
                first.moved_by(CanvasOffset::new(step.x * place, step.y * place))
            });
        let taken: Vec<CanvasRect> = self
            .elements
            .iter()
            .filter(|element| !element.is_section() && element.connector().is_none())
            .map(|element| element.frame)
            .chain(self.strokes.iter().map(|stroke| stroke.bounds()))
            .collect();
        places
            .into_iter()
            .find(|place| !taken.iter().any(|frame| frame.touches(*place)))
            .unwrap_or(first)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::OptionColor;
    use crate::ids::DocumentId;
    use crate::whiteboard::{DocumentCard, Shape, ShapeForm};

    const SQUARE: CanvasRect = CanvasRect {
        origin: CanvasPoint { x: 0.0, y: 0.0 },
        size: CanvasSize {
            width: 144.0,
            height: 144.0,
        },
    };

    /// A board with one green diamond holding a text.
    fn board_with_a_diamond() -> (Whiteboard, ElementId) {
        let mut board = Whiteboard::new("Plan");
        let mut shape = Shape::new(ShapeForm::Diamond);
        shape.color = OptionColor::Green;
        shape.filled = false;
        shape.text = "Ready?".to_string();
        let id = board.add_element(WhiteboardElement::new(ElementKind::Shape(shape), SQUARE));
        (board, id)
    }

    fn add(board: &mut Whiteboard, id: ElementId, side: ElementSide) -> (ElementId, ElementId) {
        board
            .add_sibling(id, side, ConnectorRoute::Elbow)
            .expect("a sibling")
    }

    #[test]
    fn a_sibling_has_the_same_look_and_no_text() {
        let (mut board, diamond) = board_with_a_diamond();
        let (sibling, _) = add(&mut board, diamond, ElementSide::Right);
        let sibling = board.element(sibling).unwrap();
        let ElementKind::Shape(shape) = &sibling.kind else {
            panic!("a shape");
        };
        assert_eq!(shape.form, ShapeForm::Diamond);
        assert_eq!(shape.color, OptionColor::Green);
        assert!(!shape.filled);
        assert_eq!(shape.text, "");
        assert_eq!(sibling.frame.size, SQUARE.size);
        assert_eq!(board.validate(), Ok(()));
    }

    #[test]
    fn it_goes_on_the_side_asked_for_held_by_facing_sides() {
        let far = 144.0 + SIBLING_GAP;
        for (side, x, y, facing) in [
            (ElementSide::Top, 0.0, -far, ElementSide::Bottom),
            (ElementSide::Right, far, 0.0, ElementSide::Left),
            (ElementSide::Bottom, 0.0, far, ElementSide::Top),
            (ElementSide::Left, -far, 0.0, ElementSide::Right),
        ] {
            let (mut board, diamond) = board_with_a_diamond();
            let (sibling, arrow) = add(&mut board, diamond, side);
            let frame = board.element(sibling).unwrap().frame;
            assert_eq!(frame.origin, CanvasPoint::new(x, y), "{side:?}");
            let arrow = board.element(arrow).unwrap().connector().unwrap();
            let held = |element, side| ConnectorEnd::Attached {
                element,
                side: Some(side),
            };
            assert_eq!(arrow.start, held(diamond, side));
            assert_eq!(arrow.end, held(sibling, facing));
            assert_eq!(arrow.route, ConnectorRoute::Elbow);
            assert!(arrow.end_arrow && !arrow.start_arrow);
        }
    }

    #[test]
    fn siblings_asked_for_again_line_up_without_touching() {
        let (mut board, diamond) = board_with_a_diamond();
        let tops: Vec<f32> = (0..4)
            .map(|_| {
                let (sibling, _) = add(&mut board, diamond, ElementSide::Right);
                board.element(sibling).unwrap().frame.origin.y
            })
            .collect();
        assert_eq!(tops, [0.0, 180.0, -180.0, 360.0]);
    }

    #[test]
    fn a_section_around_does_not_push_it_away() {
        let (mut board, diamond) = board_with_a_diamond();
        board.add_element(WhiteboardElement::new(
            ElementKind::Section {
                title: "Ideas".to_string(),
                color: OptionColor::Blue,
            },
            CanvasRect::new(
                CanvasPoint::new(-200.0, -200.0),
                CanvasSize::new(2000.0, 2000.0),
            ),
        ));
        let (sibling, _) = add(&mut board, diamond, ElementSide::Right);
        assert_eq!(board.element(sibling).unwrap().frame.origin.y, 0.0);
    }

    #[test]
    fn a_table_gives_an_empty_one_with_as_many_cells() {
        let mut board = Whiteboard::new("Plan");
        let mut table = TextTable::new(3, 4);
        table.has_header = false;
        table.set_cell(0, 0, "Kyoto");
        let id = board.add_element(WhiteboardElement::new(ElementKind::Table(table), SQUARE));
        let (sibling, _) = add(&mut board, id, ElementSide::Bottom);
        let ElementKind::Table(table) = &board.element(sibling).unwrap().kind else {
            panic!("a table");
        };
        assert_eq!((table.row_count(), table.column_count()), (3, 4));
        assert_eq!(table.cell(0, 0), Some(""));
        assert!(!table.has_header);
    }

    #[test]
    fn a_document_has_no_sibling_and_nothing_changes() {
        let mut board = Whiteboard::new("Plan");
        let card = ElementKind::Link(DocumentCard::new(DocumentId::new()));
        let id = board.add_element(WhiteboardElement::new(card, SQUARE));
        assert!(!board.can_have_sibling(id));
        let before = board.clone();
        assert_eq!(
            board.add_sibling(id, ElementSide::Right, ConnectorRoute::Curved),
            None
        );
        assert_eq!(board, before);
    }
}
