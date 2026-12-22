//! What holds the ends of the arrows (ADR 0095): which elements and strokes
//! can, where on them, changing what holds an end, and what becomes of an
//! arrow whose holder goes.
//!
//! An end names its holder by its id. Elements and strokes share the same
//! ids, so both hold an arrow the same way, and nothing more is saved for a
//! stroke.

use std::collections::{HashMap, HashSet};

use super::Whiteboard;
use super::connector::{
    Connector, ConnectorEnd, ElementSide, Holder, PathEnds, connector_path, placed_ends,
};
use super::element::{ElementKind, WhiteboardElement};
use super::geometry::{CanvasPoint, CanvasRect};
use super::strokes::Stroke;
use crate::ids::ElementId;

/// One of the two ends of an arrow, wherever it lies (see [`ConnectorEnd`]
/// for the place).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConnectorTip {
    /// The end it starts from.
    Start,
    /// The end it goes to.
    End,
}

/// An end of an arrow found at an anchor (see
/// [`Whiteboard::connector_end_at`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeldTip {
    /// The arrow.
    pub connector: ElementId,
    /// Which of its ends is held there.
    pub tip: ConnectorTip,
}

/// Two connection points joined by an arrow: a holder and one of its sides,
/// twice.
type JoinedPoints = [(ElementId, ElementSide); 2];

/// The path of each arrow, by the arrow's id. An arrow whose holder is
/// missing has none.
pub(super) type ArrowPaths = HashMap<ElementId, Vec<CanvasPoint>>;

/// Whether `element` can hold the end of an arrow: anything but a section,
/// whose inside belongs to the board, and another arrow.
pub(super) fn can_hold(element: &WhiteboardElement) -> bool {
    !element.is_section() && element.connector().is_none()
}

/// What holds the arrows among `arrows`, by id, found in `elements` first,
/// then in `strokes`.
///
/// A board may have thousands of strokes and few arrows held by one: the
/// strokes are gone over once, whatever the number of arrows, until every
/// holder is found, and not at all when elements hold them all.
fn holders_of<'board, Strokes>(
    arrows: impl IntoIterator<Item = &'board WhiteboardElement>,
    elements: &[WhiteboardElement],
    strokes: impl FnOnce() -> Strokes,
) -> HashMap<ElementId, Holder>
where
    Strokes: Iterator<Item = &'board Stroke>,
{
    let mut missing: HashSet<ElementId> = arrows
        .into_iter()
        .filter_map(WhiteboardElement::connector)
        .flat_map(|connector| [connector.start.element(), connector.end.element()])
        .flatten()
        .collect();
    let mut holders = HashMap::with_capacity(missing.len());
    if missing.is_empty() {
        return holders;
    }
    for element in elements {
        if missing.remove(&element.id) {
            holders.insert(element.id, Holder::from(element));
        }
    }
    if missing.is_empty() {
        return holders;
    }
    for stroke in strokes() {
        if missing.remove(&stroke.id) {
            holders.insert(stroke.id, Holder::from(stroke));
            if missing.is_empty() {
                break;
            }
        }
    }
    holders
}

/// The paths of the arrows among `arrows`, held by some of `elements` and
/// `strokes`.
pub(super) fn paths_of_arrows<'board, Arrows, Strokes>(
    arrows: Arrows,
    elements: &[WhiteboardElement],
    strokes: impl FnOnce() -> Strokes,
    ends: PathEnds,
) -> ArrowPaths
where
    Arrows: IntoIterator<Item = &'board WhiteboardElement>,
    Strokes: Iterator<Item = &'board Stroke>,
{
    let arrows: Vec<&WhiteboardElement> = arrows
        .into_iter()
        .filter(|element| element.connector().is_some())
        .collect();
    let holders = holders_of(arrows.iter().copied(), elements, strokes);
    arrows
        .into_iter()
        .filter_map(|arrow| {
            let path = connector_path(arrow.connector()?, ends, |id| holders.get(&id).copied())?;
            Some((arrow.id, path))
        })
        .collect()
}

impl Connector {
    /// What becomes of an arrow when what holds its ends goes: `lost_start`
    /// and `lost_end` are where each end was, `None` for an end that loses
    /// nothing. Frees the lost ends there, and returns whether the arrow
    /// stays:
    ///
    /// - one without a label goes: it only said that two things go
    ///   together. A label of spaces shows nothing, and counts as none;
    /// - one with a label stays, as somebody wrote it, unless both its ends
    ///   are lost at once: nothing is left of what it was about.
    ///
    /// The only place this rule is written: the board follows it
    /// ([`Whiteboard::remove`]), and so does a merge of two devices.
    pub(crate) fn outlives_its_holders(
        &mut self,
        lost_start: Option<CanvasPoint>,
        lost_end: Option<CanvasPoint>,
    ) -> bool {
        if let Some(place) = lost_start {
            self.start = ConnectorEnd::Free(place);
        }
        if let Some(place) = lost_end {
            self.end = ConnectorEnd::Free(place);
        }
        match (lost_start, lost_end) {
            (None, None) => true,
            (Some(_), Some(_)) => false,
            _ => !self.label.trim().is_empty(),
        }
    }

    /// Its end `tip`.
    fn end_mut(&mut self, tip: ConnectorTip) -> &mut ConnectorEnd {
        match tip {
            ConnectorTip::Start => &mut self.start,
            ConnectorTip::End => &mut self.end,
        }
    }
}

impl Whiteboard {
    /// The points the arrow `id` goes through, `None` if it isn't one. For
    /// many arrows, [`connector_paths`](Self::connector_paths) looks for
    /// what holds them once.
    pub fn connector_path(&self, id: ElementId) -> Option<Vec<CanvasPoint>> {
        self.paths_among([self.element(id)?]).remove(&id)
    }

    /// The points every arrow of the board goes through, by the arrow's id.
    pub fn connector_paths(&self) -> HashMap<ElementId, Vec<CanvasPoint>> {
        self.paths_among(&self.elements)
    }

    /// The points the arrow `id` is drawn through, `None` if it isn't one:
    /// see [`drawn_connector_paths`](Self::drawn_connector_paths).
    pub fn drawn_connector_path(&self, id: ElementId) -> Option<Vec<CanvasPoint>> {
        self.drawn_paths_among([self.element(id)?]).remove(&id)
    }

    /// The points every arrow of the board is drawn through, by the arrow's
    /// id. Those of [`connector_paths`](Self::connector_paths), except that
    /// an end held by something stops just outside of its edge: neither the
    /// arrow's thickness nor its head goes in.
    pub fn drawn_connector_paths(&self) -> HashMap<ElementId, Vec<CanvasPoint>> {
        self.drawn_paths_among(&self.elements)
    }

    /// The drawn paths of the arrows among `arrows`, elements of this board.
    pub(super) fn drawn_paths_among<'board>(
        &'board self,
        arrows: impl IntoIterator<Item = &'board WhiteboardElement>,
    ) -> ArrowPaths {
        paths_of_arrows(
            arrows,
            &self.elements,
            || self.strokes.iter().map(|stroke| stroke.as_ref()),
            PathEnds::Drawn,
        )
    }

    /// The paths of the arrows among `arrows`, elements of this board.
    pub(super) fn paths_among<'board>(
        &'board self,
        arrows: impl IntoIterator<Item = &'board WhiteboardElement>,
    ) -> ArrowPaths {
        paths_of_arrows(
            arrows,
            &self.elements,
            || self.strokes.iter().map(|stroke| stroke.as_ref()),
            PathEnds::Anchors,
        )
    }

    /// Whether `id` can hold the end of an arrow: a stroke of the board, or
    /// an element that is neither a section nor an arrow.
    pub fn can_hold_arrow(&self, id: ElementId) -> bool {
        match self.element(id) {
            Some(element) => can_hold(element),
            None => self.strokes.get(id).is_some(),
        }
    }

    /// Where an arrow holds on `side` of an element
    /// ([`WhiteboardElement::anchor`]) or of a stroke (the middle of that
    /// side of the rectangle it covers). `None` for what holds no arrow.
    pub fn anchor_of(&self, id: ElementId, side: ElementSide) -> Option<CanvasPoint> {
        Some(self.holder(id)?.anchor(side))
    }

    /// What an arrow's path needs to know of `id`, `None` for what holds no
    /// arrow.
    fn holder(&self, id: ElementId) -> Option<Holder> {
        match self.element(id) {
            Some(element) => can_hold(element).then(|| Holder::from(element)),
            None => Some(Holder::from(self.strokes.get(id)?.as_ref())),
        }
    }

    /// Moves the end `tip` of the arrow `connector` to `target`: another
    /// element or stroke, another side of the one holding it, or a free
    /// point. The arrow stays the same one: its id, its other end, label,
    /// colour, route, arrowheads, layer and scenes don't change.
    ///
    /// Two holders can be joined by several arrows, but not by the same two
    /// [connection points](Self::anchor_of) (ADR 0097): if another arrow
    /// already joins the points this one now joins, that one goes, and
    /// leaves it its label if it has none.
    ///
    /// Returns whether the end is now at `target`. Nothing changes, and it
    /// is `false`, if `connector` is no arrow of the board, if `target` is
    /// held by what [can't hold an arrow](Self::can_hold_arrow), if it is
    /// no point of the canvas, or if an arrow with another label already
    /// joins these points: one of the labels would be lost.
    ///
    /// ```
    /// use atelier_core::{
    ///     CanvasPoint, CanvasRect, Connector, ConnectorEnd, ConnectorRoute, ConnectorTip,
    ///     ElementKind, SHAPE_SIZE, Shape, ShapeForm, Whiteboard, WhiteboardElement,
    /// };
    ///
    /// let mut board = Whiteboard::new("Plan");
    /// let [first, second, third] = [0.0, 300.0, 600.0].map(|x| {
    ///     let shape = ElementKind::Shape(Shape::new(ShapeForm::Rectangle));
    ///     let frame = CanvasRect::new(CanvasPoint::new(x, 0.0), SHAPE_SIZE);
    ///     board.add_element(WhiteboardElement::new(shape, frame))
    /// });
    /// let held = |element| ConnectorEnd::Attached { element, side: None };
    /// let arrow = Connector::new(held(first), held(second), ConnectorRoute::Curved, true);
    /// let arrow = board.add_element(WhiteboardElement::new(
    ///     ElementKind::Connector(arrow),
    ///     CanvasRect::default(),
    /// ));
    ///
    /// assert!(board.rebind_connector_end(arrow, ConnectorTip::End, held(third)));
    /// let moved = board.element(arrow).unwrap().connector().unwrap();
    /// assert_eq!((moved.start, moved.end), (held(first), held(third)));
    /// ```
    pub fn rebind_connector_end(
        &mut self,
        connector: ElementId,
        tip: ConnectorTip,
        target: ConnectorEnd,
    ) -> bool {
        if !self.can_be_end(target) {
            return false;
        }
        let Some(before) = self.element(connector).and_then(|arrow| arrow.connector()) else {
            return false;
        };
        let (start, end) = (before.start, before.end);
        let joined_before = self.joined_points(before);
        self.change_connector(connector, |arrow| *arrow.end_mut(tip) = target);
        if !self.replace_arrows_alongside(connector, joined_before) {
            self.change_connector(connector, |arrow| (arrow.start, arrow.end) = (start, end));
            return false;
        }
        true
    }

    /// Changes the arrow `id` with `change`.
    fn change_connector(&mut self, id: ElementId, change: impl FnOnce(&mut Connector)) {
        self.change_element(id, |element| {
            if let ElementKind::Connector(connector) = &mut element.kind {
                change(connector);
            }
        });
    }

    /// Takes out the other arrows joining the same two points as `kept`:
    /// they would lie on each other. If `kept` has no label, it takes
    /// theirs. Nothing to do if it already joined these points
    /// (`joined_before`). Returns `false`, with nothing changed, if they
    /// have different labels: one would be lost.
    fn replace_arrows_alongside(
        &mut self,
        kept: ElementId,
        joined_before: Option<JoinedPoints>,
    ) -> bool {
        let Some(arrow) = self.element(kept).and_then(|arrow| arrow.connector()) else {
            return true;
        };
        let points = self.joined_points(arrow);
        if points.is_none() || points == joined_before {
            return true;
        }
        let mut label = arrow.label.clone();
        let mut alongside = Vec::new();
        for other in self.arrows_alongside(arrow) {
            let Some(connector) = other.connector().filter(|_| other.id != kept) else {
                continue;
            };
            alongside.push(other.id);
            if connector.label.trim().is_empty() {
                continue;
            }
            if label.trim().is_empty() {
                label.clone_from(&connector.label);
            } else if label.trim() != connector.label.trim() {
                return false;
            }
        }
        if !alongside.is_empty() {
            self.change_connector(kept, |arrow| arrow.label = label);
            self.remove(&alongside);
        }
        true
    }

    /// Puts `connector` on the board: what pulling a new arrow does. Returns
    /// the id of the arrow that now joins its two holders.
    ///
    /// Two holders can be joined by several arrows, each by other
    /// connection points. If one already joins the same two points, either
    /// way round, a second would lie on it: none is added, nothing changes,
    /// and the id is that arrow's (the one in front if there are several).
    ///
    /// `None`, with nothing changed, if an end is held by what [can't hold
    /// an arrow](Self::can_hold_arrow) or is no point of the canvas.
    pub fn add_connector(&mut self, connector: Connector) -> Option<ElementId> {
        if !self.can_be_end(connector.start) || !self.can_be_end(connector.end) {
            return None;
        }
        let there = self
            .arrows_alongside(&connector)
            .into_iter()
            .max_by_key(|arrow| (arrow.layer, arrow.id))
            .map(|arrow| arrow.id);
        Some(there.unwrap_or_else(|| {
            self.add_element(WhiteboardElement::new(
                ElementKind::Connector(connector),
                CanvasRect::default(),
            ))
        }))
    }

    /// The arrows of the board joining the same two points as `connector`,
    /// either way round. None if it has a free end.
    fn arrows_alongside(&self, connector: &Connector) -> Vec<&WhiteboardElement> {
        let Some(points) = self.joined_points(connector) else {
            return Vec::new();
        };
        let holders = [points[0].0, points[1].0];
        self.elements
            .iter()
            .filter(|element| {
                element.connector().is_some_and(|other| {
                    // Their holders first: finding where an arrow is drawn
                    // may go over every stroke.
                    holders.iter().all(|holder| other.is_attached_to(*holder))
                        && self.joined_points(other) == Some(points)
                })
            })
            .collect()
    }

    /// The two connection points `connector` joins, in an order that
    /// doesn't depend on its direction. An end that chose no side counts on
    /// the side it is drawn on now. `None` if an end is free.
    fn joined_points(&self, connector: &Connector) -> Option<JoinedPoints> {
        let (one, other) = (connector.start.element()?, connector.end.element()?);
        let (start, end) = placed_ends(connector, |id| self.holder(id))?;
        let mut points = [(one, start.side), (other, end.side)];
        points.sort_by_key(|(holder, side)| (*holder, *side as u8));
        Some(points)
    }

    /// Whether an arrow's end can be `end`.
    fn can_be_end(&self, end: ConnectorEnd) -> bool {
        match end {
            ConnectorEnd::Free(point) => point.is_finite(),
            ConnectorEnd::Attached { element, .. } => self.can_hold_arrow(element),
        }
    }

    /// The end of an arrow held on `side` of the element or stroke
    /// `holder`, `None` if there is none: what a pull from that anchor
    /// takes hold of, to give to
    /// [`rebind_connector_end`](Self::rebind_connector_end).
    ///
    /// An end that chose no side counts on the side it is drawn on now.
    /// When several arrows share the anchor, it is the one in front of the
    /// others (the highest layer, then the highest id, as they are drawn);
    /// when both ends of that arrow are there, the one it goes to.
    pub fn connector_end_at(&self, holder: ElementId, side: ElementSide) -> Option<HeldTip> {
        let arrows = || {
            self.elements.iter().filter(move |element| {
                element
                    .connector()
                    .is_some_and(|connector| connector.is_attached_to(holder))
            })
        };
        let holders = holders_of(arrows(), &self.elements, || {
            self.strokes.iter().map(|stroke| stroke.as_ref())
        });
        arrows()
            .filter_map(|arrow| {
                let connector = arrow.connector()?;
                let (start, end) = placed_ends(connector, |id| holders.get(&id).copied())?;
                let is_there = |held: ConnectorEnd, drawn_on: ElementSide| {
                    held.element() == Some(holder) && drawn_on == side
                };
                let tip = if is_there(connector.end, end.side) {
                    ConnectorTip::End
                } else if is_there(connector.start, start.side) {
                    ConnectorTip::Start
                } else {
                    return None;
                };
                Some((arrow.layer, arrow.id, tip))
            })
            .max_by_key(|(layer, id, _)| (*layer, *id))
            .map(|(_, connector, tip)| HeldTip { connector, tip })
    }

    /// Trades the stroke `stroke` for `element`, put in front of
    /// everything: what a shape drawn by hand becomes. The arrows the
    /// stroke held hold the element, by the same side. Returns the
    /// element's id; `None`, with nothing changed, if the board has no such
    /// stroke or `element` can't hold an arrow.
    pub fn replace_stroke_with_element(
        &mut self,
        stroke: ElementId,
        element: WhiteboardElement,
    ) -> Option<ElementId> {
        self.strokes.get(stroke)?;
        if !can_hold(&element) {
            return None;
        }
        let new_holder = self.add_element(element);
        for element in &mut self.elements {
            let ElementKind::Connector(connector) = &mut element.kind else {
                continue;
            };
            for end in [&mut connector.start, &mut connector.end] {
                if let ConnectorEnd::Attached { element: held, .. } = end
                    && *held == stroke
                {
                    *held = new_holder;
                }
            }
        }
        self.remove(&[stroke]);
        Some(new_holder)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::database::OptionColor;
    use crate::whiteboard::strokes::tests::stroke_through;
    use crate::whiteboard::{
        CanvasOffset, CanvasPoint, CanvasRect, CanvasSize, Connector, ConnectorRoute, ElementKind,
        Shape, ShapeForm,
    };

    fn square(x: f32, y: f32) -> WhiteboardElement {
        WhiteboardElement::new(
            ElementKind::Shape(Shape::new(ShapeForm::Rectangle)),
            CanvasRect::new(CanvasPoint::new(x, y), CanvasSize::new(100.0, 100.0)),
        )
    }

    fn section(x: f32, y: f32) -> WhiteboardElement {
        WhiteboardElement::new(
            ElementKind::Section {
                title: "Ideas".to_string(),
                color: OptionColor::Blue,
            },
            CanvasRect::new(CanvasPoint::new(x, y), CanvasSize::new(300.0, 300.0)),
        )
    }

    /// A stroke 3 units wide whose bounds are `x`, `y`, 100 by 100.
    fn drawing(x: f32, y: f32) -> crate::whiteboard::Stroke {
        stroke_through(&[(x + 1.5, y + 1.5), (x + 98.5, y + 98.5)])
    }

    fn on(element: ElementId, side: Option<ElementSide>) -> ConnectorEnd {
        ConnectorEnd::Attached { element, side }
    }

    fn free(x: f32, y: f32) -> ConnectorEnd {
        ConnectorEnd::Free(CanvasPoint::new(x, y))
    }

    fn join(board: &mut Whiteboard, start: ConnectorEnd, end: ConnectorEnd) -> ElementId {
        board.add_element(WhiteboardElement::new(
            ElementKind::Connector(Connector::new(start, end, ConnectorRoute::Straight, true)),
            CanvasRect::default(),
        ))
    }

    fn label(board: &mut Whiteboard, arrow: ElementId, text: &str) {
        board.change_element(arrow, |element| element.set_text(text));
    }

    fn arrow(board: &Whiteboard, id: ElementId) -> &Connector {
        board.element(id).unwrap().connector().unwrap()
    }

    /// Two squares, 300 units apart, joined by an arrow.
    fn joined_squares() -> (Whiteboard, ElementId, ElementId, ElementId) {
        let mut board = Whiteboard::new("Plan");
        let left = board.add_element(square(0.0, 0.0));
        let right = board.add_element(square(400.0, 0.0));
        let joining = join(&mut board, on(left, None), on(right, None));
        (board, left, right, joining)
    }

    // --- Rebinding ------------------------------------------------------------

    #[test]
    fn rebinding_an_end_changes_that_end_and_nothing_else() {
        let (mut board, left, right, joining) = joined_squares();
        let third = board.add_element(square(400.0, 400.0));
        label(&mut board, joining, "then");
        board.set_color(&[joining], OptionColor::Red);
        let mut expected = board.clone();

        let target = on(third, Some(ElementSide::Top));
        assert!(board.rebind_connector_end(joining, ConnectorTip::End, target));
        expected.change_element(joining, |element| {
            if let ElementKind::Connector(connector) = &mut element.kind {
                connector.end = target;
            }
        });
        assert_eq!(board, expected);

        let target = on(right, Some(ElementSide::Left));
        assert!(board.rebind_connector_end(joining, ConnectorTip::Start, target));
        assert_eq!(arrow(&board, joining).start, target);
        assert!(!arrow(&board, joining).is_attached_to(left));
        assert_eq!(board.validate(), Ok(()));
    }

    #[test]
    fn an_end_is_let_go_at_a_point() {
        let (mut board, left, _, joining) = joined_squares();
        assert!(board.rebind_connector_end(joining, ConnectorTip::End, free(50.0, 700.0)));
        assert_eq!(arrow(&board, joining).end, free(50.0, 700.0));
        assert_eq!(arrow(&board, joining).start.element(), Some(left));
    }

    #[test]
    fn an_end_never_holds_on_what_is_missing_a_section_or_an_arrow() {
        let (mut board, left, right, joining) = joined_squares();
        let frame = board.add_element(section(0.0, 500.0));
        let other = join(&mut board, on(left, None), on(right, None));
        let before = board.clone();
        for target in [
            on(ElementId::new(), None),
            on(frame, Some(ElementSide::Top)),
            on(other, None),
            on(joining, None),
            free(f32::NAN, 0.0),
        ] {
            assert!(!board.rebind_connector_end(joining, ConnectorTip::Start, target));
        }
        // Only an arrow has ends.
        assert!(!board.rebind_connector_end(left, ConnectorTip::Start, on(right, None)));
        assert!(!board.rebind_connector_end(ElementId::new(), ConnectorTip::End, on(right, None)));
        assert_eq!(board, before);
    }

    #[test]
    fn the_end_at_an_anchor_is_found_on_its_side_chosen_or_worked_out() {
        let (mut board, left, right, joining) = joined_squares();
        let at = |board: &Whiteboard, holder, side| {
            board
                .connector_end_at(holder, side)
                .map(|held| (held.connector, held.tip))
        };
        // No side was chosen: the ones facing each other.
        assert_eq!(
            at(&board, left, ElementSide::Right),
            Some((joining, ConnectorTip::Start))
        );
        assert_eq!(
            at(&board, right, ElementSide::Left),
            Some((joining, ConnectorTip::End))
        );
        assert_eq!(at(&board, left, ElementSide::Top), None);
        assert_eq!(at(&board, joining, ElementSide::Top), None);
        // The side worked out follows the elements.
        board.move_by(&[right], CanvasOffset::new(-400.0, 400.0));
        assert_eq!(at(&board, left, ElementSide::Right), None);
        assert_eq!(
            at(&board, left, ElementSide::Bottom),
            Some((joining, ConnectorTip::Start))
        );
        board.rebind_connector_end(
            joining,
            ConnectorTip::Start,
            on(left, Some(ElementSide::Top)),
        );
        assert_eq!(
            at(&board, left, ElementSide::Top),
            Some((joining, ConnectorTip::Start))
        );
    }

    #[test]
    fn the_frontmost_of_the_arrows_sharing_an_anchor_is_found() {
        let (mut board, left, right, first) = joined_squares();
        let second = join(
            &mut board,
            on(right, None),
            on(left, Some(ElementSide::Right)),
        );
        let found = |board: &Whiteboard| board.connector_end_at(left, ElementSide::Right);
        assert_eq!(
            found(&board),
            Some(HeldTip {
                connector: second,
                tip: ConnectorTip::End
            })
        );
        board.reorder(&[first], crate::whiteboard::LayerMove::ToFront);
        assert_eq!(found(&board).unwrap().connector, first);
        // Both ends of one arrow there: the one it goes to.
        let around = join(
            &mut board,
            on(left, Some(ElementSide::Right)),
            on(left, Some(ElementSide::Right)),
        );
        assert_eq!(
            found(&board),
            Some(HeldTip {
                connector: around,
                tip: ConnectorTip::End
            })
        );
    }

    // --- Pulling a new arrow --------------------------------------------------

    fn pulled(start: ConnectorEnd, end: ConnectorEnd) -> Connector {
        Connector::new(start, end, ConnectorRoute::Curved, true)
    }

    #[test]
    fn joined_elements_take_other_arrows_by_other_points() {
        let (mut board, left, right, joining) = joined_squares();
        let before = arrow(&board, joining).clone();
        let [top, bottom] = [ElementSide::Top, ElementSide::Bottom].map(Some);
        // One end shared, then none, and back the other way.
        for new in [
            pulled(on(left, None), on(right, top)),
            pulled(on(left, bottom), on(right, bottom)),
            pulled(on(right, top), on(left, top)),
        ] {
            let count = board.elements.len();
            let added = board.add_connector(new.clone()).unwrap();
            assert_eq!(arrow(&board, added), &new);
            assert_eq!(board.elements.len(), count + 1);
        }
        assert_eq!(arrow(&board, joining), &before);
    }

    #[test]
    fn a_new_arrow_on_the_points_of_another_is_not_added() {
        let (mut board, left, right, joining) = joined_squares();
        // The arrow there chose no side: it is drawn between these two.
        let facing = on(left, Some(ElementSide::Right));
        let other = on(right, Some(ElementSide::Left));
        let before = board.clone();
        for new in [pulled(facing, other), pulled(other, facing)] {
            assert_eq!(board.add_connector(new), Some(joining));
            assert_eq!(board, before);
        }
        // Several there already, from a merge: the one in front.
        let front = join(&mut board, other, facing);
        assert_eq!(board.add_connector(pulled(facing, other)), Some(front));
    }

    #[test]
    fn a_new_arrow_is_added_where_none_joins_the_two() {
        let (mut board, left, right, joining) = joined_squares();
        let ink = board.add_stroke(drawing(400.0, 400.0));
        let new = pulled(on(left, None), on(ink, None));
        let to_ink = board.add_connector(new.clone()).unwrap();
        assert_ne!(to_ink, joining);
        assert_eq!(arrow(&board, to_ink), &new);
        // The same points of a stroke are joined by one arrow too.
        let back = pulled(on(ink, None), on(left, None));
        assert_eq!(board.add_connector(back), Some(to_ink));
        // Free ends join nothing, and an arrow around one element is not
        // one that leaves it.
        let loose = pulled(on(left, None), free(0.0, 900.0));
        let around = pulled(on(left, None), on(left, Some(ElementSide::Top)));
        for new in [loose.clone(), loose, around] {
            let count = board.elements.len();
            board.add_connector(new).unwrap();
            assert_eq!(board.elements.len(), count + 1);
        }
        assert_eq!(arrow(&board, joining).end, on(right, None));
        assert_eq!(board.validate(), Ok(()));
    }

    #[test]
    fn a_new_arrow_holds_on_nothing_that_cannot_hold_it() {
        let (mut board, left, _, joining) = joined_squares();
        let frame = board.add_element(section(0.0, 500.0));
        let before = board.clone();
        for end in [
            on(ElementId::new(), None),
            on(frame, None),
            on(joining, None),
            free(f32::NAN, 0.0),
        ] {
            assert_eq!(board.add_connector(pulled(on(left, None), end)), None);
            assert_eq!(board.add_connector(pulled(end, on(left, None))), None);
        }
        assert_eq!(board, before);
    }

    // --- One arrow between two points -----------------------------------------

    /// Three squares: an arrow from the first to the second, another from
    /// the first to the third.
    fn two_arrows() -> (Whiteboard, [ElementId; 3], ElementId, ElementId) {
        let (mut board, left, right, there) = joined_squares();
        let third = board.add_element(square(400.0, 400.0));
        let moved = join(&mut board, on(left, None), on(third, None));
        (board, [left, right, third], there, moved)
    }

    #[test]
    fn an_end_moved_onto_the_points_of_an_arrow_takes_its_place() {
        for (moved_label, label_there, kept) in [
            ("", "", ""),
            ("then", " ", "then"),
            ("", "maybe", "maybe"),
            ("a", "a", "a"),
        ] {
            let (mut board, [left, right, _], there, moved) = two_arrows();
            label(&mut board, moved, moved_label);
            label(&mut board, there, label_there);
            let scene = board.create_scene(&[left, there]).unwrap();
            // Another point: both stay.
            let mut apart = board.clone();
            let top = on(right, Some(ElementSide::Top));
            assert!(apart.rebind_connector_end(moved, ConnectorTip::End, top));
            assert!(apart.element(there).is_some());

            let target = on(right, None);
            assert!(board.rebind_connector_end(moved, ConnectorTip::End, target));
            assert!(board.element(there).is_none());
            assert_eq!(arrow(&board, moved).end, target);
            assert_eq!(arrow(&board, moved).label, kept);
            assert_eq!(board.scene(scene).unwrap().elements, [left]);
            assert_eq!(board.validate(), Ok(()));
        }
        // The other way round, they are the same two elements.
        let (mut board, [left, right, third], there, _) = two_arrows();
        let back = join(&mut board, on(right, None), on(third, None));
        assert!(board.rebind_connector_end(back, ConnectorTip::End, on(left, None)));
        assert!(board.element(there).is_none());
    }

    #[test]
    fn an_end_does_not_move_where_it_would_lose_a_label() {
        let (mut board, [_, right, _], there, moved) = two_arrows();
        label(&mut board, there, "maybe");
        label(&mut board, moved, "then");
        let before = board.clone();
        assert!(!board.rebind_connector_end(moved, ConnectorTip::End, on(right, None)));
        assert_eq!(board, before);
        // By another point, or free, no arrow is in its way.
        let top = on(right, Some(ElementSide::Top));
        assert!(board.rebind_connector_end(moved, ConnectorTip::End, top));
        assert!(board.rebind_connector_end(moved, ConnectorTip::End, free(0.0, 900.0)));
        assert!(board.element(there).is_some());
    }

    // --- Losing a holder ------------------------------------------------------

    #[test]
    fn an_arrow_without_a_label_goes_with_either_of_its_elements() {
        for blank in ["", "  \t"] {
            for end in 0..2 {
                let (mut board, left, right, joining) = joined_squares();
                label(&mut board, joining, blank);
                board.remove(&[[left, right][end]]);
                assert!(board.element(joining).is_none(), "{blank:?}, end {end}");
                assert_eq!(board.elements.len(), 1);
                assert_eq!(board.validate(), Ok(()));
            }
        }
        // One end free already: the same.
        let mut board = Whiteboard::new("Plan");
        let held = board.add_element(square(0.0, 0.0));
        join(&mut board, on(held, None), free(300.0, 300.0));
        board.remove(&[held]);
        assert!(board.elements.is_empty());
    }

    #[test]
    fn a_labelled_arrow_stays_with_its_end_where_it_was() {
        let (mut board, left, right, joining) = joined_squares();
        label(&mut board, joining, "then");
        board.remove(&[right]);
        assert_eq!(arrow(&board, joining).end, free(400.0, 50.0));
        assert_eq!(arrow(&board, joining).start, on(left, None));
        assert_eq!(arrow(&board, joining).label, "then");
        assert_eq!(board.validate(), Ok(()));
        // It is now a drawn arrow with one end free, whose label is still
        // worth keeping.
        board.remove(&[left]);
        assert_eq!(arrow(&board, joining).start.element(), None);
    }

    #[test]
    fn a_labelled_arrow_goes_when_both_its_elements_go_at_once() {
        let (mut board, left, right, joining) = joined_squares();
        label(&mut board, joining, "then");
        board.remove(&[left, right]);
        assert!(board.elements.is_empty());

        // Chosen with its elements, or alone, it goes like the rest.
        let (mut board, _, right, joining) = joined_squares();
        label(&mut board, joining, "then");
        board.remove(&[right, joining]);
        assert!(board.element(joining).is_none());
        assert_eq!(board.elements.len(), 1);
    }

    #[test]
    fn an_arrow_that_goes_with_its_element_leaves_its_scenes() {
        let (mut board, left, right, joining) = joined_squares();
        board.create_scene(&[joining]);
        let kept = board.create_scene(&[left, joining]).unwrap();
        board.remove(&[right]);
        assert_eq!(board.scenes.len(), 1);
        assert_eq!(board.scene(kept).unwrap().elements, [left]);
        assert_eq!(board.validate(), Ok(()));
    }

    #[test]
    fn the_cards_of_several_documents_leave_at_once() {
        let mut board = Whiteboard::new("Trip");
        let [kyoto, osaka] = [(); 2].map(|()| crate::ids::DocumentId::new());
        board.place_document_card(kyoto, CanvasPoint::default());
        board.place_document_card(osaka, CanvasPoint::new(600.0, 0.0));
        let cards: Vec<ElementId> = board.elements.iter().map(|card| card.id).collect();
        let joining = join(&mut board, on(cards[0], None), on(cards[1], None));
        label(&mut board, joining, "then");
        assert!(board.remove_document_cards(&[kyoto, osaka]));
        assert!(board.elements.is_empty());
        assert!(!board.remove_document_cards(&[kyoto, osaka]));
    }

    // --- Ink ------------------------------------------------------------------

    /// A square at the origin and a drawing on its right, joined by an
    /// arrow from the square.
    fn square_and_ink() -> (Whiteboard, ElementId, ElementId, ElementId) {
        let mut board = Whiteboard::new("Plan");
        let left = board.add_element(square(0.0, 0.0));
        let ink = board.add_stroke(drawing(400.0, 0.0));
        let joining = join(&mut board, on(left, None), on(ink, None));
        (board, left, ink, joining)
    }

    #[test]
    fn a_stroke_holds_an_arrow_by_the_middles_of_its_bounds() {
        let (mut board, left, ink, joining) = square_and_ink();
        let ends = |board: &Whiteboard| {
            let path = board.connector_path(joining).unwrap();
            (path[0], path[path.len() - 1])
        };
        assert_eq!(board.validate(), Ok(()));
        assert_eq!(
            ends(&board),
            (CanvasPoint::new(100.0, 50.0), CanvasPoint::new(400.0, 50.0))
        );
        assert_eq!(
            board.bounds_of(joining),
            CanvasRect::around([CanvasPoint::new(100.0, 50.0), CanvasPoint::new(400.0, 50.0)])
        );
        // It follows the ink, and the side facing the other end with it.
        board.move_by(&[ink], CanvasOffset::new(-400.0, 400.0));
        assert_eq!(
            ends(&board),
            (CanvasPoint::new(50.0, 100.0), CanvasPoint::new(50.0, 400.0))
        );
        for (side, place) in [
            (ElementSide::Top, CanvasPoint::new(50.0, 400.0)),
            (ElementSide::Right, CanvasPoint::new(100.0, 450.0)),
            (ElementSide::Bottom, CanvasPoint::new(50.0, 500.0)),
            (ElementSide::Left, CanvasPoint::new(0.0, 450.0)),
        ] {
            assert!(board.rebind_connector_end(joining, ConnectorTip::End, on(ink, Some(side))));
            assert_eq!(ends(&board).1, place);
            assert_eq!(board.anchor_of(ink, side), Some(place));
            assert_eq!(
                board.connector_end_at(ink, side).map(|held| held.tip),
                Some(ConnectorTip::End)
            );
        }
        assert_eq!(board.anchor_of(joining, ElementSide::Top), None);
        assert_eq!(
            board.anchor_of(left, ElementSide::Top),
            Some(CanvasPoint::new(50.0, 0.0))
        );
    }

    #[test]
    fn every_way_to_look_at_the_board_sees_an_arrow_held_by_ink() {
        let (mut board, left, ink, joining) = square_and_ink();
        let on_the_line = CanvasPoint::new(250.0, 50.0);
        assert_eq!(board.element_at(on_the_line, 4.0), Some(joining));
        assert_eq!(board.touched_at(on_the_line, 4.0), Some(joining));
        let around_it = CanvasRect::new(CanvasPoint::new(200.0, 40.0), CanvasSize::new(20.0, 20.0));
        assert_eq!(board.elements_touching(around_it), [joining]);
        let lasso = [(90.0, 40.0), (410.0, 40.0), (410.0, 60.0), (90.0, 60.0)]
            .map(|(x, y)| CanvasPoint::new(x, y));
        assert_eq!(board.inside_lasso(&lasso), [joining]);
        let path = board.connector_path(joining).unwrap();
        assert_eq!(board.connector_paths()[&joining], path);
        // Drawn, it stops just before what holds it.
        let drawn = board.drawn_connector_path(joining).unwrap();
        assert_eq!(
            drawn,
            [CanvasPoint::new(102.0, 50.0), CanvasPoint::new(398.0, 50.0)]
        );
        assert_eq!(board.drawn_connector_paths()[&joining], drawn);
        let records = board.element_records(|_| None);
        let record = records.iter().find(|record| record.id == joining).unwrap();
        assert_eq!(
            Some(record),
            board.element_record(joining, |_| None).as_ref()
        );
        assert_eq!(record.arrow.as_ref().unwrap().path, path);
        assert_eq!(record.arrow.as_ref().unwrap().end, Some(ink));
        let frame = board.add_element(section(110.0, 0.0));
        assert_eq!(board.section_contents(frame), [joining]);
        assert_eq!(
            board.bounds_of_all(&[left, joining]),
            Some(CanvasRect::new(
                CanvasPoint::default(),
                CanvasSize::new(400.0, 100.0)
            ))
        );
    }

    #[test]
    fn erased_ink_takes_its_arrow_unless_it_has_a_label() {
        let (mut board, _, ink, joining) = square_and_ink();
        board.remove(&[ink]);
        assert!(board.element(joining).is_none());

        let (mut board, _, ink, joining) = square_and_ink();
        label(&mut board, joining, "this one");
        board.remove(&[ink]);
        assert_eq!(arrow(&board, joining).end, free(400.0, 50.0));
        assert_eq!(board.validate(), Ok(()));

        let (mut board, left, ink, joining) = square_and_ink();
        label(&mut board, joining, "this one");
        board.remove(&[ink, left]);
        assert!(board.elements.is_empty());
    }

    #[test]
    fn a_stroke_put_back_under_its_id_keeps_its_arrow_and_an_empty_one_loses_it() {
        let (mut board, _, ink, joining) = square_and_ink();
        let mut moved = drawing(400.0, 300.0);
        moved.id = ink;
        board.put_stroke(moved);
        assert_eq!(arrow(&board, joining).end, on(ink, None));
        assert_eq!(
            board.connector_path(joining).unwrap().last(),
            Some(&CanvasPoint::new(400.0, 350.0))
        );
        let mut emptied = drawing(0.0, 0.0);
        emptied.id = ink;
        emptied.points.clear();
        board.create_scene(&[ink]);
        assert!(board.put_stroke(emptied));
        assert!(board.element(joining).is_none());
        assert_eq!(board.validate(), Ok(()));
    }

    #[test]
    fn a_shape_made_from_a_stroke_takes_its_arrows() {
        let (mut board, left, ink, joining) = square_and_ink();
        board.rebind_connector_end(
            joining,
            ConnectorTip::End,
            on(ink, Some(ElementSide::Bottom)),
        );
        let shape = board
            .replace_stroke_with_element(ink, square(400.0, 0.0))
            .unwrap();
        assert!(board.strokes.is_empty());
        assert_eq!(
            arrow(&board, joining).end,
            on(shape, Some(ElementSide::Bottom))
        );
        assert_eq!(arrow(&board, joining).start, on(left, None));
        assert_eq!(board.validate(), Ok(()));
        let before = board.clone();
        assert_eq!(
            board.replace_stroke_with_element(ink, square(0.0, 0.0)),
            None
        );
        assert_eq!(board, before);
    }

    #[test]
    fn an_arrow_copied_with_its_ink_holds_the_copy() {
        let (board, left, ink, joining) = square_and_ink();
        let clip = board.copy(&[left, ink, joining]);
        assert_eq!(
            clip.bounds(),
            Some(CanvasRect::new(
                CanvasPoint::default(),
                CanvasSize::new(500.0, 100.0)
            ))
        );
        let mut other = Whiteboard::new("Other");
        let pasted = other.paste(&clip, CanvasOffset::new(10.0, 0.0), |_| None);
        assert_eq!(pasted.len(), 3);
        let copy = other.strokes.iter().next().unwrap().id;
        assert_ne!(copy, ink);
        let copied_arrow = other.elements.iter().find_map(WhiteboardElement::connector);
        assert_eq!(copied_arrow.unwrap().end, on(copy, None));
        assert_eq!(other.validate(), Ok(()));

        // Without its ink, it keeps its place; its bounds count the arrow.
        let clip = board.copy(&[joining]);
        assert_eq!(clip.bounds(), board.bounds_of(joining));
        let clip = board.copy(&[ink, joining]);
        assert_eq!(clip.bounds().unwrap().origin, CanvasPoint::new(100.0, 0.0));
    }

    #[test]
    fn ink_offers_its_sides_to_an_arrow_near_it() {
        let mut board = Whiteboard::new("Plan");
        let ink = board.add_stroke(drawing(0.0, 0.0));
        let near = board.anchors_near(CanvasPoint::new(105.0, 50.0), 20.0, None);
        assert_eq!(near.len(), 1);
        assert_eq!((near[0].element, near[0].side), (ink, ElementSide::Right));
        assert_eq!(near[0].place, CanvasPoint::new(100.0, 50.0));
        assert!(
            board
                .anchors_near(CanvasPoint::new(105.0, 50.0), 20.0, Some(ink))
                .is_empty()
        );
    }

    #[test]
    fn a_board_with_an_arrow_held_by_ink_is_saved_in_the_format_it_had() {
        use crate::storage::{decode_whiteboard, encode_whiteboard};
        let (board, left, ink, _) = square_and_ink();
        let saved = encode_whiteboard(&board);
        assert_eq!(
            decode_whiteboard(&saved, board.strokes.clone()),
            Ok(board.clone())
        );
        // The bytes are those of an arrow held by an element, but the id.
        let mut held_by_element = board.clone();
        for element in &mut held_by_element.elements {
            if let ElementKind::Connector(connector) = &mut element.kind {
                connector.end = on(left, None);
            }
        }
        let (by_ink, by_element) = (saved, encode_whiteboard(&held_by_element));
        assert_eq!(by_ink.len(), by_element.len());
        let ink_id = ink.0.as_bytes().as_slice();
        let place = by_ink
            .windows(ink_id.len())
            .position(|bytes| bytes == ink_id)
            .unwrap();
        assert_eq!(by_ink[..place], by_element[..place]);
        assert_eq!(by_ink[place + 16..], by_element[place + 16..]);
    }

    // --- Whatever is done -----------------------------------------------------

    /// One change, picking among what the board has.
    #[derive(Clone, Debug)]
    enum Change {
        Join(prop::sample::Index, prop::sample::Index, Option<u8>, bool),
        Rebind(prop::sample::Index, prop::sample::Index, bool, Option<u8>),
        Remove(Vec<prop::sample::Index>),
        EmptyStroke(prop::sample::Index),
        BecomeShape(prop::sample::Index),
    }

    fn any_change() -> impl Strategy<Value = Change> {
        let index = any::<prop::sample::Index>;
        let side = || proptest::option::of(0u8..4);
        prop_oneof![
            4 => (index(), index(), side(), any::<bool>())
                .prop_map(|(from, to, side, labelled)| Change::Join(from, to, side, labelled)),
            3 => (index(), index(), any::<bool>(), side())
                .prop_map(|(arrow, to, at_start, side)| Change::Rebind(arrow, to, at_start, side)),
            2 => proptest::collection::vec(index(), 1..3).prop_map(Change::Remove),
            1 => index().prop_map(Change::EmptyStroke),
            1 => index().prop_map(Change::BecomeShape),
        ]
    }

    fn side_of(number: Option<u8>) -> Option<ElementSide> {
        number.map(|number| ElementSide::ALL[usize::from(number)])
    }

    proptest! {
        #[test]
        fn no_arrow_dangles_and_a_rebound_end_keeps_one_arrow(
            changes in proptest::collection::vec(any_change(), 1..25),
        ) {
            let mut board = Whiteboard::new("Plan");
            for number in 0..4 {
                board.add_element(square(number as f32 * 200.0, 0.0));
                board.add_stroke(drawing(number as f32 * 200.0, 300.0));
            }
            board.add_element(section(0.0, 600.0));
            for change in changes {
                let all: Vec<ElementId> =
                    board.drawing_order().iter().map(|drawn| drawn.id()).collect();
                let arrows: Vec<ElementId> = board
                    .elements
                    .iter()
                    .filter(|element| element.connector().is_some())
                    .map(|element| element.id)
                    .collect();
                let inks: Vec<ElementId> = board.strokes.iter().map(|stroke| stroke.id).collect();
                match change {
                    Change::Join(from, to, side, labelled) if !all.is_empty() => {
                        let (from, to) = (*from.get(&all), *to.get(&all));
                        let new = pulled(on(from, side_of(side)), on(to, None));
                        let before = board.clone();
                        let points = before.joined_points(&new);
                        let was_joined = points.is_some() && before.elements.iter()
                            .filter_map(WhiteboardElement::connector)
                            .any(|there| before.joined_points(there) == points);
                        let made = board.add_connector(new);
                        prop_assert_eq!(
                            made.is_some(),
                            before.can_hold_arrow(from) && before.can_hold_arrow(to)
                        );
                        let added = usize::from(made.is_some() && !was_joined);
                        prop_assert_eq!(board.elements.len(), before.elements.len() + added);
                        if let Some(made) = made {
                            prop_assert_eq!(board.joined_points(arrow(&board, made)), points);
                            if labelled {
                                label(&mut board, made, "then");
                            }
                        }
                    }
                    Change::Rebind(moved, to, at_start, side) if !arrows.is_empty() => {
                        let (moved, to) = (*moved.get(&arrows), *to.get(&all));
                        let tip = if at_start { ConnectorTip::Start } else { ConnectorTip::End };
                        let target = on(to, side_of(side));
                        let before = board.clone();
                        let rebound = board.rebind_connector_end(moved, tip, target);
                        // Every label is the same here: none is in the way.
                        prop_assert_eq!(rebound, before.can_hold_arrow(to));
                        for kept in &before.elements {
                            match board.element(kept.id) {
                                Some(after) => {
                                    prop_assert!(after == kept || (rebound && after.id == moved));
                                }
                                None => prop_assert!(kept.connector().is_some()),
                            }
                        }
                        let (now, then) = (arrow(&board, moved), arrow(&before, moved));
                        let (still, still_then) = match tip {
                            ConnectorTip::Start => (now.end, then.end),
                            ConnectorTip::End => (now.start, then.start),
                        };
                        prop_assert_eq!(still, still_then);
                        prop_assert!(now.label == then.label || then.label.is_empty());
                        // An end that moved lies on no other arrow.
                        if rebound && board.joined_points(now) != before.joined_points(then) {
                            prop_assert!(board.arrows_alongside(now).len() <= 1);
                        }
                    }
                    Change::Remove(picked) if !all.is_empty() => {
                        let picked: Vec<ElementId> =
                            picked.iter().map(|index| *index.get(&all)).collect();
                        board.remove(&picked);
                    }
                    Change::EmptyStroke(ink) if !inks.is_empty() => {
                        let mut emptied = drawing(0.0, 0.0);
                        emptied.id = *ink.get(&inks);
                        emptied.points.clear();
                        board.put_stroke(emptied);
                    }
                    Change::BecomeShape(ink) if !inks.is_empty() => {
                        board.replace_stroke_with_element(*ink.get(&inks), square(0.0, 0.0));
                    }
                    _ => {}
                }
                prop_assert_eq!(board.validate(), Ok(()));
                for element in &board.elements {
                    let has_path = board.connector_path(element.id).is_some();
                    prop_assert_eq!(has_path, element.connector().is_some());
                }
            }
        }
    }
}
