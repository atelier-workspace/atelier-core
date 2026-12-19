//! Picking things on a whiteboard by touch, for an app that draws all ink
//! above the elements (the iPad, ADR 0093): what a lasso takes, what a
//! finger touches, which ink a shape carries when it moves, and which
//! strokes lie in a window of the board.
//!
//! The rules live here so every app picks the same things.

use std::collections::HashSet;
use std::sync::Arc;

use super::Whiteboard;
use super::editing::Drawn;
use super::geometry::{CanvasOffset, CanvasPoint, CanvasRect};
use super::strokes::Stroke;
use crate::ids::ElementId;

/// How far a stroke written on an element may stick out of the element's
/// frame and still belong to it, in canvas units: handwriting overflows a
/// little.
pub const INK_OVERHANG: f32 = 24.0;

/// Whether `point` is inside the closed polygon `polygon` (its last point
/// joins its first). A polygon of fewer than three points holds nothing.
/// A point exactly on an edge may count as either.
pub fn polygon_contains(polygon: &[CanvasPoint], point: CanvasPoint) -> bool {
    if polygon.len() < 3 {
        return false;
    }
    // Counts the edges a ray from the point to the right crosses: inside
    // when odd.
    let mut inside = false;
    let mut previous = polygon[polygon.len() - 1];
    for &current in polygon {
        let crosses_the_ray_height = (current.y > point.y) != (previous.y > point.y);
        if crosses_the_ray_height {
            let crossing_x = current.x
                + (point.y - current.y) * (previous.x - current.x) / (previous.y - current.y);
            if point.x < crossing_x {
                inside = !inside;
            }
        }
        previous = current;
    }
    inside
}

/// Whether the rectangle `rect` is wholly inside `polygon`, judged by its
/// four corners (a lasso that dents into a rectangle between two corners
/// still takes it).
fn polygon_holds_rect(polygon: &[CanvasPoint], rect: CanvasRect) -> bool {
    let right = rect.right();
    let bottom = rect.bottom();
    [
        rect.origin,
        CanvasPoint::new(right, rect.origin.y),
        CanvasPoint::new(right, bottom),
        CanvasPoint::new(rect.origin.x, bottom),
    ]
    .into_iter()
    .all(|corner| polygon_contains(polygon, corner))
}

impl Whiteboard {
    /// Everything a lasso drawn along `lasso` takes, in drawing order:
    /// the elements and strokes **wholly** inside it (an arrow by its
    /// whole path, a stroke by all its points, a section only when wholly
    /// inside like the rest). A lasso of fewer than three points takes
    /// nothing.
    pub fn inside_lasso(&self, lasso: &[CanvasPoint]) -> Vec<ElementId> {
        if lasso.len() < 3 {
            return Vec::new();
        }
        self.drawing_order()
            .iter()
            .filter(|drawn| match drawn {
                Drawn::Stroke(stroke) => stroke
                    .points
                    .iter()
                    .all(|point| polygon_contains(lasso, stroke.drawn_place(*point))),
                Drawn::Element(element) => match self.connector_path(element.id) {
                    Some(path) => path.iter().all(|point| polygon_contains(lasso, *point)),
                    None => polygon_holds_rect(lasso, element.frame),
                },
            })
            .map(Drawn::id)
            .collect()
    }

    /// What a finger touches at `point`, as the iPad draws the board: the
    /// frontmost stroke near the point first (all ink is drawn above the
    /// elements), else the frontmost element ([`element_at`](Self::element_at),
    /// a section by its title and edges only). A line is touched from
    /// `margin` away.
    pub fn touched_at(&self, point: CanvasPoint, margin: f32) -> Option<ElementId> {
        let frontmost_stroke = self
            .strokes
            .iter()
            .filter(|stroke| stroke.is_near(point, margin))
            .max_by(|first, second| back_to_front(first, second))
            .map(|stroke| stroke.id);
        frontmost_stroke.or_else(|| {
            self.drawing_order()
                .iter()
                .rev()
                .find_map(|drawn| match drawn {
                    Drawn::Element(element) if self.is_touched(element, point, margin) => {
                        Some(element.id)
                    }
                    _ => None,
                })
        })
    }

    /// The strokes written on the element `id`: in front of it, and lying
    /// on its frame (their middle inside, sticking out by at most
    /// [`INK_OVERHANG`]). They belong to it and move with it. A section
    /// holds what lies in it its own way (see
    /// [`section_contents`](Self::section_contents)), and an arrow holds
    /// no ink: both give nothing here.
    pub fn ink_on(&self, id: ElementId) -> Vec<ElementId> {
        let Some(element) = self.element(id) else {
            return Vec::new();
        };
        if element.is_section() || element.connector().is_some() {
            return Vec::new();
        }
        let frame = element.frame;
        let reach = frame.grown_by(INK_OVERHANG);
        self.strokes
            .iter()
            .filter(|stroke| stroke.layer > element.layer)
            .filter(|stroke| {
                let bounds = stroke.bounds();
                frame.contains(bounds.centre()) && reach.contains_rect(bounds)
            })
            .map(|stroke| stroke.id)
            .collect()
    }

    /// Everything that moves when `ids` are dragged: `ids`, what the
    /// sections among them hold, and the ink written on each element that
    /// moves ([`ink_on`](Self::ink_on)), each once. The app asks it
    /// **before** a drag, to move the ink live.
    pub fn carried_by_move(&self, ids: &[ElementId]) -> Vec<ElementId> {
        let mut all = self.with_section_contents(ids);
        let mut seen: HashSet<ElementId> = all.iter().copied().collect();
        let elements_moved: Vec<ElementId> = all
            .iter()
            .copied()
            .filter(|id| self.element(*id).is_some())
            .collect();
        for element in elements_moved {
            for stroke in self.ink_on(element) {
                if seen.insert(stroke) {
                    all.push(stroke);
                }
            }
        }
        all
    }

    /// Moves `ids` by `offset` with everything they carry
    /// ([`carried_by_move`](Self::carried_by_move)): like
    /// [`move_by`](Self::move_by), plus the ink written on the elements.
    /// Returns whether it moved them (see `move_by`).
    pub fn move_carrying_ink(&mut self, ids: &[ElementId], offset: CanvasOffset) -> bool {
        let carried = self.carried_by_move(ids);
        self.move_by(&carried, offset)
    }

    /// The strokes whose drawn rectangle touches `area`, back to front: the
    /// ink an app shows in a window of the board.
    pub fn strokes_touching(&self, area: CanvasRect) -> Vec<Arc<Stroke>> {
        let mut found: Vec<Arc<Stroke>> = self
            .strokes
            .iter()
            .filter(|stroke| area.touches(stroke.bounds()))
            .cloned()
            .collect();
        found.sort_by(|first, second| back_to_front(first, second));
        found
    }

    /// Every stroke, back to front (by layer, then when it was started,
    /// then by id): the order the ink is drawn in.
    pub fn strokes_back_to_front(&self) -> Vec<Arc<Stroke>> {
        let mut all: Vec<Arc<Stroke>> = self.strokes.iter().cloned().collect();
        all.sort_by(|first, second| back_to_front(first, second));
        all
    }
}

/// The order strokes are drawn in: by layer, then when they were started,
/// then by id.
fn back_to_front(first: &Stroke, second: &Stroke) -> std::cmp::Ordering {
    (first.layer.cmp(&second.layer))
        .then(first.started_at.total_cmp(&second.started_at))
        .then(first.id.cmp(&second.id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::OptionColor;
    use crate::whiteboard::element::{ElementKind, Shape, ShapeForm, WhiteboardElement};
    use crate::whiteboard::geometry::CanvasSize;
    use crate::whiteboard::strokes::tests::stroke_through;

    fn rect(x: f32, y: f32, width: f32, height: f32) -> CanvasRect {
        CanvasRect::new(CanvasPoint::new(x, y), CanvasSize::new(width, height))
    }

    fn square_lasso(x: f32, y: f32, side: f32) -> Vec<CanvasPoint> {
        vec![
            CanvasPoint::new(x, y),
            CanvasPoint::new(x + side, y),
            CanvasPoint::new(x + side, y + side),
            CanvasPoint::new(x, y + side),
        ]
    }

    fn add_shape(board: &mut Whiteboard, frame: CanvasRect) -> ElementId {
        board.add_element(WhiteboardElement::new(
            ElementKind::Shape(Shape::new(ShapeForm::Rectangle)),
            frame,
        ))
    }

    fn add_ink(board: &mut Whiteboard, places: &[(f32, f32)]) -> ElementId {
        board.add_stroke(stroke_through(places))
    }

    #[test]
    fn a_polygon_holds_the_points_inside_it_even_when_concave() {
        // A "C": the notch on the right is outside.
        let c_shape = [
            CanvasPoint::new(0.0, 0.0),
            CanvasPoint::new(30.0, 0.0),
            CanvasPoint::new(30.0, 10.0),
            CanvasPoint::new(10.0, 10.0),
            CanvasPoint::new(10.0, 20.0),
            CanvasPoint::new(30.0, 20.0),
            CanvasPoint::new(30.0, 30.0),
            CanvasPoint::new(0.0, 30.0),
        ];
        assert!(polygon_contains(&c_shape, CanvasPoint::new(5.0, 15.0)));
        assert!(!polygon_contains(&c_shape, CanvasPoint::new(20.0, 15.0)));
        assert!(!polygon_contains(&c_shape, CanvasPoint::new(-1.0, 15.0)));
        assert!(!polygon_contains(&c_shape[..2], CanvasPoint::new(5.0, 0.0)));
    }

    #[test]
    fn a_lasso_takes_only_what_is_wholly_inside_ink_and_elements_alike() {
        let mut board = Whiteboard::new("Plan");
        let inside = add_shape(&mut board, rect(10.0, 10.0, 50.0, 50.0));
        let across = add_shape(&mut board, rect(150.0, 10.0, 100.0, 50.0));
        let ink_inside = add_ink(&mut board, &[(20.0, 100.0), (80.0, 120.0)]);
        let ink_across = add_ink(&mut board, &[(20.0, 150.0), (300.0, 150.0)]);
        let section = board.add_element(WhiteboardElement::new(
            ElementKind::Section {
                title: "Big".into(),
                color: OptionColor::Default,
            },
            rect(-100.0, -100.0, 500.0, 500.0),
        ));

        let taken = board.inside_lasso(&square_lasso(0.0, 0.0, 200.0));

        assert!(taken.contains(&inside));
        assert!(taken.contains(&ink_inside));
        assert!(!taken.contains(&across));
        assert!(!taken.contains(&ink_across));
        assert!(
            !taken.contains(&section),
            "a section only when wholly inside"
        );
        assert!(
            board
                .inside_lasso(&square_lasso(-200.0, -200.0, 900.0))
                .contains(&section)
        );
        assert!(
            board
                .inside_lasso(&square_lasso(0.0, 0.0, 200.0)[..2])
                .is_empty()
        );
    }

    #[test]
    fn a_finger_touches_ink_before_the_element_under_it() {
        let mut board = Whiteboard::new("Plan");
        let shape = add_shape(&mut board, rect(0.0, 0.0, 100.0, 100.0));
        let ink = add_ink(&mut board, &[(10.0, 50.0), (90.0, 50.0)]);
        // Sent behind the shape, as the desktop can: the iPad still draws
        // it on top, so a finger takes it first.
        board.reorder(&[ink], crate::whiteboard::LayerMove::ToBack);

        assert_eq!(
            board.element_at(CanvasPoint::new(50.0, 50.0), 4.0),
            Some(shape)
        );
        assert_eq!(
            board.touched_at(CanvasPoint::new(50.0, 50.0), 4.0),
            Some(ink)
        );
        assert_eq!(
            board.touched_at(CanvasPoint::new(50.0, 20.0), 4.0),
            Some(shape)
        );
        assert_eq!(board.touched_at(CanvasPoint::new(500.0, 500.0), 4.0), None);
    }

    #[test]
    fn ink_written_on_a_shape_moves_with_it_and_ink_beside_it_does_not() {
        let mut board = Whiteboard::new("Plan");
        let shape = add_shape(&mut board, rect(0.0, 0.0, 200.0, 100.0));
        let written = add_ink(&mut board, &[(20.0, 40.0), (210.0, 60.0)]);
        let beside = add_ink(&mut board, &[(400.0, 40.0), (450.0, 60.0)]);
        let mut under = stroke_through(&[(50.0, 50.0), (60.0, 50.0)]);
        under.layer = i64::MIN;
        let under = board.add_stroke(under);
        board.put_stroke({
            let mut kept = board.strokes.get(under).unwrap().as_ref().clone();
            kept.layer = -1_000_000;
            kept
        });

        assert_eq!(board.ink_on(shape), [written]);
        let carried = board.carried_by_move(&[shape]);
        assert_eq!(carried, [shape, written]);

        assert!(board.move_carrying_ink(&[shape], CanvasOffset::new(0.0, 300.0)));
        assert_eq!(board.element(shape).unwrap().frame.origin.y, 300.0);
        assert_eq!(
            board.strokes.get(written).unwrap().bounds().centre().y,
            350.0
        );
        assert_eq!(board.strokes.get(beside).unwrap().bounds().centre().y, 50.0);
        assert_eq!(board.strokes.get(under).unwrap().bounds().centre().y, 50.0);
    }

    #[test]
    fn strokes_in_a_window_come_back_to_front() {
        let mut board = Whiteboard::new("Plan");
        let first = add_ink(&mut board, &[(0.0, 0.0), (10.0, 0.0)]);
        let second = add_ink(&mut board, &[(5.0, 5.0), (15.0, 5.0)]);
        let far = add_ink(&mut board, &[(5000.0, 0.0), (5010.0, 0.0)]);

        let found: Vec<ElementId> = board
            .strokes_touching(rect(-10.0, -10.0, 100.0, 100.0))
            .iter()
            .map(|stroke| stroke.id)
            .collect();

        assert_eq!(found, [first, second]);
        assert!(!found.contains(&far));
        assert_eq!(board.strokes_back_to_front().len(), 3);
    }
}
