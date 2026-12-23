//! Arrows and lines on a whiteboard: what they join, and the path they
//! take (ADR 0067).
//!
//! An end is held by an element or a stroke, and follows it, or lies at a
//! point of the canvas (what holds, and what doesn't: see `holding`). The
//! path is never saved: it is worked out from the ends each time, the same
//! way on every device.

use serde::{Deserialize, Serialize};

use super::element::{ElementKind, ShapeForm, WhiteboardElement};
use super::geometry::{CanvasOffset, CanvasPoint, CanvasRect};
use super::outline::{ARROWHEAD_HALF_ANGLE, ARROWHEAD_LENGTH};
use super::strokes::Stroke;
use crate::block::BlockFont;
use crate::database::OptionColor;
use crate::ids::ElementId;

/// How far an elbow line leaves an element before its first turn.
const ELBOW_STUB: f32 = 24.0;

/// How round the corners of an elbow line are: the radius of each, shorter
/// between two close turns.
const ELBOW_CORNER_RADIUS: f32 = 12.0;

/// How far the end of an arrow stays from the edge of what holds it: half
/// of the arrow's thickness, half of the edge's, and a hair between them.
const HELD_GAP: f32 = 2.0;

/// The farthest an end is ever kept from its anchor, for an arrow that
/// skims an edge.
const MAX_HELD_GAP: f32 = 16.0;

/// How many straight pieces a round corner is drawn with.
const CORNER_PIECES: usize = 6;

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
    /// The font of that text: one of the blocks' fonts.
    pub font: BlockFont,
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
            font: BlockFont::Sans,
        }
    }

    /// Whether one of its ends is held by `element` (or by the stroke of
    /// that id).
    pub fn is_attached_to(&self, element: ElementId) -> bool {
        self.start.element() == Some(element) || self.end.element() == Some(element)
    }
}

/// One end of an arrow.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum ConnectorEnd {
    /// At a point of the canvas.
    Free(CanvasPoint),
    /// Held by an element or a stroke, which it follows.
    Attached {
        /// The element, or the stroke: they share the same ids.
        element: ElementId,
        /// The side it is held by; `None` picks the side facing the other
        /// end, again each time one of them moves.
        side: Option<ElementSide>,
    },
}

impl ConnectorEnd {
    /// The element or the stroke holding this end, if one does.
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
    /// Horizontal and vertical pieces, with round corners.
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

    /// The side across the element from this one.
    pub fn opposite(self) -> ElementSide {
        match self {
            ElementSide::Top => ElementSide::Bottom,
            ElementSide::Right => ElementSide::Left,
            ElementSide::Bottom => ElementSide::Top,
            ElementSide::Left => ElementSide::Right,
        }
    }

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
        Holder::from(self).anchor(side)
    }
}

/// What an arrow's path needs to know of the element or the stroke holding
/// one of its ends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Holder {
    /// An element's frame, or the rectangle a stroke covers.
    pub(super) frame: CanvasRect,
    /// How far inside the frame its left and right anchors are.
    side_inset: f32,
    /// How much its left and right edges lean at their anchors: how far
    /// down they face, for one unit outwards (a triangle's; 0 for upright
    /// edges).
    side_lean: f32,
    /// How far out of its left and right anchors those edges are drawn: a
    /// triangle's tips are round, which widens its sides a little.
    side_bulge: f32,
}

impl Holder {
    /// The direction the edge faces at the anchor of `side`, one unit long.
    fn faces(self, side: ElementSide) -> CanvasOffset {
        let outwards = side.outwards();
        if outwards.x == 0.0 {
            return outwards;
        }
        let length = self.side_lean.hypot(1.0);
        CanvasOffset::new(outwards.x / length, self.side_lean / length)
    }

    /// Where the drawing of an arrow ends on `side` when it comes from the
    /// direction `towards`: straight out of the anchor, far enough for its
    /// thickness, and the sides of its head when it `has_head`, to stay
    /// outside of the edge.
    fn tip(self, side: ElementSide, towards: CanvasOffset, has_head: bool) -> CanvasPoint {
        let faces = self.faces(side);
        let length = towards.x.hypot(towards.y).max(f32::EPSILON);
        let straightness = (towards.x * faces.x + towards.y * faces.y) / length;
        // The angle between the arrow and the way the edge faces: past
        // a right angle less the head's, one side of the head would go in.
        let angle = straightness.clamp(0.0, 1.0).acos();
        let past = angle + ARROWHEAD_HALF_ANGLE - std::f32::consts::FRAC_PI_2;
        let head_depth = if has_head {
            ARROWHEAD_LENGTH * past.max(0.0).sin()
        } else {
            0.0
        };
        let outwards = side.outwards();
        let share = outwards.x * faces.x + outwards.y * faces.y;
        let bulge = if outwards.x == 0.0 {
            0.0
        } else {
            self.side_bulge
        };
        let gap = ((HELD_GAP + head_depth) / share).min(MAX_HELD_GAP) + bulge;
        self.anchor(side)
            .moved_by(CanvasOffset::new(outwards.x * gap, outwards.y * gap))
    }

    /// Where an arrow holds on `side` (see [`WhiteboardElement::anchor`]).
    pub(super) fn anchor(self, side: ElementSide) -> CanvasPoint {
        let frame = self.frame;
        let centre = frame.centre();
        match side {
            ElementSide::Top => CanvasPoint::new(centre.x, frame.origin.y),
            ElementSide::Right => CanvasPoint::new(frame.right() - self.side_inset, centre.y),
            ElementSide::Bottom => CanvasPoint::new(centre.x, frame.bottom()),
            ElementSide::Left => CanvasPoint::new(frame.origin.x + self.side_inset, centre.y),
        }
    }
}

/// The farthest right the closed outline `edge` goes at the height `y`.
fn rightmost_at(edge: &[CanvasPoint], y: f32) -> Option<f32> {
    edge.iter()
        .zip(edge.iter().cycle().skip(1))
        .filter(|(from, to)| (from.y <= y) != (to.y <= y))
        .map(|(from, to)| from.x + (to.x - from.x) * (y - from.y) / (to.y - from.y))
        .max_by(f32::total_cmp)
}

impl From<&WhiteboardElement> for Holder {
    fn from(element: &WhiteboardElement) -> Self {
        let frame = element.frame;
        let upright = Self {
            frame,
            side_inset: 0.0,
            side_lean: 0.0,
            side_bulge: 0.0,
        };
        let ElementKind::Shape(shape) = &element.kind else {
            return upright;
        };
        if !matches!(shape.form, ShapeForm::TriangleUp | ShapeForm::TriangleDown) {
            return upright;
        }
        let side_inset = frame.size.width / 4.0;
        // The edge as it is drawn, a unit above and under the anchor.
        let edge = shape.form.outline(frame).edge;
        let middle = frame.centre();
        let (Some(above), Some(under)) = (
            rightmost_at(&edge, middle.y - 1.0),
            rightmost_at(&edge, middle.y + 1.0),
        ) else {
            return Self {
                side_inset,
                ..upright
            };
        };
        Self {
            side_inset,
            side_lean: (above - under) / 2.0,
            side_bulge: ((above + under) / 2.0 - frame.right() + side_inset).max(0.0),
            ..upright
        }
    }
}

impl From<&Stroke> for Holder {
    fn from(stroke: &Stroke) -> Self {
        Self {
            frame: stroke.bounds(),
            side_inset: 0.0,
            side_lean: 0.0,
            side_bulge: 0.0,
        }
    }
}

/// An end of an arrow once its holder was found: where it is, and the side
/// it leaves by.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PlacedEnd {
    point: CanvasPoint,
    pub(super) side: ElementSide,
    /// Whether something holds it: an elbow then steps away from it before
    /// turning.
    held: bool,
}

/// An end, with what holds it (`None` for a free end).
type FoundEnd = (ConnectorEnd, Option<Holder>);

/// Which points an arrow's path joins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PathEnds {
    /// The anchors of what holds it: where the arrow is.
    Anchors,
    /// Just outside of them, so that the arrow's thickness and its heads
    /// never go into what holds it: how it is drawn.
    Drawn,
}

/// The points an arrow goes through, from its start to its end; always two
/// or more. `None` if what holds it isn't there.
///
/// `find` gives what an end can be held by, by its id.
pub(super) fn connector_path(
    connector: &Connector,
    ends: PathEnds,
    find: impl Fn(ElementId) -> Option<Holder>,
) -> Option<Vec<CanvasPoint>> {
    let (mut start, mut end) = placed_ends(connector, &find)?;
    if ends == PathEnds::Drawn {
        let stopped = |own: ConnectorEnd, placed: PlacedEnd, other: PlacedEnd, has_head: bool| {
            let Some(holder) = own.element().and_then(&find) else {
                return placed;
            };
            // Only a straight arrow comes from the other end: the others
            // leave and arrive straight out of the side.
            let towards = match connector.route {
                ConnectorRoute::Straight => placed.point.offset_to(other.point),
                ConnectorRoute::Curved | ConnectorRoute::Elbow => placed.side.outwards(),
            };
            PlacedEnd {
                point: holder.tip(placed.side, towards, has_head),
                ..placed
            }
        };
        (start, end) = (
            stopped(connector.start, start, end, connector.start_arrow),
            stopped(connector.end, end, start, connector.end_arrow),
        );
    }
    Some(match connector.route {
        ConnectorRoute::Straight => vec![start.point, end.point],
        ConnectorRoute::Curved => curve(start, end),
        ConnectorRoute::Elbow => with_round_corners(&elbow(start, end)),
    })
}

/// Where the two ends of an arrow are. `None` if what holds one isn't
/// there.
pub(super) fn placed_ends(
    connector: &Connector,
    find: impl Fn(ElementId) -> Option<Holder>,
) -> Option<(PlacedEnd, PlacedEnd)> {
    let found = |end: ConnectorEnd| -> Option<FoundEnd> {
        match end.element() {
            Some(holder) => Some((end, Some(find(holder)?))),
            None => Some((end, None)),
        }
    };
    let start = found(connector.start)?;
    let end = found(connector.end)?;
    Some((
        placed_end(start, middle_of(end)),
        placed_end(end, middle_of(start)),
    ))
}

/// What the other end looks at: its holder's middle, or the point itself.
fn middle_of((end, holder): FoundEnd) -> CanvasPoint {
    match (end, holder) {
        (ConnectorEnd::Free(point), _) => point,
        (_, Some(holder)) => holder.frame.centre(),
        (_, None) => CanvasPoint::default(),
    }
}

/// Where `end` is, looking at `other`.
fn placed_end((end, holder): FoundEnd, other: CanvasPoint) -> PlacedEnd {
    match (end, holder) {
        (ConnectorEnd::Attached { side, .. }, Some(holder)) => {
            let side = side.unwrap_or_else(|| ElementSide::facing(holder.frame, other));
            PlacedEnd {
                point: holder.anchor(side),
                side,
                held: true,
            }
        }
        _ => {
            let point = middle_of((end, holder));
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

/// `path` with each turn rounded by [`ELBOW_CORNER_RADIUS`], or by half of
/// its shortest side when the turns are closer. Keeps the two ends.
fn with_round_corners(path: &[CanvasPoint]) -> Vec<CanvasPoint> {
    let mut rounded: Vec<CanvasPoint> = path.first().copied().into_iter().collect();
    for corner in path.windows(3) {
        let [before, turn, after] = [corner[0], corner[1], corner[2]];
        let (arriving, leaving) = (before.distance_to(turn), turn.distance_to(after));
        let radius = ELBOW_CORNER_RADIUS.min(arriving / 2.0).min(leaving / 2.0);
        if radius <= 0.0 {
            rounded.push(turn);
            continue;
        }
        let toward = |other: CanvasPoint, length: f32| {
            let offset = turn.offset_to(other);
            turn.moved_by(CanvasOffset::new(
                offset.x * radius / length,
                offset.y * radius / length,
            ))
        };
        let (from, to) = (toward(before, arriving), toward(after, leaving));
        // A curve bending at the turn, close enough to a quarter circle.
        rounded.extend((0..=CORNER_PIECES).map(|piece| {
            let share = piece as f32 / CORNER_PIECES as f32;
            let left = 1.0 - share;
            let mix = |from: f32, turn: f32, to: f32| {
                left * left * from + 2.0 * left * share * turn + share * share * to
            };
            CanvasPoint::new(mix(from.x, turn.x, to.x), mix(from.y, turn.y, to.y))
        }));
    }
    rounded.extend(path.last());
    rounded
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
    use crate::whiteboard::{CanvasSize, Shape, arrowhead};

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

    fn routed_between(
        first: &WhiteboardElement,
        second: &WhiteboardElement,
        sides: (Option<ElementSide>, Option<ElementSide>),
        route: ConnectorRoute,
        ends: PathEnds,
    ) -> Vec<CanvasPoint> {
        let arrow = Connector::new(
            held_by(first, sides.0),
            held_by(second, sides.1),
            route,
            true,
        );
        connector_path(&arrow, ends, |id| {
            [first, second]
                .into_iter()
                .find(|element| element.id == id)
                .map(Holder::from)
        })
        .unwrap()
    }

    fn path_between(
        first: &WhiteboardElement,
        second: &WhiteboardElement,
        sides: (Option<ElementSide>, Option<ElementSide>),
        route: ConnectorRoute,
    ) -> Vec<CanvasPoint> {
        routed_between(first, second, sides, route, PathEnds::Anchors)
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
                    let arrow = Connector::new(
                        held_by(&first, Some(start_side)),
                        held_by(&second, Some(end_side)),
                        ConnectorRoute::Elbow,
                        true,
                    );
                    let (start, end) = placed_ends(&arrow, |id| {
                        [&first, &second]
                            .into_iter()
                            .find(|element| element.id == id)
                            .map(Holder::from)
                    })
                    .unwrap();
                    let path = elbow(start, end);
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
    fn the_turns_of_an_elbow_are_round() {
        let first = square_at(0.0, 0.0);
        let second = square_at(300.0, 200.0);
        let path = path_between(&first, &second, (None, None), ConnectorRoute::Elbow);
        assert_eq!(path.first(), Some(&CanvasPoint::new(100.0, 50.0)));
        assert_eq!(path.last(), Some(&CanvasPoint::new(300.0, 250.0)));
        assert!(
            !path.contains(&CanvasPoint::new(200.0, 50.0)),
            "the line passes inside of its turn"
        );
        // It leaves the straight line one radius before the turn.
        assert!(path.contains(&CanvasPoint::new(200.0 - ELBOW_CORNER_RADIUS, 50.0)));
        assert!(path.contains(&CanvasPoint::new(200.0, 50.0 + ELBOW_CORNER_RADIUS)));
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

    /// Whether `point` is inside of `edge`, a closed convex outline, or less
    /// than `margin` out of it.
    fn is_inside(edge: &[CanvasPoint], point: CanvasPoint, margin: f32) -> bool {
        let middle = edge.iter().fold(CanvasPoint::default(), |sum, corner| {
            CanvasPoint::new(sum.x + corner.x, sum.y + corner.y)
        });
        let count = edge.len() as f32;
        let middle = CanvasPoint::new(middle.x / count, middle.y / count);
        edge.iter().enumerate().all(|(index, &from)| {
            let along = from.offset_to(edge[(index + 1) % edge.len()]);
            let length = along.x.hypot(along.y);
            if length < 1e-3 {
                return true;
            }
            let across = |to: CanvasPoint| {
                let way = from.offset_to(to);
                (along.x * way.y - along.y * way.x) / length
            };
            across(point) * across(middle).signum() > -margin
        })
    }

    #[test]
    fn the_head_of_an_arrow_never_goes_into_the_shape_holding_it() {
        // Half of the arrow's thickness and half of the edge's.
        const INK: f32 = 1.7;
        for form in [
            ShapeForm::Rectangle,
            ShapeForm::Ellipse,
            ShapeForm::Diamond,
            ShapeForm::Pill,
            ShapeForm::TriangleUp,
            ShapeForm::TriangleDown,
        ] {
            for size in [CanvasSize::new(100.0, 100.0), CanvasSize::new(260.0, 80.0)] {
                let frame = CanvasRect::new(CanvasPoint::default(), size);
                let shape = WhiteboardElement::new(ElementKind::Shape(Shape::new(form)), frame);
                let edge = form.outline(frame).edge;
                for step in 0..36 {
                    let angle = (step as f32 * 10.0).to_radians();
                    let from = square_at(
                        frame.centre().x + 600.0 * angle.cos() - 50.0,
                        frame.centre().y + 600.0 * angle.sin() - 50.0,
                    );
                    for route in [
                        ConnectorRoute::Elbow,
                        ConnectorRoute::Curved,
                        ConnectorRoute::Straight,
                    ] {
                        let path =
                            routed_between(&from, &shape, (None, None), route, PathEnds::Drawn);
                        for point in arrowhead(&path).unwrap() {
                            assert!(
                                !is_inside(&edge, point, INK),
                                "{form:?} {size:?} {route:?} from {step}: {point:?}"
                            );
                        }
                    }
                }
            }
        }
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
            let path = connector_path(&arrow, PathEnds::Drawn, |_| None).unwrap();
            assert!(path.len() >= 2 && path.iter().all(|point| point.is_finite()));
        }
    }
}
