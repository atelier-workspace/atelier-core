//! What is drawn by hand on a whiteboard: the strokes of the pen and the
//! highlighter, and the tiles they are kept in (ADR 0068).
//!
//! A stroke is a list of points in the order they were drawn, each with its
//! time, and with the pen's pressure and tilt when the device gives them (a
//! mouse and a trackpad don't). This is Atelier's own format, the same on
//! every device: a stroke of a tablet is drawn on a computer, and its times
//! and order are what handwriting recognition will need later.
//!
//! Strokes are kept in **tiles**, squares of the canvas: a stroke is in the
//! tile of its first point. Saving a new stroke writes its tile only. Tiles
//! and strokes are shared ([`Arc`]) between the board and its earlier
//! versions: an undo step that doesn't touch a tile costs one pointer, not
//! a copy of the drawing.
//!
//! Coordinates are whole numbers of [`UNITS_PER_CANVAS_UNIT`]ths of a
//! canvas unit: exact, small once saved, and compared without surprises.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::geometry::{CanvasOffset, CanvasPoint, CanvasRect};
use crate::database::OptionColor;
use crate::ids::ElementId;

/// How finely a stroke's points are placed: sixteenths of a canvas unit,
/// finer than a screen shows up to a zoom of 1600 %.
pub const UNITS_PER_CANVAS_UNIT: f32 = 16.0;

/// The side of a tile, in canvas units.
pub const TILE_SIZE: f32 = 1024.0;

/// The farthest a stroke's point can be from the canvas's origin, in
/// canvas units: points past it are brought back to it.
const FARTHEST_POINT: f32 = 100_000_000.0;

/// What a stroke is drawn with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StrokeTool {
    /// The pen: an opaque line.
    Pen,
    /// The highlighter: a wide, see-through line.
    Highlighter,
}

/// One point of a stroke.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StrokePoint {
    /// Distance from the canvas's origin, to the right, in
    /// [`UNITS_PER_CANVAS_UNIT`]ths.
    pub x: i32,
    /// Distance from the canvas's origin, downwards, in the same unit.
    pub y: i32,
    /// Milliseconds since the stroke started.
    pub time: u32,
    /// How hard the pen pressed, from 0 to 65535. `None` when the device
    /// doesn't say.
    pub pressure: Option<u16>,
    /// How the pen was held. `None` when the device doesn't say.
    pub tilt: Option<PenTilt>,
}

/// How a pen was held at a point of a stroke.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PenTilt {
    /// The angle between the pen and the screen, in degrees: 90 upright, 0
    /// lying flat.
    pub altitude: u8,
    /// Where the pen leans, in degrees clockwise from the right, below 360.
    pub azimuth: u16,
}

impl StrokePoint {
    /// A point drawn by a mouse or a trackpad at `place`, `time`
    /// milliseconds after the stroke started: no pressure, no tilt.
    pub fn new(place: CanvasPoint, time: u32) -> Self {
        Self {
            x: in_stroke_units(place.x),
            y: in_stroke_units(place.y),
            time,
            pressure: None,
            tilt: None,
        }
    }

    /// Where the point is on the canvas.
    pub fn place(self) -> CanvasPoint {
        CanvasPoint::new(
            self.x as f32 / UNITS_PER_CANVAS_UNIT,
            self.y as f32 / UNITS_PER_CANVAS_UNIT,
        )
    }
}

/// A coordinate of the canvas in stroke units. Anything that isn't a number
/// is 0.
fn in_stroke_units(coordinate: f32) -> i32 {
    if coordinate.is_nan() {
        return 0;
    }
    (coordinate.clamp(-FARTHEST_POINT, FARTHEST_POINT) * UNITS_PER_CANVAS_UNIT).round() as i32
}

/// A line drawn by hand, from the moment the pen touches the board until it
/// leaves it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "SavedStroke", into = "SavedStroke")]
pub struct Stroke {
    /// Stable identifier, among the same ids as the elements: scenes and
    /// the selection hold both.
    pub id: ElementId,
    /// What covers what, shared with the elements
    /// ([`WhiteboardElement::layer`](super::WhiteboardElement)).
    pub layer: i64,
    /// What it was drawn with.
    pub tool: StrokeTool,
    /// Its colour.
    pub color: OptionColor,
    /// Its width, in [`UNITS_PER_CANVAS_UNIT`]ths of a canvas unit.
    pub width: u16,
    /// When it was started, in milliseconds since 1970 (UTC): with the
    /// points' times, the order things were written in.
    pub started_at: u64,
    /// Its points, in the order they were drawn: at least one.
    pub points: Vec<StrokePoint>,
}

/// A [`Stroke`] as it is saved: each point says how far it is from the one
/// before, in place and time. Close points give small numbers, written on
/// one or two bytes each instead of three or four.
#[derive(Serialize, Deserialize)]
struct SavedStroke {
    id: ElementId,
    layer: i64,
    tool: StrokeTool,
    color: OptionColor,
    width: u16,
    started_at: u64,
    points: Vec<StrokePoint>,
}

impl From<Stroke> for SavedStroke {
    fn from(mut stroke: Stroke) -> Self {
        let mut before = StrokePoint::default();
        for point in &mut stroke.points {
            let current = *point;
            point.x = current.x.wrapping_sub(before.x);
            point.y = current.y.wrapping_sub(before.y);
            point.time = current.time.wrapping_sub(before.time);
            before = current;
        }
        Self {
            id: stroke.id,
            layer: stroke.layer,
            tool: stroke.tool,
            color: stroke.color,
            width: stroke.width,
            started_at: stroke.started_at,
            points: stroke.points,
        }
    }
}

impl From<SavedStroke> for Stroke {
    fn from(mut saved: SavedStroke) -> Self {
        let mut before = StrokePoint::default();
        for point in &mut saved.points {
            point.x = point.x.wrapping_add(before.x);
            point.y = point.y.wrapping_add(before.y);
            point.time = point.time.wrapping_add(before.time);
            before = *point;
        }
        Self {
            id: saved.id,
            layer: saved.layer,
            tool: saved.tool,
            color: saved.color,
            width: saved.width,
            started_at: saved.started_at,
            points: saved.points,
        }
    }
}

impl Stroke {
    /// Its width, in canvas units.
    pub fn canvas_width(&self) -> f32 {
        f32::from(self.width) / UNITS_PER_CANVAS_UNIT
    }

    /// The rectangle it covers, its width included.
    pub fn bounds(&self) -> CanvasRect {
        CanvasRect::around(self.points.iter().map(|point| point.place()))
            .unwrap_or_default()
            .grown_by(self.canvas_width() / 2.0)
    }

    /// Whether `point` is on the line, or less than `margin` away from it:
    /// what the eraser touches and a click picks.
    pub fn is_near(&self, point: CanvasPoint, margin: f32) -> bool {
        let reach = self.canvas_width() / 2.0 + margin;
        if let [only] = self.points[..] {
            return only.place().distance_to(point) <= reach;
        }
        self.points
            .windows(2)
            .any(|piece| point.distance_to_segment(piece[0].place(), piece[1].place()) <= reach)
    }

    /// Moves every point by `offset`.
    fn move_by(&mut self, offset: CanvasOffset) {
        let (right, down) = (in_stroke_units(offset.x), in_stroke_units(offset.y));
        for point in &mut self.points {
            point.x = point.x.saturating_add(right);
            point.y = point.y.saturating_add(down);
        }
    }

    /// The tile it is kept in.
    fn tile(&self) -> TileId {
        let first = self.points.first().copied().unwrap_or_default().place();
        TileId {
            column: (first.x / TILE_SIZE).floor() as i32,
            row: (first.y / TILE_SIZE).floor() as i32,
        }
    }
}

/// Which square of the canvas a tile is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TileId {
    /// How many tiles from the canvas's origin, to the right.
    pub column: i32,
    /// How many tiles from the canvas's origin, downwards.
    pub row: i32,
}

/// The strokes of one tile, in the order they were drawn. Shared, and
/// never changed in place while another version of the board holds it.
pub type Tile = Arc<Vec<Arc<Stroke>>>;

/// Every stroke of a whiteboard, by tile.
///
/// Invariants: no empty tile, each stroke in the tile of its first point,
/// each stroke with at least one point, each id once.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Strokes {
    tiles: BTreeMap<TileId, Tile>,
}

impl Strokes {
    /// The strokes of `tiles`, as a store gives them back.
    pub fn from_tiles(tiles: impl IntoIterator<Item = (TileId, Vec<Stroke>)>) -> Self {
        Self {
            tiles: tiles
                .into_iter()
                .filter(|(_, strokes)| !strokes.is_empty())
                .map(|(tile, strokes)| {
                    (tile, Arc::new(strokes.into_iter().map(Arc::new).collect()))
                })
                .collect(),
        }
    }

    /// Every stroke of `strokes`, each in its tile, in a fixed order within
    /// the tile (by layer, then when it was started, then by id) whatever
    /// the order given: what a sync copy gives back, where strokes have no
    /// order. Strokes without points are left out.
    pub(crate) fn from_strokes(strokes: impl IntoIterator<Item = Stroke>) -> Self {
        let mut strokes: Vec<Stroke> = strokes.into_iter().collect();
        strokes.sort_by_key(|stroke| (stroke.layer, stroke.started_at, stroke.id));
        let mut all = Self::default();
        for stroke in strokes {
            all.insert(stroke);
        }
        all
    }

    /// The tiles, and what each holds.
    pub fn tiles(&self) -> impl Iterator<Item = (TileId, &Tile)> {
        self.tiles.iter().map(|(tile_id, tile)| (*tile_id, tile))
    }

    /// Every stroke, tile after tile.
    pub fn iter(&self) -> impl Iterator<Item = &Arc<Stroke>> {
        self.tiles.values().flat_map(|tile| tile.iter())
    }

    /// Whether nothing is drawn.
    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty()
    }

    /// How many strokes there are.
    pub fn len(&self) -> usize {
        self.tiles.values().map(|tile| tile.len()).sum()
    }

    /// The stroke `id`, if there is one.
    pub fn get(&self, id: ElementId) -> Option<&Arc<Stroke>> {
        self.iter().find(|stroke| stroke.id == id)
    }

    /// Adds a stroke. One without points draws nothing: it isn't added.
    pub(super) fn insert(&mut self, stroke: Stroke) {
        if stroke.points.is_empty() {
            return;
        }
        let tile = self.tiles.entry(stroke.tile()).or_default();
        Arc::make_mut(tile).push(Arc::new(stroke));
    }

    /// Takes out the strokes for which `is_taken` says so, and returns
    /// them. A tile that loses none is left as it is, still shared with the
    /// earlier versions of the board.
    pub(super) fn take(&mut self, is_taken: impl Fn(&Stroke) -> bool) -> Vec<Arc<Stroke>> {
        let mut taken = Vec::new();
        self.tiles.retain(|_, tile| {
            if tile.iter().any(|stroke| is_taken(stroke)) {
                Arc::make_mut(tile).retain(|stroke| {
                    let leaves = is_taken(stroke);
                    if leaves {
                        taken.push(Arc::clone(stroke));
                    }
                    !leaves
                });
            }
            !tile.is_empty()
        });
        taken
    }

    /// Changes the strokes of `ids` with `change`; one that moves changes
    /// tile.
    pub(super) fn change(&mut self, ids: &[ElementId], change: impl Fn(&mut Stroke)) {
        if ids.is_empty() {
            return;
        }
        let changed: HashSet<ElementId> = ids.iter().copied().collect();
        for stroke in self.take(|stroke| changed.contains(&stroke.id)) {
            let mut stroke = Arc::unwrap_or_clone(stroke);
            change(&mut stroke);
            self.insert(stroke);
        }
    }

    /// Moves the strokes of `ids` by `offset`.
    pub(super) fn move_by(&mut self, ids: &[ElementId], offset: CanvasOffset) {
        self.change(ids, |stroke| stroke.move_by(offset));
    }

    /// What changed since `saved`: the tiles to write, and the ones left
    /// empty. Tiles still shared with `saved` are skipped without reading
    /// them.
    pub(crate) fn changes_since(&self, saved: &Strokes) -> Vec<(TileId, Option<Tile>)> {
        let mut changes: Vec<(TileId, Option<Tile>)> =
            self.tiles
                .iter()
                .filter(|(tile_id, tile)| {
                    !saved.tiles.get(tile_id).is_some_and(|saved_tile| {
                        Arc::ptr_eq(saved_tile, tile) || saved_tile == *tile
                    })
                })
                .map(|(tile_id, tile)| (*tile_id, Some(Arc::clone(tile))))
                .collect();
        changes.extend(
            saved
                .tiles
                .keys()
                .filter(|tile_id| !self.tiles.contains_key(tile_id))
                .map(|tile_id| (*tile_id, None)),
        );
        changes
    }

    /// Whether it respects its invariants but the uniqueness of the ids,
    /// which the board checks with its elements.
    pub(super) fn is_valid(&self) -> bool {
        self.tiles.iter().all(|(tile_id, tile)| {
            !tile.is_empty()
                && tile
                    .iter()
                    .all(|stroke| !stroke.points.is_empty() && stroke.tile() == *tile_id)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stroke through `places`, one point every 10 ms.
    pub(crate) fn stroke_through(places: &[(f32, f32)]) -> Stroke {
        Stroke {
            id: ElementId::new(),
            layer: 0,
            tool: StrokeTool::Pen,
            color: OptionColor::Default,
            width: 48,
            started_at: 1_800_000_000_000,
            points: places
                .iter()
                .enumerate()
                .map(|(index, (x, y))| {
                    StrokePoint::new(CanvasPoint::new(*x, *y), index as u32 * 10)
                })
                .collect(),
        }
    }

    #[test]
    fn a_point_keeps_its_place_to_a_sixteenth() {
        let point = StrokePoint::new(CanvasPoint::new(-12.5, 3.0625), 0);
        assert_eq!(point.place(), CanvasPoint::new(-12.5, 3.0625));
        let lost = StrokePoint::new(CanvasPoint::new(f32::NAN, f32::INFINITY), 0);
        assert!(lost.place().is_finite());
    }

    #[test]
    fn a_stroke_is_near_its_line_and_not_its_corner() {
        let stroke = stroke_through(&[(0.0, 0.0), (100.0, 0.0), (100.0, 100.0)]);
        assert!(stroke.is_near(CanvasPoint::new(50.0, 4.0), 3.0));
        assert!(!stroke.is_near(CanvasPoint::new(10.0, 90.0), 3.0));
        assert_eq!(stroke.bounds().origin, CanvasPoint::new(-1.5, -1.5));
    }

    #[test]
    fn a_new_stroke_only_changes_its_tile() {
        let mut strokes = Strokes::default();
        strokes.insert(stroke_through(&[(10.0, 10.0)]));
        strokes.insert(stroke_through(&[(5000.0, 10.0)]));
        let saved = strokes.clone();
        assert!(strokes.changes_since(&saved).is_empty());

        strokes.insert(stroke_through(&[(20.0, 20.0)]));
        let changes = strokes.changes_since(&saved);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].0, TileId { column: 0, row: 0 });
        assert_eq!(changes[0].1.as_ref().unwrap().len(), 2);
        assert_eq!(saved.len(), 2, "the earlier version is untouched");
    }

    #[test]
    fn a_stroke_moved_far_changes_tile_and_leaves_no_empty_one() {
        let mut strokes = Strokes::default();
        let stroke = stroke_through(&[(10.0, 10.0), (20.0, 20.0)]);
        let id = stroke.id;
        strokes.insert(stroke);
        let saved = strokes.clone();
        strokes.move_by(&[id], CanvasOffset::new(-2000.0, 0.0));
        assert!(strokes.is_valid());
        assert_eq!(strokes.tiles().count(), 1);
        let changes = strokes.changes_since(&saved);
        assert_eq!(changes.len(), 2);
        assert!(changes.contains(&(TileId { column: 0, row: 0 }, None)));
        strokes.move_by(&[id], CanvasOffset::new(2000.0, 0.0));
        assert_eq!(strokes, saved);
    }

    #[test]
    fn a_stroke_without_points_is_not_kept() {
        let mut strokes = Strokes::default();
        strokes.insert(stroke_through(&[]));
        assert!(strokes.is_empty());
    }
}
