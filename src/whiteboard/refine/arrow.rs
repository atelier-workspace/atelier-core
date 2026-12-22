//! Arrows drawn by hand in one stroke: recognising the shaft and the head,
//! and drawing the clean arrow with an open or a filled head (ADR 0094).

use super::super::geometry::CanvasPoint;
use super::super::picking::polygon_contains;
use super::{LineFit, REFINED_SPACING, STRAIGHT_BELOW, bowed_path};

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
const SHORTEST_SHAFT: f32 = 48.0;
/// The shortest barb, in canvas units and as a share of the shaft.
const SHORTEST_BARB: f32 = 8.0;
/// The shortest barb as a share of the shaft.
const SHORTEST_BARB_SHARE: f32 = 0.06;
/// The longest barb as a share of the shaft: longer is not a head.
const LONGEST_BARB_SHARE: f32 = 0.45;
/// The angles a barb can make with the shaft, in degrees.
const BARB_ANGLES: (f32, f32) = (15.0, 65.0);
/// How many times longer one barb can be than the other.
const MOST_LOPSIDED: f32 = 2.0;
/// How far the head's line may stray from its triangle, as a share of the
/// barbs' length.
const HEAD_STRAY: f32 = 0.25;
/// How near the tip the pen passes, as a share of the barbs' length, to
/// count as coming back to it.
const BACK_TO_TIP: f32 = 0.35;
/// The distance between the lines that fill a head.
const HATCH_SPACING: f32 = 1.5;
/// The most lines a head is filled with.
const MOST_HATCHES: f32 = 200.0;
/// The most points the head's line is made of, about.
const MOST_HEAD_POINTS: f32 = 20_000.0;

/// An arrow found in a drawing: enough to draw it clean.
pub(super) struct ArrowFit {
    /// Where the shaft starts.
    tail: CanvasPoint,
    /// Where the shaft's curve ends: the tip, or the base of a head drawn
    /// ahead of it.
    shaft_end: CanvasPoint,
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
        let mut path = bowed_path(self.tail, self.shaft_end, self.bow);
        if self.shaft_end != tip {
            // Straight on from the head's base to its tip, under its fill.
            path.push(tip);
        }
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

/// One barb as drawn: the farthest point from the tip on one side.
#[derive(Clone, Copy)]
struct Barb {
    /// Its index among the head's points.
    index: usize,
    /// Its distance from the tip.
    length: f32,
    /// Its angle from the shaft, in radians.
    spread: f32,
}

/// The arrow a drawing through `points` stands for, or `None`: a steady
/// shaft from where the pen started to the point farthest from it, then a
/// head with a barb on each side.
pub(super) fn fit_arrow(points: &[CanvasPoint]) -> Option<ArrowFit> {
    if points.iter().any(|point| !point.is_finite()) {
        return None;
    }
    fit_shaft_to_tip(points).or_else(|| fit_shaft_to_base(points))
}

/// How far the pen must turn from the shaft's way to have left it for the
/// head, in degrees.
const LEAVING_THE_SHAFT: f32 = 55.0;
/// The largest head drawn ahead of its shaft, as a share of the shaft.
const LARGEST_HEAD_AHEAD: f32 = 0.6;
/// How near the drawing passes to the middle of each branch of a head, as a
/// share of the head's size.
const BRANCH_DRAWN_WITHIN: f32 = 0.15;
/// How near the drawing passes to the back of a head for that side to count
/// as drawn, as a share of the head's narrower half.
const BACK_DRAWN_WITHIN: f32 = 0.25;

/// An arrow drawn as a shaft, then its head ahead of it: the shaft stops at
/// the back of the head, not at its tip. A triangle gives a filled head, a
/// ">" an open one.
fn fit_shaft_to_base(points: &[CanvasPoint]) -> Option<ArrowFit> {
    let tail = *points.first()?;
    // The shaft ends where the pen first turns sharply away from it.
    let base_index = (0..points.len()).find(|&index| {
        let base = points[index];
        let length = tail.distance_to(base);
        if length < SHORTEST_SHAFT {
            return false;
        }
        let look = 0.05 * length + 4.0;
        let Some(next) = points[index..]
            .iter()
            .find(|next| base.distance_to(**next) >= look)
        else {
            return false;
        };
        let (x, y) = (base.x - tail.x, base.y - tail.y);
        let (u, v) = (next.x - base.x, next.y - base.y);
        (x * v - y * u).atan2(x * u + y * v).abs().to_degrees() > LEAVING_THE_SHAFT
    })?;
    let (shaft, head) = (&points[..=base_index], &points[base_index..]);
    let base = points[base_index];
    let fit = LineFit::of(shaft)?;
    if fit.length < SHORTEST_SHAFT || !fit.is_steady() {
        return None;
    }
    let bow = if fit.bow.abs() < STRAIGHT_BELOW * fit.length {
        0.0
    } else {
        fit.bow
    };
    // The way forward at the end of the shaft.
    let (chord_x, chord_y) = (
        (base.x - tail.x) / fit.length,
        (base.y - tail.y) / fit.length,
    );
    let turn = 4.0 * bow / fit.length;
    let (x, y) = (chord_x + turn * chord_y, chord_y - turn * chord_x);
    let norm = x.hypot(y);
    let (x, y) = (x / norm, y / norm);
    let places: Vec<(f32, f32)> = head
        .iter()
        .map(|point| {
            let (dx, dy) = (point.x - base.x, point.y - base.y);
            (dx * x + dy * y, x * dy - y * dx)
        })
        .collect();
    let farthest = |measure: fn((f32, f32)) -> f32| {
        (0..places.len())
            .max_by(|&one, &other| measure(places[one]).total_cmp(&measure(places[other])))
    };
    let apex = farthest(|place| place.0)?;
    let right = farthest(|place| place.1)?;
    let left = farthest(|place| -place.1)?;
    let ahead = places[apex].0;
    let (right_width, left_width) = (places[right].1, -places[left].1);
    let size = ahead.max(right_width).max(left_width);
    let shortest = SHORTEST_BARB.max(SHORTEST_BARB_SHARE * fit.length);
    let narrow = right_width.min(left_width);
    if ahead < shortest
        || size > LARGEST_HEAD_AHEAD * fit.length
        || narrow < shortest.max(0.25 * ahead)
        || right_width.max(left_width) > MOST_LOPSIDED * narrow
        // The head has some length, and the two corners stay at its back.
        || ahead < 0.5 * right_width.max(left_width)
        || places[right].0.min(places[left].0) < -0.5 * ahead
        || places[right].0.max(places[left].0) > 0.6 * ahead
    {
        return None;
    }
    let corners = [head[apex], head[right], head[left]];
    let strays = head.iter().any(|point| {
        !polygon_contains(&corners, *point)
            && (0..3).all(|side| {
                point.distance_to_segment(corners[side], corners[(side + 1) % 3])
                    > HEAD_STRAY * size
            })
    });
    if strays {
        return None;
    }
    let drawn = |from: CanvasPoint, to: CanvasPoint, share: f32, within: f32| {
        let place = between(from, to, share);
        head.windows(2)
            .any(|pair| place.distance_to_segment(pair[0], pair[1]) <= within)
    };
    // Both branches run from a corner to the point.
    let near_branch = BRANCH_DRAWN_WITHIN * size;
    if !drawn(corners[0], corners[1], 0.5, near_branch)
        || !drawn(corners[0], corners[2], 0.5, near_branch)
    {
        return None;
    }
    // A triangle has its back drawn too, on both sides of the shaft; a ">"
    // is open there.
    let filled = [0.3, 0.7]
        .into_iter()
        .all(|share| drawn(corners[1], corners[2], share, BACK_DRAWN_WITHIN * narrow));

    let half_width = (right_width + left_width) / 2.0;
    let tip = CanvasPoint::new(base.x + x * ahead, base.y + y * ahead);
    let corner = |side: f32| {
        CanvasPoint::new(
            base.x - y * side * half_width,
            base.y + x * side * half_width,
        )
    };
    let first_side = if right < left { 1.0 } else { -1.0 };
    Some(ArrowFit {
        tail,
        shaft_end: base,
        bow,
        head: ArrowHead {
            tip,
            barbs: [corner(first_side), corner(-first_side)],
            filled,
            sure: right_width.max(left_width) <= 1.35 * narrow,
        },
    })
}

/// An arrow drawn as a shaft up to its tip, then the head.
fn fit_shaft_to_tip(points: &[CanvasPoint]) -> Option<ArrowFit> {
    let tail = *points.first()?;
    let reach = points
        .iter()
        .map(|point| tail.distance_to(*point))
        .fold(0.0, f32::max);
    // The tip: the first far point the pen turns at (a filled head comes
    // back to it later).
    let mut tip_index = points
        .iter()
        .position(|point| tail.distance_to(*point) >= 0.95 * reach)?;
    while points
        .get(tip_index + 1)
        .is_some_and(|next| tail.distance_to(*next) >= tail.distance_to(points[tip_index]))
    {
        tip_index += 1;
    }
    let (shaft, head) = (&points[..=tip_index], &points[tip_index..]);
    let tip = points[tip_index];
    let fit = LineFit::of(shaft)?;
    if fit.length < SHORTEST_SHAFT || !fit.is_steady() {
        return None;
    }
    let bow = if fit.bow.abs() < STRAIGHT_BELOW * fit.length {
        0.0
    } else {
        fit.bow
    };

    // The way back along the shaft from the tip (along its end, when bowed).
    let (chord_x, chord_y) = ((tip.x - tail.x) / fit.length, (tip.y - tail.y) / fit.length);
    let turn = 4.0 * bow / fit.length;
    let (back_x, back_y) = (-(chord_x + turn * chord_y), -(chord_y - turn * chord_x));
    let norm = back_x.hypot(back_y);
    let (back_x, back_y) = (back_x / norm, back_y / norm);

    let mut sides: [Option<Barb>; 2] = [None, None];
    for (index, point) in head.iter().enumerate() {
        let (x, y) = (point.x - tip.x, point.y - tip.y);
        let (behind, beside) = (x * back_x + y * back_y, back_x * y - back_y * x);
        let length = x.hypot(y);
        let side = &mut sides[usize::from(beside < 0.0)];
        if side.is_none_or(|barb| length > barb.length) {
            *side = Some(Barb {
                index,
                length,
                spread: beside.abs().atan2(behind),
            });
        }
    }
    let [Some(left), Some(right)] = sides else {
        return None;
    };
    let shortest = SHORTEST_BARB.max(SHORTEST_BARB_SHARE * fit.length);
    let fits = |barb: Barb| {
        barb.length >= shortest
            && barb.length <= LONGEST_BARB_SHARE * fit.length
            && (BARB_ANGLES.0..=BARB_ANGLES.1).contains(&barb.spread.to_degrees())
    };
    let lopsided = left.length.max(right.length) / left.length.min(right.length);
    if !fits(left) || !fits(right) || lopsided > MOST_LOPSIDED {
        return None;
    }

    let length = (left.length + right.length) / 2.0;
    let (first, second) = if left.index < right.index {
        (left, right)
    } else {
        (right, left)
    };
    let (corner, far_corner) = (head[first.index], head[second.index]);
    let strays = head.iter().any(|point| {
        !polygon_contains(&[tip, corner, far_corner], *point)
            && [(tip, corner), (corner, far_corner), (far_corner, tip)]
                .iter()
                .all(|(from, to)| point.distance_to_segment(*from, *to) > HEAD_STRAY * length)
    });
    if strays {
        return None;
    }
    let comes_back = |point: &CanvasPoint| point.distance_to(tip) <= BACK_TO_TIP * length;
    let filled = !head[first.index..=second.index].iter().any(comes_back);
    // A filled head is a closed triangle.
    if filled && !head.last().is_some_and(comes_back) {
        return None;
    }

    let spread = (left.spread + right.spread) / 2.0;
    let barb = |barb: Barb| {
        // The same side as the one drawn: the left of the way back.
        let angle = if barb.index == left.index {
            spread
        } else {
            -spread
        };
        let (sin, cos) = angle.sin_cos();
        CanvasPoint::new(
            tip.x + length * (back_x * cos - back_y * sin),
            tip.y + length * (back_x * sin + back_y * cos),
        )
    };
    let neat = |barb: Barb| {
        (22.0..=50.0).contains(&barb.spread.to_degrees())
            && (0.1..=0.35).contains(&(barb.length / fit.length))
    };
    let sure = neat(left)
        && neat(right)
        && lopsided <= 1.35
        && (left.spread - right.spread).abs().to_degrees() <= 12.0;
    Some(ArrowFit {
        tail,
        shaft_end: tip,
        bow,
        head: ArrowHead {
            tip,
            barbs: [barb(first), barb(second)],
            filled,
            sure,
        },
    })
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
