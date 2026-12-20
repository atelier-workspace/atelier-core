//! Cleaning up a stroke drawn by hand that is not a closed shape: the
//! iPad's "hold the pen at the end" on a line, a wave or an arrow
//! (ADR 0094).
//!
//! [`classify_stroke`] says what an open drawing stands for. Closed
//! drawings are [`recognise_shape`](super::recognise_shape)'s business and
//! are tried first. What is not recognised is [`StrokeKind::Other`] and is
//! never changed: a word must never turn into a line.

use super::geometry::CanvasPoint;

/// What an open drawing stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StrokeKind {
    /// A straight or gently curved line.
    Line,
    /// A word, a scribble, anything unsure: left as drawn.
    Other,
}

/// The fewest points a stroke needs to be classified.
const FEWEST_POINTS: usize = 6;

/// The shortest line, end to end, in canvas units.
const SHORTEST_LINE: f32 = 32.0;

/// How far the pen may run past either end of the line, or back, as a
/// share of the line's length: a stroke that doubles back is not a line.
const MOST_OVERRUN: f32 = 0.06;

/// How far a line may bow away from the straight one between its ends, as
/// a share of its length.
const MOST_BOW: f32 = 0.3;

/// How far, at most, the stroke may stray from a steady bow, as a share of
/// the line's length: more is a wobble, a hook or a wave.
const MOST_WOBBLE: f32 = 0.045;

/// What the drawing through `points` stands for: a line when it runs
/// steadily from one end to the other, straight or in one gentle bow;
/// otherwise [`StrokeKind::Other`].
///
/// ```
/// use atelier_core::{CanvasPoint, StrokeKind, classify_stroke};
///
/// let line: Vec<CanvasPoint> = (0..20)
///     .map(|step| CanvasPoint::new(step as f32 * 15.0, step as f32 * 2.0))
///     .collect();
/// assert_eq!(classify_stroke(&line), StrokeKind::Line);
/// ```
pub fn classify_stroke(points: &[CanvasPoint]) -> StrokeKind {
    if points.len() < FEWEST_POINTS || points.iter().any(|point| !point.is_finite()) {
        return StrokeKind::Other;
    }
    match LineFit::of(points) {
        Some(fit) if fit.is_steady() => StrokeKind::Line,
        _ => StrokeKind::Other,
    }
}

/// How a stroke sits against the straight line between its two ends: each
/// point as a share along it and a distance across it, and the steady bow
/// that fits those distances best.
struct LineFit {
    /// The distance between the two ends.
    length: f32,
    /// Each point's share of the way along (0 at the start, 1 at the end).
    along: Vec<f32>,
    /// Each point's distance from the straight line, signed.
    across: Vec<f32>,
    /// The height of the bow that fits best, signed.
    bow: f32,
}

impl LineFit {
    /// The fit of `points`, or `None` when the ends are too close.
    fn of(points: &[CanvasPoint]) -> Option<Self> {
        let (start, end) = (*points.first()?, *points.last()?);
        let length = start.distance_to(end);
        if length < SHORTEST_LINE {
            return None;
        }
        let (direction_x, direction_y) = ((end.x - start.x) / length, (end.y - start.y) / length);
        let (along, across): (Vec<f32>, Vec<f32>) = points
            .iter()
            .map(|point| {
                let (dx, dy) = (point.x - start.x, point.y - start.y);
                (
                    (dx * direction_x + dy * direction_y) / length,
                    -dx * direction_y + dy * direction_x,
                )
            })
            .unzip();
        // The parabola 4·h·t·(1-t) through both ends, fitted by least
        // squares to the distances across.
        let (mut weighted, mut squares) = (0.0, 0.0);
        for (share, distance) in along.iter().zip(&across) {
            let profile = 4.0 * share.clamp(0.0, 1.0) * (1.0 - share.clamp(0.0, 1.0));
            weighted += distance * profile;
            squares += profile * profile;
        }
        let bow = if squares > 0.0 {
            weighted / squares
        } else {
            0.0
        };
        Some(Self {
            length,
            along,
            across,
            bow,
        })
    }

    /// Whether the stroke goes one way along the line, with a bow within
    /// bounds and no wobble past the tolerance.
    fn is_steady(&self) -> bool {
        if self.bow.abs() > MOST_BOW * self.length {
            return false;
        }
        // The pen moves on, never back by more than the overrun.
        let mut furthest = f32::NEG_INFINITY;
        for share in &self.along {
            if *share < -MOST_OVERRUN
                || *share > 1.0 + MOST_OVERRUN
                || *share < furthest - MOST_OVERRUN
            {
                return false;
            }
            furthest = furthest.max(*share);
        }
        self.along
            .iter()
            .zip(&self.across)
            .all(|(share, distance)| {
                let profile = 4.0 * share.clamp(0.0, 1.0) * (1.0 - share.clamp(0.0, 1.0));
                (distance - self.bow * profile).abs() <= MOST_WOBBLE * self.length
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// `count` points along the line `shape(t)`, t from 0 to 1.
    fn along(count: usize, shape: impl Fn(f32) -> (f32, f32)) -> Vec<CanvasPoint> {
        (0..count)
            .map(|index| {
                let (x, y) = shape(index as f32 / (count - 1) as f32);
                CanvasPoint::new(x, y)
            })
            .collect()
    }

    #[test]
    fn a_steady_straight_stroke_is_a_line() {
        let drawn = along(40, |t| {
            (50.0 + 300.0 * t, 80.0 + 12.0 * t + (t * 40.0).sin())
        });
        assert_eq!(classify_stroke(&drawn), StrokeKind::Line);
    }

    #[test]
    fn a_gently_curved_long_stroke_is_a_line() {
        let drawn = along(40, |t| (300.0 * t, 40.0 * 4.0 * t * (1.0 - t)));
        assert_eq!(classify_stroke(&drawn), StrokeKind::Line);
    }

    #[test]
    fn a_stroke_drawn_in_either_direction_is_a_line() {
        let mut drawn = along(30, |t| (300.0 * t, 20.0 * t));
        drawn.reverse();
        assert_eq!(classify_stroke(&drawn), StrokeKind::Line);
    }

    #[test]
    fn a_short_stroke_is_other() {
        let drawn = along(10, |t| (6.0 * t, 0.0));
        assert_eq!(classify_stroke(&drawn), StrokeKind::Other);
    }

    #[test]
    fn a_stroke_with_few_points_is_other() {
        let drawn = along(3, |t| (300.0 * t, 0.0));
        assert_eq!(classify_stroke(&drawn), StrokeKind::Other);
    }

    #[test]
    fn a_stroke_with_a_hook_is_other() {
        // A straight run, then a sharp turn back: a letter, not a line.
        let drawn = along(40, |t| {
            if t < 0.7 {
                (300.0 * t / 0.7, 0.0)
            } else {
                (300.0 - 150.0 * (t - 0.7) / 0.3, 80.0 * (t - 0.7) / 0.3)
            }
        });
        assert_eq!(classify_stroke(&drawn), StrokeKind::Other);
    }

    #[test]
    fn a_scribble_is_other() {
        let drawn = along(60, |t| (200.0 * t, 60.0 * (t * 37.0).sin()));
        assert_eq!(classify_stroke(&drawn), StrokeKind::Other);
    }

    #[test]
    fn a_stroke_that_comes_back_on_itself_is_other() {
        let drawn = along(40, |t| (300.0 * (1.0 - (2.0 * t - 1.0).abs()), 0.0));
        assert_eq!(classify_stroke(&drawn), StrokeKind::Other);
    }

    #[test]
    fn a_stroke_with_a_point_that_is_not_finite_is_other() {
        let mut drawn = along(30, |t| (300.0 * t, 0.0));
        drawn[5] = CanvasPoint::new(f32::NAN, 0.0);
        assert_eq!(classify_stroke(&drawn), StrokeKind::Other);
    }

    proptest! {
        #[test]
        fn a_noisy_straight_stroke_is_a_line_whatever_its_place_angle_and_size(
            length in 60.0f32..800.0,
            angle in 0.0f32..std::f32::consts::TAU,
            centre in (-1000.0f32..1000.0, -1000.0f32..1000.0),
            noise in proptest::collection::vec(-0.015f32..0.015, 40),
        ) {
            let (cos, sin) = (angle.cos(), angle.sin());
            let drawn: Vec<CanvasPoint> = noise.iter().enumerate().map(|(index, wobble)| {
                let along = (index as f32 / 39.0 - 0.5) * length;
                let across = wobble * length;
                CanvasPoint::new(centre.0 + along * cos - across * sin, centre.1 + along * sin + across * cos)
            }).collect();
            prop_assert_eq!(classify_stroke(&drawn), StrokeKind::Line);
        }

        #[test]
        fn classifying_never_panics(
            points in proptest::collection::vec((-1.0e6f32..1.0e6, -1.0e6f32..1.0e6), 0..200),
        ) {
            let drawn: Vec<CanvasPoint> = points.iter().map(|(x, y)| CanvasPoint::new(*x, *y)).collect();
            let _ = classify_stroke(&drawn);
        }
    }
}
