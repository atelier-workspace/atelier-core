//! What is drawn by hand on a whiteboard: the strokes of the pens, and the
//! tiles they are kept in (ADR 0068, extended by the PencilKit spike).
//!
//! A stroke has two layers of data:
//!
//! - **what the device measured**, the same on every device: each point's
//!   place, time, and the pen's force and tilt when the device gives them (a
//!   mouse and a trackpad don't). Its times and order are what handwriting
//!   recognition will need later;
//! - **what an inking engine computed**, when the stroke was drawn by one
//!   (the iPad's): the kind of ink, a free colour, and for each point the
//!   tip's size, its opacity and the engine's own parameters, plus the
//!   stroke's transform, eraser mask and random seed. They are kept exactly,
//!   so the engine that drew the stroke draws it again identically; other
//!   apps draw an approximation from the same values.
//!
//! Every value is kept at the precision the iPad's inking engine keeps it,
//! no finer: 32-bit floats for places, times and tip widths, whole numbers
//! for angles, force and opacity. The saved format writes them column by
//! column ([`saved`]).
//!
//! Strokes are kept in **tiles**, squares of the canvas: a stroke is in the
//! tile of its first point, once transformed. Saving a new stroke writes its
//! tile only. Tiles and strokes are shared ([`Arc`]) between the board and
//! its earlier versions: an undo step that doesn't touch a tile costs one
//! pointer, not a copy of the drawing.

pub(crate) mod saved;

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::geometry::{CanvasOffset, CanvasPoint, CanvasRect};
use crate::database::OptionColor;
use crate::ids::ElementId;

/// How finely a stroke's nominal width is kept: sixteenths of a canvas unit.
pub const UNITS_PER_CANVAS_UNIT: f32 = 16.0;

/// The side of a tile, in canvas units.
pub const TILE_SIZE: f32 = 1024.0;

/// The farthest a stroke's point can be from the canvas's origin, in
/// canvas units: points past it are brought back to it.
const FARTHEST_POINT: f32 = 100_000_000.0;

/// A force of 1000 is an average press; the Apple Pencil reaches about
/// 4167 (4.17 times an average press). A force from a device that gives a
/// pressure between 0 and 1 is that pressure times this.
pub const FULL_PRESSURE_FORCE: u32 = 4167;

/// What the iPad's inking engine leaves out of a tip's width, in canvas
/// units: it draws a tip of width `s` as a line `s - 2` wide (measured on
/// the device, ADR 0093). Every renderer follows it, so a stroke looks as
/// wide everywhere: see [`BrushPoint::drawn_width`] and
/// [`Stroke::engine_tip_width`].
pub const INKING_ENGINE_EDGE: f32 = 2.0;

/// What a stroke is drawn with.
///
/// The known kinds are those of the iPad's inking engine. A kind this
/// version doesn't know (an engine added an ink since) is kept by its name
/// and drawn as a [`Pen`](Self::Pen) by the apps that don't know it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StrokeTool {
    /// The pen: a line whose width follows the force.
    Pen,
    /// The highlighter (the engine's marker): a wide, see-through line.
    Highlighter,
    /// A pencil: a grainy, textured line that shades when tilted.
    Pencil,
    /// A line of one width, whatever the force.
    Monoline,
    /// A fountain pen: a line whose width follows the direction.
    FountainPen,
    /// Watercolour: soft, see-through, colours blending.
    Watercolor,
    /// A crayon: a waxy, textured line.
    Crayon,
    /// A reed pen: a calligraphy line, wide one way and thin the other.
    Reed,
    /// An ink this version doesn't know, by the engine's name for it.
    Other(String),
}

impl StrokeTool {
    /// The iPad engine's names for the known kinds.
    const ENGINE_NAMES: [(&'static str, StrokeTool); 8] = [
        ("com.apple.ink.pen", StrokeTool::Pen),
        ("com.apple.ink.marker", StrokeTool::Highlighter),
        ("com.apple.ink.pencil", StrokeTool::Pencil),
        ("com.apple.ink.monoline", StrokeTool::Monoline),
        ("com.apple.ink.fountainpen", StrokeTool::FountainPen),
        ("com.apple.ink.watercolor", StrokeTool::Watercolor),
        ("com.apple.ink.crayon", StrokeTool::Crayon),
        ("com.apple.ink.reedcalligraphy", StrokeTool::Reed),
    ];

    /// The kind an inking engine names `name`: an unknown name is kept.
    pub fn from_engine_name(name: &str) -> Self {
        Self::ENGINE_NAMES
            .iter()
            .find(|(known, _)| *known == name)
            .map_or_else(|| Self::Other(name.to_string()), |(_, kind)| kind.clone())
    }

    /// The engine's name for this kind.
    pub fn engine_name(&self) -> &str {
        match self {
            Self::Other(name) => name,
            known => {
                Self::ENGINE_NAMES
                    .iter()
                    .find(|(_, kind)| kind == known)
                    .expect("every known kind has a name")
                    .0
            }
        }
    }

    /// The kind an app that doesn't know this one draws instead.
    pub fn drawn_as(&self) -> Self {
        match self {
            Self::Other(_) => Self::Pen,
            known => known.clone(),
        }
    }
}

/// A stroke's colour: one of the board's named colours, which follow the
/// light or dark theme, or a free one.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum StrokeColor {
    /// A colour of the board's palette.
    Named(OptionColor),
    /// A free colour, in extended sRGB (components may leave 0–1 for colours
    /// outside sRGB), alpha 0–1. Doubles, as the iPad keeps them.
    Rgba {
        /// Red.
        red: f64,
        /// Green.
        green: f64,
        /// Blue.
        blue: f64,
        /// Opacity.
        alpha: f64,
    },
}

/// One point of a stroke.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StrokePoint {
    /// Distance from the canvas's origin, to the right, in canvas units,
    /// before the stroke's transform.
    pub x: f32,
    /// Distance from the canvas's origin, downwards, in canvas units.
    pub y: f32,
    /// Seconds since the stroke started.
    pub time: f32,
    /// How hard the pen pressed, in thousandths of an average press (see
    /// [`FULL_PRESSURE_FORCE`]). `None` when the device doesn't say.
    pub force: Option<u32>,
    /// How the pen was held. `None` when the device doesn't say.
    pub tilt: Option<PenTilt>,
    /// What the inking engine made of the point. `None` for a stroke drawn
    /// without one (the desktop's): its width is the stroke's, opaque.
    pub brush: Option<BrushPoint>,
}

/// How a pen was held at a point of a stroke.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PenTilt {
    /// The angle between the pen and the screen, in 65535ths of a quarter
    /// turn: 65535 upright, 0 lying flat.
    pub altitude: u16,
    /// Where the pen leans, in 65535ths of a turn clockwise, starting from
    /// the left (0 is half a turn from the right, 32767.5 is the right).
    pub azimuth: u16,
}

/// What an inking engine computed for one point: the tip that draws it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct BrushPoint {
    /// The tip's width, in canvas units.
    pub width: f32,
    /// The tip's height, in thousandths of its width (1000: as high as wide).
    pub aspect: u32,
    /// How opaque the tip is, in 65535ths of 2 (32767 is fully opaque; past
    /// it, some inks draw denser).
    pub opacity: u16,
    /// A second scale the engine applies to the tip (1: none).
    pub secondary_scale: f64,
    /// The engine's threshold for the ink's texture, in 65535ths of 2.
    pub threshold: u16,
    /// How far the engine scatters the ink sideways, in tenths.
    pub lateral_jitter: u32,
}

impl Eq for StrokePoint {}

impl BrushPoint {
    /// How wide the line is drawn at this point, in canvas units: the
    /// tip's width less the engine's edge ([`INKING_ENGINE_EDGE`]), never
    /// below nothing.
    pub fn drawn_width(&self) -> f32 {
        (self.width - INKING_ENGINE_EDGE).max(0.0)
    }
}

impl StrokePoint {
    /// A point drawn by a mouse or a trackpad at `place`, `time`
    /// milliseconds after the stroke started: no pressure, no tilt.
    pub fn new(place: CanvasPoint, time: u32) -> Self {
        Self {
            x: on_canvas(place.x),
            y: on_canvas(place.y),
            time: time as f32 / 1000.0,
            force: None,
            tilt: None,
            brush: None,
        }
    }

    /// Where the point is, before the stroke's transform.
    pub fn place(self) -> CanvasPoint {
        CanvasPoint::new(self.x, self.y)
    }

    /// The pressure, from 0 to 1, for apps that draw with one.
    pub fn pressure(self) -> Option<f32> {
        self.force
            .map(|force| (force as f32 / FULL_PRESSURE_FORCE as f32).min(1.0))
    }
}

/// A coordinate brought onto the canvas. Anything that isn't a number is 0.
fn on_canvas(coordinate: f32) -> f32 {
    if coordinate.is_nan() {
        return 0.0;
    }
    coordinate.clamp(-FARTHEST_POINT, FARTHEST_POINT)
}

/// Where a stroke's points are drawn: `canvas = (a·x + c·y + tx,
/// b·x + d·y + ty)`. Moving a stroke drawn by an inking engine changes it, not the
/// points, as the engine does.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct StrokeTransform {
    /// The six numbers, in the order a, b, c, d, tx, ty.
    pub matrix: [f64; 6],
}

impl StrokeTransform {
    /// Where `point` is drawn.
    pub fn apply(&self, point: CanvasPoint) -> CanvasPoint {
        let [a, b, c, d, tx, ty] = self.matrix;
        let (x, y) = (f64::from(point.x), f64::from(point.y));
        CanvasPoint::new((a * x + c * y + tx) as f32, (b * x + d * y + ty) as f32)
    }
}

/// One step of the outline of what the eraser left of a stroke.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum MaskStep {
    /// Starts a new piece of outline at a point.
    Move([f64; 2]),
    /// A straight line to a point.
    Line([f64; 2]),
    /// A curve to a point, through one control point.
    Quad([f64; 2], [f64; 2]),
    /// A curve to a point, through two control points.
    Cubic([f64; 2], [f64; 2], [f64; 2]),
    /// Closes the current piece.
    Close,
}

/// What an inking engine keeps about a stroke that only it uses.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct EngineState {
    /// The id of the stroke's path: the pieces of a stroke cut by the eraser
    /// share their path, and so this id.
    pub path_id: Option<Uuid>,
    /// Strokes the engine draws together, as one (for example a
    /// highlighter's overlapping strokes).
    pub render_group: Option<Uuid>,
    /// Where the texture's grain starts, in canvas units.
    pub grain_offset: Option<[f64; 2]>,
}

/// A line drawn by hand, from the moment the pen touches the board until it
/// leaves it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "saved::SavedStroke", into = "saved::SavedStroke")]
pub struct Stroke {
    /// Stable identifier, among the same ids as the elements: scenes and
    /// the selection hold both. The inking engine's stroke id.
    pub id: ElementId,
    /// What covers what, shared with the elements
    /// ([`WhiteboardElement::layer`](super::WhiteboardElement)).
    pub layer: i64,
    /// What it was drawn with.
    pub tool: StrokeTool,
    /// Its colour.
    pub color: StrokeColor,
    /// Its width, in [`UNITS_PER_CANVAS_UNIT`]ths of a canvas unit: the
    /// width of each point without a brush, and the widest tip otherwise
    /// (what the eraser and a click reach).
    pub width: u16,
    /// When it was started, in seconds since 2001-01-01 00:00 UTC (the
    /// iPad's reference date: a double counted from 1970 can't hold every
    /// one of its values): with the points' times, the order things were
    /// written in.
    pub started_at: f64,
    /// Its points, in the order they were drawn: at least one. With a
    /// brush, they are the engine's control points: the line is a curve
    /// through them, not straight pieces between them.
    pub points: Vec<StrokePoint>,
    /// Where its points are drawn. `None`: where they are.
    pub transform: Option<StrokeTransform>,
    /// What the eraser left of it: only what is inside the outline is
    /// drawn. `None`: all of it.
    pub mask: Option<Vec<MaskStep>>,
    /// Picks the texture of grainy inks (pencil, crayon, watercolour), so
    /// the stroke is drawn the same every time.
    pub random_seed: u32,
    /// What only the inking engine uses. `None` for strokes drawn without one.
    pub engine: Option<EngineState>,
}

impl Eq for Stroke {}

impl Stroke {
    /// Its width, in canvas units.
    pub fn canvas_width(&self) -> f32 {
        f32::from(self.width) / UNITS_PER_CANVAS_UNIT
    }

    /// The tip width to give the inking engine for a stroke drawn without
    /// it (the desktop's, or one of strokes format 1), so it draws the
    /// line [`canvas_width`](Self::canvas_width) wide: the width plus the
    /// engine's edge ([`INKING_ENGINE_EDGE`]).
    pub fn engine_tip_width(&self) -> f32 {
        self.canvas_width() + INKING_ENGINE_EDGE
    }

    /// Where `point` of this stroke is drawn.
    pub fn drawn_place(&self, point: StrokePoint) -> CanvasPoint {
        match &self.transform {
            Some(transform) => transform.apply(point.place()),
            None => point.place(),
        }
    }

    /// The rectangle it covers, its width included.
    pub fn bounds(&self) -> CanvasRect {
        CanvasRect::around(self.points.iter().map(|point| self.drawn_place(*point)))
            .unwrap_or_default()
            .grown_by(self.canvas_width() / 2.0)
    }

    /// Whether `point` is on the line, or less than `margin` away from it:
    /// what the eraser touches and a click picks.
    pub fn is_near(&self, point: CanvasPoint, margin: f32) -> bool {
        let reach = self.canvas_width() / 2.0 + margin;
        if let [only] = self.points[..] {
            return self.drawn_place(only).distance_to(point) <= reach;
        }
        self.points.windows(2).any(|piece| {
            point.distance_to_segment(self.drawn_place(piece[0]), self.drawn_place(piece[1]))
                <= reach
        })
    }

    /// Moves it by `offset`: its transform if it has one, its points
    /// otherwise.
    fn move_by(&mut self, offset: CanvasOffset) {
        if let Some(transform) = &mut self.transform {
            transform.matrix[4] += f64::from(offset.x);
            transform.matrix[5] += f64::from(offset.y);
            return;
        }
        for point in &mut self.points {
            point.x = on_canvas(point.x + offset.x);
            point.y = on_canvas(point.y + offset.y);
        }
    }

    /// The tile it is kept in.
    fn tile(&self) -> TileId {
        let first = self
            .points
            .first()
            .map(|point| self.drawn_place(*point))
            .unwrap_or_default();
        let column = (first.x / TILE_SIZE).floor();
        let row = (first.y / TILE_SIZE).floor();
        TileId {
            column: if column.is_finite() { column as i32 } else { 0 },
            row: if row.is_finite() { row as i32 } else { 0 },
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
        strokes.sort_by(|first, second| {
            (first.layer.cmp(&second.layer))
                .then(first.started_at.total_cmp(&second.started_at))
                .then(first.id.cmp(&second.id))
        });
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
pub(crate) mod tests {
    use super::*;

    /// A stroke through `places`, one point every 10 ms.
    pub(crate) fn stroke_through(places: &[(f32, f32)]) -> Stroke {
        Stroke {
            id: ElementId::new(),
            layer: 0,
            tool: StrokeTool::Pen,
            color: StrokeColor::Named(OptionColor::Default),
            width: 48,
            started_at: 1_800_000_000.0,
            points: places
                .iter()
                .enumerate()
                .map(|(index, (x, y))| {
                    StrokePoint::new(CanvasPoint::new(*x, *y), index as u32 * 10)
                })
                .collect(),
            transform: None,
            mask: None,
            random_seed: 0,
            engine: None,
        }
    }

    #[test]
    fn the_engine_draws_a_tip_two_units_narrower_and_gets_two_more_for_our_strokes() {
        let tip = BrushPoint {
            width: 6.0,
            aspect: 1000,
            opacity: 32767,
            secondary_scale: 1.0,
            threshold: 0,
            lateral_jitter: 0,
        };
        assert_eq!(tip.drawn_width(), 4.0);
        assert_eq!(BrushPoint { width: 1.0, ..tip }.drawn_width(), 0.0);
        // A desktop stroke 3 units wide (48 sixteenths) goes to the engine
        // with a tip of 5, which it draws 3 wide.
        let mut desktop = stroke_through(&[(0.0, 0.0), (10.0, 0.0)]);
        desktop.width = 48;
        assert_eq!(desktop.engine_tip_width(), 5.0);
    }

    #[test]
    fn ink_names_seen_on_the_ipad_map_to_their_kind_and_unknown_ones_are_kept() {
        assert_eq!(
            StrokeTool::from_engine_name("com.apple.ink.reedcalligraphy"),
            StrokeTool::Reed
        );
        assert_eq!(
            StrokeTool::Reed.engine_name(),
            "com.apple.ink.reedcalligraphy"
        );
        let future_ink = StrokeTool::from_engine_name("com.apple.ink.future");
        assert_eq!(future_ink.engine_name(), "com.apple.ink.future");
        assert_eq!(future_ink.drawn_as(), StrokeTool::Pen);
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
