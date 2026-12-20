//! Shapes drawn by hand: the core says which shape a drawing stands for
//! (its `recognise_shape`), and the app then trades the stroke for it
//! ([`AtelierWorkspace::replace_stroke_with_shape`](crate::AtelierWorkspace::replace_stroke_with_shape)).

use atelier_core::{CanvasPoint, ShapeForm};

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
