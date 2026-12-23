use proptest::prelude::*;

use super::*;
use crate::block::BlockFont;
use crate::database::OptionColor;
use crate::ids::{DocumentId, SceneId};
use crate::whiteboard::{
    CanvasPoint, CanvasRect, CanvasSize, Connector, ConnectorEnd, ConnectorRoute, Scene, Shape,
    ShapeForm, StrokePoint, StrokeTool,
};

const LAPTOP: u64 = 1;
const TABLET: u64 = 2;

fn shape_at(x: f32, y: f32) -> WhiteboardElement {
    WhiteboardElement::new(
        ElementKind::Shape(Shape::new(ShapeForm::Rectangle)),
        CanvasRect::new(CanvasPoint::new(x, y), CanvasSize::new(100.0, 60.0)),
    )
}

fn arrow_between(start: ElementId, end: ElementId) -> WhiteboardElement {
    let held = |element| ConnectorEnd::Attached {
        element,
        side: None,
    };
    WhiteboardElement::new(
        ElementKind::Connector(Connector::new(
            held(start),
            held(end),
            ConnectorRoute::Straight,
            true,
        )),
        CanvasRect::default(),
    )
}

fn stroke_through(places: &[(f32, f32)]) -> Stroke {
    Stroke {
        id: ElementId::new(),
        layer: 0,
        tool: StrokeTool::Pen,
        color: crate::StrokeColor::Named(OptionColor::Default),
        width: 48,
        started_at: 1_800_000_000_000.0 / 1000.0,
        transform: None,
        mask: None,
        random_seed: 0,
        engine: None,
        points: places
            .iter()
            .zip(0u32..)
            .map(|((x, y), index)| StrokePoint::new(CanvasPoint::new(*x, *y), index * 10))
            .collect(),
    }
}

/// A board with two shapes joined by an arrow, a document card, two
/// strokes and a scene.
fn sample_board() -> Whiteboard {
    let mut board = Whiteboard::new("Trip ideas");
    let kyoto = board.add_element(shape_at(0.0, 0.0));
    let osaka = board.add_element(shape_at(400.0, 0.0));
    board.add_element(arrow_between(kyoto, osaka));
    board.place_document_card(DocumentId::new(), CanvasPoint::new(0.0, 300.0));
    let river = board.add_stroke(stroke_through(&[(10.0, 10.0), (60.0, 40.0)]));
    board.add_stroke(stroke_through(&[(5000.0, 5000.0), (5100.0, 5050.0)]));
    board.scenes.push(Scene {
        id: SceneId::new(),
        name: "Kansai".into(),
        elements: vec![kyoto, osaka, river],
    });
    board
}

/// `board` as a copy gives it back: its strokes in their fixed order.
fn as_read_back(board: &Whiteboard) -> Whiteboard {
    Whiteboard {
        strokes: Strokes::from_strokes(board.strokes.iter().map(|stroke| (**stroke).clone())),
        ..board.clone()
    }
}

fn written(board: &Whiteboard, device: u64) -> WhiteboardCrdt {
    let mut crdt = WhiteboardCrdt::new(device).unwrap();
    crdt.write_whiteboard(board, None).unwrap();
    crdt
}

fn copied_to(crdt: &WhiteboardCrdt, device: u64) -> WhiteboardCrdt {
    WhiteboardCrdt::from_snapshot(&crdt.snapshot().unwrap(), device).unwrap()
}

fn exchange(first: &mut WhiteboardCrdt, second: &mut WhiteboardCrdt) {
    let from_first = first.snapshot().unwrap();
    let from_second = second.snapshot().unwrap();
    first.merge(&from_second).unwrap();
    second.merge(&from_first).unwrap();
}

fn changes_written(crdt: &WhiteboardCrdt, device: u64) -> i32 {
    crdt.sync
        .document
        .oplog_vv()
        .get(&device)
        .copied()
        .unwrap_or(0)
}

#[test]
fn a_written_board_is_read_back_the_same() {
    let board = sample_board();
    assert_eq!(
        written(&board, LAPTOP).read_whiteboard(),
        Ok(as_read_back(&board))
    );
}

#[test]
fn an_empty_document_holds_no_board() {
    assert_eq!(
        WhiteboardCrdt::new(LAPTOP).unwrap().read_whiteboard(),
        Err(CrdtError::NoDocument)
    );
}

#[test]
fn writing_the_same_board_twice_writes_nothing() {
    let board = sample_board();
    let mut crdt = written(&board, LAPTOP);
    assert_eq!(crdt.write_whiteboard(&board, None), Ok(None));
    assert_eq!(
        crdt.write_whiteboard(&board, Some(&board.strokes)),
        Ok(None)
    );
}

#[test]
fn drawing_one_stroke_writes_only_that_stroke() {
    let mut board = sample_board();
    let mut crdt = written(&board, LAPTOP);
    let before = changes_written(&crdt, LAPTOP);
    let strokes_before = board.strokes.clone();

    board.add_stroke(stroke_through(&[(20.0, 20.0), (30.0, 25.0)]));
    crdt.write_whiteboard(&board, Some(&strokes_before))
        .unwrap();

    assert_eq!(changes_written(&crdt, LAPTOP), before + 1);
    assert_eq!(crdt.read_whiteboard(), Ok(as_read_back(&board)));
}

#[test]
fn erased_and_moved_strokes_are_written_from_the_changed_tiles() {
    let mut board = sample_board();
    let mut crdt = written(&board, LAPTOP);
    let ids: Vec<ElementId> = board.strokes.iter().map(|stroke| stroke.id).collect();
    let strokes_before = board.strokes.clone();

    board.remove(&ids[1..]);
    board.move_by(&ids[..1], crate::whiteboard::CanvasOffset::new(3000.0, 0.0));
    crdt.write_whiteboard(&board, Some(&strokes_before))
        .unwrap();

    assert_eq!(crdt.read_whiteboard(), Ok(as_read_back(&board)));
}

#[test]
fn two_devices_moving_two_shapes_keep_both_moves() {
    let board = sample_board();
    let mut laptop = written(&board, LAPTOP);
    let mut tablet = copied_to(&laptop, TABLET);
    let (kyoto, osaka) = (board.elements[0].id, board.elements[1].id);
    let offset = crate::whiteboard::CanvasOffset::new(0.0, 50.0);

    let mut on_laptop = board.clone();
    on_laptop.move_by(&[kyoto], offset);
    laptop.write_whiteboard(&on_laptop, None).unwrap();
    let mut on_tablet = board.clone();
    on_tablet.move_by(&[osaka], offset);
    tablet.write_whiteboard(&on_tablet, None).unwrap();
    exchange(&mut laptop, &mut tablet);

    let mut both = board.clone();
    both.move_by(&[kyoto, osaka], offset);
    assert_eq!(laptop.read_whiteboard(), Ok(as_read_back(&both)));
    assert_eq!(tablet.read_whiteboard(), laptop.read_whiteboard());
}

#[test]
fn two_devices_drawing_keep_both_strokes() {
    let board = sample_board();
    let mut laptop = written(&board, LAPTOP);
    let mut tablet = copied_to(&laptop, TABLET);

    let mut on_laptop = board.clone();
    on_laptop.add_stroke(stroke_through(&[(1.0, 1.0), (2.0, 2.0)]));
    laptop
        .write_whiteboard(&on_laptop, Some(&board.strokes))
        .unwrap();
    let mut on_tablet = board.clone();
    on_tablet.add_stroke(stroke_through(&[(3.0, 3.0), (4.0, 4.0)]));
    tablet
        .write_whiteboard(&on_tablet, Some(&board.strokes))
        .unwrap();
    exchange(&mut laptop, &mut tablet);

    let merged = laptop.read_whiteboard().unwrap();
    assert_eq!(merged.strokes.len(), board.strokes.len() + 2);
    assert_eq!(tablet.read_whiteboard(), Ok(merged));
}

/// `arrow` with the label `label`.
fn labelled(mut arrow: WhiteboardElement, label: &str) -> WhiteboardElement {
    arrow.set_text(label);
    arrow
}

/// What two devices read after the laptop turned `board` into `on_laptop`
/// while the tablet turned it into `on_tablet`: the same board.
fn merged(board: &Whiteboard, on_laptop: &Whiteboard, on_tablet: &Whiteboard) -> Whiteboard {
    let mut laptop = written(board, LAPTOP);
    let mut tablet = copied_to(&laptop, TABLET);
    laptop
        .write_whiteboard(on_laptop, Some(&board.strokes))
        .unwrap();
    tablet
        .write_whiteboard(on_tablet, Some(&board.strokes))
        .unwrap();
    exchange(&mut laptop, &mut tablet);
    let merged = laptop.read_whiteboard().unwrap();
    assert_eq!(tablet.read_whiteboard().as_ref(), Ok(&merged));
    // A device that writes the repaired board changes nothing for the other.
    laptop.write_whiteboard(&merged, None).unwrap();
    exchange(&mut laptop, &mut tablet);
    assert_eq!(tablet.read_whiteboard().as_ref(), Ok(&merged));
    merged
}

/// Two holders of arrows 400 units apart: shapes, or strokes.
fn two_holders(are_strokes: bool) -> (Whiteboard, ElementId, ElementId) {
    let mut board = Whiteboard::new("Trip ideas");
    let [kyoto, osaka] = [0.0, 400.0].map(|x| match are_strokes {
        false => board.add_element(shape_at(x, 0.0)),
        true => board.add_stroke(stroke_through(&[(x, 0.0), (x + 100.0, 60.0)])),
    });
    (board, kyoto, osaka)
}

#[test]
fn an_arrow_whose_holder_went_elsewhere_goes_or_stays_with_its_label() {
    for are_strokes in [false, true] {
        let (board, kyoto, osaka) = two_holders(are_strokes);
        let mut on_laptop = board.clone();
        on_laptop.remove(&[kyoto]);
        let mut on_tablet = board.clone();
        on_tablet.add_element(arrow_between(kyoto, osaka));
        on_tablet.add_element(labelled(arrow_between(kyoto, osaka), "  "));
        let kept = on_tablet.add_element(labelled(arrow_between(osaka, kyoto), "back"));

        let merged = merged(&board, &on_laptop, &on_tablet);

        let arrows: Vec<&WhiteboardElement> = merged
            .elements
            .iter()
            .filter(|element| element.connector().is_some())
            .collect();
        assert_eq!(arrows.len(), 1, "strokes: {are_strokes}");
        assert_eq!(arrows[0].id, kept);
        let connector = arrows[0].connector().unwrap();
        assert_eq!(connector.start.element(), Some(osaka));
        assert_eq!(
            connector.end,
            ConnectorEnd::Free(board.bounds_of(kyoto).unwrap().centre()),
            "where it last was"
        );
    }
}

#[test]
fn an_arrow_that_lost_both_its_holders_goes_even_with_a_label() {
    for are_strokes in [false, true] {
        let (board, kyoto, osaka) = two_holders(are_strokes);
        let mut on_laptop = board.clone();
        on_laptop.remove(&[kyoto, osaka]);
        let mut on_tablet = board.clone();
        on_tablet.add_element(arrow_between(kyoto, osaka));
        on_tablet.add_element(labelled(arrow_between(kyoto, osaka), "then"));

        let merged = merged(&board, &on_laptop, &on_tablet);
        assert_eq!(merged.elements, Vec::new());
        assert!(merged.strokes.is_empty());
    }
}

#[test]
fn an_arrow_held_by_a_stroke_is_read_back_and_follows_it() {
    let (mut board, kyoto, osaka) = two_holders(true);
    let arrow = board.add_element(arrow_between(kyoto, osaka));
    let mut on_laptop = board.clone();
    on_laptop.move_by(&[kyoto], crate::whiteboard::CanvasOffset::new(0.0, 3000.0));
    let mut on_tablet = board.clone();
    on_tablet.change_element(arrow, |arrow| arrow.set_text("then"));

    let merged = merged(&board, &on_laptop, &on_tablet);
    assert_eq!(
        merged.connector_path(arrow),
        on_laptop.connector_path(arrow)
    );
    assert_eq!(merged.element(arrow).unwrap().text(), Some("then"));
}

#[test]
fn the_last_place_of_a_stroke_is_where_it_was_when_erased() {
    let (board, kyoto, osaka) = two_holders(true);
    let mut laptop = written(&board, LAPTOP);
    // Erased, brought back by undo elsewhere, then erased again.
    let mut now = board.clone();
    now.remove(&[kyoto]);
    laptop.write_whiteboard(&now, None).unwrap();
    let mut moved = board.clone();
    moved.move_by(&[kyoto], crate::whiteboard::CanvasOffset::new(0.0, 500.0));
    laptop.write_whiteboard(&moved, None).unwrap();
    let mut tablet = copied_to(&laptop, TABLET);
    laptop.write_whiteboard(&now, None).unwrap();
    let mut on_tablet = moved.clone();
    let arrow = on_tablet.add_element(labelled(arrow_between(kyoto, osaka), "then"));
    tablet.write_whiteboard(&on_tablet, None).unwrap();
    exchange(&mut laptop, &mut tablet);

    let merged = laptop.read_whiteboard().unwrap();
    assert_eq!(
        merged.element(arrow).unwrap().connector().unwrap().start,
        ConnectorEnd::Free(moved.bounds_of(kyoto).unwrap().centre())
    );
    assert_eq!(tablet.read_whiteboard(), Ok(merged));
}

#[test]
fn a_scene_forgets_what_was_taken_out_elsewhere_and_goes_if_empty() {
    let mut board = Whiteboard::new("Trip ideas");
    let kyoto = board.add_element(shape_at(0.0, 0.0));
    let mut laptop = written(&board, LAPTOP);
    let mut tablet = copied_to(&laptop, TABLET);

    let mut on_laptop = board.clone();
    on_laptop.remove(&[kyoto]);
    laptop.write_whiteboard(&on_laptop, None).unwrap();
    let mut on_tablet = board.clone();
    on_tablet.scenes.push(Scene {
        id: SceneId::new(),
        name: "Kyoto".into(),
        elements: vec![kyoto],
    });
    tablet.write_whiteboard(&on_tablet, None).unwrap();
    exchange(&mut laptop, &mut tablet);

    let merged = laptop.read_whiteboard().unwrap();
    assert_eq!(merged.scenes, Vec::new());
    assert_eq!(merged.elements, Vec::new());
}

#[test]
fn a_document_placed_on_two_devices_keeps_one_card() {
    let board = Whiteboard::new("Trip ideas");
    let mut laptop = written(&board, LAPTOP);
    let mut tablet = copied_to(&laptop, TABLET);
    let kyoto = DocumentId::new();

    let mut on_laptop = board.clone();
    on_laptop.place_document_card(kyoto, CanvasPoint::new(0.0, 0.0));
    laptop.write_whiteboard(&on_laptop, None).unwrap();
    let mut on_tablet = board.clone();
    on_tablet.place_document_card(kyoto, CanvasPoint::new(500.0, 0.0));
    tablet.write_whiteboard(&on_tablet, None).unwrap();
    exchange(&mut laptop, &mut tablet);

    let merged = laptop.read_whiteboard().unwrap();
    assert_eq!(merged.elements.len(), 1);
    assert_eq!(tablet.read_whiteboard(), Ok(merged));
}

#[test]
fn an_element_from_a_newer_format_is_refused() {
    let board = sample_board();
    let crdt = written(&board, LAPTOP);
    let mut newer = 99u16.to_le_bytes().to_vec();
    newer.extend_from_slice(b"from a newer Atelier");
    crdt.sync
        .document
        .get_map(ELEMENT_VALUES)
        .insert(&key_of(board.elements[0].id), newer)
        .unwrap();
    assert_eq!(crdt.read_whiteboard(), Err(CrdtError::UnknownFormat(99)));
}

/// One change of a board's strokes, between two saves.
#[derive(Clone, Debug)]
enum StrokeEdit {
    Draw { x: f32, y: f32 },
    Erase { at: usize },
    Move { at: usize, x: f32 },
}

fn any_stroke_edit() -> impl Strategy<Value = StrokeEdit> {
    prop_oneof![
        (-3000.0f32..3000.0, -3000.0f32..3000.0).prop_map(|(x, y)| StrokeEdit::Draw { x, y }),
        any::<usize>().prop_map(|at| StrokeEdit::Erase { at }),
        (any::<usize>(), -3000.0f32..3000.0).prop_map(|(at, x)| StrokeEdit::Move { at, x }),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    /// Writing only the changed tiles gives the same board as writing
    /// every stroke.
    #[test]
    fn writing_the_changed_tiles_keeps_the_copy_whole(
        edits in proptest::collection::vec(any_stroke_edit(), 1..30)
    ) {
        let mut board = sample_board();
        let mut crdt = written(&board, LAPTOP);
        for edit in &edits {
            let strokes_before = board.strokes.clone();
            let ids: Vec<ElementId> = board.strokes.iter().map(|stroke| stroke.id).collect();
            match edit {
                StrokeEdit::Draw { x, y } => {
                    board.add_stroke(stroke_through(&[(*x, *y), (x + 10.0, y + 5.0)]));
                }
                StrokeEdit::Erase { at } if !ids.is_empty() => board.remove(&[ids[at % ids.len()]]),
                StrokeEdit::Move { at, x } if !ids.is_empty() => {
                    board.move_by(
                        &[ids[at % ids.len()]],
                        crate::whiteboard::CanvasOffset::new(*x, 0.0),
                    );
                }
                _ => {}
            }
            crdt.write_whiteboard(&board, Some(&strokes_before)).unwrap();
            prop_assert_eq!(crdt.read_whiteboard(), Ok(as_read_back(&board)));
        }
    }
}

/// One change of a board with arrows, on one device.
#[derive(Clone, Debug)]
enum ArrowEdit {
    Join(prop::sample::Index, prop::sample::Index, bool),
    Rebind(prop::sample::Index, prop::sample::Index, bool),
    Remove(prop::sample::Index),
    Move(prop::sample::Index, f32),
}

fn any_arrow_edits() -> impl Strategy<Value = Vec<ArrowEdit>> {
    let index = any::<prop::sample::Index>;
    let edit = prop_oneof![
        3 => (index(), index(), any::<bool>())
            .prop_map(|(from, to, labelled)| ArrowEdit::Join(from, to, labelled)),
        1 => (index(), index(), any::<bool>())
            .prop_map(|(arrow, to, at_start)| ArrowEdit::Rebind(arrow, to, at_start)),
        2 => index().prop_map(ArrowEdit::Remove),
        1 => (index(), -500.0f32..500.0).prop_map(|(at, x)| ArrowEdit::Move(at, x)),
    ];
    proptest::collection::vec(edit, 1..8)
}

fn with_arrow_edits(board: &Whiteboard, edits: &[ArrowEdit]) -> Whiteboard {
    let mut board = board.clone();
    for edit in edits {
        let all: Vec<ElementId> = board
            .drawing_order()
            .iter()
            .map(|drawn| drawn.id())
            .collect();
        let (arrows, holders): (Vec<ElementId>, Vec<ElementId>) =
            all.iter().partition(|id| !board.can_hold_arrow(**id));
        match edit {
            ArrowEdit::Join(from, to, with_label) if !holders.is_empty() => {
                let arrow = arrow_between(*from.get(&holders), *to.get(&holders));
                let label = if *with_label { "then" } else { "" };
                board.add_element(labelled(arrow, label));
            }
            ArrowEdit::Rebind(arrow, to, at_start) if !arrows.is_empty() && !holders.is_empty() => {
                let tip = match at_start {
                    true => crate::whiteboard::ConnectorTip::Start,
                    false => crate::whiteboard::ConnectorTip::End,
                };
                let target = ConnectorEnd::Attached {
                    element: *to.get(&holders),
                    side: None,
                };
                assert!(board.rebind_connector_end(*arrow.get(&arrows), tip, target));
            }
            ArrowEdit::Remove(at) if !all.is_empty() => board.remove(&[*at.get(&all)]),
            ArrowEdit::Move(at, x) if !all.is_empty() => {
                let offset = crate::whiteboard::CanvasOffset::new(*x, 0.0);
                board.move_by(&[*at.get(&all)], offset);
            }
            _ => {}
        }
    }
    board
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Whatever two devices do to the arrows and to what holds them, both
    /// read the same whole board (reading checks it: no arrow dangles), and
    /// no arrow neither of them had.
    #[test]
    fn two_devices_changing_arrows_and_their_holders_read_the_same_board(
        before in any_arrow_edits(),
        on_laptop in any_arrow_edits(),
        on_tablet in any_arrow_edits(),
    ) {
        let mut board = Whiteboard::new("Trip ideas");
        for number in 0..3 {
            let x = number as f32 * 300.0;
            board.add_element(shape_at(x, 0.0));
            board.add_stroke(stroke_through(&[(x, 200.0), (x + 100.0, 260.0)]));
        }
        let board = with_arrow_edits(&board, &before);
        let on_laptop = with_arrow_edits(&board, &on_laptop);
        let on_tablet = with_arrow_edits(&board, &on_tablet);
        let merged = merged(&board, &on_laptop, &on_tablet);
        for element in &merged.elements {
            prop_assert!(on_laptop.holds(element.id) || on_tablet.holds(element.id));
        }
    }
}

/// A stroke's value as Atelier 0.1.0 wrote it in a copy (strokes format 1):
/// a highlighter of two points, with pressure and tilt.
const STROKE_VALUE_OF_FORMAT_1: &str = concat!(
    "0100",                               // stroke value format 1
    "100000000000000000000000000000000c", // id (16 bytes)
    "06",                                 // layer 3
    "01",                                 // highlighter
    "04",                                 // yellow
    "c801",                               // 200 sixteenths wide
    "e807",                               // started at 1000 ms
    "02",                                 // two points
    "c0023f0001ac02013c2d",               // 160 right, 32 up, at 0 ms
    "02040801ac02013c2d",                 // 1 right, 2 down, 8 ms later
);

/// The bytes written in hexadecimal in `hex`.
fn bytes_of(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).unwrap())
        .collect()
}

#[test]
fn a_stroke_value_of_format_1_reads_as_a_stroke_of_today() {
    let bytes = bytes_of(STROKE_VALUE_OF_FORMAT_1);
    let stroke = decode_stroke_value(&bytes).unwrap();
    assert_eq!(stroke.id, ElementId(uuid::Uuid::from_u128(12)));
    assert_eq!(stroke.tool, StrokeTool::Highlighter);
    assert_eq!(
        stroke.color,
        crate::whiteboard::StrokeColor::Named(OptionColor::Yellow)
    );
    let places: Vec<CanvasPoint> = stroke.points.iter().map(|point| point.place()).collect();
    assert_eq!(
        places,
        [
            CanvasPoint::new(10.0, -2.0),
            CanvasPoint::new(10.0625, -1.875)
        ]
    );
    // Written again, it takes today's version.
    let again = encode_versioned(STROKE_VALUE_FORMAT_VERSION, &stroke);
    assert_eq!(decode_stroke_value(&again).unwrap(), stroke);
}

#[test]
fn a_sticky_note_is_written_and_read_back_as_a_note() {
    use crate::storage::{decode_whiteboard, encode_whiteboard};
    use crate::whiteboard::{
        CanvasPoint, CanvasRect, ElementKind, STICKY_NOTE_SIZE, Shape, ShapeForm,
    };

    let mut board = sample_board();
    let mut note = Shape::new(ShapeForm::StickyNote);
    note.text = "Call back".into();
    board.add_element(crate::whiteboard::WhiteboardElement::new(
        ElementKind::Shape(note),
        CanvasRect::new(CanvasPoint::new(400.0, 400.0), STICKY_NOTE_SIZE),
    ));

    assert_eq!(
        written(&board, LAPTOP).read_whiteboard(),
        Ok(as_read_back(&board))
    );
    let saved = encode_whiteboard(&board);
    let strokes = board.strokes.clone();
    assert_eq!(decode_whiteboard(&saved, strokes), Ok(board));
}

/// `arrow` with its text in `font`.
fn in_font(mut arrow: WhiteboardElement, font: BlockFont) -> WhiteboardElement {
    arrow.set_font(font);
    arrow
}

/// The bytes a copy holds for `element`.
fn value_of(crdt: &WhiteboardCrdt, element: ElementId) -> Vec<u8> {
    binary_value(
        crdt.sync
            .document
            .get_map(ELEMENT_VALUES)
            .get(&key_of(element)),
    )
    .unwrap()
}

#[test]
fn an_arrow_from_0_1_0_reads_with_its_text_in_the_interface_font() {
    // The arrow of `WHITEBOARD_OF_FORMAT_3`, as a copy of 0.1.0 holds it.
    let bytes = bytes_of(concat!(
        "0100",                                     // element value format 1
        "100000000000000000000000000000000b",       // id (16 bytes)
        "02",                                       // layer 1
        "00000000000000000000000000000000",         // no frame of its own
        "05",                                       // an arrow
        "01100000000000000000000000000000000a0101", // held by the right side
        "000000484300004842",                       // to the point (200, 50)
        "00",                                       // elbow
        "0001",                                     // a head at its end only
        "06",                                       // blue
        "047468656e",                               // "then"
    ));
    let arrow = decode_element_value(&bytes).unwrap();
    assert_eq!(arrow.text(), Some("then"));
    assert_eq!(arrow.font(), Some(BlockFont::Sans));
    assert_eq!(arrow.color(), Some(OptionColor::Blue));
    // Written again, not one byte changes: updating Atelier writes nothing.
    assert_eq!(encode_element_value(&arrow), bytes);
}

#[test]
fn only_an_arrow_in_another_font_takes_the_new_format() {
    let mut board = sample_board();
    let arrow = board.elements[2].id;
    let mut crdt = written(&board, LAPTOP);
    for element in &board.elements {
        assert_eq!(value_of(&crdt, element.id)[..2], [1, 0]);
    }

    for (font, format) in [
        (BlockFont::Serif, 2),
        (BlockFont::Mono, 2),
        (BlockFont::Sans, 1),
    ] {
        board.change_element(arrow, |arrow| arrow.set_font(font));
        crdt.write_whiteboard(&board, None).unwrap();
        assert_eq!(value_of(&crdt, arrow)[..2], [format, 0]);
        assert_eq!(crdt.read_whiteboard(), Ok(as_read_back(&board)));
    }
}

#[test]
fn a_font_chosen_on_one_device_reaches_the_other_with_its_other_changes() {
    let mut board = sample_board();
    board.elements[2] = labelled(board.elements[2].clone(), "then");
    let mut on_laptop = board.clone();
    on_laptop.elements[2] = in_font(board.elements[2].clone(), BlockFont::Serif);
    let mut on_tablet = board.clone();
    on_tablet.elements[0].frame.origin.x += 50.0;

    let merged = merged(&board, &on_laptop, &on_tablet);
    assert_eq!(merged.elements[2].font(), Some(BlockFont::Serif));
    assert_eq!(merged.elements[0], on_tablet.elements[0]);
}
