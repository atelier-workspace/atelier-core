//! Arrows and lines on a whiteboard: what they join, and the path they
//! take (ADR 0067).
//!
//! An end is held by an element, and follows it, or lies at a point of the
//! canvas. The path is never saved: it is worked out from the ends each
//! time, the same way on every device.

use serde::{Deserialize, Serialize};

use super::element::{ElementKind, ShapeForm, WhiteboardElement};
use super::geometry::{CanvasOffset, CanvasPoint, CanvasRect};
use crate::database::OptionColor;
use crate::ids::ElementId;

/// How far an elbow line leaves an element before its first turn.
const ELBOW_STUB: f32 = 24.0;

/// How many straight pieces a curve is drawn with.
const CURVE_PIECES: usize = 24;

/// The shortest reach of a curve's bend, so close elements still get one.
const MIN_CURVE_REACH: f32 = 36.0;

/// An arrow or a line.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Connector {
    /// Where it starts.
    pub start: ConnectorEnd,
    /// Where it goes.
    pub end: ConnectorEnd,
    /// How it goes there.
    pub route: ConnectorRoute,
    /// Whether its start has an arrowhead.
    pub start_arrow: bool,
    /// Whether its end has an arrowhead.
    pub end_arrow: bool,
    /// Its colour.
    pub color: OptionColor,
    /// The text at its middle, on one line (may be empty).
    pub label: String,
}

impl Connector {
    /// An arrow (`end_arrow`) or a plain line from `start` to `end`, with
    /// no label.
    pub fn new(
        start: ConnectorEnd,
        end: ConnectorEnd,
        route: ConnectorRoute,
        end_arrow: bool,
    ) -> Self {
        Self {
            start,
            end,
            route,
            start_arrow: false,
            end_arrow,
            color: OptionColor::Default,
            label: String::new(),
        }
    }

    /// Whether one of its ends is held by `element`.
    pub fn is_attached_to(&self, element: ElementId) -> bool {
        self.start.element() == Some(element) || self.end.element() == Some(element)
    }
}

/// One end of an arrow.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum ConnectorEnd {
    /// At a point of the canvas.
    Free(CanvasPoint),
    /// Held by an element, which it follows.
    Attached {
        /// The element.
        element: ElementId,
        /// The side it is held by; `None` picks the side facing the other
        /// end, again each time one of them moves.
        side: Option<ElementSide>,
    },
}

impl ConnectorEnd {
    /// The element holding this end, if one does.
    pub fn element(self) -> Option<ElementId> {
        match self {
            ConnectorEnd::Free(_) => None,
            ConnectorEnd::Attached { element, .. } => Some(element),
        }
    }
}

/// How an arrow goes from one end to the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ConnectorRoute {
    /// Horizontal and vertical pieces, with right angles.
    Elbow,
    /// A curve.
    Curved,
    /// Straight to the other end.
    Straight,
}

/// A side of an element, where arrows hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ElementSide {
    /// The top edge.
    Top,
    /// The right edge.
    Right,
    /// The bottom edge.
    Bottom,
    /// The left edge.
    Left,
}

impl ElementSide {
    /// Every side, clockwise from the top.
    pub const ALL: [ElementSide; 4] = [
        ElementSide::Top,
        ElementSide::Right,
        ElementSide::Bottom,
        ElementSide::Left,
    ];

    /// The direction out of the element, one canvas unit long.
    fn outwards(self) -> CanvasOffset {
        match self {
            ElementSide::Top => CanvasOffset::new(0.0, -1.0),
            ElementSide::Right => CanvasOffset::new(1.0, 0.0),
            ElementSide::Bottom => CanvasOffset::new(0.0, 1.0),
            ElementSide::Left => CanvasOffset::new(-1.0, 0.0),
        }
    }

    /// The side facing `other` from `centre`, in a frame as wide and high
    /// as `frame`: the sides are compared as if the frame were square, so a
    /// wide card doesn't always give its top.
    fn facing(frame: CanvasRect, other: CanvasPoint) -> Self {
        let away = frame.centre().offset_to(other);
        let across = away.x / frame.size.width.max(1.0);
        let down = away.y / frame.size.height.max(1.0);
        if across.abs() >= down.abs() {
            if across >= 0.0 {
                ElementSide::Right
            } else {
                ElementSide::Left
            }
        } else if down >= 0.0 {
            ElementSide::Bottom
        } else {
            ElementSide::Top
        }
    }
}

impl WhiteboardElement {
    /// Where an arrow holds on `side`: the middle of it, on the outline of
    /// a triangle rather than on its frame.
    pub fn anchor(&self, side: ElementSide) -> CanvasPoint {
        let frame = self.frame;
        let centre = frame.centre();
        let is_triangle = matches!(
            &self.kind,
            ElementKind::Shape(shape)
                if matches!(shape.form, ShapeForm::TriangleUp | ShapeForm::TriangleDown)
        );
        let inset = if is_triangle {
            frame.size.width / 4.0
        } else {
            0.0
        };
        match side {
            ElementSide::Top => CanvasPoint::new(centre.x, frame.origin.y),
            ElementSide::Right => CanvasPoint::new(frame.right() - inset, centre.y),
            ElementSide::Bottom => CanvasPoint::new(centre.x, frame.bottom()),
            ElementSide::Left => CanvasPoint::new(frame.origin.x + inset, centre.y),
        }
    }
}

/// An end of an arrow once its element was found: where it is, and the side
/// it leaves by.
#[derive(Clone, Copy, Debug, PartialEq)]
struct PlacedEnd {
    point: CanvasPoint,
    side: ElementSide,
    /// Whether an element holds it: an elbow then steps away from it
    /// before turning.
    held: bool,
}

/// An end, with the element holding it (`None` for a free end).
type FoundEnd<'board> = (ConnectorEnd, Option<&'board WhiteboardElement>);

/// The points an arrow goes through, from its start to its end; always two
/// or more. `None` if an element holding it isn't there.
///
/// `find` gives an element of the board by its id.
pub(super) fn connector_path<'board>(
    connector: &Connector,
    find: impl Fn(ElementId) -> Option<&'board WhiteboardElement>,
) -> Option<Vec<CanvasPoint>> {
    let found = |end: ConnectorEnd| -> Option<FoundEnd<'board>> {
        match end.element() {
            Some(element) => Some((end, Some(find(element)?))),
            None => Some((end, None)),
        }
    };
    let start = found(connector.start)?;
    let end = found(connector.end)?;
    let placed_start = placed_end(start, middle_of(end));
    let placed_end = placed_end(end, middle_of(start));
    let points = match connector.route {
        ConnectorRoute::Straight => vec![placed_start.point, placed_end.point],
        ConnectorRoute::Curved => curve(placed_start, placed_end),
        ConnectorRoute::Elbow => elbow(placed_start, placed_end),
    };
    Some(points)
}

/// What the other end looks at: an element's middle, or the point itself.
fn middle_of((end, element): FoundEnd<'_>) -> CanvasPoint {
    match (end, element) {
        (ConnectorEnd::Free(point), _) => point,
        (_, Some(element)) => element.frame.centre(),
        (_, None) => CanvasPoint::default(),
    }
}

/// Where `end` is, looking at `other`.
fn placed_end((end, element): FoundEnd<'_>, other: CanvasPoint) -> PlacedEnd {
    match (end, element) {
        (ConnectorEnd::Attached { side, .. }, Some(element)) => {
            let side = side.unwrap_or_else(|| ElementSide::facing(element.frame, other));
            PlacedEnd {
                point: element.anchor(side),
                side,
                held: true,
            }
        }
        _ => {
            let point = middle_of((end, element));
            let around = CanvasRect::new(point, super::geometry::CanvasSize::default());
            PlacedEnd {
                point,
                side: ElementSide::facing(around, other),
                held: false,
            }
        }
    }
}

/// A curve leaving and arriving straight out of the sides, as a chain of
/// short straight pieces.
fn curve(start: PlacedEnd, end: PlacedEnd) -> Vec<CanvasPoint> {
    let reach = (start.point.distance_to(end.point) / 2.0).max(MIN_CURVE_REACH);
    let bend = |placed: PlacedEnd| {
        let outwards = placed.side.outwards();
        placed
            .point
            .moved_by(CanvasOffset::new(outwards.x * reach, outwards.y * reach))
    };
    let (first_bend, second_bend) = (bend(start), bend(end));
    (0..=CURVE_PIECES)
        .map(|piece| {
            let share = piece as f32 / CURVE_PIECES as f32;
            let left = 1.0 - share;
            let weights = [
                left * left * left,
                3.0 * left * left * share,
                3.0 * left * share * share,
                share * share * share,
            ];
            let stops = [start.point, first_bend, second_bend, end.point];
            let mix = |axis: fn(CanvasPoint) -> f32| {
                stops
                    .iter()
                    .zip(weights)
                    .map(|(stop, weight)| axis(*stop) * weight)
                    .sum::<f32>()
            };
            CanvasPoint::new(mix(|stop| stop.x), mix(|stop| stop.y))
        })
        .collect()
}

/// Horizontal and vertical pieces from one end to the other.
fn elbow(start: PlacedEnd, end: PlacedEnd) -> Vec<CanvasPoint> {
    // A path leaving up or down is the mirror (x and y swapped) of one
    // leaving sideways: only the second is written.
    let leaves_sideways = start.side.outwards().x != 0.0;
    let mirrored = |point: CanvasPoint| {
        if leaves_sideways {
            point
        } else {
            CanvasPoint::new(point.y, point.x)
        }
    };
    let direction = |side: ElementSide| {
        let outwards = side.outwards();
        mirrored(CanvasPoint::new(outwards.x, outwards.y))
    };
    let stepped_out = |placed: PlacedEnd| {
        let point = mirrored(placed.point);
        let outwards = direction(placed.side);
        let stub = if placed.held { ELBOW_STUB } else { 0.0 };
        CanvasPoint::new(point.x + outwards.x * stub, point.y + outwards.y * stub)
    };
    let from = stepped_out(start);
    let to = stepped_out(end);
    let leaving = direction(start.side);
    let arriving = direction(end.side);

    let mut turns = vec![from];
    if arriving.x == 0.0 {
        // Sideways, then up or down: one turn. The corner must be ahead of
        // the start and outside the end's side; otherwise the other corner.
        let ahead = (to.x - from.x) * leaving.x >= 0.0;
        let outside = (from.y - to.y) * arriving.y >= 0.0;
        turns.push(if ahead && outside {
            CanvasPoint::new(to.x, from.y)
        } else {
            CanvasPoint::new(from.x, to.y)
        });
    } else if arriving.x == leaving.x {
        // Both look the same way: go around by the farthest.
        let farthest = if leaving.x > 0.0 {
            from.x.max(to.x)
        } else {
            from.x.min(to.x)
        };
        turns.push(CanvasPoint::new(farthest, from.y));
        turns.push(CanvasPoint::new(farthest, to.y));
    } else if (to.x - from.x) * leaving.x >= 0.0 {
        // Face to face: turn halfway.
        let halfway = (from.x + to.x) / 2.0;
        turns.push(CanvasPoint::new(halfway, from.y));
        turns.push(CanvasPoint::new(halfway, to.y));
    } else {
        // Back to back: pass between the two.
        let halfway = (from.y + to.y) / 2.0;
        turns.push(CanvasPoint::new(from.x, halfway));
        turns.push(CanvasPoint::new(to.x, halfway));
    }
    turns.push(to);

    let mut path = vec![start.point];
    path.extend(turns.into_iter().map(mirrored));
    path.push(end.point);
    without_useless_points(path)
}

/// `path` without the points that repeat the one before, or lie on the
/// straight line between their neighbours. Keeps the two ends.
fn without_useless_points(path: Vec<CanvasPoint>) -> Vec<CanvasPoint> {
    let mut kept: Vec<CanvasPoint> = Vec::with_capacity(path.len());
    for point in path {
        if kept.last() == Some(&point) {
            continue;
        }
        if let [.., before, last] = kept[..] {
            let same_column = before.x == last.x && last.x == point.x;
            let same_row = before.y == last.y && last.y == point.y;
            if same_column || same_row {
                kept.pop();
            }
        }
        kept.push(point);
    }
    if let [only] = kept[..] {
        kept.push(only);
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::whiteboard::{CanvasSize, Shape};

    fn square_at(x: f32, y: f32) -> WhiteboardElement {
        WhiteboardElement::new(
            ElementKind::Shape(Shape::new(ShapeForm::Rectangle)),
            CanvasRect::new(CanvasPoint::new(x, y), CanvasSize::new(100.0, 100.0)),
        )
    }

    fn held_by(element: &WhiteboardElement, side: Option<ElementSide>) -> ConnectorEnd {
        ConnectorEnd::Attached {
            element: element.id,
            side,
        }
    }

    fn path_between(
        first: &WhiteboardElement,
        second: &WhiteboardElement,
        sides: (Option<ElementSide>, Option<ElementSide>),
        route: ConnectorRoute,
    ) -> Vec<CanvasPoint> {
        let arrow = Connector::new(
            held_by(first, sides.0),
            held_by(second, sides.1),
            route,
            true,
        );
        connector_path(&arrow, |id| {
            [first, second].into_iter().find(|element| element.id == id)
        })
        .unwrap()
    }

    #[test]
    fn an_arrow_joins_the_sides_facing_each_other() {
        let left = square_at(0.0, 0.0);
        let right = square_at(300.0, 20.0);
        let path = path_between(&left, &right, (None, None), ConnectorRoute::Straight);
        assert_eq!(
            path,
            [CanvasPoint::new(100.0, 50.0), CanvasPoint::new(300.0, 70.0)]
        );
    }

    #[test]
    fn an_elbow_between_aligned_elements_is_a_straight_line() {
        let left = square_at(0.0, 0.0);
        let right = square_at(300.0, 0.0);
        let path = path_between(&left, &right, (None, None), ConnectorRoute::Elbow);
        assert_eq!(
            path,
            [CanvasPoint::new(100.0, 50.0), CanvasPoint::new(300.0, 50.0)]
        );
    }

    #[test]
    fn an_elbow_only_turns_at_right_angles_whatever_the_sides() {
        let first = square_at(0.0, 0.0);
        for (x, y) in [(300.0, 200.0), (-300.0, 200.0), (40.0, -250.0), (0.0, 0.0)] {
            let second = square_at(x, y);
            for start_side in ElementSide::ALL {
                for end_side in ElementSide::ALL {
                    let path = path_between(
                        &first,
                        &second,
                        (Some(start_side), Some(end_side)),
                        ConnectorRoute::Elbow,
                    );
                    assert_eq!(path.first(), Some(&first.anchor(start_side)));
                    assert_eq!(path.last(), Some(&second.anchor(end_side)));
                    for piece in path.windows(2) {
                        assert!(
                            piece[0].x == piece[1].x || piece[0].y == piece[1].y,
                            "{start_side:?} to {end_side:?} at {x}, {y}: {path:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_curve_starts_and_ends_on_the_elements() {
        let first = square_at(0.0, 0.0);
        let second = square_at(300.0, 300.0);
        let path = path_between(
            &first,
            &second,
            (Some(ElementSide::Bottom), Some(ElementSide::Left)),
            ConnectorRoute::Curved,
        );
        assert_eq!(path.first(), Some(&CanvasPoint::new(50.0, 100.0)));
        assert_eq!(path.last(), Some(&CanvasPoint::new(300.0, 350.0)));
        assert!(path.iter().all(|point| point.is_finite()));
    }

    #[test]
    fn an_arrow_holds_on_a_triangles_edge_not_on_its_frame() {
        let triangle = WhiteboardElement::new(
            ElementKind::Shape(Shape::new(ShapeForm::TriangleUp)),
            CanvasRect::new(CanvasPoint::default(), CanvasSize::new(100.0, 100.0)),
        );
        assert_eq!(
            triangle.anchor(ElementSide::Right),
            CanvasPoint::new(75.0, 50.0)
        );
    }

    #[test]
    fn an_arrow_with_both_ends_at_the_same_point_still_has_a_path() {
        let point = CanvasPoint::new(5.0, 5.0);
        for route in [
            ConnectorRoute::Elbow,
            ConnectorRoute::Curved,
            ConnectorRoute::Straight,
        ] {
            let arrow = Connector::new(
                ConnectorEnd::Free(point),
                ConnectorEnd::Free(point),
                route,
                true,
            );
            let path = connector_path(&arrow, |_| None).unwrap();
            assert!(path.len() >= 2 && path.iter().all(|point| point.is_finite()));
        }
    }
}
