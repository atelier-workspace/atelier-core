//! Arrows drawn by hand in one stroke: recognising one by what it looks
//! like, and drawing the clean arrow with an open or a filled head
//! (ADR 0094).
//!
//! The drawing is taken as ink on the board, whatever order it was traced
//! in. An arrow is fitted to it (a shaft, two branches, maybe a back) and
//! kept only when the ink and that model cover each other.

use super::super::geometry::{CanvasPoint, CanvasRect};
use super::super::picking::polygon_contains;
use super::{REFINED_SPACING, STRAIGHT_BELOW, bowed_path};

/// The head of a clean arrow.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ArrowHead {
    /// The arrow's point.
    pub tip: CanvasPoint,
    /// The back corners of the head, one on each side of the shaft.
    pub barbs: [CanvasPoint; 2],
    /// A filled triangle; otherwise an open "V".
    pub filled: bool,
    /// Drawn neatly enough to be tidied without being asked (the iPad's
    /// auto-refine).
    pub sure: bool,
}

/// The shortest shaft, in canvas units.
const SHORTEST_SHAFT: f32 = 16.0;
/// The shortest branch, in canvas units.
const SHORTEST_BARB: f32 = 4.0;
/// The shortest branch, as a share of the shaft.
const SHORTEST_BARB_SHARE: f32 = 0.06;
/// The longest branch, as a share of the shaft: longer is not a head.
const LONGEST_BARB_SHARE: f32 = 0.9;
/// The largest head, as the mean branch over the shaft.
const LARGEST_HEAD_SHARE: f32 = 0.75;
/// How far to the side each branch ends at least, as a share of the shaft.
const LEAST_CLEAR_OF_SHAFT: f32 = 0.035;
/// The angles a branch can make with the shaft, in degrees.
const BARB_ANGLES: (f32, f32) = (10.0, 70.0);
/// How many times longer one branch can be than the other.
const MOST_LOPSIDED: f32 = 2.5;
/// The distance between the lines that fill a head.
const HATCH_SPACING: f32 = 1.5;
/// The most lines a head is filled with.
const MOST_HATCHES: f32 = 200.0;
/// The most points the head's line is made of, about.
const MOST_HEAD_POINTS: f32 = 20_000.0;
/// The widest drawing looked at, corner to corner, in canvas units.
const LARGEST_DRAWING: f32 = 20_000.0;
/// How many pieces the shaft is compared in.
const SHAFT_SAMPLES: usize = 64;
/// The most points the ink is sampled with.
const MOST_INK_POINTS: f32 = 1_000.0;

/// An arrow found in a drawing: enough to draw it clean.
pub(super) struct ArrowFit {
    /// Where the shaft starts.
    tail: CanvasPoint,
    /// The shaft's bow (see `bowed_path`), 0 when straight.
    bow: f32,
    /// The clean head.
    pub(super) head: ArrowHead,
}

impl ArrowFit {
    /// The arrow's line: the shaft then the head, in one stroke. An open
    /// head goes out to a barb, back to the tip and out to the other; a
    /// filled one goes round its triangle and then hatches it.
    pub(super) fn path(&self) -> Vec<CanvasPoint> {
        let ArrowHead {
            tip,
            barbs: [one, other],
            filled,
            ..
        } = self.head;
        let corners = if filled {
            let height = tip.distance_to(between(one, other, 0.5));
            let spacing = HATCH_SPACING.max(height / MOST_HATCHES);
            let mut corners = vec![tip, one, other, tip];
            let mut row = 1.0;
            while row * spacing < height {
                let share = row * spacing / height;
                let (left, right) = (between(tip, one, share), between(tip, other, share));
                if row % 2.0 == 0.0 {
                    corners.extend([right, left]);
                } else {
                    corners.extend([left, right]);
                }
                row += 1.0;
            }
            corners.push(tip);
            corners
        } else {
            vec![tip, one, tip, other]
        };
        let mut path = bowed_path(self.tail, tip, self.bow);
        let length: f32 = corners
            .windows(2)
            .map(|pair| pair[0].distance_to(pair[1]))
            .sum();
        let spacing = REFINED_SPACING.max(length / MOST_HEAD_POINTS);
        for pair in corners.windows(2) {
            let steps = ((pair[0].distance_to(pair[1]) / spacing).ceil() as usize).max(1);
            path.extend(
                (1..=steps).map(|step| between(pair[0], pair[1], step as f32 / steps as f32)),
            );
        }
        path
    }
}

/// The point at the share `share` of the way from `from` to `to`.
fn between(from: CanvasPoint, to: CanvasPoint, share: f32) -> CanvasPoint {
    CanvasPoint::new(
        from.x + (to.x - from.x) * share,
        from.y + (to.y - from.y) * share,
    )
}

/// The points of the line `points`, one about every 2 units (fewer for a
/// very long one): how the ink lies, however fast the pen went.
fn ink_of(points: &[CanvasPoint]) -> Vec<CanvasPoint> {
    let length: f32 = points
        .windows(2)
        .map(|pair| pair[0].distance_to(pair[1]))
        .sum();
    let spacing = REFINED_SPACING.max(length / MOST_INK_POINTS);
    // A line of very many short pieces is thinned first.
    let thinned: Vec<CanvasPoint> = points
        .iter()
        .step_by((points.len() / MOST_INK_POINTS as usize).max(1))
        .chain(points.last())
        .copied()
        .collect();
    let points = thinned.as_slice();
    let mut ink: Vec<CanvasPoint> = points.first().copied().into_iter().collect();
    for pair in points.windows(2) {
        let steps = ((pair[0].distance_to(pair[1]) / spacing).ceil() as usize).max(1);
        ink.extend((1..=steps).map(|step| between(pair[0], pair[1], step as f32 / steps as f32)));
    }
    ink
}

/// The two points of `ink` farthest from each other.
fn farthest_pair(ink: &[CanvasPoint]) -> Option<(CanvasPoint, CanvasPoint)> {
    // Going to the farthest point from the farthest point settles on the
    // two ends of anything as long and thin as an arrow.
    let farthest_from = |from: CanvasPoint| {
        ink.iter()
            .copied()
            .max_by(|one, other| from.distance_to(*one).total_cmp(&from.distance_to(*other)))
    };
    let mut one = farthest_from(*ink.first()?)?;
    let mut other = farthest_from(one)?;
    for _ in 0..3 {
        one = farthest_from(other)?;
        other = farthest_from(one)?;
    }
    Some((one, other))
}

/// A line to measure the ink against: along it and beside it.
#[derive(Clone, Copy)]
struct Frame {
    /// A point of the line.
    origin: CanvasPoint,
    /// Its direction, of length 1.
    x: f32,
    /// Its direction, the other part.
    y: f32,
}

impl Frame {
    /// The line from `from` towards `to`.
    fn towards(from: CanvasPoint, to: CanvasPoint) -> Option<Self> {
        let length = from.distance_to(to);
        (length.is_finite() && length > 0.0).then(|| Self {
            origin: from,
            x: (to.x - from.x) / length,
            y: (to.y - from.y) / length,
        })
    }

    /// `point` as a distance along the line and a signed one beside it.
    fn place(self, point: CanvasPoint) -> (f32, f32) {
        let (dx, dy) = (point.x - self.origin.x, point.y - self.origin.y);
        (dx * self.x + dy * self.y, self.x * dy - self.y * dx)
    }

    /// The point `along` the line and `beside` it.
    fn point(self, along: f32, beside: f32) -> CanvasPoint {
        CanvasPoint::new(
            self.origin.x + self.x * along - self.y * beside,
            self.origin.y + self.y * along + self.x * beside,
        )
    }
}

/// The shaft's line: the principal axis of the ink away from the head,
/// which lies towards `head_end` from `tail_end`.
fn shaft_line(ink: &[CanvasPoint], tail_end: CanvasPoint, head_end: CanvasPoint) -> Option<Frame> {
    let mut line = Frame::towards(tail_end, head_end)?;
    for _ in 0..3 {
        let places: Vec<(f32, f32)> = ink.iter().map(|point| line.place(*point)).collect();
        let low = places.iter().map(|p| p.0).fold(f32::INFINITY, f32::min);
        let high = places.iter().map(|p| p.0).fold(f32::NEG_INFINITY, f32::max);
        let shaft: Vec<CanvasPoint> = ink
            .iter()
            .zip(&places)
            // Ink far to the side is a long branch, not the shaft.
            .filter(|(_, (along, beside))| {
                *along <= low + 0.55 * (high - low) && beside.abs() <= 0.2 * (high - low)
            })
            .map(|(point, _)| *point)
            .collect();
        let count = shaft.len() as f32;
        let (sum_x, sum_y) = shaft
            .iter()
            .fold((0.0, 0.0), |(x, y), point| (x + point.x, y + point.y));
        let origin = CanvasPoint::new(sum_x / count, sum_y / count);
        let (mut xx, mut xy, mut yy) = (0.0, 0.0, 0.0);
        for point in &shaft {
            let (dx, dy) = (point.x - origin.x, point.y - origin.y);
            xx += dx * dx;
            xy += dx * dy;
            yy += dy * dy;
        }
        if xx + yy <= 0.0 || !(xx + yy).is_finite() {
            return None;
        }
        let angle = 0.5 * (2.0 * xy).atan2(xx - yy);
        let (mut x, mut y) = (angle.cos(), angle.sin());
        if x * line.x + y * line.y < 0.0 {
            (x, y) = (-x, -y);
        }
        line = Frame { origin, x, y };
    }
    Some(line)
}

/// One branch of a head, as found in the ink.
#[derive(Clone, Copy)]
struct Branch {
    /// Its length, from the tip.
    length: f32,
    /// Its angle from the shaft, in radians.
    spread: f32,
}

/// An arrow that fits the ink, and how far the two are apart (less is
/// better).
struct Candidate {
    fit: ArrowFit,
    apart: f32,
}

/// The arrow whose head lies towards `head_end`, or `None` when the ink
/// does not look like one.
fn candidate(
    ink: &[CanvasPoint],
    tail_end: CanvasPoint,
    head_end: CanvasPoint,
    curved: bool,
) -> Option<Candidate> {
    let line = shaft_line(ink, tail_end, head_end)?;
    let farthest_along = |sign: f32| {
        ink.iter().copied().max_by(|one, other| {
            (sign * line.place(*one).0).total_cmp(&(sign * line.place(*other).0))
        })
    };
    let tip = farthest_along(1.0)?;
    // The shaft starts at the ink farthest from the tip: the branches are
    // shorter than the shaft.
    let start = ink
        .iter()
        .copied()
        .max_by(|one, other| tip.distance_to(*one).total_cmp(&tip.distance_to(*other)))?;
    let chord = Frame::towards(start, tip)?;
    let length = start.distance_to(tip);
    if length < SHORTEST_SHAFT {
        return None;
    }

    // The shaft's bow: a parabola through both ends, fitted to the ink
    // that is neither in the head nor far from the line.
    let (mut weighted, mut squares) = (0.0, 0.0);
    for point in ink {
        let (along, beside) = chord.place(*point);
        let share = along / length;
        if !(0.05..=0.6).contains(&share) || beside.abs() > 0.3 * length {
            continue;
        }
        let profile = 4.0 * share * (1.0 - share);
        weighted += beside * profile;
        squares += profile * profile;
    }
    let mut bow = if squares > 0.0 {
        weighted / squares
    } else {
        0.0
    };
    if !curved || bow.abs() < STRAIGHT_BELOW * length {
        bow = 0.0;
    }
    if bow.abs() > 0.3 * length {
        return None;
    }
    // The way back along the shaft's end from the tip.
    let turn = 4.0 * bow / length;
    let (back_x, back_y) = (-(chord.x + turn * chord.y), -(chord.y - turn * chord.x));
    let norm = back_x.hypot(back_y);
    let back = Frame {
        origin: tip,
        x: back_x / norm,
        y: back_y / norm,
    };

    // The shaft as a handful of points: enough to compare with, however
    // long it is.
    let shaft: Vec<CanvasPoint> = (0..=SHAFT_SAMPLES)
        .map(|step| {
            let share = step as f32 / SHAFT_SAMPLES as f32;
            let lift = 4.0 * bow * share * (1.0 - share);
            chord.point(share * length, lift)
        })
        .collect();
    let off_shaft = |point: CanvasPoint| {
        shaft
            .windows(2)
            .map(|piece| point.distance_to_segment(piece[0], piece[1]))
            .fold(f32::INFINITY, f32::min)
    };
    let clear = 3.0f32.max(LEAST_CLEAR_OF_SHAFT * length);

    // Each branch reaches the farthest ink on its side, behind the tip.
    let shortest = SHORTEST_BARB.max(SHORTEST_BARB_SHARE * length);
    let mut branches: [Option<Branch>; 2] = [None, None];
    for point in ink {
        let (behind, beside) = back.place(*point);
        let reach = behind.hypot(beside);
        let spread = beside.abs().atan2(behind);
        if reach > LONGEST_BARB_SHARE * length
            || !(BARB_ANGLES.0..=BARB_ANGLES.1).contains(&spread.to_degrees())
        {
            continue;
        }
        let branch = &mut branches[usize::from(beside < 0.0)];
        // The shaft's own wobble is not a branch.
        if branch.is_none_or(|found| reach > found.length) && off_shaft(*point) > clear {
            *branch = Some(Branch {
                length: reach,
                spread,
            });
        }
    }
    let [Some(one), Some(other)] = branches else {
        return None;
    };
    let lopsided = one.length.max(other.length) / one.length.min(other.length);
    if one.length.min(other.length) < shortest || lopsided > MOST_LOPSIDED {
        return None;
    }
    let size = (one.length + other.length) / 2.0;
    if size > LARGEST_HEAD_SHARE * length {
        return None;
    }
    let corner = |branch: Branch, side: f32| {
        back.point(
            branch.length * branch.spread.cos(),
            side * branch.length * branch.spread.sin(),
        )
    };
    let drawn_corners = [corner(one, 1.0), corner(other, -1.0)];

    // How far each part of the model is from the ink, on average.
    let nearest = |place: CanvasPoint| {
        ink.iter()
            .map(|point| point.distance_to(place))
            .fold(f32::INFINITY, f32::min)
    };
    let uncovered = |line: &[CanvasPoint]| {
        line.iter().map(|place| nearest(*place)).sum::<f32>() / line.len() as f32
    };
    let segment = |from: CanvasPoint, to: CanvasPoint, shares: (f32, f32)| {
        (0..=12)
            .map(|step| {
                between(
                    from,
                    to,
                    shares.0 + (shares.1 - shares.0) * step as f32 / 12.0,
                )
            })
            .collect::<Vec<_>>()
    };
    // Up to where the head starts: a shaft may stop at its back.
    let behind_head = (shaft.len() as f32 * (1.0 - size / length)).max(2.0) as usize;
    let shaft_uncovered = uncovered(&shaft[..behind_head.min(shaft.len())]);
    let branches_uncovered =
        drawn_corners.map(|corner| uncovered(&segment(tip, corner, (0.0, 0.9))));
    let near_shaft = 5.5f32.max(0.02 * length);
    let near_branch = 3.0f32.max(0.22 * size);
    if shaft_uncovered > near_shaft || branches_uncovered.iter().any(|apart| *apart > near_branch) {
        return None;
    }
    // A back is drawn on both sides of the shaft, or the head is open.
    let half_width = drawn_corners[0].distance_to(drawn_corners[1]) / 2.0;
    let near_back = near_branch.min(2.0f32.max(0.25 * half_width));
    let filled = [(0.18, 0.34), (0.66, 0.82)]
        .into_iter()
        .all(|shares| uncovered(&segment(drawn_corners[0], drawn_corners[1], shares)) <= near_back);

    // And the other way round: all the ink belongs to the arrow.
    let [first, second] = drawn_corners;
    let mut strays: Vec<f32> = ink
        .iter()
        .map(|point| {
            if filled && polygon_contains(&[tip, first, second], *point) {
                return 0.0;
            }
            let mut away = point
                .distance_to_segment(tip, first)
                .min(point.distance_to_segment(tip, second));
            if filled {
                away = away.min(point.distance_to_segment(first, second));
            }
            shaft
                .windows(2)
                .map(|piece| point.distance_to_segment(piece[0], piece[1]))
                .fold(away, f32::min)
        })
        .collect();
    let mean = strays.iter().sum::<f32>() / strays.len() as f32;
    strays.sort_by(f32::total_cmp);
    let most = strays[strays.len() * 97 / 100];
    let mean_allowed = 2.5f32.max(0.015 * length + 0.08 * size);
    let most_allowed = 6.0f32.max(0.04 * length + 0.25 * size);
    if mean > mean_allowed || most > most_allowed {
        return None;
    }

    // The clean head is the same on both sides.
    let spread = (one.spread + other.spread) / 2.0;
    let clean = |side: f32| back.point(size * spread.cos(), side * size * spread.sin());
    let neat = |branch: Branch| {
        (22.0..=50.0).contains(&branch.spread.to_degrees())
            && (0.1..=0.35).contains(&(branch.length / length))
    };
    let sure = neat(one)
        && neat(other)
        && lopsided <= 1.35
        && (one.spread - other.spread).abs().to_degrees() <= 12.0
        && mean <= 0.6 * mean_allowed;
    // A head is small beside its shaft: of two ways round, the one with
    // the shorter branches is the likelier.
    let apart = 4.0 * size / length
        + shaft_uncovered / near_shaft
        + (branches_uncovered[0] + branches_uncovered[1]) / near_branch
        + mean / mean_allowed;
    Some(Candidate {
        fit: ArrowFit {
            tail: start,
            bow,
            head: ArrowHead {
                tip,
                barbs: [clean(1.0), clean(-1.0)],
                filled,
                sure,
            },
        },
        apart,
    })
}

/// The arrow a drawing through `points` looks like, or `None`.
pub(super) fn fit_arrow(points: &[CanvasPoint]) -> Option<ArrowFit> {
    if points.iter().any(|point| !point.is_finite()) {
        return None;
    }
    let bounds = CanvasRect::around(points.iter().copied())?;
    let diagonal = bounds.size.width.hypot(bounds.size.height);
    if !diagonal.is_finite() || diagonal < SHORTEST_SHAFT {
        return None;
    }
    // A drawing the size of no hand's has no arrow to look for.
    if diagonal > LARGEST_DRAWING {
        return None;
    }
    let ink = ink_of(points);
    let (one, other) = farthest_pair(&ink)?;
    // Either end may be the head's, and the shaft curved or straight: a
    // large head can make a straight shaft look bowed.
    [(one, other), (other, one)]
        .into_iter()
        .flat_map(|(tail_end, head_end)| {
            [true, false].map(|curved| candidate(&ink, tail_end, head_end, curved))
        })
        .flatten()
        .min_by(|first, second| first.apart.total_cmp(&second.apart))
        .map(|found| found.fit)
}

#[cfg(test)]
mod tests {
    use super::super::{StrokeKind, classify_stroke, refine_stroke};
    use super::*;
    use crate::whiteboard::recognise_shape;
    use proptest::prelude::*;

    /// A stroke through `corners`, a point about every 4 units.
    fn through(corners: &[CanvasPoint]) -> Vec<CanvasPoint> {
        let mut points = vec![corners[0]];
        for pair in corners.windows(2) {
            let steps = (pair[0].distance_to(pair[1]) / 4.0).ceil().max(1.0) as usize;
            for step in 1..=steps {
                let t = step as f32 / steps as f32;
                points.push(CanvasPoint::new(
                    pair[0].x + (pair[1].x - pair[0].x) * t,
                    pair[0].y + (pair[1].y - pair[0].y) * t,
                ));
            }
        }
        points
    }

    /// The corners of an arrow from `tail`, `length` long at `angle`, its
    /// head `barb` long, `spread` radians from the shaft.
    fn corners(
        tail: (f32, f32),
        length: f32,
        angle: f32,
        barb: f32,
        spread: f32,
        filled: bool,
    ) -> Vec<CanvasPoint> {
        let tail = CanvasPoint::new(tail.0, tail.1);
        let tip = CanvasPoint::new(tail.x + length * angle.cos(), tail.y + length * angle.sin());
        let wing = |side: f32| {
            let direction = angle + std::f32::consts::PI + side * spread;
            CanvasPoint::new(
                tip.x + barb * direction.cos(),
                tip.y + barb * direction.sin(),
            )
        };
        if filled {
            vec![tail, tip, wing(1.0), wing(-1.0), tip]
        } else {
            vec![tail, tip, wing(1.0), tip, wing(-1.0)]
        }
    }

    fn head_of(points: &[CanvasPoint]) -> ArrowHead {
        let refined = refine_stroke(points).expect("refined");
        assert_eq!(refined.kind, StrokeKind::Arrow);
        refined.head.expect("a head")
    }

    #[test]
    fn an_arrow_with_a_v_head_has_an_open_head_and_keeps_its_ends() {
        let points = through(&corners((0.0, 0.0), 300.0, 0.0, 50.0, 0.6, false));
        let refined = refine_stroke(&points).unwrap();
        let head = head_of(&points);
        assert!(!head.filled);
        assert!(head.tip.distance_to(CanvasPoint::new(300.0, 0.0)) < 3.0);
        assert_eq!(refined.path.first(), points.first());
        let [one, other] = head.barbs;
        assert!((one.y + other.y).abs() < 1.0, "symmetric: {head:?}");
        assert!((head.tip.distance_to(one) - 50.0).abs() < 5.0, "{head:?}");
    }

    #[test]
    fn heads_of_several_sizes_keep_their_size() {
        for barb in [30.0, 60.0, 100.0] {
            let points = through(&corners((0.0, 0.0), 300.0, 0.3, barb, 0.55, false));
            let head = head_of(&points);
            assert!((head.tip.distance_to(head.barbs[0]) - barb).abs() < 0.1 * barb);
        }
    }

    #[test]
    fn a_triangle_head_is_filled() {
        let points = through(&corners((10.0, 10.0), 300.0, 2.0, 50.0, 0.5, true));
        assert!(head_of(&points).filled);
    }

    #[test]
    fn an_arrow_with_a_curved_shaft_keeps_its_curve() {
        let mut points: Vec<CanvasPoint> = (0..=60)
            .map(|step| {
                let t = step as f32 / 60.0;
                CanvasPoint::new(300.0 * t, -40.0 * 4.0 * t * (1.0 - t))
            })
            .collect();
        // A head along the shaft's end, which comes down at this angle.
        let angle = (160.0f32 / 300.0).atan();
        let tail = (300.0 - 300.0 * angle.cos(), -300.0 * angle.sin());
        let head = corners(tail, 300.0, angle, 45.0, 0.55, false);
        points.extend(through(&head[1..]).into_iter().skip(1));
        let refined = refine_stroke(&points).unwrap();
        assert_eq!(refined.kind, StrokeKind::Arrow);
        assert!(refined.path.iter().any(|point| point.y < -35.0));
    }

    #[test]
    fn a_neat_arrow_is_sure_and_a_lopsided_one_is_not() {
        let neat = through(&corners((0.0, 0.0), 300.0, 0.0, 50.0, 0.6, false));
        assert!(head_of(&neat).sure);
        let tail = CanvasPoint::new(0.0, 0.0);
        let tip = CanvasPoint::new(300.0, 0.0);
        let lopsided = through(&[
            tail,
            tip,
            CanvasPoint::new(260.0, -30.0),
            tip,
            CanvasPoint::new(275.0, 18.0),
        ]);
        assert!(!head_of(&lopsided).sure);
    }

    #[test]
    fn a_head_on_one_side_only_is_not_an_arrow() {
        let points = through(&[
            CanvasPoint::new(0.0, 0.0),
            CanvasPoint::new(300.0, 0.0),
            CanvasPoint::new(260.0, -30.0),
        ]);
        assert_ne!(classify_stroke(&points), StrokeKind::Arrow);
    }

    #[test]
    fn a_tick_is_not_an_arrow() {
        let points = through(&[
            CanvasPoint::new(0.0, 0.0),
            CanvasPoint::new(40.0, 40.0),
            CanvasPoint::new(160.0, -100.0),
        ]);
        assert_ne!(classify_stroke(&points), StrokeKind::Arrow);
    }

    #[test]
    fn a_head_as_long_as_the_shaft_is_not_an_arrow() {
        let points = through(&corners((0.0, 0.0), 100.0, 0.0, 80.0, 0.6, false));
        assert_ne!(classify_stroke(&points), StrokeKind::Arrow);
    }

    #[test]
    fn an_arrow_is_not_taken_for_a_closed_shape() {
        for filled in [false, true] {
            let points = through(&corners((0.0, 0.0), 300.0, 0.7, 60.0, 0.6, filled));
            assert_eq!(recognise_shape(&points), None);
        }
    }

    proptest! {
        #[test]
        fn a_triangle_drawn_ahead_of_a_shaft_is_a_filled_head(
            length in 120.0f32..600.0,
            angle in 0.0f32..std::f32::consts::TAU,
            ahead in 0.18f32..0.35,
            half in 0.12f32..0.25,
        ) {
            let (cos, sin) = (angle.cos(), angle.sin());
            let at = |along: f32, side: f32| {
                CanvasPoint::new(along * cos - side * sin, along * sin + side * cos)
            };
            let (ahead, half) = (ahead * length, half * length);
            let points = through(&[
                at(0.0, 0.0),
                at(length, 0.0),
                at(length, half),
                at(length + ahead, 0.0),
                at(length, -half),
                at(length, 0.0),
            ]);
            let head = head_of(&points);
            prop_assert!(head.filled);
            prop_assert!(head.tip.distance_to(at(length + ahead, 0.0)) < 6.0);
            let again = head_of(&refine_stroke(&points).unwrap().path);
            prop_assert!(again.filled);
            prop_assert!(again.tip.distance_to(head.tip) < 3.0);
        }

        #[test]
        fn a_hand_drawn_arrow_is_recognised_wherever_it_is_drawn(
            tail in (-500.0f32..500.0, -500.0f32..500.0),
            length in 120.0f32..600.0,
            angle in 0.0f32..std::f32::consts::TAU,
            share in 0.12f32..0.3,
            spread in 0.4f32..0.75,
            filled in any::<bool>(),
            noise in proptest::collection::vec(-1.0f32..1.0, 8),
        ) {
            let mut drawn = corners(tail, length, angle, share * length, spread, filled);
            for (index, corner) in drawn.iter_mut().enumerate() {
                *corner = CanvasPoint::new(corner.x + noise[index % 8], corner.y + noise[(index + 3) % 8]);
            }
            let points = through(&drawn);
            let head = head_of(&points);
            prop_assert_eq!(head.filled, filled);
            prop_assert!(head.tip.distance_to(drawn[1]) < 6.0);
            let refined = refine_stroke(&points).unwrap();
            prop_assert!(refined.path.iter().all(|point| point.is_finite()));
            let again = head_of(&refined.path);
            prop_assert_eq!(again.filled, filled);
            prop_assert!(again.tip.distance_to(head.tip) < 3.0);
        }
    }
}
