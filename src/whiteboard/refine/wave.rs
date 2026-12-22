//! Waves drawn by hand: recognising the bumps of a wavy stroke and drawing
//! the clean sine wave it stands for (ADR 0094).

use super::super::geometry::CanvasPoint;

use std::f32::consts::PI;

/// The fewest points a drawing needs to be a wave.
const FEWEST_POINTS: usize = 12;

/// The shortest wave, end to end, in canvas units.
const SHORTEST_WAVE: f32 = 48.0;

/// How far back along its middle line the pen may go, as a share of the
/// wave's length: a loop is handwriting, not a wave.
const MOST_BACKWARDS: f32 = 0.06;

/// The share of the half height the pen must pass on the other side of the
/// middle line for a new bump to start: less is jitter.
const NEW_BUMP_PAST: f32 = 0.35;

/// The fewest bumps a drawing needs to be a wave.
const FEWEST_BUMPS: usize = 3;

/// The most bumps a wave can be drawn with.
const MOST_BUMPS: u32 = 40;

/// How far a period (a crest and a trough) may be from the usual one, as a
/// share of it.
const PERIOD_SPREAD: f32 = 0.4;
/// The narrowest and widest a single bump may be, as shares of the usual
/// width.
const NARROWEST: f32 = 0.35;
/// The widest bump.
const WIDEST: f32 = 1.8;

/// How much lower or higher than the usual one a bump may be.
const LOWEST_BUMP: f32 = 0.6;
/// The tallest bump, as a share of the usual one.
const TALLEST_BUMP: f32 = 1.6;

/// The shortest a first or last bump of a three-bump wave may be, as a
/// share of the usual width.
const SHORTEST_END_OF_THREE: f32 = 0.6;

/// Under this share of the usual width, an end bump counts as short.
const SHORT_END: f32 = 0.3;

/// The lowest wave, as a share of its length and in canvas units: a
/// smaller ripple is a shaky line.
const LOWEST_WAVE_SHARE: f32 = 0.025;
/// The lowest wave in canvas units.
const LOWEST_WAVE: f32 = 4.0;

/// How tall a bump may be, as a share of its width: taller is a scribble.
const STEEPEST: f32 = 2.0;

/// How far, on average, the drawing may stray from the sine of its bumps,
/// as a share of their height.
const MOST_STRAY: f32 = 0.35;

/// The most points a wave's line is made of.
const MOST_STEPS: usize = 20_000;

/// How far apart the points of a wave's line are.
const SPACING: f32 = 2.0;

/// A clean wave: a sine around the straight line from `start` to `end`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wave {
    /// Where it starts, on its middle line.
    pub start: CanvasPoint,
    /// Where it ends, on its middle line.
    pub end: CanvasPoint,
    /// How many bumps (half periods) it has.
    pub bumps: u32,
    /// How high its bumps are; the sign says which side the first one is
    /// on (positive: to the right of the way it goes, on screen).
    pub amplitude: f32,
}

/// The line of a wave from `start` to `end` with `bumps` bumps (1 to 40)
/// of height `amplitude`, a point about every 2 units. Both ends are exactly
/// `start` and `end`; a wave from a point to itself is that point.
///
/// ```
/// use atelier_core::{CanvasPoint, wave_path};
///
/// let start = CanvasPoint::new(0.0, 0.0);
/// let end = CanvasPoint::new(100.0, 0.0);
/// let path = wave_path(start, end, 2, 10.0);
/// assert_eq!(path.first(), Some(&start));
/// assert_eq!(path.last(), Some(&end));
/// ```
pub fn wave_path(
    start: CanvasPoint,
    end: CanvasPoint,
    bumps: u32,
    amplitude: f32,
) -> Vec<CanvasPoint> {
    let length = start.distance_to(end);
    if !length.is_finite() || length <= 0.0 {
        return vec![start];
    }
    let bumps = bumps.clamp(1, MOST_BUMPS) as f32;
    let amplitude = if amplitude.is_finite() {
        amplitude.clamp(-1.0e6, 1.0e6)
    } else {
        0.0
    };
    let (normal_x, normal_y) = ((start.y - end.y) / length, (end.x - start.x) / length);
    // The pen is fastest where the wave crosses its middle line.
    let fastest = length.hypot(PI * bumps * amplitude);
    let steps = ((fastest / SPACING).ceil() as usize).clamp(1, MOST_STEPS);
    (0..=steps)
        .map(|step| match step {
            0 => start,
            last if last == steps => end,
            _ => {
                let share = step as f32 / steps as f32;
                let lift = amplitude * (PI * bumps * share).sin();
                CanvasPoint::new(
                    start.x + (end.x - start.x) * share + normal_x * lift,
                    start.y + (end.y - start.y) * share + normal_y * lift,
                )
            }
        })
        .collect()
}

/// The wave a drawing through `points` stands for, or `None`: at least
/// three bumps of similar width and height, going one way.
pub(super) fn fit_wave(points: &[CanvasPoint]) -> Option<Wave> {
    if points.len() < FEWEST_POINTS || points.iter().any(|point| !point.is_finite()) {
        return None;
    }
    let (first, last) = (*points.first()?, *points.last()?);
    // A first middle line: from end to end, right for a wave drawn from its
    // middle line; failing that, the direction the drawing spreads along,
    // for a wave drawn from a crest.
    let chord = Axis::between(first, last);
    let spread = Axis::through(points, first, last);
    [chord, spread]
        .into_iter()
        .flatten()
        .find_map(|rough| fit_on(points, &rough))
}

/// The wave `points` stand for, measured from the `rough` middle line.
fn fit_on(points: &[CanvasPoint], rough: &Axis) -> Option<Wave> {
    let (first, last) = (*points.first()?, *points.last()?);
    // The middle line is moved onto the middles between neighbouring
    // crests and troughs.
    let rough_places = rough.places(points);
    let (lowest, highest) = rough_places
        .iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), place| {
            (low.min(place.1), high.max(place.1))
        });
    let middle = (lowest + highest) / 2.0;
    let half_height = (highest - lowest) / 2.0;
    let rough_bumps = bumps_of(&rough_places, middle, half_height);
    if rough_bumps.len() < FEWEST_BUMPS {
        return None;
    }
    let middles: Vec<CanvasPoint> = rough_bumps
        .windows(2)
        .map(|pair| {
            let (one, other) = (points[pair[0]], points[pair[1]]);
            CanvasPoint::new((one.x + other.x) / 2.0, (one.y + other.y) / 2.0)
        })
        .collect();
    let axis = Axis::through(&middles, first, last)?;
    let places = axis.places(points);
    let peaks = bumps_of(&places, 0.0, half_height);
    if peaks.len() < FEWEST_BUMPS {
        return None;
    }

    let (from, to) = (places.first()?.0, places.last()?.0);
    let length = to - from;
    if length < SHORTEST_WAVE {
        return None;
    }
    let mut furthest = from;
    for (along, _) in &places {
        if *along < furthest - MOST_BACKWARDS * length {
            return None;
        }
        furthest = furthest.max(*along);
    }

    // Where the drawing crosses the middle line between two bumps.
    let crossings: Vec<f32> = peaks
        .windows(2)
        .filter_map(|pair| {
            let side = places[pair[0]].1.signum();
            places[pair[0]..=pair[1]]
                .windows(2)
                .find(|step| step[1].1 * side <= 0.0)
                .map(|step| {
                    let span = step[0].1 - step[1].1;
                    let share = if span == 0.0 { 0.0 } else { step[0].1 / span };
                    step[0].0 + (step[1].0 - step[0].0) * share
                })
        })
        .collect();
    let widths: Vec<f32> = crossings.windows(2).map(|pair| pair[1] - pair[0]).collect();
    // By hand, crests and troughs are rarely as wide as each other: what
    // stays regular is a crest with the trough that follows it.
    let periods: Vec<f32> = widths.windows(2).map(|pair| pair[0] + pair[1]).collect();
    let width = match median(&periods) {
        Some(period) => period / 2.0,
        None => *widths.first()?,
    };
    if periods
        .iter()
        .any(|period| (period / 2.0 - width).abs() > PERIOD_SPREAD * width)
        || widths
            .iter()
            .any(|other| *other < NARROWEST * width || *other > WIDEST * width)
    {
        return None;
    }
    // The first and last bumps may be cut short, not longer. With three
    // bumps only, a bowed line looks like a wave cut at both ends, so its
    // end bumps must then be well formed; steep waves drawn from a crest
    // have almost none of their first bump along the line.
    let shortest = if widths.len() < 2 {
        SHORTEST_END_OF_THREE
    } else {
        f32::NEG_INFINITY
    };
    let ends = [crossings.first()? - from, to - crossings.last()?];
    if ends
        .iter()
        .any(|end| *end > WIDEST * width || *end < shortest * width)
        // An "S" has short bumps at both ends; a wave that short (under five
        // bumps) keeps at least one of them long.
        || (widths.len() < 3 && ends.iter().all(|end| *end < SHORT_END * width))
    {
        return None;
    }

    let heights: Vec<f32> = peaks.iter().map(|peak| places[*peak].1.abs()).collect();
    let whole = heights.get(1..heights.len() - 1)?;
    let height = median(whole)?;
    if whole.iter().any(|other| *other < LOWEST_BUMP * height)
        || heights.iter().any(|other| *other > TALLEST_BUMP * height)
        || height < (LOWEST_WAVE_SHARE * length).max(LOWEST_WAVE)
        || height > STEEPEST * width
    {
        return None;
    }

    // The drawing as a whole must look like the sine its bumps describe:
    // jitter on a bowed line has bumps too, but not their shape.
    let first_side = places[peaks[0]].1.signum();
    let stray: f32 = places
        .iter()
        .map(|(along, beside)| {
            // The bump the point is in, and where it starts and ends.
            let bump = crossings
                .iter()
                .filter(|crossing| *crossing <= along)
                .count();
            let (from, to) = match bump {
                0 => (crossings[0] - width, crossings[0]),
                _ if bump == crossings.len() => (crossings[bump - 1], crossings[bump - 1] + width),
                _ => (crossings[bump - 1], crossings[bump]),
            };
            let side = if bump % 2 == 0 {
                first_side
            } else {
                -first_side
            };
            let sine = (PI * (along - from) / (to - from).max(f32::EPSILON)).sin();
            (beside - side * height * sine).abs()
        })
        .sum::<f32>()
        / places.len() as f32;
    if stray > MOST_STRAY * height {
        return None;
    }

    let bumps = (length / width).round() as u32;
    Some(Wave {
        start: axis.point_at(from),
        end: axis.point_at(to),
        bumps: bumps.clamp(FEWEST_BUMPS as u32, MOST_BUMPS),
        amplitude: height * places[peaks[0]].1.signum(),
    })
}

/// A straight line to measure a drawing against.
struct Axis {
    /// A point on the line.
    origin: CanvasPoint,
    /// Its direction, of length 1.
    direction: (f32, f32),
}

impl Axis {
    /// The line from `first` to `last`, or `None` when they are the same.
    fn between(first: CanvasPoint, last: CanvasPoint) -> Option<Self> {
        let length = first.distance_to(last);
        (length > 0.0).then(|| Self {
            origin: first,
            direction: ((last.x - first.x) / length, (last.y - first.y) / length),
        })
    }

    /// The line the `points` spread along (their principal axis), going
    /// the way from `first` to `last`.
    fn through(points: &[CanvasPoint], first: CanvasPoint, last: CanvasPoint) -> Option<Self> {
        let count = points.len() as f32;
        let (sum_x, sum_y) = points
            .iter()
            .fold((0.0, 0.0), |(x, y), point| (x + point.x, y + point.y));
        let origin = CanvasPoint::new(sum_x / count, sum_y / count);
        let (mut xx, mut xy, mut yy) = (0.0, 0.0, 0.0);
        for point in points {
            let (dx, dy) = (point.x - origin.x, point.y - origin.y);
            xx += dx * dx;
            xy += dx * dy;
            yy += dy * dy;
        }
        // Every point in one place (or too far apart to measure) has no axis.
        if xx + yy <= 0.0 || !(xx + yy).is_finite() {
            return None;
        }
        let angle = 0.5 * (2.0 * xy).atan2(xx - yy);
        let (mut x, mut y) = (angle.cos(), angle.sin());
        if x * (last.x - first.x) + y * (last.y - first.y) < 0.0 {
            (x, y) = (-x, -y);
        }
        Some(Self {
            origin,
            direction: (x, y),
        })
    }

    /// Each point as a distance along the line and a signed distance beside
    /// it.
    fn places(&self, points: &[CanvasPoint]) -> Vec<(f32, f32)> {
        let (x, y) = self.direction;
        points
            .iter()
            .map(|point| {
                let (dx, dy) = (point.x - self.origin.x, point.y - self.origin.y);
                (dx * x + dy * y, -dx * y + dy * x)
            })
            .collect()
    }

    /// The point of the line `along` units from its origin.
    fn point_at(&self, along: f32) -> CanvasPoint {
        CanvasPoint::new(
            self.origin.x + self.direction.0 * along,
            self.origin.y + self.direction.1 * along,
        )
    }
}

/// The furthest point of each bump of `places` around the line `middle`, as
/// indices.
fn bumps_of(places: &[(f32, f32)], middle: f32, half_height: f32) -> Vec<usize> {
    let threshold = NEW_BUMP_PAST * half_height;
    let mut peaks: Vec<usize> = Vec::new();
    for (index, (_, beside)) in places.iter().enumerate() {
        let offset = beside - middle;
        if offset.abs() <= threshold {
            continue;
        }
        match peaks.last_mut() {
            Some(peak) if (places[*peak].1 - middle).signum() == offset.signum() => {
                if offset.abs() > (places[*peak].1 - middle).abs() {
                    *peak = index;
                }
            }
            _ => peaks.push(index),
        }
    }
    peaks
}

/// The middle value of `values`, or `None` when there are none.
fn median(values: &[f32]) -> Option<f32> {
    let mut sorted = values.to_vec();
    sorted.sort_by(f32::total_cmp);
    sorted.get(sorted.len() / 2).copied()
}

#[cfg(test)]
mod tests {
    use super::super::{StrokeKind, classify_stroke, refine_stroke};
    use super::*;
    use proptest::prelude::*;

    /// A drawing `length` long at `angle`, `across(t)` units beside its
    /// middle line at the share `t` of the way.
    fn drawn(length: f32, angle: f32, across: impl Fn(f32) -> f32) -> Vec<CanvasPoint> {
        let (cos, sin) = (angle.cos(), angle.sin());
        (0..120)
            .map(|index| {
                let t = index as f32 / 119.0;
                let (along, side) = (t * length, across(t));
                CanvasPoint::new(along * cos - side * sin, along * sin + side * cos)
            })
            .collect()
    }

    fn wave_of(points: &[CanvasPoint]) -> Wave {
        let refined = refine_stroke(points).expect("refined");
        assert_eq!(refined.kind, StrokeKind::Wave);
        refined.wave.expect("a wave")
    }

    #[test]
    fn a_hand_drawn_sine_is_a_wave_with_its_bumps_and_height() {
        let points = drawn(400.0, 0.0, |t| 30.0 * (5.0 * PI * t).sin());
        let wave = wave_of(&points);
        assert_eq!(wave.bumps, 5);
        assert!((wave.amplitude - 30.0).abs() < 3.0, "{wave:?}");
        assert!(wave.start.distance_to(points[0]) < 8.0, "{wave:?}");
    }

    #[test]
    fn a_tilted_wave_with_an_even_number_of_bumps_keeps_its_direction() {
        let points = drawn(400.0, 0.6, |t| 35.0 * (4.0 * PI * t).sin());
        let wave = wave_of(&points);
        assert_eq!(wave.bumps, 4);
        let angle = (wave.end.y - wave.start.y).atan2(wave.end.x - wave.start.x);
        assert!((angle - 0.6).abs() < 0.04, "{angle}");
    }

    #[test]
    fn a_wave_drawn_from_a_crest_is_a_wave() {
        let points = drawn(400.0, 0.0, |t| 30.0 * (5.0 * PI * t).cos());
        assert_eq!(classify_stroke(&points), StrokeKind::Wave);
    }

    #[test]
    fn an_uneven_wave_is_still_a_wave() {
        let points = drawn(400.0, 0.0, |t| {
            (25.0 + 8.0 * t) * (6.0 * PI * (t + 0.03 * (2.0 * PI * t).sin())).sin()
        });
        assert_eq!(classify_stroke(&points), StrokeKind::Wave);
    }

    #[test]
    fn a_single_s_bend_is_not_a_wave() {
        let points = drawn(300.0, 0.0, |t| 40.0 * (2.0 * PI * t).sin());
        assert_ne!(classify_stroke(&points), StrokeKind::Wave);
    }

    #[test]
    fn bumps_of_very_different_widths_are_not_a_wave() {
        let points = drawn(400.0, 0.0, |t| 25.0 * (9.0 * PI * t * t * t).sin());
        assert_eq!(classify_stroke(&points), StrokeKind::Other);
    }

    #[test]
    fn bumps_much_taller_than_wide_are_a_scribble() {
        let points = drawn(200.0, 0.0, |t| 60.0 * (12.0 * PI * t).sin());
        assert_eq!(classify_stroke(&points), StrokeKind::Other);
    }

    #[test]
    fn a_small_ripple_is_a_line() {
        let points = drawn(400.0, 0.0, |t| 4.0 * (6.0 * PI * t).sin());
        assert_eq!(classify_stroke(&points), StrokeKind::Line);
    }

    #[test]
    fn a_wave_path_goes_from_end_to_end_with_its_bumps() {
        let (start, end) = (CanvasPoint::new(10.0, 20.0), CanvasPoint::new(310.0, 20.0));
        let path = wave_path(start, end, 3, 25.0);
        assert_eq!(path.first(), Some(&start));
        assert_eq!(path.last(), Some(&end));
        let highest = path.iter().map(|p| p.y - 20.0).fold(0.0, f32::max);
        assert!((highest - 25.0).abs() < 0.1, "{highest}");
        let signs: Vec<bool> = path
            .iter()
            .filter(|p| (p.y - 20.0).abs() > 1.0)
            .map(|p| p.y > 20.0)
            .collect();
        assert_eq!(signs.windows(2).filter(|w| w[0] != w[1]).count(), 2);
        assert!(path.windows(2).all(|w| w[0].distance_to(w[1]) <= 2.1));
    }

    #[test]
    fn a_wave_path_from_a_point_to_itself_is_that_point() {
        let place = CanvasPoint::new(5.0, 5.0);
        assert_eq!(wave_path(place, place, 4, 10.0), vec![place]);
    }

    proptest! {
        #[test]
        fn a_noisy_wave_is_recognised_wherever_it_is_drawn(
            bumps in 3u32..9,
            half_width in 30.0f32..100.0,
            steepness in 0.25f32..0.8,
            angle in 0.0f32..std::f32::consts::TAU,
            noise in proptest::collection::vec(-0.04f32..0.04, 120),
        ) {
            let amplitude = steepness * half_width;
            let points = drawn(bumps as f32 * half_width, angle, |t| {
                let index = ((t * 119.0).round() as usize).min(119);
                amplitude * ((bumps as f32 * PI * t).sin() + noise[index])
            });
            let wave = wave_of(&points);
            prop_assert_eq!(wave.bumps, bumps);
            prop_assert!((wave.amplitude.abs() - amplitude).abs() < 0.15 * amplitude);
            let again = wave_of(&refine_stroke(&points).unwrap().path);
            prop_assert_eq!(again.bumps, bumps);
        }

        #[test]
        fn a_wave_path_is_always_finite(
            coordinates in proptest::array::uniform4(-1.0e6f32..1.0e6),
            bumps in any::<u32>(),
            amplitude in any::<f32>(),
        ) {
            let [a, b, c, d] = coordinates;
            let path = wave_path(CanvasPoint::new(a, b), CanvasPoint::new(c, d), bumps, amplitude);
            prop_assert!(!path.is_empty() && path.len() <= 20_001);
            prop_assert!(path.iter().all(|point| point.is_finite()));
        }

        #[test]
        fn a_higher_amplitude_never_gives_a_lower_wave(low in 0.0f32..200.0, more in 0.0f32..200.0) {
            let end = CanvasPoint::new(300.0, 0.0);
            let height = |amplitude| {
                wave_path(CanvasPoint::new(0.0, 0.0), end, 3, amplitude)
                    .iter()
                    .map(|p| p.y.abs())
                    .fold(0.0, f32::max)
            };
            prop_assert!(height(low + more) + 0.01 >= height(low));
        }
    }
}
