//! Shapes drawn by hand: the core says which shape a drawing stands for
//! (its `recognise_shape`), gives the lines of the perfect shape to show
//! meanwhile ([`form_outline`]), and the app then trades the stroke for it
//! ([`AtelierWorkspace::replace_stroke_with_shape`](crate::AtelierWorkspace::replace_stroke_with_shape)).

use atelier_core::{CanvasPoint, CanvasRect, CanvasSize, ResizeHandle, ShapeForm};

/// The shape a hand drawing stands for.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct RecognisedShape {
    /// Its form, as the index of the core's `ShapeForm::ALL` (as
    /// `BoardElement.form`).
    pub form: u8,
    /// The left of its frame, in board units.
    pub x: f32,
    /// The top of its frame.
    pub y: f32,
    /// Its width.
    pub width: f32,
    /// Its height.
    pub height: f32,
}

/// The shape a drawing through `points` (x, y pairs in board units, as
/// drawn) stands for: a rectangle, an ellipse, a diamond or a triangle,
/// framed by the drawing's bounds. `None` when unsure: an open line, a
/// scribble, a word.
#[uniffi::export]
pub fn recognise_shape(points: Vec<f32>) -> Option<RecognisedShape> {
    let (pairs, _) = points.as_chunks::<2>();
    let places: Vec<CanvasPoint> = pairs
        .iter()
        .map(|[x, y]| CanvasPoint::new(*x, *y))
        .collect();
    let (form, frame) = atelier_core::recognise_shape(&places)?;
    Some(RecognisedShape {
        form: ShapeForm::ALL.iter().position(|known| *known == form)? as u8,
        x: frame.origin.x,
        y: frame.origin.y,
        width: frame.size.width,
        height: frame.size.height,
    })
}

/// The lines of a shape, as `BoardElement` gives them (`outline`,
/// `inner_line`).
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct FormOutline {
    /// The edge, closed: its last point joins its first; x, y pairs in
    /// board units.
    pub edge: Vec<f32>,
    /// A line drawn inside, open (a cylinder's lid); empty when none.
    pub inner_line: Vec<f32>,
}

/// The lines a shape of the form `form` (the index of the core's
/// `ShapeForm::ALL`, a rectangle when unknown) has in the frame `x`, `y`,
/// `width`, `height`: the same lines a shape on the board is drawn with.
/// The app draws with them the perfect shape a hand drawing is about to
/// become, and the stroke it can become instead.
#[uniffi::export]
pub fn form_outline(form: u8, x: f32, y: f32, width: f32, height: f32) -> FormOutline {
    let form = ShapeForm::ALL
        .get(usize::from(form))
        .copied()
        .unwrap_or(ShapeForm::Rectangle);
    let frame = CanvasRect::new(CanvasPoint::new(x, y), CanvasSize::new(width, height));
    let outline = form.outline(frame);
    FormOutline {
        edge: point_values(&outline.edge),
        inner_line: outline
            .inner_line
            .as_deref()
            .map(point_values)
            .unwrap_or_default(),
    }
}

/// A frame while one of its handles is dragged.
#[derive(Clone, Copy, Debug, PartialEq, uniffi::Record)]
pub struct DraggedFrame {
    /// The left of the frame, in board units.
    pub x: f32,
    /// The top of the frame.
    pub y: f32,
    /// Its width.
    pub width: f32,
    /// Its height.
    pub height: f32,
    /// Whether its proportions are held (those it started with from a
    /// corner, the ideal ones from a side): the app then shows its guide.
    pub keeps_proportions: bool,
}

/// The frame of an element as it was when one of its handles was taken.
#[derive(Clone, Copy, Debug, PartialEq, uniffi::Record)]
pub struct GrabbedFrame {
    /// The left of the frame, in board units.
    pub x: f32,
    /// The top of the frame.
    pub y: f32,
    /// Its width.
    pub width: f32,
    /// Its height.
    pub height: f32,
    /// The form of the shape resized (the index of the core's
    /// `ShapeForm::ALL`), whose ideal proportions draw a side handle;
    /// `None` for what is no shape.
    pub form: Option<u8>,
}

/// The frame `start` once the handle `handle` (the index of the core's
/// `ResizeHandle::ALL`: clockwise from the top-left corner) was dragged to
/// `pointer_x`, `pointer_y` (see `ResizeHandle::drag_guided`). `None` for
/// an unknown handle. Changes nothing on the board.
#[uniffi::export]
pub fn drag_frame(
    handle: u8,
    start: GrabbedFrame,
    pointer_x: f32,
    pointer_y: f32,
) -> Option<DraggedFrame> {
    let handle = ResizeHandle::ALL.get(usize::from(handle)).copied()?;
    let frame = CanvasRect::new(
        CanvasPoint::new(start.x, start.y),
        CanvasSize::new(start.width, start.height),
    );
    let natural = start
        .form
        .and_then(|form| ShapeForm::ALL.get(usize::from(form)))
        .map(|form| form.default_size());
    let (frame, keeps_proportions) =
        handle.drag_guided(frame, CanvasPoint::new(pointer_x, pointer_y), natural);
    Some(DraggedFrame {
        x: frame.origin.x,
        y: frame.origin.y,
        width: frame.size.width,
        height: frame.size.height,
        keeps_proportions,
    })
}

/// `points` as x, y pairs.
pub(crate) fn point_values(points: &[CanvasPoint]) -> Vec<f32> {
    points.iter().flat_map(|point| [point.x, point.y]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dragged_side_handle_is_the_cores_and_an_unknown_one_nothing() {
        let start = |width, form| GrabbedFrame {
            x: 0.0,
            y: 0.0,
            width,
            height: 100.0,
            form,
        };
        // 3 is the right edge in `ResizeHandle::ALL`.
        let dragged = drag_frame(3, start(100.0, None), 150.0, 20.0).unwrap();

        assert_eq!((dragged.width, dragged.height), (150.0, 100.0));
        assert!(!dragged.keeps_proportions);
        assert_eq!(drag_frame(8, start(100.0, None), 150.0, 20.0), None);
        // 0 is the rectangle: near a square, it is drawn to it.
        let square = drag_frame(3, start(200.0, Some(0)), 104.0, 0.0).unwrap();
        assert_eq!((square.width, square.keeps_proportions), (100.0, true));
    }

    #[test]
    fn a_forms_outline_is_the_one_its_shapes_are_drawn_with() {
        let frame = CanvasRect::new(CanvasPoint::new(10.0, 20.0), CanvasSize::new(120.0, 80.0));
        for (index, form) in ShapeForm::ALL.iter().enumerate() {
            let lines = form_outline(index as u8, 10.0, 20.0, 120.0, 80.0);
            let outline = form.outline(frame);
            assert_eq!(lines.edge, point_values(&outline.edge));
            assert_eq!(
                lines.inner_line.is_empty(),
                outline.inner_line.is_none(),
                "{form:?}"
            );
        }
        let cylinder = ShapeForm::ALL
            .iter()
            .position(|form| *form == ShapeForm::Cylinder)
            .unwrap();
        assert!(
            !form_outline(cylinder as u8, 0.0, 0.0, 100.0, 100.0)
                .inner_line
                .is_empty()
        );
        assert_eq!(
            form_outline(200, 0.0, 0.0, 100.0, 50.0),
            form_outline(0, 0.0, 0.0, 100.0, 50.0),
            "an unknown form is a rectangle"
        );
    }
}
