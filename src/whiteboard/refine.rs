//! Cleaning up a stroke drawn by hand that is not a closed shape: the
//! iPad's "hold the pen at the end" on a line, a wave or an arrow
//! (ADR 0094).
//!
//! [`classify_stroke`] says what an open drawing stands for. Closed
//! drawings are [`recognise_shape`](super::recognise_shape)'s business and
//! are tried first. What is not recognised is [`StrokeKind::Other`] and is
//! never changed: a word must never turn into a line.

mod arrow;
#[cfg(test)]
mod drawn_by_hand;
mod wave;

use super::geometry::CanvasPoint;

pub use arrow::ArrowHead;
use arrow::fit_arrow;
use wave::fit_wave;
pub use wave::{Wave, wave_path};

/// What an open drawing stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StrokeKind {
    /// A straight or gently curved line.
    Line,
    /// A wavy line with regular bumps.
    Wave,
    /// A shaft with a head, open or filled.
    Arrow,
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

/// What the drawing through `points` stands for: a wave when it has at
/// least three bumps of similar size; a line when it runs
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
    // A wave first: its rules are the stricter ones.
    if fit_wave(points).is_some() {
        return StrokeKind::Wave;
    }
    if fit_arrow(points).is_some() {
        return StrokeKind::Arrow;
    }
    match LineFit::of(points) {
        Some(fit) if fit.is_steady() => StrokeKind::Line,
        _ => StrokeKind::Other,
    }
}

/// How far apart the points of a refined stroke are, in canvas units: close
/// enough for an inking engine to keep the line smooth.
const REFINED_SPACING: f32 = 2.0;

/// A bow smaller than this share of a line's length is not meant: the
/// line is made straight.
const STRAIGHT_BELOW: f32 = 0.02;

/// A stroke cleaned up: what it was taken for, and the clean line.
#[derive(Clone, Debug, PartialEq)]
pub struct RefinedStroke {
    /// What the drawing was taken for.
    pub kind: StrokeKind,
    /// The clean line, from where the pen started to where it ended, a
    /// point about every 2 units.
    pub path: Vec<CanvasPoint>,
    /// The wave's measures, to change them while the pen is held; `None`
    /// for another kind.
    pub wave: Option<Wave>,
    /// The arrow's head; `None` for another kind.
    pub head: Option<ArrowHead>,
}

/// The clean version of the drawing through `points`, or `None` when it
/// stands for nothing ([`StrokeKind::Other`]). A line keeps its ends; a
/// nearly straight one is made straight, a bowed one keeps its bow. A wave
/// becomes a sine with the same bumps.
pub fn refine_stroke(points: &[CanvasPoint]) -> Option<RefinedStroke> {
    match classify_stroke(points) {
        StrokeKind::Arrow => {
            let arrow = fit_arrow(points)?;
            Some(RefinedStroke {
                kind: StrokeKind::Arrow,
                path: arrow.path(),
                wave: None,
                head: Some(arrow.head),
            })
        }
        StrokeKind::Line => refine_line(points),
        StrokeKind::Wave => {
            let wave = fit_wave(points)?;
            Some(RefinedStroke {
                kind: StrokeKind::Wave,
                path: wave_path(wave.start, wave.end, wave.bumps, wave.amplitude),
                wave: Some(wave),
                head: None,
            })
        }
        StrokeKind::Other => None,
    }
}

/// The clean line of a drawing taken for one.
fn refine_line(points: &[CanvasPoint]) -> Option<RefinedStroke> {
    let fit = LineFit::of(points)?;
    let (start, end) = (*points.first()?, *points.last()?);
    let bow = if fit.bow.abs() < STRAIGHT_BELOW * fit.length {
        0.0
    } else {
        fit.bow
    };
    Some(RefinedStroke {
        kind: StrokeKind::Line,
        path: bowed_path(start, end, bow),
        wave: None,
        head: None,
    })
}

/// The path from `start` to `end` that bows `bow` units to the right of the
/// way it goes at its middle (a parabola), a point about every
/// [`REFINED_SPACING`]. Both ends are exactly `start` and `end`.
fn bowed_path(start: CanvasPoint, end: CanvasPoint, bow: f32) -> Vec<CanvasPoint> {
    let length = start.distance_to(end);
    let (normal_x, normal_y) = ((start.y - end.y) / length, (end.x - start.x) / length);
    // The pen is fastest at the ends of a bow, where the path is steepest:
    // the step count follows that speed, so no step is longer than the
    // spacing.
    let fastest = length.hypot(4.0 * bow);
    let steps = ((fastest / REFINED_SPACING).ceil() as usize).max(1);
    (0..=steps)
        .map(|step| match step {
            0 => start,
            last if last == steps => end,
            _ => {
                let share = step as f32 / steps as f32;
                let lift = 4.0 * bow * share * (1.0 - share);
                CanvasPoint::new(
                    start.x + (end.x - start.x) * share + normal_x * lift,
                    start.y + (end.y - start.y) * share + normal_y * lift,
                )
            }
        })
        .collect()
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

    fn spacing_of(path: &[CanvasPoint]) -> f32 {
        path.windows(2)
            .map(|pair| pair[0].distance_to(pair[1]))
            .fold(0.0, f32::max)
    }

    #[test]
    fn a_refined_straight_line_keeps_its_ends_and_is_straight() {
        let drawn = along(40, |t| {
            (50.0 + 300.0 * t, 80.0 + 12.0 * t + (t * 40.0).sin())
        });
        let refined = refine_stroke(&drawn).unwrap();
        assert_eq!(refined.kind, StrokeKind::Line);
        assert_eq!(refined.path.first(), drawn.first());
        assert_eq!(refined.path.last(), drawn.last());
        let (start, end) = (drawn[0], drawn[39]);
        for point in &refined.path {
            assert!(point.distance_to_segment(start, end) < 0.01, "{point:?}");
        }
        assert!(spacing_of(&refined.path) <= 2.1);
    }

    #[test]
    fn a_refined_curved_line_keeps_its_bow() {
        let drawn = along(40, |t| (300.0 * t, 40.0 * 4.0 * t * (1.0 - t)));
        let refined = refine_stroke(&drawn).unwrap();
        let middle = refined.path[refined.path.len() / 2];
        assert!((middle.y - 40.0).abs() < 2.0, "{middle:?}");
        assert!((middle.x - 150.0).abs() < 3.0, "{middle:?}");
        assert_eq!(refined.path.first(), drawn.first());
        assert_eq!(refined.path.last(), drawn.last());
    }

    #[test]
    fn a_hardly_bowed_line_is_made_straight() {
        let drawn = along(40, |t| (300.0 * t, 3.0 * 4.0 * t * (1.0 - t)));
        let refined = refine_stroke(&drawn).unwrap();
        assert!(refined.path.iter().all(|point| point.y.abs() < 0.01));
    }

    #[test]
    fn nothing_is_refined_when_the_stroke_stands_for_nothing() {
        let drawn = along(60, |t| (200.0 * t, 60.0 * (t * 37.0).sin()));
        assert_eq!(refine_stroke(&drawn), None);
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
        fn refining_a_refined_line_changes_nothing_that_matters(
            length in 60.0f32..800.0,
            bow in -0.25f32..0.25,
            angle in 0.0f32..std::f32::consts::TAU,
            noise in proptest::collection::vec(-0.01f32..0.01, 40),
        ) {
            let (cos, sin) = (angle.cos(), angle.sin());
            let drawn: Vec<CanvasPoint> = noise.iter().enumerate().map(|(index, wobble)| {
                let t = index as f32 / 39.0;
                let along = t * length;
                let across = (4.0 * bow * t * (1.0 - t) + wobble) * length;
                CanvasPoint::new(along * cos - across * sin, along * sin + across * cos)
            }).collect();
            let once = refine_stroke(&drawn).unwrap();
            prop_assert!(once.path.iter().all(|point| point.is_finite()));
            prop_assert_eq!(once.path.first(), drawn.first());
            prop_assert_eq!(once.path.last(), drawn.last());
            prop_assert!(spacing_of(&once.path) <= 2.1);
            let twice = refine_stroke(&once.path).unwrap();
            prop_assert_eq!(twice.kind, StrokeKind::Line);
            // The bow is measured again: one point more or less is rounding.
            prop_assert!(twice.path.len().abs_diff(once.path.len()) <= 1);
            // With a point more or less, points no longer pair up: each one
            // of the second line must lie on the first.
            for point in &twice.path {
                let away = once
                    .path
                    .windows(2)
                    .map(|piece| point.distance_to_segment(piece[0], piece[1]))
                    .fold(f32::INFINITY, f32::min);
                prop_assert!(away < 0.05 * length / 100.0 + 0.5);
            }
        }

        #[test]
        fn refining_never_panics_and_only_gives_finite_points(
            points in proptest::collection::vec((-1.0e6f32..1.0e6, -1.0e6f32..1.0e6), 0..200),
        ) {
            let drawn: Vec<CanvasPoint> = points.iter().map(|(x, y)| CanvasPoint::new(*x, *y)).collect();
            if let Some(refined) = refine_stroke(&drawn) {
                prop_assert!(refined.path.iter().all(|point| point.is_finite()));
            }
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
