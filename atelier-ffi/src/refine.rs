//! Open strokes cleaned up (ADR 0094): the core says what a drawing stands
//! for and gives the clean line ([`refine_stroke`]); while a wave is held,
//! [`wave_line`] redraws it with other bumps or another height.

use atelier_core::{CanvasPoint, StrokeKind};

use crate::shapes::point_values;

/// What a refined drawing was taken for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum RefinedKind {
    /// A straight or gently curved line.
    Line,
    /// A wavy line.
    Wave,
    /// A shaft with a head.
    Arrow,
}

/// The measures of a clean wave, in board units.
#[derive(Clone, Copy, Debug, PartialEq, uniffi::Record)]
pub struct WaveMeasures {
    /// Where its middle line starts, left.
    pub start_x: f32,
    /// Where its middle line starts, top.
    pub start_y: f32,
    /// Where its middle line ends, left.
    pub end_x: f32,
    /// Where its middle line ends, top.
    pub end_y: f32,
    /// How many bumps it has.
    pub bumps: u32,
    /// How high they are; the sign says which side the first one is on.
    pub amplitude: f32,
}

/// A drawing cleaned up.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct RefinedDrawing {
    /// What it was taken for.
    pub kind: RefinedKind,
    /// The clean line, as x, y pairs in board units, to draw as one stroke.
    pub path: Vec<f32>,
    /// A wave's measures, to change them while the pen is held.
    pub wave: Option<WaveMeasures>,
    /// An arrow drawn neatly enough to be tidied without being asked.
    pub tidy_on_lift: bool,
}

/// The clean version of a drawing through `points` (x, y pairs in board
/// units, as drawn): a line, a wave or an arrow. `None` when unsure: a
/// word, a scribble. Closed shapes are
/// [`recognise_shape`](crate::recognise_shape)'s business: ask it first.
#[uniffi::export]
pub fn refine_stroke(points: Vec<f32>) -> Option<RefinedDrawing> {
    let (pairs, _) = points.as_chunks::<2>();
    let places: Vec<CanvasPoint> = pairs
        .iter()
        .map(|[x, y]| CanvasPoint::new(*x, *y))
        .collect();
    let refined = atelier_core::refine_stroke(&places)?;
    let kind = match refined.kind {
        StrokeKind::Line => RefinedKind::Line,
        StrokeKind::Wave => RefinedKind::Wave,
        StrokeKind::Arrow => RefinedKind::Arrow,
        StrokeKind::Other => return None,
    };
    Some(RefinedDrawing {
        kind,
        path: point_values(&refined.path),
        wave: refined.wave.map(|wave| WaveMeasures {
            start_x: wave.start.x,
            start_y: wave.start.y,
            end_x: wave.end.x,
            end_y: wave.end.y,
            bumps: wave.bumps,
            amplitude: wave.amplitude,
        }),
        tidy_on_lift: refined.head.is_some_and(|head| head.sure),
    })
}

/// The line of the wave `wave`, as x, y pairs: what [`refine_stroke`] gives
/// for it, with the bumps and height the pen asks for.
#[uniffi::export]
pub fn wave_line(wave: WaveMeasures) -> Vec<f32> {
    point_values(&atelier_core::wave_path(
        CanvasPoint::new(wave.start_x, wave.start_y),
        CanvasPoint::new(wave.end_x, wave.end_y),
        wave.bumps,
        wave.amplitude,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// x, y pairs along `shape(t)`, t from 0 to 1.
    fn drawn(shape: impl Fn(f32) -> (f32, f32)) -> Vec<f32> {
        (0..120)
            .flat_map(|index| {
                let (x, y) = shape(index as f32 / 119.0);
                [x, y]
            })
            .collect()
    }

    #[test]
    fn a_line_is_refined_from_its_first_point_to_its_last() {
        let refined = refine_stroke(drawn(|t| (300.0 * t, 20.0 * t))).unwrap();
        assert_eq!(refined.kind, RefinedKind::Line);
        assert_eq!(&refined.path[..2], [0.0, 0.0]);
        assert_eq!(&refined.path[refined.path.len() - 2..], [300.0, 20.0]);
        assert_eq!(refined.wave, None);
        assert!(!refined.tidy_on_lift);
    }

    #[test]
    fn a_wave_comes_with_the_measures_its_line_is_drawn_from() {
        let points = drawn(|t| (400.0 * t, 30.0 * (5.0 * std::f32::consts::PI * t).sin()));
        let refined = refine_stroke(points).unwrap();
        assert_eq!(refined.kind, RefinedKind::Wave);
        let wave = refined.wave.unwrap();
        assert_eq!(wave.bumps, 5);
        assert_eq!(wave_line(wave), refined.path);
        let taller = wave_line(WaveMeasures {
            amplitude: wave.amplitude * 2.0,
            ..wave
        });
        let height = |line: &[f32]| {
            line.iter()
                .skip(1)
                .step_by(2)
                .fold(0.0f32, |most, y| most.max(y.abs()))
        };
        assert!(height(&taller) > height(&refined.path) * 1.8);
    }

    #[test]
    fn a_neat_arrow_is_tidied_on_lift() {
        let corners = [
            (0.0, 0.0),
            (300.0, 0.0),
            (259.0, -29.0),
            (300.0, 0.0),
            (259.0, 29.0),
        ];
        let points = corners
            .windows(2)
            .flat_map(|pair| {
                (0..30).flat_map(move |step| {
                    let t = step as f32 / 30.0;
                    let (from, to) = (pair[0], pair[1]);
                    [from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t]
                })
            })
            .chain([259.0, 29.0])
            .collect();
        let refined = refine_stroke(points).unwrap();
        assert_eq!(refined.kind, RefinedKind::Arrow);
        assert!(refined.tidy_on_lift);
    }

    #[test]
    fn a_scribble_and_an_odd_number_of_values_are_left_alone() {
        assert_eq!(
            refine_stroke(drawn(|t| (200.0 * t, 60.0 * (t * 37.0).sin()))),
            None
        );
        assert_eq!(refine_stroke(vec![1.0]), None);
    }
}
