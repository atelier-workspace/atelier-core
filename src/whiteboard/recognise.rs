//! Turning a shape drawn by hand into a real shape: the iPad's "draw it,
//! hold the pen at the end" (ADR 0093).
//!
//! The drawing is compared with the outline of each form that fits its
//! bounds; the form whose outline it follows closely, and clearly closer
//! than any other, wins. A drawing that fills nearly all of its bounds can
//! only be a rectangle, so that one needs no clear win. When the drawing is
//! open, crosses itself or follows no outline well, nothing is recognised:
//! a word must never turn into a rectangle.

use std::f32::consts::TAU;

use super::element::ShapeForm;
use super::geometry::{CanvasPoint, CanvasRect};

/// The fewest points a drawing needs to be a shape.
const FEWEST_POINTS: usize = 6;

/// The smallest side a recognised shape can have, in canvas units.
const SMALLEST_SIDE: f32 = 16.0;

/// How far from its start the drawing may end, as a share of its bounds'
/// longer side, for it to count as closed.
const CLOSING_GAP: f32 = 0.25;

/// How much longer than the outline of its convex hull the drawing may
/// be: a little for overshoot, not a scribble going round twice.
const LONGEST_PATH: f32 = 1.4;

/// The share of its convex hull a closed drawing must cover: a star or a
/// scribble leaves holes.
const HULL_COVERED: f32 = 0.7;

/// How far, on average, the drawing may stray from a form's outline, as
/// a share of the mean of its bounds' sides.
const MOST_STRAY: f32 = 0.06;

/// How much closer than every other form the winner must be.
const CLEAR_WIN: f32 = 1.3;

/// The share of its bounds a drawing's convex hull must fill to be a
/// rectangle without a clear win. No other form can fill as much: an
/// ellipse fills 79 % of its bounds, a diamond or a triangle half.
const RECTANGLE_FILL: f32 = 0.9;

/// How much longer than its other side an ellipse's longer side must be
/// to stay an ellipse: a rounder one was meant as a circle.
const OVAL_ASPECT: f32 = 1.35;

/// How many points stand for an ellipse's outline.
const ELLIPSE_POINTS: usize = 64;

/// The forms a drawing can become.
const RECOGNISED_FORMS: [ShapeForm; 5] = [
    ShapeForm::Rectangle,
    ShapeForm::Ellipse,
    ShapeForm::Diamond,
    ShapeForm::TriangleUp,
    ShapeForm::TriangleDown,
];

/// The shape a hand drawing through `points` stands for, and the frame
/// to give it (the drawing's bounds): a rectangle, an ellipse, a diamond
/// or a triangle. A nearly round drawing gives a perfect circle (a square
/// frame on the drawing's centre); only a clearly oval one stays an
/// ellipse (its longer side at least 1.35 times the other). `None` when
/// unsure: an open line, a scribble, a word.
///
/// ```
/// use atelier_core::{CanvasPoint, ShapeForm, recognise_shape};
///
/// let corners = [(0.0, 0.0), (200.0, 0.0), (200.0, 100.0), (0.0, 100.0), (0.0, 0.0)];
/// let mut drawn = Vec::new();
/// for pair in corners.windows(2) {
///     for step in 0..10 {
///         let t = step as f32 / 10.0;
///         let (from, to) = (pair[0], pair[1]);
///         drawn.push(CanvasPoint::new(
///             from.0 + (to.0 - from.0) * t,
///             from.1 + (to.1 - from.1) * t,
///         ));
///     }
/// }
/// let (form, frame) = recognise_shape(&drawn).unwrap();
/// assert_eq!(form, ShapeForm::Rectangle);
/// assert_eq!(frame.size.width, 200.0);
///
/// let line = [CanvasPoint::new(0.0, 0.0), CanvasPoint::new(300.0, 10.0)];
/// assert_eq!(recognise_shape(&line), None);
/// ```
pub fn recognise_shape(points: &[CanvasPoint]) -> Option<(ShapeForm, CanvasRect)> {
    if points.len() < FEWEST_POINTS || points.iter().any(|point| !point.is_finite()) {
        return None;
    }
    let frame = CanvasRect::around(points.iter().copied())?;
    let (width, height) = (frame.size.width, frame.size.height);
    if width < SMALLEST_SIDE || height < SMALLEST_SIDE {
        return None;
    }
    let first = *points.first()?;
    let last = *points.last()?;
    // Closed when the pen ends near where it started, or went on a little
    // past it: near one of the first quarter of the points.
    let first_quarter = &points[..points.len().div_ceil(4)];
    let gap = first_quarter
        .iter()
        .map(|point| point.distance_to(last))
        .fold(f32::INFINITY, f32::min);
    if gap > CLOSING_GAP * width.max(height) {
        return None;
    }
    let mut closed = points.to_vec();
    closed.push(first);

    let hull = convex_hull(points);
    let hull_area = polygon_area(&hull);
    if hull_area <= 0.0
        || path_length(&closed) > LONGEST_PATH * path_length(&closed_ring(&hull))
        || polygon_area(&closed) < HULL_COVERED * hull_area
    {
        return None;
    }

    let scale = (width + height) / 2.0;
    let mut strays: Vec<(ShapeForm, f32)> = RECOGNISED_FORMS
        .iter()
        .map(|form| {
            let outline = ideal_outline(*form, frame, points);
            (*form, stray(&closed, &outline) / scale)
        })
        .collect();
    strays.sort_by(|first, second| first.1.total_cmp(&second.1));
    let (best, best_stray) = strays[0];
    let runner_up = strays[1].1;
    // A wavering side pushes the bounds outwards, away from the rest of the
    // drawing: a rectangle's outline then strays more and an ellipse's less,
    // until neither wins clearly. How much of the bounds is filled still
    // tells them apart.
    let fills_its_bounds =
        best == ShapeForm::Rectangle && hull_area >= RECTANGLE_FILL * width * height;
    let clear_win = runner_up >= CLEAR_WIN * best_stray;
    if best_stray > MOST_STRAY || !(clear_win || fills_its_bounds) {
        return None;
    }
    if best == ShapeForm::Ellipse && width.max(height) < OVAL_ASPECT * width.min(height) {
        return Some((best, circle_in(frame)));
    }
    Some((best, frame))
}

/// The square with the same centre as `frame` and the mean of its sides:
/// the circle a nearly round drawing was meant to be.
fn circle_in(frame: CanvasRect) -> CanvasRect {
    let side = (frame.size.width + frame.size.height) / 2.0;
    let centre = frame.centre();
    CanvasRect::new(
        CanvasPoint::new(centre.x - side / 2.0, centre.y - side / 2.0),
        super::geometry::CanvasSize::new(side, side),
    )
}

/// The closed outline a drawing of `form` in `frame` should follow. A
/// triangle's tip goes where the drawing's tip is: by hand it is rarely
/// in the middle.
fn ideal_outline(form: ShapeForm, frame: CanvasRect, points: &[CanvasPoint]) -> Vec<CanvasPoint> {
    let (left, top) = (frame.origin.x, frame.origin.y);
    let (right, bottom) = (frame.right(), frame.bottom());
    let (middle_x, middle_y) = (frame.centre().x, frame.centre().y);
    let at = CanvasPoint::new;
    let ring = match form {
        ShapeForm::Rectangle => vec![
            at(left, top),
            at(right, top),
            at(right, bottom),
            at(left, bottom),
        ],
        ShapeForm::Diamond => vec![
            at(middle_x, top),
            at(right, middle_y),
            at(middle_x, bottom),
            at(left, middle_y),
        ],
        ShapeForm::TriangleUp => {
            let tip = points
                .iter()
                .min_by(|first, second| first.y.total_cmp(&second.y))
                .map_or(middle_x, |point| point.x);
            vec![at(tip, top), at(right, bottom), at(left, bottom)]
        }
        ShapeForm::TriangleDown => {
            let tip = points
                .iter()
                .max_by(|first, second| first.y.total_cmp(&second.y))
                .map_or(middle_x, |point| point.x);
            vec![at(left, top), at(right, top), at(tip, bottom)]
        }
        _ => (0..ELLIPSE_POINTS)
            .map(|step| {
                let angle = TAU * step as f32 / ELLIPSE_POINTS as f32;
                at(
                    middle_x + frame.size.width / 2.0 * angle.cos(),
                    middle_y + frame.size.height / 2.0 * angle.sin(),
                )
            })
            .collect(),
    };
    closed_ring(&ring)
}

/// How far apart the drawing `drawn` and the outline `outline` are, both
/// open polylines: the mean distance from each one's points to the other
/// line, both ways, so a drawing that follows only part of an outline
/// strays too.
fn stray(drawn: &[CanvasPoint], outline: &[CanvasPoint]) -> f32 {
    let outline_points = resampled(outline, drawn.len().max(ELLIPSE_POINTS));
    let there = mean_distance(drawn, outline);
    let back = mean_distance(&outline_points, drawn);
    (there + back) / 2.0
}

/// The mean distance from `points` to the polyline `line`.
fn mean_distance(points: &[CanvasPoint], line: &[CanvasPoint]) -> f32 {
    let total: f32 = points
        .iter()
        .map(|point| {
            line.windows(2)
                .map(|piece| point.distance_to_segment(piece[0], piece[1]))
                .fold(f32::INFINITY, f32::min)
        })
        .sum();
    total / points.len() as f32
}

/// `count` points spread evenly along the polyline `line`.
fn resampled(line: &[CanvasPoint], count: usize) -> Vec<CanvasPoint> {
    let length = path_length(line);
    if length <= 0.0 || count == 0 {
        return line.to_vec();
    }
    let step = length / count as f32;
    let mut points = Vec::with_capacity(count);
    let mut wanted = 0.0;
    let mut walked = 0.0;
    for piece in line.windows(2) {
        let piece_length = piece[0].distance_to(piece[1]);
        while wanted <= walked + piece_length && points.len() < count {
            let t = if piece_length > 0.0 {
                (wanted - walked) / piece_length
            } else {
                0.0
            };
            points.push(CanvasPoint::new(
                piece[0].x + (piece[1].x - piece[0].x) * t,
                piece[0].y + (piece[1].y - piece[0].y) * t,
            ));
            wanted += step;
        }
        walked += piece_length;
    }
    points
}

/// `ring` with its first point again at the end.
fn closed_ring(ring: &[CanvasPoint]) -> Vec<CanvasPoint> {
    let mut closed = ring.to_vec();
    if let Some(first) = ring.first() {
        closed.push(*first);
    }
    closed
}

/// The length of the polyline `line`.
fn path_length(line: &[CanvasPoint]) -> f32 {
    line.windows(2)
        .map(|piece| piece[0].distance_to(piece[1]))
        .sum()
}

/// The area a closed polygon encloses (its last point joins its first),
/// whichever way it turns; where it crosses itself, the loops turning
/// opposite ways take from each other.
fn polygon_area(polygon: &[CanvasPoint]) -> f32 {
    let Some(last) = polygon.last() else {
        return 0.0;
    };
    let mut previous = *last;
    let mut twice = 0.0;
    for point in polygon {
        twice += previous.x * point.y - point.x * previous.y;
        previous = *point;
    }
    twice.abs() / 2.0
}

/// The convex hull of `points`, turning one way (Andrew's monotone chain).
fn convex_hull(points: &[CanvasPoint]) -> Vec<CanvasPoint> {
    let mut sorted = points.to_vec();
    sorted.sort_by(|first, second| {
        first
            .x
            .total_cmp(&second.x)
            .then(first.y.total_cmp(&second.y))
    });
    sorted.dedup();
    if sorted.len() < 3 {
        return sorted;
    }
    let turn = |origin: CanvasPoint, first: CanvasPoint, second: CanvasPoint| {
        (first.x - origin.x) * (second.y - origin.y) - (first.y - origin.y) * (second.x - origin.x)
    };
    let mut hull: Vec<CanvasPoint> = Vec::with_capacity(sorted.len() * 2);
    for pass in [sorted.clone(), sorted.into_iter().rev().collect()] {
        let start = hull.len();
        for point in pass {
            while hull.len() >= start + 2
                && turn(hull[hull.len() - 2], hull[hull.len() - 1], point) <= 0.0
            {
                hull.pop();
            }
            hull.push(point);
        }
        hull.pop();
    }
    hull
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// A hand drawing of `form` in a `width` by `height` frame at (100,
    /// 50): about 60 points along its outline, from a point a share
    /// `start` of the way round, each moved by up to `noise` (a share of
    /// the mean side), going round once and `overshoot` more.
    fn drawn(
        form: ShapeForm,
        width: f32,
        height: f32,
        start: f32,
        overshoot: f32,
        noise: &[(f32, f32)],
    ) -> Vec<CanvasPoint> {
        let frame = CanvasRect::new(
            CanvasPoint::new(100.0, 50.0),
            super::super::geometry::CanvasSize::new(width, height),
        );
        let outline = ideal_outline(form, frame, &[]);
        let length = path_length(&outline);
        let ring = resampled(&outline, 240);
        let scale = (width + height) / 2.0;
        let count = noise.len();
        (0..count)
            .map(|index| {
                let share = start + (1.0 + overshoot) * index as f32 / (count - 1) as f32;
                let at = ((share.fract() * ring.len() as f32) as usize).min(ring.len() - 1);
                let (dx, dy) = noise[index];
                let _ = length;
                CanvasPoint::new(ring[at].x + dx * scale, ring[at].y + dy * scale)
            })
            .collect()
    }

    fn noise(most: f32) -> impl Strategy<Value = Vec<(f32, f32)>> {
        proptest::collection::vec((-most..most, -most..most), 60)
    }

    proptest! {
        #[test]
        fn a_noisy_drawing_of_a_form_becomes_that_form(
            form_index in 0..RECOGNISED_FORMS.len(),
            width in 60.0f32..400.0,
            aspect in 0.6f32..1.6,
            start in 0.0f32..1.0,
            overshoot in 0.0f32..0.08,
            noise in noise(0.03),
        ) {
            let form = RECOGNISED_FORMS[form_index];
            let height = width * aspect;
            let points = drawn(form, width, height, start, overshoot, &noise);
            let (found, frame) = recognise_shape(&points)
                .unwrap_or_else(|| panic!("{form:?} not recognised"));
            prop_assert_eq!(found, form);
            if form != ShapeForm::Ellipse {
                prop_assert!((frame.size.width - width).abs() < 0.1 * width);
                prop_assert!((frame.size.height - height).abs() < 0.1 * height);
            }
        }

        #[test]
        fn a_nearly_round_drawing_becomes_a_perfect_circle(
            width in 60.0f32..400.0,
            aspect in 0.85f32..1.18,
            start in 0.0f32..1.0,
            noise in noise(0.03),
        ) {
            let height = width * aspect;
            let points = drawn(ShapeForm::Ellipse, width, height, start, 0.03, &noise);
            let (found, frame) = recognise_shape(&points).unwrap();
            prop_assert_eq!(found, ShapeForm::Ellipse);
            prop_assert_eq!(frame.size.width, frame.size.height);
            let bounds = CanvasRect::around(points.iter().copied()).unwrap();
            prop_assert!(frame.centre().distance_to(bounds.centre()) < 0.01);
        }

        #[test]
        fn a_clearly_oval_drawing_stays_an_ellipse(
            width in 60.0f32..400.0,
            aspect in 1.6f32..2.5,
            tall in any::<bool>(),
            start in 0.0f32..1.0,
            noise in noise(0.02),
        ) {
            let (width, height) = if tall { (width, width * aspect) } else { (width * aspect, width) };
            let points = drawn(ShapeForm::Ellipse, width, height, start, 0.03, &noise);
            let (found, frame) = recognise_shape(&points).unwrap();
            prop_assert_eq!(found, ShapeForm::Ellipse);
            prop_assert!((frame.size.width - width).abs() < 0.1 * width);
            prop_assert!((frame.size.height - height).abs() < 0.1 * height);
        }

        #[test]
        fn a_drawing_left_open_is_no_shape(
            form_index in 0..RECOGNISED_FORMS.len(),
            width in 60.0f32..400.0,
            start in 0.0f32..1.0,
            noise in noise(0.01),
        ) {
            let form = RECOGNISED_FORMS[form_index];
            // Three fifths of the way round, then the pen lifts.
            let points = drawn(form, width, width, start, -0.4, &noise);
            prop_assert_eq!(recognise_shape(&points), None);
        }

        #[test]
        fn a_scribble_is_no_shape(
            places in proptest::collection::vec((0.0f32..200.0, 0.0f32..200.0), 20..80),
        ) {
            let mut points: Vec<CanvasPoint> = places
                .iter()
                .map(|(x, y)| CanvasPoint::new(*x, *y))
                .collect();
            // Closed, so only the scribble itself can refuse it.
            points.push(points[0]);
            prop_assert_eq!(recognise_shape(&points), None);
        }
    }

    #[test]
    fn a_straight_line_a_dot_and_a_zigzag_are_no_shape() {
        let line: Vec<CanvasPoint> = (0..20)
            .map(|step| CanvasPoint::new(step as f32 * 10.0, 5.0))
            .collect();
        assert_eq!(recognise_shape(&line), None);
        assert_eq!(recognise_shape(&[CanvasPoint::new(3.0, 3.0); 10]), None);
        // Back and forth along a line, ending where it started.
        let mut there_and_back = line.clone();
        there_and_back.extend(line.iter().rev());
        assert_eq!(recognise_shape(&there_and_back), None);
        let zigzag: Vec<CanvasPoint> = (0..20)
            .map(|step| {
                CanvasPoint::new(step as f32 * 10.0, if step % 2 == 0 { 0.0 } else { 60.0 })
            })
            .collect();
        assert_eq!(recognise_shape(&zigzag), None);
    }

    #[test]
    fn a_triangle_with_its_tip_off_centre_is_still_a_triangle() {
        let corners = [(0.0, 200.0), (40.0, 0.0), (200.0, 200.0), (0.0, 200.0)];
        let mut points = Vec::new();
        for pair in corners.windows(2) {
            for step in 0..15 {
                let t = step as f32 / 15.0;
                points.push(CanvasPoint::new(
                    pair[0].0 + (pair[1].0 - pair[0].0) * t,
                    pair[0].1 + (pair[1].1 - pair[0].1) * t,
                ));
            }
        }
        assert_eq!(
            recognise_shape(&points).map(|(form, _)| form),
            Some(ShapeForm::TriangleUp)
        );
    }

    /// A rectangle of 60 by 46 whose sides waver by up to `waver` units
    /// on each side of the straight line.
    fn wavering_rectangle(waver: f32) -> Vec<CanvasPoint> {
        let corners: [(f32, f32); 4] = [(0.0, 0.0), (60.0, 0.0), (60.0, 46.0), (0.0, 46.0)];
        let mut points = Vec::new();
        for side in 0..4 {
            let (from, to) = (corners[side], corners[(side + 1) % 4]);
            let (along_x, along_y) = (to.0 - from.0, to.1 - from.1);
            let length = along_x.hypot(along_y);
            for step in 0..16 {
                let share = step as f32 / 16.0;
                let away = waver * (share * 2.0 * TAU).sin();
                points.push(CanvasPoint::new(
                    from.0 + along_x * share + along_y / length * away,
                    from.1 + along_y * share - along_x / length * away,
                ));
            }
        }
        points
    }

    #[test]
    fn a_small_rectangle_with_wavering_sides_is_a_rectangle() {
        for waver in [1.0, 2.2, 2.5] {
            assert_eq!(
                recognise_shape(&wavering_rectangle(waver)).map(|(form, _)| form),
                Some(ShapeForm::Rectangle),
                "sides wavering by {waver}"
            );
        }
    }

    #[test]
    fn a_half_disc_is_no_shape() {
        // Round on the right, straight on the left: as near to an ellipse
        // as to a rectangle, and it fills its frame no more than an ellipse.
        let mut points: Vec<CanvasPoint> = (0..=40)
            .map(|step| {
                let angle = TAU * (step as f32 / 80.0 - 0.25);
                CanvasPoint::new(100.0 * angle.cos(), 100.0 * angle.sin())
            })
            .collect();
        points.extend((1..=20).map(|step| CanvasPoint::new(0.0, 100.0 - 10.0 * step as f32)));
        assert_eq!(recognise_shape(&points), None);
    }

    #[test]
    fn the_area_of_a_square_and_its_hull() {
        let square = [
            CanvasPoint::new(0.0, 0.0),
            CanvasPoint::new(10.0, 0.0),
            CanvasPoint::new(10.0, 10.0),
            CanvasPoint::new(0.0, 10.0),
        ];
        assert_eq!(polygon_area(&square), 100.0);
        let mut with_inside = square.to_vec();
        with_inside.push(CanvasPoint::new(5.0, 5.0));
        assert_eq!(polygon_area(&convex_hull(&with_inside)), 100.0);
    }
}
