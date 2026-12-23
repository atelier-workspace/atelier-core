//! The lines shapes and arrows are drawn with, as chains of points: the
//! apps and the exports draw the same ones.

use std::f32::consts::{FRAC_PI_2, PI, TAU};

use super::element::ShapeForm;
use super::geometry::{CanvasPoint, CanvasRect};

/// How many pieces a whole turn is drawn with: smooth up to the largest
/// zoom on an ordinary shape.
const PIECES_PER_TURN: usize = 64;

/// The radius of a rectangle's corners, in canvas units.
const CORNER_RADIUS: f32 = 12.0;

/// How far from its tip a corner of a triangle or a diamond starts to
/// turn, in canvas units.
const TIP_ROUNDING: f32 = 14.0;

/// How many pieces a round tip is drawn with.
const PIECES_PER_TIP: usize = 8;

/// The height of a cylinder's lid, as a share of its height.
const LID_SHARE: f32 = 0.2;

/// How long an arrowhead's sides are, in canvas units.
pub(super) const ARROWHEAD_LENGTH: f32 = 12.0;

/// Half the angle between an arrowhead's sides.
pub(super) const ARROWHEAD_HALF_ANGLE: f32 = PI / 6.0;

/// The lines of a shape.
#[derive(Clone, Debug, PartialEq)]
pub struct ShapeOutline {
    /// The edge, closed: its last point joins its first one. What is
    /// inside is tinted.
    pub edge: Vec<CanvasPoint>,
    /// A line drawn inside, open: the front of a cylinder's lid.
    pub inner_line: Option<Vec<CanvasPoint>>,
}

impl ShapeForm {
    /// The lines of this shape in `frame`.
    ///
    /// ```
    /// use atelier_core::{CanvasPoint, CanvasRect, CanvasSize, ShapeForm};
    ///
    /// let frame = CanvasRect::new(CanvasPoint::default(), CanvasSize::new(100.0, 80.0));
    /// let outline = ShapeForm::TriangleUp.outline(frame);
    /// // Its tips are round, and still reach the frame.
    /// assert!(outline.edge.iter().any(|point| point.y.abs() < 0.01));
    /// ```
    pub fn outline(self, frame: CanvasRect) -> ShapeOutline {
        let at = |across: f32, down: f32| {
            CanvasPoint::new(
                frame.origin.x + frame.size.width * across,
                frame.origin.y + frame.size.height * down,
            )
        };
        let shortest = frame.size.width.min(frame.size.height);
        let edge = match self {
            ShapeForm::Rectangle | ShapeForm::StickyNote => {
                rounded_rectangle(frame, CORNER_RADIUS.min(shortest / 2.0))
            }
            ShapeForm::Pill => rounded_rectangle(frame, shortest / 2.0),
            ShapeForm::Ellipse => arc(
                frame.centre(),
                frame.size.width / 2.0,
                frame.size.height / 2.0,
                0.0,
                TAU * (1.0 - 1.0 / PIECES_PER_TURN as f32),
            ),
            ShapeForm::Diamond => rounded_polygon(
                frame,
                &[at(0.5, 0.0), at(1.0, 0.5), at(0.5, 1.0), at(0.0, 0.5)],
            ),
            ShapeForm::TriangleUp => {
                rounded_polygon(frame, &[at(0.5, 0.0), at(1.0, 1.0), at(0.0, 1.0)])
            }
            ShapeForm::TriangleDown => {
                rounded_polygon(frame, &[at(0.0, 0.0), at(1.0, 0.0), at(0.5, 1.0)])
            }
            ShapeForm::Cylinder => {
                let (across, down) = (frame.size.width / 2.0, frame.size.height * LID_SHARE / 2.0);
                let mut edge = arc(at(0.5, LID_SHARE / 2.0), across, down, PI, TAU);
                edge.extend(arc(at(0.5, 1.0 - LID_SHARE / 2.0), across, down, 0.0, PI));
                edge
            }
        };
        let inner_line = (self == ShapeForm::Cylinder).then(|| {
            arc(
                at(0.5, LID_SHARE / 2.0),
                frame.size.width / 2.0,
                frame.size.height * LID_SHARE / 2.0,
                0.0,
                PI,
            )
        });
        ShapeOutline { edge, inner_line }
    }
}

/// The points of an ellipse's edge from angle `start` to `end`, both
/// included; angles turn clockwise from the right.
fn arc(centre: CanvasPoint, across: f32, down: f32, start: f32, end: f32) -> Vec<CanvasPoint> {
    let pieces = (((end - start) / TAU * PIECES_PER_TURN as f32).round() as usize).max(1);
    (0..=pieces)
        .map(|piece| {
            let angle = start + (end - start) * piece as f32 / pieces as f32;
            CanvasPoint::new(
                centre.x + across * angle.cos(),
                centre.y + down * angle.sin(),
            )
        })
        .collect()
}

/// A rectangle whose corners are quarters of a circle.
fn rounded_rectangle(frame: CanvasRect, radius: f32) -> Vec<CanvasPoint> {
    let (left, top) = (frame.origin.x + radius, frame.origin.y + radius);
    let (right, bottom) = (frame.right() - radius, frame.bottom() - radius);
    [
        (CanvasPoint::new(left, top), PI),
        (CanvasPoint::new(right, top), PI + FRAC_PI_2),
        (CanvasPoint::new(right, bottom), 0.0),
        (CanvasPoint::new(left, bottom), FRAC_PI_2),
    ]
    .into_iter()
    .flat_map(|(centre, start)| arc(centre, radius, radius, start, start + FRAC_PI_2))
    .collect()
}

/// The shape through `tips`, its tips made round, filling `frame`: an arrow
/// held by a tip still touches it.
fn rounded_polygon(frame: CanvasRect, tips: &[CanvasPoint]) -> Vec<CanvasPoint> {
    let between = |from: CanvasPoint, to: CanvasPoint, share: f32| {
        CanvasPoint::new(
            from.x + (to.x - from.x) * share,
            from.y + (to.y - from.y) * share,
        )
    };
    let toward = |tip: CanvasPoint, next: CanvasPoint| {
        let length = tip.distance_to(next).max(f32::EPSILON);
        // Two round tips never meet past the middle of a side.
        between(tip, next, (TIP_ROUNDING / length).min(0.5))
    };
    let count = tips.len();
    let edge: Vec<CanvasPoint> = (0..count)
        .flat_map(|index| {
            let tip = tips[index];
            let start = toward(tip, tips[(index + count - 1) % count]);
            let end = toward(tip, tips[(index + 1) % count]);
            // A curve from one side to the other, drawn to the tip.
            (0..=PIECES_PER_TIP).map(move |piece| {
                let share = piece as f32 / PIECES_PER_TIP as f32;
                between(between(start, tip, share), between(tip, end, share), share)
            })
        })
        .collect();
    // Round tips are shorter: what is left is stretched back to the frame.
    let Some(covered) = CanvasRect::around(edge.iter().copied()) else {
        return edge;
    };
    let across = frame.size.width / covered.size.width.max(f32::EPSILON);
    let down = frame.size.height / covered.size.height.max(f32::EPSILON);
    edge.into_iter()
        .map(|point| {
            CanvasPoint::new(
                frame.origin.x + (point.x - covered.origin.x) * across,
                frame.origin.y + (point.y - covered.origin.y) * down,
            )
        })
        .collect()
}

/// The arrowhead at the last point of `path`: one side, the tip, the other
/// side. To draw the one at its start, give the path backwards. `None` for
/// a path that goes nowhere.
///
/// ```
/// use atelier_core::{CanvasPoint, arrowhead};
///
/// let path = [CanvasPoint::new(0.0, 0.0), CanvasPoint::new(100.0, 0.0)];
/// let [side, tip, other_side] = arrowhead(&path).unwrap();
/// assert_eq!(tip, CanvasPoint::new(100.0, 0.0));
/// assert!(side.x < 100.0 && (side.y + other_side.y).abs() < 0.01);
/// ```
pub fn arrowhead(path: &[CanvasPoint]) -> Option<[CanvasPoint; 3]> {
    let tip = *path.last()?;
    // The direction comes from a little way back: the last piece of a curve
    // is too short to tell.
    let behind = path
        .iter()
        .rev()
        .find(|point| point.distance_to(tip) >= ARROWHEAD_LENGTH / 2.0)
        .or_else(|| path.iter().find(|point| **point != tip))?;
    let backwards = tip.offset_to(*behind);
    let angle = backwards.y.atan2(backwards.x);
    let side = |angle: f32| {
        CanvasPoint::new(
            tip.x + ARROWHEAD_LENGTH * angle.cos(),
            tip.y + ARROWHEAD_LENGTH * angle.sin(),
        )
    };
    Some([
        side(angle + ARROWHEAD_HALF_ANGLE),
        tip,
        side(angle - ARROWHEAD_HALF_ANGLE),
    ])
}

/// The middle of `path`, along its length: where an arrow's label goes.
pub fn path_middle(path: &[CanvasPoint]) -> Option<CanvasPoint> {
    let length: f32 = path
        .windows(2)
        .map(|piece| piece[0].distance_to(piece[1]))
        .sum();
    let mut left = length / 2.0;
    for piece in path.windows(2) {
        let piece_length = piece[0].distance_to(piece[1]);
        if piece_length > 0.0 && piece_length >= left {
            let way = piece[0].offset_to(piece[1]);
            let share = left / piece_length;
            return Some(CanvasPoint::new(
                piece[0].x + way.x * share,
                piece[0].y + way.y * share,
            ));
        }
        left -= piece_length;
    }
    path.first().copied()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::whiteboard::CanvasSize;

    #[test]
    fn every_shape_stays_in_its_frame_and_fills_it() {
        for size in [CanvasSize::new(100.0, 60.0), CanvasSize::new(4.0, 200.0)] {
            let frame = CanvasRect::new(CanvasPoint::new(-20.0, 10.0), size);
            for form in ShapeForm::ALL {
                let outline = form.outline(frame);
                let covered = CanvasRect::around(outline.edge.iter().copied()).unwrap();
                let close = |first: f32, second: f32| (first - second).abs() < 0.1;
                assert!(
                    close(covered.origin.x, frame.origin.x)
                        && close(covered.origin.y, frame.origin.y)
                        && close(covered.right(), frame.right())
                        && close(covered.bottom(), frame.bottom()),
                    "{form:?}: {covered:?}"
                );
            }
        }
    }

    #[test]
    fn a_tip_is_round_and_still_where_arrows_hold() {
        let frame = CanvasRect::new(CanvasPoint::default(), CanvasSize::new(144.0, 144.0));
        let edge = ShapeForm::Diamond.outline(frame).edge;
        let top = CanvasPoint::new(72.0, 0.0);
        assert!(edge.iter().any(|point| point.distance_to(top) < 0.01));
        // Just beside the tip, a sharp one would already be going down.
        let beside = edge
            .iter()
            .filter(|point| (point.x - 72.0).abs() < 4.0 && point.y < 72.0)
            .map(|point| point.y)
            .fold(0.0, f32::max);
        assert!(beside < 2.0, "{beside}");
    }

    #[test]
    fn the_middle_of_a_path_is_halfway_along_it() {
        let path = [
            CanvasPoint::new(0.0, 0.0),
            CanvasPoint::new(10.0, 0.0),
            CanvasPoint::new(10.0, 30.0),
        ];
        assert_eq!(path_middle(&path), Some(CanvasPoint::new(10.0, 10.0)));
        assert_eq!(path_middle(&path[..1]), Some(path[0]));
        assert_eq!(path_middle(&[]), None);
    }

    #[test]
    fn a_path_that_goes_nowhere_has_no_arrowhead() {
        let point = CanvasPoint::new(5.0, 5.0);
        assert_eq!(arrowhead(&[point, point]), None);
    }
}
