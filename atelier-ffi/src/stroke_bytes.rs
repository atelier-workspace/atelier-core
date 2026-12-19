//! Strokes as bytes across the boundary: UniFFI records were measured about
//! 50 times slower than bytes for bulk data (ADR 0093), so strokes go to
//! and from Swift in this layout, written and read by hand on both sides
//! (the iPad app's `StrokeBytes.swift`).
//!
//! Layout version 1, little endian:
//!
//! ```text
//! buffer  = u32 version (1), u32 stroke count, stroke*
//! stroke  = [16] id, i64 layer (i64::MIN: in front of everything),
//!           f64 started at (seconds since 2001), u32 random seed,
//!           u16 width (sixteenths), u16 flags,
//!           colour: u8 named index if flag NAMED, else 4 × f64 RGBA,
//!           u16 length + UTF-8: the ink's engine name,
//!           [TRANSFORM] 6 × f64,
//!           [MASK] u32 step count, step* (u8 kind, then 0–3 × 2 × f64),
//!           [ENGINE] u8 engine flags, [16] path id, [16] render group,
//!                    2 × f64 grain offset (each present by its flag),
//!           u32 point count, point*
//! point   = f32 x, f32 y, f32 time, u8 flags (1 force, 2 tilt, 4 brush),
//!           u32 force, u16 altitude, u16 azimuth,
//!           f32 width, u32 aspect, u16 opacity, u16 threshold,
//!           f64 secondary scale, u32 lateral jitter        (45 bytes)
//! ```
//!
//! Absent values are written as zeros, so every point has the same size.

use atelier_core::{
    BrushPoint, ElementId, EngineState, MaskStep, OptionColor, PenTilt, Stroke, StrokeColor,
    StrokePoint, StrokeTool, StrokeTransform,
};
use uuid::Uuid;

/// The layout's version, first in every buffer.
pub const STROKE_BYTES_VERSION: u32 = 1;

/// The layer that means "in front of everything" (the core picks it).
pub const FRONT_LAYER: i64 = i64::MIN;

const HAS_TRANSFORM: u16 = 1;
const HAS_MASK: u16 = 2;
const HAS_ENGINE: u16 = 4;
const NAMED_COLOR: u16 = 8;

const HAS_PATH_ID: u8 = 1;
const HAS_RENDER_GROUP: u8 = 2;
const HAS_GRAIN: u8 = 4;

const POINT_FORCE: u8 = 1;
const POINT_TILT: u8 = 2;
const POINT_BRUSH: u8 = 4;

/// The named colours, by their index in the layout.
const NAMED_COLORS: [OptionColor; 10] = [
    OptionColor::Default,
    OptionColor::Gray,
    OptionColor::Brown,
    OptionColor::Orange,
    OptionColor::Yellow,
    OptionColor::Green,
    OptionColor::Blue,
    OptionColor::Purple,
    OptionColor::Pink,
    OptionColor::Red,
];

/// Writes `strokes` in the layout.
pub fn write_strokes<'stroke>(strokes: impl IntoIterator<Item = &'stroke Stroke>) -> Vec<u8> {
    let strokes: Vec<&Stroke> = strokes.into_iter().collect();
    let mut bytes = Vec::with_capacity(
        8 + strokes
            .iter()
            .map(|stroke| 80 + stroke.points.len() * 45)
            .sum::<usize>(),
    );
    bytes.extend(STROKE_BYTES_VERSION.to_le_bytes());
    bytes.extend((strokes.len() as u32).to_le_bytes());
    for stroke in strokes {
        write_stroke(stroke, &mut bytes);
    }
    bytes
}

fn write_stroke(stroke: &Stroke, bytes: &mut Vec<u8>) {
    bytes.extend(stroke.id.0.as_bytes());
    bytes.extend(stroke.layer.to_le_bytes());
    bytes.extend(stroke.started_at.to_le_bytes());
    bytes.extend(stroke.random_seed.to_le_bytes());
    bytes.extend(stroke.width.to_le_bytes());
    let mut flags = 0;
    if stroke.transform.is_some() {
        flags |= HAS_TRANSFORM;
    }
    if stroke.mask.is_some() {
        flags |= HAS_MASK;
    }
    if stroke.engine.is_some() {
        flags |= HAS_ENGINE;
    }
    if matches!(stroke.color, StrokeColor::Named(_)) {
        flags |= NAMED_COLOR;
    }
    bytes.extend(flags.to_le_bytes());
    match stroke.color {
        StrokeColor::Named(named) => {
            let index = NAMED_COLORS.iter().position(|known| *known == named);
            bytes.push(index.unwrap_or(0) as u8);
        }
        StrokeColor::Rgba {
            red,
            green,
            blue,
            alpha,
        } => {
            for component in [red, green, blue, alpha] {
                bytes.extend(component.to_le_bytes());
            }
        }
    }
    let name = stroke.tool.engine_name().as_bytes();
    bytes.extend((name.len() as u16).to_le_bytes());
    bytes.extend(name);
    if let Some(transform) = &stroke.transform {
        for number in transform.matrix {
            bytes.extend(number.to_le_bytes());
        }
    }
    if let Some(mask) = &stroke.mask {
        bytes.extend((mask.len() as u32).to_le_bytes());
        for step in mask {
            let (kind, places): (u8, &[[f64; 2]]) = match step {
                MaskStep::Close => (0, &[]),
                MaskStep::Move(place) => (1, std::slice::from_ref(place)),
                MaskStep::Line(place) => (2, std::slice::from_ref(place)),
                MaskStep::Quad(control, place) => (3, &[*control, *place][..]),
                MaskStep::Cubic(first, second, place) => (4, &[*first, *second, *place][..]),
            };
            bytes.push(kind);
            for [x, y] in places {
                bytes.extend(x.to_le_bytes());
                bytes.extend(y.to_le_bytes());
            }
        }
    }
    if let Some(engine) = &stroke.engine {
        let mut engine_flags = 0;
        if engine.path_id.is_some() {
            engine_flags |= HAS_PATH_ID;
        }
        if engine.render_group.is_some() {
            engine_flags |= HAS_RENDER_GROUP;
        }
        if engine.grain_offset.is_some() {
            engine_flags |= HAS_GRAIN;
        }
        bytes.push(engine_flags);
        if let Some(path_id) = engine.path_id {
            bytes.extend(path_id.as_bytes());
        }
        if let Some(render_group) = engine.render_group {
            bytes.extend(render_group.as_bytes());
        }
        if let Some([x, y]) = engine.grain_offset {
            bytes.extend(x.to_le_bytes());
            bytes.extend(y.to_le_bytes());
        }
    }
    bytes.extend((stroke.points.len() as u32).to_le_bytes());
    for point in &stroke.points {
        bytes.extend(point.x.to_le_bytes());
        bytes.extend(point.y.to_le_bytes());
        bytes.extend(point.time.to_le_bytes());
        let mut point_flags = 0;
        if point.force.is_some() {
            point_flags |= POINT_FORCE;
        }
        if point.tilt.is_some() {
            point_flags |= POINT_TILT;
        }
        if point.brush.is_some() {
            point_flags |= POINT_BRUSH;
        }
        bytes.push(point_flags);
        bytes.extend(point.force.unwrap_or(0).to_le_bytes());
        let tilt = point.tilt.unwrap_or_default();
        bytes.extend(tilt.altitude.to_le_bytes());
        bytes.extend(tilt.azimuth.to_le_bytes());
        let brush = point.brush.unwrap_or(BrushPoint {
            width: 0.0,
            aspect: 0,
            opacity: 0,
            secondary_scale: 0.0,
            threshold: 0,
            lateral_jitter: 0,
        });
        bytes.extend(brush.width.to_le_bytes());
        bytes.extend(brush.aspect.to_le_bytes());
        bytes.extend(brush.opacity.to_le_bytes());
        bytes.extend(brush.threshold.to_le_bytes());
        bytes.extend(brush.secondary_scale.to_le_bytes());
        bytes.extend(brush.lateral_jitter.to_le_bytes());
    }
}

/// Why bytes from Swift could not be read.
#[derive(Debug, PartialEq, Eq)]
pub struct BadStrokeBytes(pub String);

/// Reads strokes written in the layout.
pub fn read_strokes(bytes: &[u8]) -> Result<Vec<Stroke>, BadStrokeBytes> {
    let mut reader = Reader { bytes, at: 0 };
    let version = reader.u32()?;
    if version != STROKE_BYTES_VERSION {
        return Err(BadStrokeBytes(format!("unknown layout version {version}")));
    }
    let count = reader.u32()?;
    let mut strokes = Vec::with_capacity(count.min(100_000) as usize);
    for _ in 0..count {
        strokes.push(reader.stroke()?);
    }
    if reader.at != bytes.len() {
        return Err(BadStrokeBytes(format!(
            "{} bytes after the strokes",
            bytes.len() - reader.at
        )));
    }
    Ok(strokes)
}

/// Reads the layout from the front.
struct Reader<'bytes> {
    bytes: &'bytes [u8],
    at: usize,
}

impl Reader<'_> {
    fn take<const LENGTH: usize>(&mut self) -> Result<[u8; LENGTH], BadStrokeBytes> {
        let end = self.at + LENGTH;
        let taken = self
            .bytes
            .get(self.at..end)
            .ok_or_else(|| BadStrokeBytes("the bytes end too soon".to_string()))?;
        self.at = end;
        Ok(taken.try_into().expect("the slice has LENGTH bytes"))
    }

    fn u8(&mut self) -> Result<u8, BadStrokeBytes> {
        Ok(self.take::<1>()?[0])
    }
    fn u16(&mut self) -> Result<u16, BadStrokeBytes> {
        Ok(u16::from_le_bytes(self.take()?))
    }
    fn u32(&mut self) -> Result<u32, BadStrokeBytes> {
        Ok(u32::from_le_bytes(self.take()?))
    }
    fn i64(&mut self) -> Result<i64, BadStrokeBytes> {
        Ok(i64::from_le_bytes(self.take()?))
    }
    /// A float; one that isn't a number is 0, so no NaN enters the core.
    fn f32(&mut self) -> Result<f32, BadStrokeBytes> {
        let value = f32::from_le_bytes(self.take()?);
        Ok(if value.is_nan() { 0.0 } else { value })
    }
    fn f64(&mut self) -> Result<f64, BadStrokeBytes> {
        let value = f64::from_le_bytes(self.take()?);
        Ok(if value.is_nan() { 0.0 } else { value })
    }
    fn uuid(&mut self) -> Result<Uuid, BadStrokeBytes> {
        Ok(Uuid::from_bytes(self.take()?))
    }
    fn place(&mut self) -> Result<[f64; 2], BadStrokeBytes> {
        Ok([self.f64()?, self.f64()?])
    }

    fn stroke(&mut self) -> Result<Stroke, BadStrokeBytes> {
        let id = ElementId(self.uuid()?);
        let layer = self.i64()?;
        let started_at = self.f64()?;
        let random_seed = self.u32()?;
        let width = self.u16()?;
        let flags = self.u16()?;
        let color = if flags & NAMED_COLOR != 0 {
            let index = self.u8()? as usize;
            StrokeColor::Named(
                NAMED_COLORS
                    .get(index)
                    .copied()
                    .unwrap_or(OptionColor::Default),
            )
        } else {
            StrokeColor::Rgba {
                red: self.f64()?,
                green: self.f64()?,
                blue: self.f64()?,
                alpha: self.f64()?,
            }
        };
        let name_length = self.u16()? as usize;
        let name_bytes = self
            .bytes
            .get(self.at..self.at + name_length)
            .ok_or_else(|| BadStrokeBytes("the ink's name is cut".to_string()))?;
        self.at += name_length;
        let tool = StrokeTool::from_engine_name(&String::from_utf8_lossy(name_bytes));
        let transform = if flags & HAS_TRANSFORM != 0 {
            let mut matrix = [0.0; 6];
            for number in &mut matrix {
                *number = self.f64()?;
            }
            Some(StrokeTransform { matrix })
        } else {
            None
        };
        let mask = if flags & HAS_MASK != 0 {
            let count = self.u32()?;
            let mut steps = Vec::with_capacity(count.min(100_000) as usize);
            for _ in 0..count {
                steps.push(match self.u8()? {
                    0 => MaskStep::Close,
                    1 => MaskStep::Move(self.place()?),
                    2 => MaskStep::Line(self.place()?),
                    3 => MaskStep::Quad(self.place()?, self.place()?),
                    4 => MaskStep::Cubic(self.place()?, self.place()?, self.place()?),
                    unknown => {
                        return Err(BadStrokeBytes(format!("unknown mask step {unknown}")));
                    }
                });
            }
            Some(steps)
        } else {
            None
        };
        let engine = if flags & HAS_ENGINE != 0 {
            let engine_flags = self.u8()?;
            Some(EngineState {
                path_id: (engine_flags & HAS_PATH_ID != 0)
                    .then(|| self.uuid())
                    .transpose()?,
                render_group: (engine_flags & HAS_RENDER_GROUP != 0)
                    .then(|| self.uuid())
                    .transpose()?,
                grain_offset: (engine_flags & HAS_GRAIN != 0)
                    .then(|| self.place())
                    .transpose()?,
            })
        } else {
            None
        };
        let point_count = self.u32()?;
        let mut points = Vec::with_capacity(point_count.min(1_000_000) as usize);
        for _ in 0..point_count {
            let (x, y, time) = (self.f32()?, self.f32()?, self.f32()?);
            let point_flags = self.u8()?;
            let force = self.u32()?;
            let tilt = PenTilt {
                altitude: self.u16()?,
                azimuth: self.u16()?,
            };
            let brush = BrushPoint {
                width: self.f32()?,
                aspect: self.u32()?,
                opacity: self.u16()?,
                threshold: self.u16()?,
                secondary_scale: self.f64()?,
                lateral_jitter: self.u32()?,
            };
            points.push(StrokePoint {
                x,
                y,
                time,
                force: (point_flags & POINT_FORCE != 0).then_some(force),
                tilt: (point_flags & POINT_TILT != 0).then_some(tilt),
                brush: (point_flags & POINT_BRUSH != 0).then_some(brush),
            });
        }
        Ok(Stroke {
            id,
            layer,
            tool,
            color,
            width,
            started_at,
            points,
            transform,
            mask,
            random_seed,
            engine,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn every_field() -> Stroke {
        Stroke {
            id: ElementId::new(),
            layer: 5,
            tool: StrokeTool::from_engine_name("com.apple.ink.watercolor"),
            color: StrokeColor::Rgba {
                red: 0.1,
                green: 0.2,
                blue: 1.3,
                alpha: 0.5,
            },
            width: 70,
            started_at: 1_800_000_000.25,
            points: vec![
                StrokePoint {
                    x: 1.5,
                    y: -2.25,
                    time: 0.0,
                    force: Some(1234),
                    tilt: Some(PenTilt {
                        altitude: 40000,
                        azimuth: 12,
                    }),
                    brush: Some(BrushPoint {
                        width: 4.5,
                        aspect: 999,
                        opacity: 32767,
                        secondary_scale: 1.25,
                        threshold: 7,
                        lateral_jitter: 3,
                    }),
                },
                StrokePoint::new(atelier_core::CanvasPoint::new(3.0, 4.0), 16),
            ],
            transform: Some(StrokeTransform {
                matrix: [1.0, 0.5, -0.5, 1.0, 10.0, 20.0],
            }),
            mask: Some(vec![
                MaskStep::Move([1.0, 2.0]),
                MaskStep::Quad([3.0, 4.0], [5.0, 6.0]),
                MaskStep::Cubic([1.0, 1.0], [2.0, 2.0], [3.0, 3.0]),
                MaskStep::Line([0.0, 0.0]),
                MaskStep::Close,
            ]),
            random_seed: 99,
            engine: Some(EngineState {
                path_id: Some(Uuid::from_u128(4)),
                render_group: None,
                grain_offset: Some([0.5, 0.25]),
            }),
        }
    }

    #[test]
    fn strokes_read_back_from_their_bytes() {
        let mut named = every_field();
        named.color = StrokeColor::Named(OptionColor::Blue);
        named.transform = None;
        named.mask = None;
        named.engine = None;
        named.tool = StrokeTool::Other("com.example.new-ink".to_string());
        let strokes = [every_field(), named];
        let bytes = write_strokes(&strokes);
        assert_eq!(read_strokes(&bytes).unwrap(), strokes);
        assert!(read_strokes(&bytes[..bytes.len() - 1]).is_err());
    }
}
