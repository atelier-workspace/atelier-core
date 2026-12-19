//! How a stroke is saved (strokes format 2), and how strokes saved by
//! format 1 are read back as a special case of today's.
//!
//! Format 2 writes a stroke's points **column by column**: all the x, then
//! all the y, then all the times… Each column is either one value shared by
//! every point (a finger gives the same force all along, a desktop stroke
//! has no brush) or the first value followed by the difference from one
//! point to the next. Neighbouring points have close values, so the
//! differences are small numbers, written on one to three bytes (postcard's
//! variable-length integers) instead of four or eight.
//!
//! Floats are written by their bits: the bits of two close floats of the
//! same sign make two close whole numbers, so their difference is small
//! too, and reading it back gives the very same float.

use serde::{Deserialize, Serialize};

use super::{
    BrushPoint, EngineState, FULL_PRESSURE_FORCE, MaskStep, PenTilt, Stroke, StrokeColor,
    StrokePoint, StrokeTool, StrokeTransform,
};
use crate::database::OptionColor;
use crate::ids::ElementId;

/// The values of one field for every point of a stroke.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum Column {
    /// Every point has this value.
    Same(i64),
    /// The first point's value, then each point's difference from the one
    /// before (wrapping).
    Each(Vec<i64>),
}

impl Column {
    /// The column of `values`.
    fn of(values: impl IntoIterator<Item = i64>) -> Self {
        let values: Vec<i64> = values.into_iter().collect();
        match values.first() {
            Some(first) if values.iter().all(|value| value == first) => Self::Same(*first),
            None => Self::Same(0),
            Some(_) => {
                let mut before = 0_i64;
                Self::Each(
                    values
                        .into_iter()
                        .map(|value| {
                            let difference = value.wrapping_sub(before);
                            before = value;
                            difference
                        })
                        .collect(),
                )
            }
        }
    }

    /// The values of `count` points, or why they can't be read.
    fn values(&self, count: usize) -> Result<Vec<i64>, String> {
        match self {
            Self::Same(value) => Ok(vec![*value; count]),
            Self::Each(differences) if differences.len() == count => {
                let mut before = 0_i64;
                Ok(differences
                    .iter()
                    .map(|difference| {
                        before = before.wrapping_add(*difference);
                        before
                    })
                    .collect())
            }
            Self::Each(differences) => Err(format!(
                "a column holds {} values for {count} points",
                differences.len()
            )),
        }
    }
}

/// The brush columns of a stroke whose points have one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct SavedBrush {
    width: Column,
    aspect: Column,
    opacity: Column,
    secondary_scale: Column,
    threshold: Column,
    lateral_jitter: Column,
}

/// A [`Stroke`] as format 2 saves it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct SavedStroke {
    id: ElementId,
    layer: i64,
    tool: StrokeTool,
    color: StrokeColor,
    width: u16,
    started_at: f64,
    random_seed: u32,
    transform: Option<StrokeTransform>,
    mask: Option<Vec<MaskStep>>,
    engine: Option<EngineState>,
    point_count: u32,
    x: Column,
    y: Column,
    time: Column,
    /// `None` when no point has a force; otherwise -1 for a point without.
    force: Option<Column>,
    /// `None` when no point has a tilt; otherwise an altitude of -1 for a
    /// point without.
    tilt: Option<(Column, Column)>,
    /// `None` when no point has a brush. A point without one, in a stroke
    /// where others have one, is saved with the stroke's width, opaque.
    brush: Option<SavedBrush>,
}

/// The bits of a float, as a whole number whose differences stay small.
fn float_bits(value: f32) -> i64 {
    i64::from(value.to_bits())
}

/// The float of [`float_bits`]. Bits that don't fit come from damaged data:
/// they are cut, which reads some float.
fn from_float_bits(bits: i64) -> f32 {
    f32::from_bits(bits as u32)
}

impl From<Stroke> for SavedStroke {
    fn from(stroke: Stroke) -> Self {
        let points = &stroke.points;
        let force = points
            .iter()
            .any(|point| point.force.is_some())
            .then(|| Column::of(points.iter().map(|point| point.force.map_or(-1, i64::from))));
        let tilt = points.iter().any(|point| point.tilt.is_some()).then(|| {
            (
                Column::of(
                    points
                        .iter()
                        .map(|point| point.tilt.map_or(-1, |tilt| i64::from(tilt.altitude))),
                ),
                Column::of(
                    points
                        .iter()
                        .map(|point| point.tilt.map_or(0, |tilt| i64::from(tilt.azimuth))),
                ),
            )
        });
        let brush = points.iter().any(|point| point.brush.is_some()).then(|| {
            let default = BrushPoint {
                width: stroke.canvas_width(),
                aspect: 1000,
                opacity: 32767,
                secondary_scale: 1.0,
                threshold: 0,
                lateral_jitter: 0,
            };
            let brushes: Vec<BrushPoint> = points
                .iter()
                .map(|point| point.brush.unwrap_or(default))
                .collect();
            SavedBrush {
                width: Column::of(brushes.iter().map(|brush| float_bits(brush.width))),
                aspect: Column::of(brushes.iter().map(|brush| i64::from(brush.aspect))),
                opacity: Column::of(brushes.iter().map(|brush| i64::from(brush.opacity))),
                secondary_scale: Column::of(
                    brushes
                        .iter()
                        .map(|brush| brush.secondary_scale.to_bits() as i64),
                ),
                threshold: Column::of(brushes.iter().map(|brush| i64::from(brush.threshold))),
                lateral_jitter: Column::of(
                    brushes.iter().map(|brush| i64::from(brush.lateral_jitter)),
                ),
            }
        });
        Self {
            id: stroke.id,
            layer: stroke.layer,
            width: stroke.width,
            started_at: stroke.started_at,
            random_seed: stroke.random_seed,
            point_count: points.len() as u32,
            x: Column::of(points.iter().map(|point| float_bits(point.x))),
            y: Column::of(points.iter().map(|point| float_bits(point.y))),
            time: Column::of(points.iter().map(|point| float_bits(point.time))),
            force,
            tilt,
            brush,
            tool: stroke.tool,
            color: stroke.color,
            transform: stroke.transform,
            mask: stroke.mask,
            engine: stroke.engine,
        }
    }
}

impl TryFrom<SavedStroke> for Stroke {
    type Error = String;

    fn try_from(saved: SavedStroke) -> Result<Self, String> {
        let count = saved.point_count as usize;
        let xs = saved.x.values(count)?;
        let ys = saved.y.values(count)?;
        let times = saved.time.values(count)?;
        let forces = match &saved.force {
            Some(column) => Some(column.values(count)?),
            None => None,
        };
        let tilts = match &saved.tilt {
            Some((altitudes, azimuths)) => {
                Some((altitudes.values(count)?, azimuths.values(count)?))
            }
            None => None,
        };
        let brushes = match &saved.brush {
            Some(brush) => Some([
                brush.width.values(count)?,
                brush.aspect.values(count)?,
                brush.opacity.values(count)?,
                brush.secondary_scale.values(count)?,
                brush.threshold.values(count)?,
                brush.lateral_jitter.values(count)?,
            ]),
            None => None,
        };
        let points = (0..count)
            .map(|index| StrokePoint {
                x: from_float_bits(xs[index]),
                y: from_float_bits(ys[index]),
                time: from_float_bits(times[index]),
                force: forces
                    .as_ref()
                    .and_then(|forces| u32::try_from(forces[index]).ok()),
                tilt: tilts.as_ref().and_then(|(altitudes, azimuths)| {
                    Some(PenTilt {
                        altitude: u16::try_from(altitudes[index]).ok()?,
                        azimuth: azimuths[index] as u16,
                    })
                }),
                brush: brushes.as_ref().map(|columns| BrushPoint {
                    width: from_float_bits(columns[0][index]),
                    aspect: columns[1][index] as u32,
                    opacity: columns[2][index] as u16,
                    secondary_scale: f64::from_bits(columns[3][index] as u64),
                    threshold: columns[4][index] as u16,
                    lateral_jitter: columns[5][index] as u32,
                }),
            })
            .collect();
        Ok(Self {
            id: saved.id,
            layer: saved.layer,
            tool: saved.tool,
            color: saved.color,
            width: saved.width,
            started_at: saved.started_at,
            points,
            transform: saved.transform,
            mask: saved.mask,
            random_seed: saved.random_seed,
            engine: saved.engine,
        })
    }
}

// --- Format 1 (ADR 0068), read only --------------------------------------

/// Format 1 counted from 1970, format 2 from 2001.
const SECONDS_FROM_1970_TO_2001: f64 = 978_307_200.0;

/// What a format 1 stroke was drawn with.
#[derive(Deserialize)]
enum ToolV1 {
    Pen,
    Highlighter,
}

/// How a pen was held, in format 1: whole degrees.
#[derive(Clone, Copy, Deserialize)]
struct TiltV1 {
    altitude: u8,
    azimuth: u16,
}

/// A format 1 point: sixteenths of a unit, milliseconds, a pressure of
/// 0–65535; place and time are differences from the point before.
#[derive(Clone, Copy, Deserialize)]
struct PointV1 {
    x: i32,
    y: i32,
    time: u32,
    pressure: Option<u16>,
    tilt: Option<TiltV1>,
}

/// A format 1 stroke.
#[derive(Deserialize)]
pub(crate) struct StrokeV1 {
    id: ElementId,
    layer: i64,
    tool: ToolV1,
    color: OptionColor,
    width: u16,
    started_at: u64,
    points: Vec<PointV1>,
}

impl From<StrokeV1> for Stroke {
    /// Today's stroke for a format 1 one: the same line, its values in
    /// today's units. A format 1 place, a sixteenth of a unit, is exact as
    /// a float up to a million units from the origin.
    fn from(old: StrokeV1) -> Self {
        let (mut x, mut y, mut time) = (0_i32, 0_i32, 0_u32);
        let points = old
            .points
            .iter()
            .map(|point| {
                x = x.wrapping_add(point.x);
                y = y.wrapping_add(point.y);
                time = time.wrapping_add(point.time);
                StrokePoint {
                    x: x as f32 / 16.0,
                    y: y as f32 / 16.0,
                    time: time as f32 / 1000.0,
                    force: point.pressure.map(|pressure| {
                        (u64::from(pressure) * u64::from(FULL_PRESSURE_FORCE) / 65535) as u32
                    }),
                    tilt: point.tilt.map(tilt_from_degrees),
                    brush: None,
                }
            })
            .collect();
        Self {
            id: old.id,
            layer: old.layer,
            tool: match old.tool {
                ToolV1::Pen => StrokeTool::Pen,
                ToolV1::Highlighter => StrokeTool::Highlighter,
            },
            color: StrokeColor::Named(old.color),
            width: old.width,
            started_at: old.started_at as f64 / 1000.0 - SECONDS_FROM_1970_TO_2001,
            points,
            transform: None,
            mask: None,
            random_seed: 0,
            engine: None,
        }
    }
}

/// Today's tilt for a format 1 one, in degrees.
fn tilt_from_degrees(tilt: TiltV1) -> PenTilt {
    let altitude = (f64::from(tilt.altitude.min(90)) / 90.0 * 65535.0).round() as u16;
    // Format 1 counts from the right; today's counts from the left.
    let from_left = (f64::from(tilt.azimuth % 360) + 180.0) % 360.0;
    let azimuth = (from_left / 360.0 * 65535.0).round() as u16;
    PenTilt { altitude, azimuth }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn a_column_of_equal_values_is_one_value() {
        assert_eq!(Column::of([7, 7, 7]), Column::Same(7));
        assert_eq!(Column::of([1, 3, 2]), Column::Each(vec![1, 2, -1]));
        assert_eq!(Column::of([1, 3, 2]).values(3).unwrap(), vec![1, 3, 2]);
        assert!(Column::of([1, 3, 2]).values(4).is_err());
    }

    #[test]
    fn a_format_1_tilt_reads_in_quanta() {
        let upright_right = tilt_from_degrees(TiltV1 {
            altitude: 90,
            azimuth: 0,
        });
        assert_eq!(upright_right.altitude, 65535);
        assert_eq!(upright_right.azimuth, 32768);
    }

    proptest! {
        #[test]
        fn any_column_reads_back(values in proptest::collection::vec(any::<i64>(), 0..50)) {
            let column = Column::of(values.clone());
            prop_assert_eq!(column.values(values.len()).unwrap(), values);
        }
    }
}
