use proptest::prelude::*;

use super::*;
use crate::database::OptionColor;
use crate::ids::{DocumentId, SceneId};
use crate::whiteboard::{
    CanvasPoint, CanvasRect, CanvasSize, Connector, ConnectorRoute, Scene, Shape, ShapeForm,
    StrokePoint, StrokeTool,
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

#[test]
fn an_arrow_held_by_a_shape_taken_out_elsewhere_is_freed_where_it_was() {
    let mut board = Whiteboard::new("Trip ideas");
    let kyoto = board.add_element(shape_at(0.0, 0.0));
    let osaka = board.add_element(shape_at(400.0, 0.0));
    let mut laptop = written(&board, LAPTOP);
    let mut tablet = copied_to(&laptop, TABLET);

    let mut on_laptop = board.clone();
    on_laptop.remove(&[kyoto]);
    laptop.write_whiteboard(&on_laptop, None).unwrap();
    let mut on_tablet = board.clone();
    let arrow = on_tablet.add_element(arrow_between(kyoto, osaka));
    tablet.write_whiteboard(&on_tablet, None).unwrap();
    exchange(&mut laptop, &mut tablet);

    let merged = laptop.read_whiteboard().unwrap();
    let connector = merged
        .elements
        .iter()
        .find(|element| element.id == arrow)
        .and_then(WhiteboardElement::connector)
        .expect("the arrow stays: it still holds Osaka");
    assert_eq!(
        connector.start,
        ConnectorEnd::Free(board.elements[0].frame.centre())
    );
    assert_eq!(connector.end.element(), Some(osaka));
    assert_eq!(tablet.read_whiteboard(), Ok(merged));
}

#[test]
fn an_arrow_that_lost_both_shapes_goes() {
    let mut board = Whiteboard::new("Trip ideas");
    let kyoto = board.add_element(shape_at(0.0, 0.0));
    let osaka = board.add_element(shape_at(400.0, 0.0));
    let mut laptop = written(&board, LAPTOP);
    let mut tablet = copied_to(&laptop, TABLET);

    let mut on_laptop = board.clone();
    on_laptop.remove(&[kyoto, osaka]);
    laptop.write_whiteboard(&on_laptop, None).unwrap();
    let mut on_tablet = board.clone();
    on_tablet.add_element(arrow_between(kyoto, osaka));
    tablet.write_whiteboard(&on_tablet, None).unwrap();
    exchange(&mut laptop, &mut tablet);

    assert_eq!(laptop.read_whiteboard().unwrap().elements, Vec::new());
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

#[test]
fn a_stroke_value_of_format_1_reads_as_a_stroke_of_today() {
    let bytes: Vec<u8> = (0..STROKE_VALUE_OF_FORMAT_1.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&STROKE_VALUE_OF_FORMAT_1[index..index + 2], 16).unwrap())
        .collect();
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
