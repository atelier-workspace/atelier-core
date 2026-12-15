//! Places, distances, sizes and rectangles on a whiteboard's canvas, in
//! canvas units: the board's own coordinates, whatever the zoom.

use serde::{Deserialize, Serialize};

/// The distance between two points of the grid elements snap to, in canvas
/// units. The default sizes of the elements are multiples of it, so their
/// edges all fall on the grid.
pub const GRID_STEP: f32 = 18.0;

/// A point on a whiteboard's canvas, in canvas units: the board's own
/// coordinates, whatever the zoom. `x` grows to the right, `y` downwards.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CanvasPoint {
    /// Distance from the canvas's origin, to the right.
    pub x: f32,
    /// Distance from the canvas's origin, downwards.
    pub y: f32,
}

impl CanvasPoint {
    /// The point at `x`, `y`.
    pub fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    /// Whether both coordinates are ordinary numbers (neither infinite nor
    /// "not a number"): an element can only be drawn at such a point.
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }

    /// This point moved by `offset`: where an element goes when the
    /// selection is dragged.
    ///
    /// ```
    /// use atelier_core::{CanvasOffset, CanvasPoint};
    ///
    /// let corner = CanvasPoint::new(10.0, 20.0);
    /// assert_eq!(
    ///     corner.moved_by(CanvasOffset::new(5.0, -20.0)),
    ///     CanvasPoint::new(15.0, 0.0)
    /// );
    /// ```
    pub fn moved_by(self, offset: CanvasOffset) -> Self {
        Self::new(self.x + offset.x, self.y + offset.y)
    }

    /// The nearest point of the grid ([`GRID_STEP`]).
    ///
    /// ```
    /// use atelier_core::CanvasPoint;
    ///
    /// let near = CanvasPoint::new(40.0, -4.0);
    /// assert_eq!(near.on_grid(), CanvasPoint::new(36.0, 0.0));
    /// ```
    pub fn on_grid(self) -> Self {
        // `+ 0.0` turns the -0 of rounding into 0.
        let nearest = |length: f32| (length / GRID_STEP).round() * GRID_STEP + 0.0;
        Self::new(nearest(self.x), nearest(self.y))
    }

    /// How far `other` is from this point: what to move by to go there.
    pub fn offset_to(self, other: CanvasPoint) -> CanvasOffset {
        CanvasOffset::new(other.x - self.x, other.y - self.y)
    }

    /// The straight distance to `other`.
    pub fn distance_to(self, other: CanvasPoint) -> f32 {
        (other.x - self.x).hypot(other.y - self.y)
    }

    /// The distance to the closest point of the segment from `start` to
    /// `end`: whether a click lands on a line.
    pub fn distance_to_segment(self, start: CanvasPoint, end: CanvasPoint) -> f32 {
        let along = start.offset_to(end);
        let length_squared = along.x * along.x + along.y * along.y;
        if length_squared <= f32::EPSILON {
            return self.distance_to(start);
        }
        let from_start = start.offset_to(self);
        let share =
            ((from_start.x * along.x + from_start.y * along.y) / length_squared).clamp(0.0, 1.0);
        self.distance_to(CanvasPoint::new(
            start.x + along.x * share,
            start.y + along.y * share,
        ))
    }
}

/// A distance on a whiteboard's canvas, in canvas units: how far elements
/// move when they are dragged. Apart from [`CanvasPoint`], since a distance
/// is not a place: it can't be drawn, only added to a place.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CanvasOffset {
    /// Distance to the right (to the left when negative).
    pub x: f32,
    /// Distance downwards (upwards when negative).
    pub y: f32,
}

impl CanvasOffset {
    /// The distance of `x` to the right and `y` downwards.
    pub fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    /// Whether both distances are ordinary numbers (neither infinite nor
    /// "not a number").
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
}

/// How large something is on the canvas, in canvas units.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CanvasSize {
    /// From left to right.
    pub width: f32,
    /// From top to bottom.
    pub height: f32,
}

impl CanvasSize {
    /// The size of `width` by `height`.
    pub const fn new(width: f32, height: f32) -> Self {
        Self { width, height }
    }
}

/// A rectangle of the canvas: where an element is and how large.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CanvasRect {
    /// Its top-left corner.
    pub origin: CanvasPoint,
    /// Its size, never negative.
    pub size: CanvasSize,
}

impl CanvasRect {
    /// The rectangle of `size` whose top-left corner is `origin`.
    pub const fn new(origin: CanvasPoint, size: CanvasSize) -> Self {
        Self { origin, size }
    }

    /// The smallest rectangle holding both points, whatever their order:
    /// what a drag from one to the other draws.
    ///
    /// ```
    /// use atelier_core::{CanvasPoint, CanvasRect, CanvasSize};
    ///
    /// let drawn = CanvasRect::between(CanvasPoint::new(30.0, 0.0), CanvasPoint::new(10.0, 5.0));
    /// assert_eq!(drawn.origin, CanvasPoint::new(10.0, 0.0));
    /// assert_eq!(drawn.size, CanvasSize::new(20.0, 5.0));
    /// ```
    pub fn between(first: CanvasPoint, second: CanvasPoint) -> Self {
        Self::new(
            CanvasPoint::new(first.x.min(second.x), first.y.min(second.y)),
            CanvasSize::new((first.x - second.x).abs(), (first.y - second.y).abs()),
        )
    }

    /// Like [`between`](Self::between), with the proportions of `size`: what
    /// a drag draws with Shift held. `start` stays a corner, and the
    /// rectangle reaches as far as the axis dragged the most.
    ///
    /// ```
    /// use atelier_core::{CanvasPoint, CanvasRect, CanvasSize};
    ///
    /// let start = CanvasPoint::new(100.0, 100.0);
    /// let square = CanvasSize::new(1.0, 1.0);
    /// let drawn = CanvasRect::drawn_like(start, CanvasPoint::new(60.0, 110.0), square);
    /// assert_eq!(drawn.origin, CanvasPoint::new(60.0, 100.0));
    /// assert_eq!(drawn.size, CanvasSize::new(40.0, 40.0));
    /// ```
    pub fn drawn_like(start: CanvasPoint, end: CanvasPoint, size: CanvasSize) -> Self {
        if size.width <= 0.0 || size.height <= 0.0 {
            return Self::between(start, end);
        }
        let dragged = start.offset_to(end);
        let growth = (dragged.x.abs() / size.width).max(dragged.y.abs() / size.height);
        let reach = CanvasOffset::new(
            (size.width * growth).copysign(dragged.x),
            (size.height * growth).copysign(dragged.y),
        );
        Self::between(start, start.moved_by(reach))
    }

    /// The smallest rectangle holding every one of `points`, `None` if
    /// there are none.
    pub fn around(points: impl IntoIterator<Item = CanvasPoint>) -> Option<Self> {
        points
            .into_iter()
            .map(|point| Self::new(point, CanvasSize::default()))
            .reduce(Self::union)
    }

    /// Its right edge.
    pub fn right(self) -> f32 {
        self.origin.x + self.size.width
    }

    /// Its bottom edge.
    pub fn bottom(self) -> f32 {
        self.origin.y + self.size.height
    }

    /// Its bottom-right corner.
    pub fn opposite_corner(self) -> CanvasPoint {
        CanvasPoint::new(self.right(), self.bottom())
    }

    /// Its middle.
    pub fn centre(self) -> CanvasPoint {
        CanvasPoint::new(
            self.origin.x + self.size.width / 2.0,
            self.origin.y + self.size.height / 2.0,
        )
    }

    /// Its surface.
    pub fn area(self) -> f32 {
        self.size.width * self.size.height
    }

    /// Whether it can be drawn: at a finite place, with a finite size that
    /// isn't negative.
    pub fn is_drawable(self) -> bool {
        self.origin.is_finite()
            && self.opposite_corner().is_finite()
            && self.size.width >= 0.0
            && self.size.height >= 0.0
    }

    /// This rectangle moved by `offset`.
    pub fn moved_by(self, offset: CanvasOffset) -> Self {
        Self::new(self.origin.moved_by(offset), self.size)
    }

    /// This rectangle grown by `margin` on every side.
    pub fn grown_by(self, margin: f32) -> Self {
        Self::new(
            CanvasPoint::new(self.origin.x - margin, self.origin.y - margin),
            CanvasSize::new(
                (self.size.width + 2.0 * margin).max(0.0),
                (self.size.height + 2.0 * margin).max(0.0),
            ),
        )
    }

    /// Whether `point` is inside, edges included.
    pub fn contains(self, point: CanvasPoint) -> bool {
        point.x >= self.origin.x
            && point.x <= self.right()
            && point.y >= self.origin.y
            && point.y <= self.bottom()
    }

    /// Whether `other` is wholly inside, edges included.
    pub fn contains_rect(self, other: CanvasRect) -> bool {
        self.contains(other.origin) && self.contains(other.opposite_corner())
    }

    /// Whether the two rectangles touch, even by an edge.
    pub fn touches(self, other: CanvasRect) -> bool {
        self.origin.x <= other.right()
            && other.origin.x <= self.right()
            && self.origin.y <= other.bottom()
            && other.origin.y <= self.bottom()
    }

    /// The smallest rectangle holding both.
    pub fn union(self, other: CanvasRect) -> Self {
        let origin = CanvasPoint::new(
            self.origin.x.min(other.origin.x),
            self.origin.y.min(other.origin.y),
        );
        Self::new(
            origin,
            CanvasSize::new(
                self.right().max(other.right()) - origin.x,
                self.bottom().max(other.bottom()) - origin.y,
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, width: f32, height: f32) -> CanvasRect {
        CanvasRect::new(CanvasPoint::new(x, y), CanvasSize::new(width, height))
    }

    #[test]
    fn a_union_holds_both_rectangles() {
        let union = rect(0.0, 0.0, 10.0, 10.0).union(rect(50.0, -5.0, 10.0, 5.0));
        assert_eq!(union, rect(0.0, -5.0, 60.0, 15.0));
    }

    #[test]
    fn rectangles_sharing_an_edge_touch_and_distant_ones_do_not() {
        let square = rect(0.0, 0.0, 10.0, 10.0);
        assert!(square.touches(rect(10.0, 0.0, 5.0, 5.0)));
        assert!(!square.touches(rect(10.5, 0.0, 5.0, 5.0)));
    }

    #[test]
    fn a_point_beside_a_segment_is_as_far_as_its_closest_point() {
        let start = CanvasPoint::new(0.0, 0.0);
        let end = CanvasPoint::new(10.0, 0.0);
        assert_eq!(
            CanvasPoint::new(5.0, 3.0).distance_to_segment(start, end),
            3.0
        );
        assert_eq!(
            CanvasPoint::new(13.0, 4.0).distance_to_segment(start, end),
            5.0
        );
        assert_eq!(
            CanvasPoint::new(3.0, 4.0).distance_to_segment(start, start),
            5.0
        );
    }
}
