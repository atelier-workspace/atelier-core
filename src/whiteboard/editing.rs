//! Changing what is on a whiteboard: adding, moving, resizing, removing,
//! ordering, copying, and the scenes (ADR 0067).
//!
//! These operations know the elements, not the documents they show: moving a
//! card to the Bin with its page, or copying the page under a copied card,
//! is the workspace's work (see `Workspace::paste_on_whiteboard`).
//!
//! An element belongs to a section by **where it is**: the section holds
//! what has its middle inside its frame. Nothing is saved about it, so
//! nothing can disagree with what the board shows.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::Whiteboard;
use super::connector::{ConnectorEnd, ConnectorRoute, ElementSide, Holder, PathEnds};
use super::element::{ElementKind, MIN_ELEMENT_SIZE, ShapeForm, WhiteboardElement};
use super::geometry::{CanvasOffset, CanvasPoint, CanvasRect, CanvasSize};
use super::holding::{ArrowPaths, can_hold, paths_of_arrows};
use super::strokes::Stroke;
use crate::block::BlockFont;
use crate::database::OptionColor;
use crate::ids::{DocumentId, ElementId, SceneId};
use crate::text_table::TextTable;

/// The height of a section's title, drawn over its top edge: part of the
/// section for the mouse.
pub const SECTION_TITLE_HEIGHT: f32 = 36.0;

/// A named set of elements of a board, to bring the view to them in one
/// click. It shows nothing on the board: an invisible group.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scene {
    /// Stable identifier.
    pub id: SceneId,
    /// Its name in the list of scenes.
    pub name: String,
    /// The elements and strokes it frames, each once. An element removed
    /// from the board leaves its scenes; a scene left empty goes.
    pub elements: Vec<ElementId>,
}

/// Something to draw on a board.
#[derive(Clone, Copy, Debug)]
pub enum Drawn<'board> {
    /// An element.
    Element(&'board WhiteboardElement),
    /// A stroke.
    Stroke(&'board Arc<Stroke>),
}

impl Drawn<'_> {
    /// Its id.
    pub fn id(&self) -> ElementId {
        match self {
            Drawn::Element(element) => element.id,
            Drawn::Stroke(stroke) => stroke.id,
        }
    }

    /// Its layer.
    fn layer(&self) -> i64 {
        match self {
            Drawn::Element(element) => element.layer,
            Drawn::Stroke(stroke) => stroke.layer,
        }
    }
}

/// Where elements go in the order of what covers what.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerMove {
    /// Over everything.
    ToFront,
    /// Under everything (but over the sections).
    ToBack,
}

/// A place where the end of an arrow can hold (see
/// [`Whiteboard::anchors_near`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NearbyAnchor {
    /// The element or the stroke.
    pub element: ElementId,
    /// The side the arrow would hold on.
    pub side: ElementSide,
    /// Where it is on the canvas.
    pub place: CanvasPoint,
    /// How far it is from the point asked about.
    pub distance: f32,
}

/// Which corner or edge of an element is dragged to resize it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ResizeHandle {
    /// The top-left corner.
    TopLeft,
    /// The top edge.
    Top,
    /// The top-right corner.
    TopRight,
    /// The right edge.
    Right,
    /// The bottom-right corner.
    BottomRight,
    /// The bottom edge.
    Bottom,
    /// The bottom-left corner.
    BottomLeft,
    /// The left edge.
    Left,
}

/// How far from its proportions a corner may be pulled and still keep
/// them: how much more one side may have grown than the other.
const PROPORTION_PULL: f32 = 0.15;

/// How near the natural proportions a side handle must be to be drawn to
/// them: a small magnet, weaker than a corner's hold.
const NATURAL_PULL: f32 = 0.08;

impl ResizeHandle {
    /// Every handle, clockwise from the top-left corner.
    pub const ALL: [ResizeHandle; 8] = [
        ResizeHandle::TopLeft,
        ResizeHandle::Top,
        ResizeHandle::TopRight,
        ResizeHandle::Right,
        ResizeHandle::BottomRight,
        ResizeHandle::Bottom,
        ResizeHandle::BottomLeft,
        ResizeHandle::Left,
    ];

    /// Which way it pulls: -1 for the left or top edge, 1 for the right or
    /// bottom one, 0 when it leaves that axis alone.
    pub fn pulls(self) -> (i8, i8) {
        match self {
            ResizeHandle::TopLeft => (-1, -1),
            ResizeHandle::Top => (0, -1),
            ResizeHandle::TopRight => (1, -1),
            ResizeHandle::Right => (1, 0),
            ResizeHandle::BottomRight => (1, 1),
            ResizeHandle::Bottom => (0, 1),
            ResizeHandle::BottomLeft => (-1, 1),
            ResizeHandle::Left => (-1, 0),
        }
    }

    /// `frame` once this handle was dragged to `pointer`: the opposite edge
    /// or corner stays, and no side gets under [`MIN_ELEMENT_SIZE`]. With
    /// `keeps_ratio`, the frame keeps its proportions: a corner follows the
    /// axis pulled the most, an edge grows the other axis around its middle.
    ///
    /// ```
    /// use atelier_core::{CanvasPoint, CanvasRect, CanvasSize, ResizeHandle};
    ///
    /// let frame = CanvasRect::new(CanvasPoint::default(), CanvasSize::new(100.0, 50.0));
    /// let taller = ResizeHandle::Bottom.drag(frame, CanvasPoint::new(999.0, 80.0), false);
    /// assert_eq!(taller.size, CanvasSize::new(100.0, 80.0));
    /// let larger = ResizeHandle::BottomRight.drag(frame, CanvasPoint::new(200.0, 60.0), true);
    /// assert_eq!(larger.size, CanvasSize::new(200.0, 100.0));
    /// let from_a_side = ResizeHandle::Right.drag(frame, CanvasPoint::new(200.0, 25.0), true);
    /// assert_eq!(from_a_side.size, CanvasSize::new(200.0, 100.0));
    /// assert_eq!(from_a_side.centre().y, frame.centre().y);
    /// ```
    pub fn drag(self, frame: CanvasRect, pointer: CanvasPoint, keeps_ratio: bool) -> CanvasRect {
        let (across, down) = self.pulls();
        let length = |pull: i8, low: f32, high: f32, pointer: f32| match pull {
            1 => (pointer - low).max(MIN_ELEMENT_SIZE),
            -1 => (high - pointer).max(MIN_ELEMENT_SIZE),
            _ => high - low,
        };
        let mut size = CanvasSize::new(
            length(across, frame.origin.x, frame.right(), pointer.x),
            length(down, frame.origin.y, frame.bottom(), pointer.y),
        );
        if keeps_ratio && frame.size.width > 0.0 && frame.size.height > 0.0 {
            let wider = size.width / frame.size.width;
            let taller = size.height / frame.size.height;
            let pulled = match (across, down) {
                (0, _) => taller,
                (_, 0) => wider,
                _ => wider.max(taller),
            };
            // The axis that follows has the same smallest length.
            let shortest = frame.size.width.min(frame.size.height);
            let growth = pulled.max(MIN_ELEMENT_SIZE / shortest);
            // Rounding can take the shortest side just under the minimum.
            size = CanvasSize::new(
                (frame.size.width * growth).max(MIN_ELEMENT_SIZE),
                (frame.size.height * growth).max(MIN_ELEMENT_SIZE),
            );
        }
        let start = |pull: i8, low: f32, high: f32, length: f32| match pull {
            -1 => high - length,
            1 => low,
            _ => (low + high - length) / 2.0,
        };
        CanvasRect::new(
            CanvasPoint::new(
                start(across, frame.origin.x, frame.right(), size.width),
                start(down, frame.origin.y, frame.bottom(), size.height),
            ),
            size,
        )
    }

    /// [`drag`](Self::drag) for a finger, which has no key to hold: a
    /// corner keeps the proportions of `frame` while it stays near them,
    /// and lets them go once pulled well aside. The flag says they are
    /// kept, for the app to show its guide.
    ///
    /// A side handle only ever stretches its axis. With `natural`, a size
    /// having the ideal proportions of what is resized (a shape's
    /// [`ShapeForm::default_size`]), it is drawn to them when near, and
    /// the flag says so.
    pub fn drag_guided(
        self,
        frame: CanvasRect,
        pointer: CanvasPoint,
        natural: Option<CanvasSize>,
    ) -> (CanvasRect, bool) {
        let free = self.drag(frame, pointer, false);
        let (across, down) = self.pulls();
        if frame.size.width <= 0.0 || frame.size.height <= 0.0 {
            return (free, false);
        }
        if across == 0 || down == 0 {
            return match natural.and_then(|natural| self.snapped_side(free, natural)) {
                Some(snapped) => (snapped, true),
                None => (free, false),
            };
        }
        let wider = free.size.width / frame.size.width;
        let taller = free.size.height / frame.size.height;
        if wider.max(taller) / wider.min(taller) > 1.0 + PROPORTION_PULL {
            return (free, false);
        }
        (self.drag(frame, pointer, true), true)
    }

    /// `dragged`, a side handle's result, with the pulled axis given the
    /// proportions of `natural`; the opposite edge stays. `None` when they
    /// are not near, or would make a side under [`MIN_ELEMENT_SIZE`].
    fn snapped_side(self, dragged: CanvasRect, natural: CanvasSize) -> Option<CanvasRect> {
        let (across, down) = self.pulls();
        let ratio = natural.width / natural.height;
        let mut snapped = dragged;
        let (length, ideal) = if across != 0 {
            (&mut snapped.size.width, dragged.size.height * ratio)
        } else {
            (&mut snapped.size.height, dragged.size.width / ratio)
        };
        let near = (*length / ideal - 1.0).abs() <= NATURAL_PULL;
        if !near || ideal < MIN_ELEMENT_SIZE {
            return None;
        }
        *length = ideal;
        if across < 0 {
            snapped.origin.x = dragged.right() - snapped.size.width;
        }
        if down < 0 {
            snapped.origin.y = dragged.bottom() - snapped.size.height;
        }
        Some(snapped)
    }
}

/// Elements and strokes copied from a board, ready to be pasted on one.
/// Arrows hold nothing outside of what was copied with them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BoardClip {
    /// The elements, back to front.
    pub elements: Vec<WhiteboardElement>,
    /// The strokes, back to front.
    pub strokes: Vec<Stroke>,
}

impl BoardClip {
    /// Whether nothing was copied.
    pub fn is_empty(&self) -> bool {
        self.elements.is_empty() && self.strokes.is_empty()
    }

    /// The rectangle holding everything copied, `None` if there is nothing.
    pub fn bounds(&self) -> Option<CanvasRect> {
        let paths = paths_of_arrows(
            &self.elements,
            &self.elements,
            || self.strokes.iter(),
            PathEnds::Anchors,
        );
        let element_bounds = self
            .elements
            .iter()
            .filter_map(|element| bounds_of_element(element, &paths));
        element_bounds
            .chain(self.strokes.iter().map(Stroke::bounds))
            .reduce(CanvasRect::union)
    }
}

/// The rectangle `element` covers; `paths` are those of the board's arrows.
/// `None` for an arrow without a path (what holds it is missing).
pub(super) fn bounds_of_element(
    element: &WhiteboardElement,
    paths: &ArrowPaths,
) -> Option<CanvasRect> {
    match element.connector() {
        Some(_) => CanvasRect::around(paths.get(&element.id)?.iter().copied()),
        None => Some(element.frame),
    }
}

/// Whether `element` is touched at `point` (see
/// [`Whiteboard::element_at`]); `paths` are those of the board's arrows.
pub(super) fn is_touched(
    element: &WhiteboardElement,
    paths: &ArrowPaths,
    point: CanvasPoint,
    margin: f32,
) -> bool {
    match &element.kind {
        ElementKind::Connector(_) => paths.get(&element.id).is_some_and(|path| {
            path.windows(2)
                .any(|piece| point.distance_to_segment(piece[0], piece[1]) <= margin)
        }),
        ElementKind::Section { .. } => {
            let frame = element.frame;
            let title = CanvasRect::new(
                CanvasPoint::new(frame.origin.x, frame.origin.y - SECTION_TITLE_HEIGHT),
                CanvasSize::new(frame.size.width, SECTION_TITLE_HEIGHT),
            );
            title.contains(point)
                || (frame.grown_by(margin).contains(point)
                    && !frame.grown_by(-margin).contains(point))
        }
        _ => element.frame.contains(point),
    }
}

impl Whiteboard {
    // --- Reading ------------------------------------------------------------

    /// The highest layer, -1 on an empty board.
    pub fn front_layer(&self) -> i64 {
        self.layers().max().unwrap_or(-1)
    }

    /// Every layer in use.
    fn layers(&self) -> impl Iterator<Item = i64> {
        self.elements
            .iter()
            .map(|element| element.layer)
            .chain(self.strokes.iter().map(|stroke| stroke.layer))
    }

    /// Everything on the board, in the order it is drawn: the sections
    /// first, the largest under the smaller ones it may hold, then the rest
    /// by layer.
    pub fn drawing_order(&self) -> Vec<Drawn<'_>> {
        let mut sections: Vec<&WhiteboardElement> = self
            .elements
            .iter()
            .filter(|element| element.is_section())
            .collect();
        sections.sort_by(|first, second| {
            second
                .frame
                .area()
                .total_cmp(&first.frame.area())
                .then(first.layer.cmp(&second.layer))
                .then(first.id.cmp(&second.id))
        });
        let mut others: Vec<Drawn<'_>> = self
            .elements
            .iter()
            .filter(|element| !element.is_section())
            .map(Drawn::Element)
            .chain(self.strokes.iter().map(Drawn::Stroke))
            .collect();
        // Two devices may give the same layer: the id settles it, the same
        // way everywhere.
        others.sort_by_key(|drawn| (drawn.layer(), drawn.id()));
        sections
            .into_iter()
            .map(Drawn::Element)
            .chain(others)
            .collect()
    }

    /// Whether the board has this element or stroke.
    pub fn holds(&self, id: ElementId) -> bool {
        self.element(id).is_some() || self.strokes.get(id).is_some()
    }

    /// The rectangle an element, an arrow or a stroke covers.
    pub fn bounds_of(&self, id: ElementId) -> Option<CanvasRect> {
        match self.element(id) {
            Some(element) => bounds_of_element(element, &self.paths_among([element])),
            None => Some(self.strokes.get(id)?.bounds()),
        }
    }

    /// The rectangle holding all of `ids`, `None` if the board has none of
    /// them: what the view frames for a selection or a scene.
    pub fn bounds_of_all(&self, ids: &[ElementId]) -> Option<CanvasRect> {
        self.all_bounds_of(&ids.iter().copied().collect())
            .flatten()
            .reduce(CanvasRect::union)
    }

    /// The rectangle holding everything on the board (elements and
    /// strokes), `None` for an empty board: what a preview of the whole
    /// board frames.
    pub fn content_bounds(&self) -> Option<CanvasRect> {
        let everything: HashSet<ElementId> = self
            .elements
            .iter()
            .map(|element| element.id)
            .chain(self.strokes.iter().map(|stroke| stroke.id))
            .collect();
        self.all_bounds_of(&everything)
            .flatten()
            .reduce(CanvasRect::union)
    }

    /// The bounds of each thing of `ids` the board has (`None` for an
    /// arrow without a path). Goes over the board once, whatever the number
    /// of ids: a board may have thousands of strokes, all selected.
    fn all_bounds_of(&self, ids: &HashSet<ElementId>) -> impl Iterator<Item = Option<CanvasRect>> {
        let chosen = || {
            self.elements
                .iter()
                .filter(|element| ids.contains(&element.id))
        };
        let paths = self.paths_among(chosen());
        let elements = chosen().map(move |element| bounds_of_element(element, &paths));
        let strokes = self
            .strokes
            .iter()
            .filter(|stroke| ids.contains(&stroke.id))
            .map(|stroke| Some(stroke.bounds()));
        elements.chain(strokes)
    }

    /// What lies in the section `id`: the elements and strokes whose middle
    /// is inside, and the sections wholly inside. Empty if it isn't one.
    pub fn section_contents(&self, id: ElementId) -> Vec<ElementId> {
        let Some(section) = self.element(id).filter(|element| element.is_section()) else {
            return Vec::new();
        };
        let frame = section.frame;
        let paths = self.connector_paths();
        let elements = self
            .elements
            .iter()
            .filter(|element| {
                if element.id == id {
                    return false;
                }
                if element.is_section() {
                    return frame.contains_rect(element.frame)
                        && element.frame.area() < frame.area();
                }
                bounds_of_element(element, &paths)
                    .is_some_and(|bounds| frame.contains(bounds.centre()))
            })
            .map(|element| element.id);
        let strokes = self
            .strokes
            .iter()
            .filter(|stroke| frame.contains(stroke.bounds().centre()))
            .map(|stroke| stroke.id);
        elements.chain(strokes).collect()
    }

    /// `ids` with everything the sections among them hold, each once: what
    /// moves when they are dragged.
    pub fn with_section_contents(&self, ids: &[ElementId]) -> Vec<ElementId> {
        let mut seen = HashSet::new();
        let mut all = Vec::with_capacity(ids.len());
        for &id in ids {
            for id in std::iter::once(id).chain(self.section_contents(id)) {
                if seen.insert(id) {
                    all.push(id);
                }
            }
        }
        all
    }

    /// What is at `point`, the frontmost first; a line is touched from
    /// `margin` away. A section is touched by its title and its edges only:
    /// its inside belongs to the board, where a selection can be drawn.
    pub fn element_at(&self, point: CanvasPoint, margin: f32) -> Option<ElementId> {
        let paths = self.connector_paths();
        self.drawing_order()
            .iter()
            .rev()
            .find(|drawn| match drawn {
                Drawn::Stroke(stroke) => stroke.is_near(point, margin),
                Drawn::Element(element) => is_touched(element, &paths, point, margin),
            })
            .map(Drawn::id)
    }

    /// The places within `reach` of `point` where an arrow can hold, the
    /// closest first: the sides of every element but the sections and the
    /// arrows, and those of the rectangle each stroke covers. `without`
    /// (what holds the arrow's other end) offers none.
    pub fn anchors_near(
        &self,
        point: CanvasPoint,
        reach: f32,
        without: Option<ElementId>,
    ) -> Vec<NearbyAnchor> {
        let elements = self
            .elements
            .iter()
            .filter(|element| can_hold(element))
            .map(|element| (element.id, Holder::from(element)));
        let strokes = self
            .strokes
            .iter()
            .map(|stroke| (stroke.id, Holder::from(stroke.as_ref())));
        let mut near: Vec<NearbyAnchor> = elements
            .chain(strokes)
            .filter(|(id, holder)| {
                Some(*id) != without && holder.frame.grown_by(reach).contains(point)
            })
            .flat_map(|(id, holder)| {
                ElementSide::ALL.map(|side| {
                    let place = holder.anchor(side);
                    NearbyAnchor {
                        element: id,
                        side,
                        place,
                        distance: place.distance_to(point),
                    }
                })
            })
            .filter(|anchor| anchor.distance <= reach)
            .collect();
        near.sort_by(|first, second| first.distance.total_cmp(&second.distance));
        near
    }

    /// Everything a rectangle drawn on the board selects: what it touches,
    /// but the sections only when it holds them whole (drawing a rectangle
    /// inside a section selects what is in it).
    pub fn elements_touching(&self, rect: CanvasRect) -> Vec<ElementId> {
        let paths = self.connector_paths();
        self.drawing_order()
            .iter()
            .filter(|drawn| match drawn {
                Drawn::Stroke(stroke) => rect.touches(stroke.bounds()),
                Drawn::Element(element) if element.is_section() => {
                    rect.contains_rect(element.frame)
                }
                Drawn::Element(element) => {
                    bounds_of_element(element, &paths).is_some_and(|bounds| rect.touches(bounds))
                }
            })
            .map(Drawn::id)
            .collect()
    }

    // --- Adding and removing --------------------------------------------------

    /// Adds `element` in front of everything, and returns its id. The order
    /// of the others doesn't change.
    pub fn add_element(&mut self, mut element: WhiteboardElement) -> ElementId {
        element.layer = self.front_layer() + 1;
        let id = element.id;
        self.elements.push(element);
        id
    }

    /// Adds `stroke` in front of everything, and returns its id. A stroke
    /// without points is not added.
    pub fn add_stroke(&mut self, mut stroke: Stroke) -> ElementId {
        stroke.layer = self.front_layer() + 1;
        let id = stroke.id;
        self.strokes.insert(stroke);
        id
    }

    /// Puts `stroke` on the board as it is, its layer included: replaces
    /// the stroke of the same id if there is one, adds it otherwise. What
    /// an app with its own inking engine does when the engine changed or
    /// cut a stroke (moved by the lasso, cut by the eraser, brought back by
    /// undo). Returns whether a stroke was replaced; the arrows it held
    /// hold the new one. A stroke without points is not added, and
    /// [removes](Self::remove) the one it replaces.
    pub fn put_stroke(&mut self, stroke: Stroke) -> bool {
        let id = stroke.id;
        if stroke.points.is_empty() {
            let is_replaced = self.strokes.get(id).is_some();
            self.remove(&[id]);
            return is_replaced;
        }
        let replaced = !self.strokes.take(|kept| kept.id == id).is_empty();
        self.strokes.insert(stroke);
        replaced
    }

    /// Changes the element `id` with `change`, and returns what it returns.
    /// `None` if the board has no such element (a stroke is none).
    pub fn change_element<R>(
        &mut self,
        id: ElementId,
        change: impl FnOnce(&mut WhiteboardElement) -> R,
    ) -> Option<R> {
        self.elements
            .iter_mut()
            .find(|element| element.id == id)
            .map(change)
    }

    /// Takes out elements and strokes, sections without their contents, and
    /// tidies up what named them:
    ///
    /// - an arrow held by one of them goes too, unless it has a label: it
    ///   then stays, its end free where it was. A labelled arrow that loses
    ///   what held both its ends goes (ADR 0095);
    /// - scenes forget them, and a scene left empty goes.
    ///
    /// It knows nothing of the documents: the workspace moves them to the
    /// Bin first.
    pub fn remove(&mut self, ids: &[ElementId]) {
        if ids.is_empty() {
            return;
        }
        let removed: HashSet<ElementId> = ids.iter().copied().collect();
        // Where each arrow's ends are, while what holds them is still here.
        let paths = self.paths_among(self.elements.iter().filter(|element| {
            element.connector().is_some_and(|connector| {
                [connector.start, connector.end]
                    .iter()
                    .filter_map(|end| end.element())
                    .any(|holder| removed.contains(&holder))
            })
        }));
        let mut gone = removed.clone();
        for element in &mut self.elements {
            let Some(path) = paths.get(&element.id) else {
                continue;
            };
            let ElementKind::Connector(connector) = &mut element.kind else {
                continue;
            };
            let place_if_lost = |end: ConnectorEnd, place: Option<&CanvasPoint>| {
                end.element()
                    .filter(|holder| removed.contains(holder))
                    .and(place.copied())
            };
            let lost_start = place_if_lost(connector.start, path.first());
            let lost_end = place_if_lost(connector.end, path.last());
            if !connector.outlives_its_holders(lost_start, lost_end) {
                gone.insert(element.id);
            }
        }
        self.elements.retain(|element| !gone.contains(&element.id));
        self.strokes.take(|stroke| gone.contains(&stroke.id));
        for scene in &mut self.scenes {
            scene.elements.retain(|id| !gone.contains(id));
        }
        self.scenes.retain(|scene| !scene.elements.is_empty());
    }

    // --- Placing --------------------------------------------------------------

    /// Moves elements and strokes by `offset`, the sections with what they
    /// hold. An arrow's free ends move; its held ones follow their elements.
    /// Nothing changes, and `false` is returned, if something would land at
    /// no place of the canvas, or if nothing of `ids` is on the board.
    pub fn move_by(&mut self, ids: &[ElementId], offset: CanvasOffset) -> bool {
        if !offset.is_finite() {
            return false;
        }
        let moved = self.with_section_contents(ids);
        let moved_set: HashSet<ElementId> = moved.iter().copied().collect();
        let mut moves_something = false;
        let lands_on_the_canvas = self.all_bounds_of(&moved_set).all(|bounds| {
            moves_something = true;
            bounds.is_none_or(|bounds| bounds.moved_by(offset).is_drawable())
        });
        if !lands_on_the_canvas || !moves_something {
            return false;
        }
        for element in &mut self.elements {
            if !moved_set.contains(&element.id) {
                continue;
            }
            match &mut element.kind {
                ElementKind::Connector(connector) => {
                    for end in [&mut connector.start, &mut connector.end] {
                        if let ConnectorEnd::Free(point) = end {
                            *point = point.moved_by(offset);
                        }
                    }
                }
                _ => element.frame = element.frame.moved_by(offset),
            }
        }
        self.strokes.move_by(&moved, offset);
        true
    }

    /// Gives an element a new frame. Returns whether it did: an arrow and a
    /// stroke have none, and the frame must be one that can be drawn.
    pub fn set_frame(&mut self, id: ElementId, frame: CanvasRect) -> bool {
        if !frame.is_drawable() {
            return false;
        }
        self.change_element(id, |element| {
            let has_frame = element.connector().is_none();
            if has_frame {
                element.frame = frame;
            }
            has_frame
        })
        .unwrap_or(false)
    }

    /// Brings elements and strokes in front of everything, or sends them
    /// behind, keeping the order they have between them.
    pub fn reorder(&mut self, ids: &[ElementId], layer_move: LayerMove) {
        let chosen: Vec<ElementId> = self
            .drawing_order()
            .iter()
            .map(Drawn::id)
            .filter(|id| ids.contains(id))
            .collect();
        let first_layer = match layer_move {
            LayerMove::ToFront => self.front_layer() + 1,
            LayerMove::ToBack => self.layers().min().unwrap_or(0) - chosen.len() as i64,
        };
        let layers: HashMap<ElementId, i64> = chosen
            .iter()
            .zip(first_layer..)
            .map(|(&id, layer)| (id, layer))
            .collect();
        for element in &mut self.elements {
            if let Some(&layer) = layers.get(&element.id) {
                element.layer = layer;
            }
        }
        let strokes: Vec<ElementId> = chosen
            .into_iter()
            .filter(|&id| self.element(id).is_none())
            .collect();
        self.strokes.change(&strokes, |stroke| {
            if let Some(&layer) = layers.get(&stroke.id) {
                stroke.layer = layer;
            }
        });
    }

    /// Gives elements and strokes a colour; what has none stays as it is.
    pub fn set_color(&mut self, ids: &[ElementId], color: OptionColor) {
        for element in &mut self.elements {
            if ids.contains(&element.id) {
                element.set_color(color);
            }
        }
        self.strokes.change(ids, |stroke| {
            stroke.color = super::StrokeColor::Named(color)
        });
    }

    /// Gives the shapes among `ids` the outline `form`, and returns the
    /// ones that changed, in the board's order. What is no shape (an arrow,
    /// a text, a card, a stroke, an unknown id) and sticky notes are left
    /// alone, and a shape never becomes a sticky note. Its frame takes the
    /// new form's proportions (see
    /// [`WhiteboardElement::set_shape_form`]); text, colour and layer
    /// stay. The arrows held by a shape keep following it, as they hold
    /// the element and not its outline.
    pub fn set_shape_form(&mut self, ids: &[ElementId], form: ShapeForm) -> Vec<ElementId> {
        self.change_shapes(ids, |element| element.set_shape_form(form))
    }

    /// Tints the inside of the shapes among `ids` (`filled`) or lets the
    /// board show through, and returns the ones that changed. Same rules
    /// as [`set_shape_form`](Self::set_shape_form), except that a sticky
    /// note takes it.
    pub fn set_shape_filled(&mut self, ids: &[ElementId], filled: bool) -> Vec<ElementId> {
        self.change_shapes(ids, |element| element.set_shape_filled(filled))
    }

    /// Makes the arrows among `ids` go `route`'s way, and returns the ones
    /// that changed, in the board's order. Their ends, heads, label and
    /// colour stay; what is no arrow is left alone.
    pub fn set_route(&mut self, ids: &[ElementId], route: ConnectorRoute) -> Vec<ElementId> {
        self.change_shapes(ids, |element| match &mut element.kind {
            ElementKind::Connector(connector) if connector.route != route => {
                connector.route = route;
                true
            }
            _ => false,
        })
    }

    /// Writes the text of the arrows among `ids` in `font`, and returns the
    /// ones that changed, in the board's order. An arrow without text and
    /// what is no arrow are left alone: nothing would show.
    pub fn set_arrow_font(&mut self, ids: &[ElementId], font: BlockFont) -> Vec<ElementId> {
        self.change_shapes(ids, |element| match &mut element.kind {
            ElementKind::Connector(connector)
                if connector.font != font && !connector.label.is_empty() =>
            {
                connector.font = font;
                true
            }
            _ => false,
        })
    }

    /// Applies `change` to the elements among `ids`, and returns the ids
    /// of those it reported as changed.
    fn change_shapes(
        &mut self,
        ids: &[ElementId],
        mut change: impl FnMut(&mut WhiteboardElement) -> bool,
    ) -> Vec<ElementId> {
        self.elements
            .iter_mut()
            .filter(|element| ids.contains(&element.id))
            .filter_map(|element| change(element).then_some(element.id))
            .collect()
    }

    /// Changes a table with `change` (add a row, remove a column…), its
    /// cells keeping their size: the element grows or shrinks with them.
    /// `None` if the element isn't a table.
    pub fn change_table<R>(
        &mut self,
        id: ElementId,
        change: impl FnOnce(&mut TextTable) -> R,
    ) -> Option<R> {
        self.change_element(id, |element| {
            let ElementKind::Table(table) = &mut element.kind else {
                return None;
            };
            let cell = CanvasSize::new(
                element.frame.size.width / table.column_count() as f32,
                element.frame.size.height / table.row_count() as f32,
            );
            let result = change(table);
            element.frame.size = CanvasSize::new(
                cell.width * table.column_count() as f32,
                cell.height * table.row_count() as f32,
            );
            Some(result)
        })
        .flatten()
    }

    // --- Copying --------------------------------------------------------------

    /// Copies elements and strokes, the sections with what they hold, to be
    /// pasted later. An arrow held by something that isn't copied keeps its
    /// place instead.
    pub fn copy(&self, ids: &[ElementId]) -> BoardClip {
        let copied: HashSet<ElementId> = self.with_section_contents(ids).into_iter().collect();
        let mut clip = BoardClip::default();
        let paths = self.paths_among(
            self.elements
                .iter()
                .filter(|element| copied.contains(&element.id)),
        );
        for drawn in self.drawing_order() {
            if !copied.contains(&drawn.id()) {
                continue;
            }
            match drawn {
                Drawn::Stroke(stroke) => clip.strokes.push(stroke.as_ref().clone()),
                Drawn::Element(element) => {
                    let mut element = element.clone();
                    if let ElementKind::Connector(connector) = &mut element.kind
                        && let Some(path) = paths.get(&element.id)
                    {
                        for (end, place) in [
                            (&mut connector.start, path.first()),
                            (&mut connector.end, path.last()),
                        ] {
                            if let Some(place) = place
                                && end.element().is_some_and(|held| !copied.contains(&held))
                            {
                                *end = ConnectorEnd::Free(*place);
                            }
                        }
                    }
                    clip.elements.push(element);
                }
            }
        }
        clip
    }

    /// Puts the copied `clip` on the board, moved by `offset`, in front of
    /// everything, with new ids; returns them, back to front.
    ///
    /// `shown_by` says which document a pasted card or link shows: a
    /// document has one place in the tree, so a pasted card shows a copy of
    /// its own. A card this board already has for that document gives way
    /// to the pasted one. `None` leaves the card or link out, with the
    /// arrows it held unless they have a label (see
    /// [`remove`](Self::remove)).
    pub fn paste(
        &mut self,
        clip: &BoardClip,
        offset: CanvasOffset,
        shown_by: impl Fn(&WhiteboardElement) -> Option<DocumentId>,
    ) -> Vec<ElementId> {
        // The whole clip on a board of its own first: what is left out is
        // removed there, with everything that named it.
        let mut pasted = Whiteboard::new("");
        pasted.elements.clone_from(&clip.elements);
        for stroke in &clip.strokes {
            pasted.strokes.insert(stroke.clone());
        }
        let mut left_out = Vec::new();
        for element in &mut pasted.elements {
            let document = shown_by(element);
            let id = element.id;
            if let Some(card) = element.document_card_mut() {
                match document {
                    Some(document) => card.document = document,
                    None => left_out.push(id),
                }
            }
        }
        pasted.remove(&left_out);
        pasted.give_new_ids();

        let order: Vec<ElementId> = pasted.drawing_order().iter().map(Drawn::id).collect();
        let first_layer = self.front_layer() + 1;
        if !pasted.move_by(&order, offset) && !order.is_empty() {
            return Vec::new();
        }
        let layer_of = |id: ElementId| {
            let rank = order.iter().position(|&drawn| drawn == id).unwrap_or(0);
            first_layer + rank as i64
        };
        for document in pasted.sub_documents() {
            self.remove_document_card(document);
        }
        for mut element in pasted.elements {
            element.layer = layer_of(element.id);
            self.elements.push(element);
        }
        for stroke in pasted.strokes.take(|_| true) {
            let mut stroke = Arc::unwrap_or_clone(stroke);
            stroke.layer = layer_of(stroke.id);
            self.strokes.insert(stroke);
        }
        order
    }

    /// Gives every element, stroke and view of the board a new id, the
    /// arrows and the scenes following: a copy must share none with the
    /// original. The scenes keep theirs: a page copied with the board still
    /// leads to them (`TextStyle::Scene` names the board too).
    pub(crate) fn give_new_ids(&mut self) {
        let mut new_ids: HashMap<ElementId, ElementId> = HashMap::new();
        for element in &mut self.elements {
            let new_id = ElementId::new();
            new_ids.insert(element.id, new_id);
            element.id = new_id;
            if let Some(card) = element.document_card_mut() {
                for view in &mut card.views {
                    *view = view.copy_with_new_id();
                }
            }
        }
        for stroke in self.strokes.take(|_| true) {
            let mut stroke = Arc::unwrap_or_clone(stroke);
            let new_id = ElementId::new();
            new_ids.insert(stroke.id, new_id);
            stroke.id = new_id;
            self.strokes.insert(stroke);
        }
        let new_id_of = |id: ElementId| new_ids.get(&id).copied().unwrap_or(id);
        for element in &mut self.elements {
            if let ElementKind::Connector(connector) = &mut element.kind {
                for end in [&mut connector.start, &mut connector.end] {
                    if let ConnectorEnd::Attached { element, .. } = end {
                        *element = new_id_of(*element);
                    }
                }
            }
        }
        for scene in &mut self.scenes {
            for id in &mut scene.elements {
                *id = new_id_of(*id);
            }
        }
    }

    // --- Scenes ---------------------------------------------------------------

    /// Makes a scene of `ids`, last in the list, named "Scene 1", "Scene
    /// 2"… after the first free number, and returns its id. `None` if none
    /// of them is on the board.
    pub fn create_scene(&mut self, ids: &[ElementId]) -> Option<SceneId> {
        let mut elements: Vec<ElementId> = Vec::new();
        for &id in ids {
            if self.holds(id) && !elements.contains(&id) {
                elements.push(id);
            }
        }
        if elements.is_empty() {
            return None;
        }
        let name = (1..)
            .map(|number| format!("Scene {number}"))
            .find(|name| !self.scenes.iter().any(|scene| scene.name == *name))?;
        let id = SceneId::new();
        self.scenes.push(Scene { id, name, elements });
        Some(id)
    }

    /// The scene `id`, if the board has it.
    pub fn scene(&self, id: SceneId) -> Option<&Scene> {
        self.scenes.iter().find(|scene| scene.id == id)
    }

    /// Renames a scene, on one line. An empty name leaves the one it has.
    /// Returns whether the board has this scene.
    pub fn rename_scene(&mut self, id: SceneId, name: &str) -> bool {
        let Some(scene) = self.scenes.iter_mut().find(|scene| scene.id == id) else {
            return false;
        };
        let name = name.replace(['\n', '\r'], " ");
        if !name.trim().is_empty() {
            scene.name = name.trim().to_string();
        }
        true
    }

    /// Removes a scene; what it framed stays on the board.
    pub fn remove_scene(&mut self, id: SceneId) {
        self.scenes.retain(|scene| scene.id != id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::whiteboard::{
        Connector, PILL_SIZE, SHAPE_SIZE, Shape, ShapeForm, StrokePoint, StrokeTool,
        TABLE_CELL_SIZE,
    };

    fn rect(x: f32, y: f32, width: f32, height: f32) -> CanvasRect {
        CanvasRect::new(CanvasPoint::new(x, y), CanvasSize::new(width, height))
    }

    #[test]
    fn a_font_is_given_only_to_arrows_with_text() {
        let mut board = Whiteboard::new("Plan");
        let mut shape = Shape::new(ShapeForm::Rectangle);
        shape.text = "Start".to_string();
        let shape = board.add_element(WhiteboardElement::new(
            ElementKind::Shape(shape),
            rect(0.0, 0.0, 100.0, 60.0),
        ));
        let mut arrow_saying = |label: &str| {
            let mut connector = Connector::new(
                ConnectorEnd::Free(CanvasPoint::new(0.0, 0.0)),
                ConnectorEnd::Free(CanvasPoint::new(500.0, 300.0)),
                ConnectorRoute::Curved,
                true,
            );
            connector.label = label.to_string();
            board.add_element(WhiteboardElement::new(
                ElementKind::Connector(connector),
                CanvasRect::default(),
            ))
        };
        let (labelled, silent) = (arrow_saying("then"), arrow_saying(""));
        let all = [shape, labelled, silent];

        assert_eq!(board.set_arrow_font(&all, BlockFont::Mono), [labelled]);
        assert_eq!(board.set_arrow_font(&all, BlockFont::Mono), []);

        let font_of = |id| board.element(id).unwrap().font();
        assert_eq!(font_of(labelled), Some(BlockFont::Mono));
        assert_eq!(font_of(silent), Some(BlockFont::Sans));
        assert_eq!(font_of(shape), Some(BlockFont::Sans));
    }

    #[test]
    fn a_route_is_given_to_the_arrows_only_and_keeps_the_rest_of_them() {
        let mut board = Whiteboard::new("Plan");
        let square = add_square(&mut board, 0.0, 0.0);
        let mut connector = Connector::new(
            ConnectorEnd::Attached {
                element: square,
                side: None,
            },
            ConnectorEnd::Free(CanvasPoint::new(500.0, 300.0)),
            ConnectorRoute::Curved,
            true,
        );
        connector.label = "then".to_string();
        let arrow = board.add_element(WhiteboardElement::new(
            ElementKind::Connector(connector.clone()),
            rect(0.0, 0.0, 0.0, 0.0),
        ));

        assert_eq!(
            board.set_route(&[square, arrow], ConnectorRoute::Elbow),
            [arrow]
        );
        connector.route = ConnectorRoute::Elbow;
        let changed = board.elements.iter().find(|element| element.id == arrow);
        assert_eq!(
            changed.map(|element| &element.kind),
            Some(&ElementKind::Connector(connector))
        );
        // The way it already goes changes nothing.
        assert_eq!(board.set_route(&[arrow], ConnectorRoute::Elbow), []);
    }

    fn add_square(board: &mut Whiteboard, x: f32, y: f32) -> ElementId {
        board.add_element(WhiteboardElement::new(
            ElementKind::Shape(Shape::new(ShapeForm::Rectangle)),
            rect(x, y, 100.0, 100.0),
        ))
    }

    fn add_section(board: &mut Whiteboard, frame: CanvasRect) -> ElementId {
        board.add_element(WhiteboardElement::new(
            ElementKind::Section {
                title: "Ideas".to_string(),
                color: OptionColor::Blue,
            },
            frame,
        ))
    }

    fn add_arrow(board: &mut Whiteboard, start: ElementId, end: ElementId) -> ElementId {
        let held = |element| ConnectorEnd::Attached {
            element,
            side: None,
        };
        board.add_element(WhiteboardElement::new(
            ElementKind::Connector(Connector::new(
                held(start),
                held(end),
                ConnectorRoute::Straight,
                true,
            )),
            CanvasRect::default(),
        ))
    }

    fn add_stroke(board: &mut Whiteboard, x: f32, y: f32) -> ElementId {
        board.add_stroke(Stroke {
            id: ElementId::new(),
            layer: 0,
            tool: StrokeTool::Pen,
            color: crate::StrokeColor::Named(OptionColor::Default),
            width: 32,
            started_at: 0.0 / 1000.0,
            transform: None,
            mask: None,
            random_seed: 0,
            engine: None,
            points: vec![
                StrokePoint::new(CanvasPoint::new(x, y), 0),
                StrokePoint::new(CanvasPoint::new(x + 10.0, y), 8),
            ],
        })
    }

    fn order(board: &Whiteboard) -> Vec<ElementId> {
        board.drawing_order().iter().map(Drawn::id).collect()
    }

    #[test]
    fn a_section_moves_with_what_lies_inside_it() {
        let mut board = Whiteboard::new("Plan");
        let inside = add_square(&mut board, 50.0, 50.0);
        let outside = add_square(&mut board, 900.0, 50.0);
        let drawn = add_stroke(&mut board, 60.0, 200.0);
        let section = add_section(&mut board, rect(0.0, 0.0, 400.0, 400.0));
        let nested = add_section(&mut board, rect(200.0, 200.0, 100.0, 100.0));
        let contents = board.section_contents(section);
        assert_eq!(contents.len(), 3);
        assert!(!contents.contains(&outside));

        assert!(board.move_by(&[section], CanvasOffset::new(10.0, 20.0)));
        assert_eq!(
            board.element(inside).unwrap().frame.origin,
            CanvasPoint::new(60.0, 70.0)
        );
        assert_eq!(
            board.element(nested).unwrap().frame.origin,
            CanvasPoint::new(210.0, 220.0)
        );
        assert_eq!(
            board.element(outside).unwrap().frame.origin,
            CanvasPoint::new(900.0, 50.0)
        );
        assert_eq!(
            board.strokes.get(drawn).unwrap().points[0].place(),
            CanvasPoint::new(70.0, 220.0)
        );
        assert_eq!(board.validate(), Ok(()));
    }

    #[test]
    fn what_is_dragged_with_its_section_moves_once() {
        let mut board = Whiteboard::new("Plan");
        let inside = add_square(&mut board, 50.0, 50.0);
        let section = add_section(&mut board, rect(0.0, 0.0, 400.0, 400.0));
        board.move_by(&[section, inside], CanvasOffset::new(10.0, 0.0));
        assert_eq!(board.element(inside).unwrap().frame.origin.x, 60.0);
    }

    #[test]
    fn sections_are_drawn_under_everything_even_brought_to_the_front() {
        let mut board = Whiteboard::new("Plan");
        let square = add_square(&mut board, 0.0, 0.0);
        let small = add_section(&mut board, rect(0.0, 0.0, 100.0, 100.0));
        let large = add_section(&mut board, rect(0.0, 0.0, 500.0, 500.0));
        board.reorder(&[large], LayerMove::ToFront);
        assert_eq!(order(&board), [large, small, square]);
    }

    #[test]
    fn put_stroke_replaces_by_id_and_keeps_the_layer_given() {
        let mut board = Whiteboard::new("Board");
        let id = add_stroke(&mut board, 10.0, 10.0);
        let mut moved = board.strokes.get(id).unwrap().as_ref().clone();
        moved.transform = Some(crate::whiteboard::StrokeTransform {
            matrix: [1.0, 0.0, 0.0, 1.0, 3000.0, 0.0],
        });
        moved.layer = 42;
        assert!(board.put_stroke(moved));
        assert_eq!(board.strokes.len(), 1);
        let kept = board.strokes.get(id).unwrap();
        assert_eq!(kept.layer, 42);
        assert!(
            board.strokes.is_valid(),
            "it moved to the tile it is drawn in"
        );
        let mut piece = kept.as_ref().clone();
        piece.id = ElementId::new();
        assert!(!board.put_stroke(piece));
        assert_eq!(board.strokes.len(), 2);
    }

    #[test]
    fn elements_and_strokes_go_to_the_front_and_the_back_together() {
        let mut board = Whiteboard::new("Plan");
        let first = add_square(&mut board, 0.0, 0.0);
        let second = add_stroke(&mut board, 0.0, 0.0);
        let third = add_square(&mut board, 0.0, 0.0);
        board.reorder(&[second, first], LayerMove::ToFront);
        assert_eq!(order(&board), [third, first, second]);
        board.reorder(&[second], LayerMove::ToBack);
        assert_eq!(order(&board), [second, third, first]);
        // Anything new is in front, whatever was moved before.
        let newest = add_square(&mut board, 0.0, 0.0);
        assert_eq!(order(&board).last(), Some(&newest));
    }

    #[test]
    fn the_content_bounds_hold_elements_and_strokes_and_nothing_for_an_empty_board() {
        let mut board = Whiteboard::new("Plan");
        assert_eq!(board.content_bounds(), None);
        add_square(&mut board, 0.0, 0.0);
        let stroke = add_stroke(&mut board, 500.0, 500.0);
        let bounds = board.content_bounds().unwrap();
        assert!(bounds.contains_rect(board.bounds_of(stroke).unwrap()));
        assert!(bounds.contains_rect(rect(0.0, 0.0, 100.0, 100.0)));
    }

    #[test]
    fn scenes_forget_what_goes_and_go_once_empty() {
        let mut board = Whiteboard::new("Plan");
        let square = add_square(&mut board, 0.0, 0.0);
        let stroke = add_stroke(&mut board, 0.0, 0.0);
        let scene = board.create_scene(&[square, stroke, square]).unwrap();
        assert_eq!(board.scene(scene).unwrap().name, "Scene 1");
        assert_eq!(board.scene(scene).unwrap().elements, [square, stroke]);
        board.remove(&[stroke]);
        assert_eq!(board.scene(scene).unwrap().elements, [square]);
        board.remove(&[square]);
        assert!(board.scenes.is_empty());
        assert_eq!(board.create_scene(&[square]), None);
    }

    #[test]
    fn a_scene_is_renamed_on_one_line_and_never_to_nothing() {
        let mut board = Whiteboard::new("Plan");
        let square = add_square(&mut board, 0.0, 0.0);
        let scene = board.create_scene(&[square]).unwrap();
        assert!(board.rename_scene(scene, "  Key\nideas "));
        assert_eq!(board.scene(scene).unwrap().name, "Key ideas");
        board.rename_scene(scene, "  ");
        assert_eq!(board.scene(scene).unwrap().name, "Key ideas");
    }

    #[test]
    fn a_pasted_copy_shares_nothing_with_the_original() {
        let mut board = Whiteboard::new("Plan");
        let left = add_square(&mut board, 0.0, 0.0);
        let right = add_square(&mut board, 300.0, 0.0);
        add_arrow(&mut board, left, right);
        add_stroke(&mut board, 0.0, 0.0);
        let everything = order(&board);
        let clip = board.copy(&everything);
        let pasted = board.paste(&clip, CanvasOffset::new(24.0, 24.0), |_| None);
        assert_eq!(pasted.len(), 4);
        assert!(pasted.iter().all(|id| !everything.contains(id)));
        let arrow = pasted
            .iter()
            .find_map(|&id| board.element(id)?.connector())
            .unwrap();
        assert!(pasted.contains(&arrow.start.element().unwrap()));
        assert!(pasted.contains(&arrow.end.element().unwrap()));
        assert_eq!(order(&board)[4..], pasted);
        assert_eq!(board.validate(), Ok(()));
    }

    #[test]
    fn an_arrow_copied_without_its_elements_keeps_its_place() {
        let mut board = Whiteboard::new("Plan");
        let left = add_square(&mut board, 0.0, 0.0);
        let right = add_square(&mut board, 300.0, 0.0);
        let arrow = add_arrow(&mut board, left, right);
        let clip = board.copy(&[arrow, left]);
        assert_eq!(clip.bounds(), Some(rect(0.0, 0.0, 300.0, 100.0)));
        let pasted = Whiteboard::new("Other").paste(&clip, CanvasOffset::default(), |_| None);
        assert_eq!(pasted.len(), 2);
    }

    #[test]
    fn a_card_whose_document_is_gone_is_not_pasted() {
        let mut board = Whiteboard::new("Plan");
        board.place_document_card(DocumentId::new(), CanvasPoint::default());
        let square = add_square(&mut board, 300.0, 0.0);
        let card = board.elements[0].id;
        let labelled = add_arrow(&mut board, card, square);
        board.change_element(labelled, |arrow| arrow.set_text("then"));
        add_arrow(&mut board, card, square);
        let clip = board.copy(&order(&board));
        let mut other = Whiteboard::new("Other");
        let pasted = other.paste(&clip, CanvasOffset::default(), |_| None);
        assert_eq!(pasted.len(), 2, "the square and the labelled arrow");
        assert_eq!(other.validate(), Ok(()));
    }

    #[test]
    fn a_click_picks_the_front_element_and_a_section_by_its_edge_only() {
        let mut board = Whiteboard::new("Plan");
        let section = add_section(&mut board, rect(0.0, 0.0, 400.0, 400.0));
        let back = add_square(&mut board, 50.0, 50.0);
        let front = add_square(&mut board, 100.0, 100.0);
        let pick = |x, y| board.element_at(CanvasPoint::new(x, y), 4.0);
        assert_eq!(pick(60.0, 60.0), Some(back));
        assert_eq!(pick(120.0, 120.0), Some(front));
        assert_eq!(pick(300.0, 300.0), None, "inside the section");
        assert_eq!(pick(399.0, 300.0), Some(section));
        assert_eq!(pick(20.0, -10.0), Some(section), "its title");
    }

    #[test]
    fn a_rectangle_inside_a_section_selects_what_it_touches_not_the_section() {
        let mut board = Whiteboard::new("Plan");
        let section = add_section(&mut board, rect(0.0, 0.0, 400.0, 400.0));
        let square = add_square(&mut board, 50.0, 50.0);
        assert_eq!(
            board.elements_touching(rect(10.0, 10.0, 60.0, 60.0)),
            [square]
        );
        assert_eq!(
            board.elements_touching(rect(-10.0, -10.0, 500.0, 500.0)),
            [section, square]
        );
    }

    #[test]
    fn a_resize_never_turns_an_element_inside_out() {
        let frame = rect(100.0, 100.0, 100.0, 100.0);
        for handle in ResizeHandle::ALL {
            let far_away = CanvasPoint::new(150.0, 150.0);
            for pointer in [
                far_away,
                CanvasPoint::new(1000.0, 1000.0),
                CanvasPoint::default(),
            ] {
                let resized = handle.drag(frame, pointer, true);
                assert!(resized.size.width >= MIN_ELEMENT_SIZE, "{handle:?}");
                assert!(resized.size.height >= MIN_ELEMENT_SIZE, "{handle:?}");
            }
        }
        let moved_corner = ResizeHandle::TopLeft.drag(frame, CanvasPoint::new(50.0, 80.0), false);
        assert_eq!(moved_corner, rect(50.0, 80.0, 150.0, 120.0));
    }

    #[test]
    fn a_side_dragged_with_the_proportions_kept_grows_around_its_middle() {
        let frame = rect(0.0, 0.0, 100.0, 50.0);
        let wider = ResizeHandle::Left.drag(frame, CanvasPoint::new(-100.0, 400.0), true);
        assert_eq!(wider, rect(-100.0, -25.0, 200.0, 100.0));
        let taller = ResizeHandle::Bottom.drag(frame, CanvasPoint::new(400.0, 100.0), true);
        assert_eq!(taller, rect(-50.0, 0.0, 200.0, 100.0));
        // Pulled to nothing, the shortest side stops at the smallest size.
        let smallest = ResizeHandle::Right.drag(frame, CanvasPoint::new(-900.0, 0.0), true);
        assert_eq!(smallest.size, CanvasSize::new(36.0, MIN_ELEMENT_SIZE));
    }

    #[test]
    fn rounding_never_takes_a_side_under_the_smallest_size() {
        // 567.6294 * (18.0 / 567.6294) is just under 18.0 in `f32`.
        let frame = rect(0.0, 0.0, 604.23987, 567.6294);
        let pointer = CanvasPoint::new(0.0, 1028.168);
        let (guided, kept) = ResizeHandle::TopRight.drag_guided(frame, pointer, None);
        assert!(kept);
        assert_eq!(guided.size.height, MIN_ELEMENT_SIZE);
        assert!(guided.size.width >= MIN_ELEMENT_SIZE);
    }

    #[test]
    fn the_nearest_anchor_is_the_closest_one_in_reach() {
        let mut board = Whiteboard::new("Board");
        let left = add_square(&mut board, 0.0, 0.0);
        let right = add_square(&mut board, 130.0, 0.0);
        add_section(&mut board, rect(-50.0, -50.0, 400.0, 400.0));
        let between = CanvasPoint::new(112.0, 50.0);
        let near: Vec<_> = board
            .anchors_near(between, 40.0, None)
            .iter()
            .map(|anchor| (anchor.element, anchor.side))
            .collect();
        assert_eq!(
            near,
            [(left, ElementSide::Right), (right, ElementSide::Left)],
            "the closest first; no section"
        );
        let without_left = board.anchors_near(between, 40.0, Some(left));
        assert_eq!(without_left[0].element, right);
        assert!(board.anchors_near(between, 5.0, None).is_empty());
    }

    #[test]
    fn a_table_grows_by_a_cell_when_a_row_is_added() {
        let mut board = Whiteboard::new("Plan");
        let table = board.add_element(WhiteboardElement::new(
            ElementKind::Table(TextTable::new(2, 2)),
            rect(
                0.0,
                0.0,
                2.0 * TABLE_CELL_SIZE.width,
                2.0 * TABLE_CELL_SIZE.height,
            ),
        ));
        assert_eq!(
            board.change_table(table, |table| table.insert_row(2)),
            Some(true)
        );
        assert_eq!(
            board.element(table).unwrap().frame.size.height,
            3.0 * TABLE_CELL_SIZE.height
        );
    }

    #[test]
    fn nothing_moves_to_no_place() {
        let mut board = Whiteboard::new("Plan");
        let square = add_square(&mut board, 0.0, 0.0);
        let before = board.clone();
        assert!(!board.move_by(&[square], CanvasOffset::new(f32::NAN, 0.0)));
        assert!(!board.move_by(&[square], CanvasOffset::new(f32::INFINITY, 0.0)));
        assert!(!board.move_by(&[ElementId::new()], CanvasOffset::new(1.0, 0.0)));
        assert_eq!(board, before);
    }

    fn shape_of(board: &Whiteboard, id: ElementId) -> Shape {
        match &board.element(id).unwrap().kind {
            ElementKind::Shape(shape) => shape.clone(),
            other => panic!("not a shape: {other:?}"),
        }
    }

    fn add_note(board: &mut Whiteboard) -> ElementId {
        board.add_element(WhiteboardElement::new(
            ElementKind::Shape(Shape::new(ShapeForm::StickyNote)),
            rect(300.0, 0.0, 180.0, 180.0),
        ))
    }

    #[test]
    fn changing_the_form_of_shapes_leaves_everything_else_as_it_was() {
        let mut board = Whiteboard::new("Plan");
        let square = add_square(&mut board, 0.0, 0.0);
        board.change_element(square, |element| {
            element.set_text("Hello");
            element.set_color(OptionColor::Blue);
        });
        let before = board.element(square).unwrap().clone();

        let changed = board.set_shape_form(&[square], ShapeForm::Diamond);

        assert_eq!(changed, vec![square]);
        let after = board.element(square).unwrap();
        assert_eq!(shape_of(&board, square).form, ShapeForm::Diamond);
        assert_eq!(after.frame, before.frame);
        assert_eq!(after.layer, before.layer);
        assert_eq!(after.text(), Some("Hello"));
        assert_eq!(after.color(), Some(OptionColor::Blue));
    }

    #[test]
    fn a_new_form_takes_its_own_proportions_at_the_size_the_shape_had() {
        let mut board = Whiteboard::new("Plan");
        let square = add_square(&mut board, 0.0, 0.0);
        board.set_frame(square, rect(0.0, 0.0, SHAPE_SIZE.width, SHAPE_SIZE.height));
        let centre = board.element(square).unwrap().frame.centre();

        board.set_shape_form(&[square], ShapeForm::Pill);
        let pill = board.element(square).unwrap().frame;
        assert_eq!(pill.size, PILL_SIZE);
        assert_eq!(pill.centre(), centre);

        board.set_shape_form(&[square], ShapeForm::Ellipse);
        let circle = board.element(square).unwrap().frame;
        assert_eq!(circle.size, SHAPE_SIZE);
        assert_eq!(circle.centre(), centre);
    }

    #[test]
    fn a_stretched_shape_takes_natural_proportions_with_the_same_surface() {
        let mut board = Whiteboard::new("Plan");
        let wide = add_square(&mut board, 0.0, 0.0);
        board.set_frame(wide, rect(0.0, 0.0, 400.0, 100.0));

        board.set_shape_form(&[wide], ShapeForm::Diamond);

        let diamond = board.element(wide).unwrap().frame;
        assert!((diamond.size.width - 200.0).abs() < 0.001);
        assert!((diamond.size.height - 200.0).abs() < 0.001);
        assert_eq!(diamond.centre(), CanvasPoint::new(200.0, 50.0));
    }

    #[test]
    fn a_tiny_shape_never_gets_a_side_under_the_smallest() {
        let mut board = Whiteboard::new("Plan");
        let tiny = add_square(&mut board, 0.0, 0.0);
        board.set_frame(tiny, rect(0.0, 0.0, MIN_ELEMENT_SIZE, MIN_ELEMENT_SIZE));

        board.set_shape_form(&[tiny], ShapeForm::Pill);

        let pill = board.element(tiny).unwrap().frame.size;
        assert_eq!(pill.height, MIN_ELEMENT_SIZE);
        assert_eq!(pill.width, 48.0);
    }

    #[test]
    fn only_shapes_take_a_new_form_and_a_sticky_note_stays_a_note() {
        let mut board = Whiteboard::new("Plan");
        let square = add_square(&mut board, 0.0, 0.0);
        let other_square = add_square(&mut board, 200.0, 0.0);
        let section = add_section(&mut board, rect(0.0, 400.0, 300.0, 300.0));
        let arrow = add_arrow(&mut board, square, other_square);
        let note = add_note(&mut board);
        let unknown = ElementId::new();
        let before = board.clone();

        let changed = board.set_shape_form(
            &[square, section, arrow, note, unknown],
            ShapeForm::Cylinder,
        );

        assert_eq!(changed, vec![square]);
        assert_eq!(shape_of(&board, note).form, ShapeForm::StickyNote);
        assert_eq!(board.element(section), before.element(section));
        assert_eq!(board.element(arrow), before.element(arrow));
        assert_eq!(board.element(other_square), before.element(other_square));
    }

    #[test]
    fn a_shape_never_becomes_a_sticky_note_and_an_unchanged_form_changes_nothing() {
        let mut board = Whiteboard::new("Plan");
        let square = add_square(&mut board, 0.0, 0.0);
        let before = board.clone();

        assert!(
            board
                .set_shape_form(&[square], ShapeForm::StickyNote)
                .is_empty()
        );
        assert!(
            board
                .set_shape_form(&[square], ShapeForm::Rectangle)
                .is_empty()
        );
        assert_eq!(board, before);
    }

    #[test]
    fn filling_or_emptying_shapes_skips_what_is_no_shape() {
        let mut board = Whiteboard::new("Plan");
        let square = add_square(&mut board, 0.0, 0.0);
        let section = add_section(&mut board, rect(0.0, 400.0, 300.0, 300.0));
        let note = add_note(&mut board);
        assert!(shape_of(&board, square).filled);

        assert_eq!(
            board.set_shape_filled(&[square, section, note], false),
            vec![square, note]
        );
        assert!(!shape_of(&board, square).filled);
        assert!(board.set_shape_filled(&[square], false).is_empty());
        assert_eq!(board.set_shape_filled(&[square], true), vec![square]);
        assert!(shape_of(&board, square).filled);
    }

    #[test]
    fn arrows_held_by_a_shape_follow_it_when_its_form_changes() {
        let mut board = Whiteboard::new("Plan");
        let left = add_square(&mut board, 0.0, 0.0);
        let right = add_square(&mut board, 400.0, 0.0);
        let arrow = add_arrow(&mut board, left, right);

        board.set_shape_form(&[left, right], ShapeForm::Ellipse);

        let connector = board.element(arrow).unwrap().connector().unwrap();
        assert_eq!(connector.start.element(), Some(left));
        assert_eq!(connector.end.element(), Some(right));
        let path = board
            .connector_path(arrow)
            .expect("the arrow still has a path");
        assert!(path.len() >= 2);
        assert!(
            path.iter()
                .all(|point| point.x.is_finite() && point.y.is_finite())
        );
    }

    #[test]
    fn a_corner_keeps_the_proportions_until_pulled_well_aside() {
        let frame = rect(0.0, 0.0, 200.0, 100.0);
        let corner = ResizeHandle::BottomRight;

        let (near, kept) = corner.drag_guided(frame, CanvasPoint::new(300.0, 160.0), None);
        assert!(kept);
        assert_eq!(near.size, CanvasSize::new(320.0, 160.0));

        let (aside, kept) = corner.drag_guided(frame, CanvasPoint::new(400.0, 120.0), None);
        assert!(!kept);
        assert_eq!(aside.size, CanvasSize::new(400.0, 120.0));
    }

    #[test]
    fn a_side_handle_stretches_one_axis_and_shows_no_guide() {
        let frame = rect(0.0, 0.0, 200.0, 100.0);

        let (wider, kept) =
            ResizeHandle::Right.drag_guided(frame, CanvasPoint::new(210.0, 50.0), None);

        assert!(!kept);
        assert_eq!(wider, rect(0.0, 0.0, 210.0, 100.0));
    }

    #[test]
    fn a_side_handle_is_drawn_to_the_natural_proportions_when_near_them() {
        let frame = rect(0.0, 0.0, 200.0, 100.0);
        let square = Some(SHAPE_SIZE);

        let (near, snapped) =
            ResizeHandle::Right.drag_guided(frame, CanvasPoint::new(106.0, 50.0), square);
        assert!(snapped);
        assert_eq!(near, rect(0.0, 0.0, 100.0, 100.0));

        let (away, snapped) =
            ResizeHandle::Right.drag_guided(frame, CanvasPoint::new(130.0, 50.0), square);
        assert!(!snapped);
        assert_eq!(away, rect(0.0, 0.0, 130.0, 100.0));
    }

    #[test]
    fn the_magnet_of_a_pill_is_its_own_proportions_and_keeps_the_other_edge() {
        let frame = rect(0.0, 0.0, 144.0, 100.0);

        let (pill, snapped) =
            ResizeHandle::Top.drag_guided(frame, CanvasPoint::new(72.0, 44.0), Some(PILL_SIZE));

        assert!(snapped);
        assert_eq!(pill, rect(0.0, 46.0, 144.0, 54.0));
    }

    mod properties {
        use super::*;
        use proptest::prelude::*;

        fn any_form() -> impl Strategy<Value = ShapeForm> {
            proptest::sample::select(ShapeForm::ALL.to_vec())
        }

        proptest! {
            #[test]
            fn a_guided_drag_is_either_free_or_keeps_the_proportions(
                width in 40.0f32..800.0,
                height in 40.0f32..800.0,
                x in -2000.0f32..2000.0,
                y in -2000.0f32..2000.0,
                handle in proptest::sample::select(ResizeHandle::ALL.to_vec()),
            ) {
                let frame = rect(0.0, 0.0, width, height);
                let pointer = CanvasPoint::new(x, y);

                let (guided, kept) = handle.drag_guided(frame, pointer, None);

                prop_assert!(guided.is_drawable());
                prop_assert!(guided.size.width >= MIN_ELEMENT_SIZE);
                prop_assert!(guided.size.height >= MIN_ELEMENT_SIZE);
                if kept {
                    let ratio = guided.size.width / guided.size.height;
                    prop_assert!((ratio / (width / height) - 1.0).abs() < 0.001);
                } else {
                    prop_assert_eq!(guided, handle.drag(frame, pointer, false));
                }
            }

            #[test]
            fn the_magnet_only_ever_stretches_the_axis_pulled(
                width in 40.0f32..800.0,
                height in 40.0f32..800.0,
                x in -2000.0f32..2000.0,
                y in -2000.0f32..2000.0,
                handle in proptest::sample::select(vec![
                    ResizeHandle::Top,
                    ResizeHandle::Right,
                    ResizeHandle::Bottom,
                    ResizeHandle::Left,
                ]),
                form in any_form(),
            ) {
                let frame = rect(0.0, 0.0, width, height);
                let pointer = CanvasPoint::new(x, y);
                let natural = form.default_size();

                let (guided, snapped) = handle.drag_guided(frame, pointer, Some(natural));

                prop_assert!(guided.size.width >= MIN_ELEMENT_SIZE);
                prop_assert!(guided.size.height >= MIN_ELEMENT_SIZE);
                if handle.pulls().0 == 0 {
                    prop_assert_eq!(guided.size.width, width);
                } else {
                    prop_assert_eq!(guided.size.height, height);
                }
                if snapped {
                    let ratio = guided.size.width / guided.size.height;
                    prop_assert!((ratio / (natural.width / natural.height) - 1.0).abs() < 0.001);
                } else {
                    prop_assert_eq!(guided, handle.drag(frame, pointer, false));
                }
            }

            #[test]
            fn a_new_form_keeps_the_centre_and_has_its_own_proportions(
                width in 40.0f32..2000.0,
                height in 40.0f32..2000.0,
                forms in proptest::collection::vec(any_form(), 1..8),
            ) {
                let mut board = Whiteboard::new("Plan");
                let shape = add_square(&mut board, 0.0, 0.0);
                board.set_frame(shape, rect(10.0, 20.0, width, height));
                let centre = board.element(shape).unwrap().frame.centre();
                let surface = |frame: CanvasRect, form: ShapeForm| {
                    frame.area() / (form.default_size().width * form.default_size().height)
                };
                let mut scale = surface(board.element(shape).unwrap().frame, ShapeForm::Rectangle);

                for form in forms {
                    if board.set_shape_form(&[shape], form).is_empty() {
                        continue;
                    }
                    let frame = board.element(shape).unwrap().frame;
                    let natural = form.default_size();
                    prop_assert!((frame.centre().x - centre.x).abs() < 0.01);
                    prop_assert!((frame.centre().y - centre.y).abs() < 0.01);
                    prop_assert!(
                        (frame.size.width / frame.size.height - natural.width / natural.height).abs()
                            < 0.001
                    );
                    // A shape too small for its form grows to the smallest side.
                    if frame.size.width.min(frame.size.height) > MIN_ELEMENT_SIZE + 0.01 {
                        prop_assert!((surface(frame, form) / scale - 1.0).abs() < 0.001);
                    }
                    scale = surface(frame, form);
                }
            }

            #[test]
            fn changing_the_form_never_changes_id_text_colour_or_count(
                forms in proptest::collection::vec(any_form(), 1..6),
                picks in proptest::collection::vec(any::<bool>(), 4),
                filled in any::<bool>(),
            ) {
                let mut board = Whiteboard::new("Plan");
                let ids: Vec<ElementId> = (0..4)
                    .map(|index| add_square(&mut board, index as f32 * 150.0, 0.0))
                    .collect();
                for (index, id) in ids.iter().enumerate() {
                    board.change_element(*id, |element| {
                        element.set_text(&format!("text {index}"));
                        element.set_color(OptionColor::Green);
                    });
                }
                let before = board.clone();
                let targets: Vec<ElementId> = ids
                    .iter()
                    .zip(&picks)
                    .filter(|(_, picked)| **picked)
                    .map(|(id, _)| *id)
                    .collect();

                for form in forms {
                    board.set_shape_form(&targets, form);
                    board.set_shape_filled(&targets, filled);
                }

                prop_assert_eq!(board.elements.len(), before.elements.len());
                for (after, original) in board.elements.iter().zip(&before.elements) {
                    prop_assert_eq!(after.id, original.id);
                    prop_assert_eq!(after.layer, original.layer);
                    prop_assert_eq!(after.text(), original.text());
                    prop_assert_eq!(after.color(), original.color());
                    prop_assert_eq!(after.font(), original.font());
                    if !targets.contains(&after.id) {
                        prop_assert_eq!(after, original);
                    }
                }
            }
        }
    }
}
