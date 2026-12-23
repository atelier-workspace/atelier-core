//! The FFI layer used the way the iPad app uses it, on the Mac: make the
//! sample workspace, list its tree, open a board, draw, drag a shape with
//! the ink written on it, undo, redo, and find everything again after
//! reopening.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use atelier_core::{
    BackupFolder, CanvasPoint, ElementId, OptionColor, Stroke, StrokeColor, StrokePoint, StrokeTool,
};
use atelier_ffi::stroke_bytes::{FRONT_LAYER, read_strokes, write_strokes};
use atelier_ffi::{
    AtelierDraft, AtelierWorkspace, BoardElement, DocumentTag, ElementTag, FfiError, SecretStore,
};

/// A key vault in memory, standing for the iOS Keychain.
#[derive(Default)]
struct MemorySecrets {
    entries: Mutex<HashMap<String, Vec<u8>>>,
}

impl SecretStore for MemorySecrets {
    fn read_secret(&self, account: String) -> Result<Option<Vec<u8>>, FfiError> {
        Ok(self.entries.lock().unwrap().get(&account).cloned())
    }

    fn write_secret(&self, account: String, secret: Vec<u8>) -> Result<(), FfiError> {
        self.entries.lock().unwrap().insert(account, secret);
        Ok(())
    }

    fn delete_secret(&self, account: String) -> Result<(), FfiError> {
        self.entries.lock().unwrap().remove(&account);
        Ok(())
    }
}

/// The sample workspace in a new temporary folder, opened on its welcome
/// board.
fn sample() -> (
    tempfile::TempDir,
    String,
    Arc<MemorySecrets>,
    Arc<AtelierWorkspace>,
) {
    let folder = tempfile::tempdir().unwrap();
    let path = folder
        .path()
        .join("Workspace")
        .to_string_lossy()
        .to_string();
    let secrets = Arc::new(MemorySecrets::default());
    let workspace = AtelierWorkspace::open_sample(path.clone(), secrets.clone()).unwrap();
    let welcome = workspace
        .boards()
        .unwrap()
        .into_iter()
        .find(|board| board.title == "Welcome board")
        .unwrap();
    workspace.open_whiteboard(welcome.id).unwrap();
    (folder, path, secrets, workspace)
}

fn element_with_text<'a>(elements: &'a [BoardElement], text: &str) -> &'a BoardElement {
    elements
        .iter()
        .find(|element| element.text == text)
        .unwrap_or_else(|| panic!("no element {text:?}"))
}

/// A pen stroke drawn on the iPad, sent "in front".
fn drawn_stroke(places: &[(f32, f32)]) -> Stroke {
    Stroke {
        id: ElementId::new(),
        layer: FRONT_LAYER,
        tool: StrokeTool::Pen,
        color: StrokeColor::Named(OptionColor::Red),
        width: 48,
        started_at: 787_795_300.0,
        points: places
            .iter()
            .enumerate()
            .map(|(index, (x, y))| StrokePoint::new(CanvasPoint::new(*x, *y), index as u32 * 8))
            .collect(),
        transform: None,
        mask: None,
        random_seed: 0,
        engine: None,
    }
}

#[test]
fn the_sample_opens_with_its_tree_and_a_board_ready_to_draw() {
    let (_folder, _path, _secrets, workspace) = sample();

    let phrase = workspace.recovery_phrase().unwrap().unwrap();
    assert_eq!(phrase.split(' ').count(), 24);
    let tree = workspace.tree().unwrap();
    let thoughts = tree.iter().find(|entry| entry.title == "Thoughts").unwrap();
    assert_eq!(thoughts.kind, DocumentTag::Database);
    assert_eq!(thoughts.depth, 0);
    let project_map = tree
        .iter()
        .find(|entry| entry.title == "Project map")
        .unwrap();
    assert_eq!(project_map.depth, 1);
    assert!(
        tree.iter()
            .any(|entry| entry.depth == 2 && entry.kind == DocumentTag::Whiteboard)
    );

    let elements = workspace.elements().unwrap();
    assert_eq!(
        elements[0].tag,
        ElementTag::Section,
        "sections are drawn first"
    );
    let arrow = elements
        .iter()
        .find(|element| element.tag == ElementTag::Connector)
        .unwrap();
    assert!(arrow.path.len() >= 4, "an arrow comes with its path");
    assert_eq!(arrow.held.len(), 2);
    let card = elements
        .iter()
        .find(|element| element.tag == ElementTag::Document && element.text == "Project map")
        .unwrap();
    assert!(card.document.is_some());
    assert_eq!(workspace.scenes().unwrap()[0].name, "This week");
    let strokes = read_strokes(&workspace.load_strokes().unwrap()).unwrap();
    assert!(strokes.len() >= 3);
    let window = read_strokes(&workspace.strokes_in(200.0, 200.0, 200.0, 200.0).unwrap()).unwrap();
    assert!(!window.is_empty() && window.len() < strokes.len());
}

#[test]
fn a_drag_carries_the_ink_on_a_shape_and_undo_takes_back_one_command_at_a_time() {
    let (_folder, path, secrets, workspace) = sample();
    let decide = element_with_text(&workspace.elements().unwrap(), "Decide?").clone();

    // Draw on the board.
    let stroke = drawn_stroke(&[(900.0, 900.0), (950.0, 920.0)]);
    let report = workspace
        .apply_change(write_strokes([&stroke]), Vec::new())
        .unwrap();
    assert_eq!(report.added, 1);
    assert!(report.layers[0] > decide.layer, "new ink goes in front");

    // Drag the diamond: the ink written on it is known before, and moves.
    let carry = workspace.begin_move(vec![decide.id.clone()]).unwrap();
    assert_eq!(carry.element_ids, std::slice::from_ref(&decide.id));
    assert_eq!(carry.stroke_ids.len(), 1);
    for _ in 0..4 {
        let step = workspace
            .move_elements(vec![decide.id.clone()], 0.0, 25.0)
            .unwrap();
        assert_eq!(step.moved_stroke_ids, carry.stroke_ids);
        assert!(
            step.changed
                .iter()
                .any(|element| element.tag == ElementTag::Connector)
        );
    }
    workspace.end_move().unwrap();
    let moved = element_with_text(&workspace.elements().unwrap(), "Decide?").frame[1];
    assert_eq!(moved, decide.frame[1] + 100.0);

    // Undo the drag (one step), then the stroke.
    assert!(workspace.undo_state().unwrap().can_undo);
    assert!(workspace.undo().unwrap());
    let back = element_with_text(&workspace.elements().unwrap(), "Decide?").frame[1];
    assert_eq!(back, decide.frame[1]);
    assert!(workspace.undo().unwrap());
    let ids: Vec<ElementId> = read_strokes(&workspace.load_strokes().unwrap())
        .unwrap()
        .iter()
        .map(|kept| kept.id)
        .collect();
    assert!(!ids.contains(&stroke.id));
    assert!(workspace.undo_state().unwrap().can_redo);
    assert!(workspace.redo().unwrap());
    assert!(workspace.redo().unwrap());
    assert!(!workspace.redo().unwrap());

    // Reopened: the stroke and the move are saved.
    drop(workspace);
    let reopened = AtelierWorkspace::open(path, None, secrets).unwrap();
    let welcome = reopened
        .boards()
        .unwrap()
        .into_iter()
        .find(|board| board.title == "Welcome board")
        .unwrap();
    reopened.open_whiteboard(welcome.id).unwrap();
    let saved = element_with_text(&reopened.elements().unwrap(), "Decide?").frame[1];
    assert_eq!(saved, decide.frame[1] + 100.0);
    let strokes = read_strokes(&reopened.load_strokes().unwrap()).unwrap();
    let kept = strokes.iter().find(|kept| kept.id == stroke.id).unwrap();
    assert_eq!(kept.points, stroke.points);
}

#[test]
fn a_lasso_and_a_finger_pick_ink_and_elements_by_the_cores_rules() {
    let (_folder, _path, _secrets, workspace) = sample();
    let elements = workspace.elements().unwrap();
    let monday = element_with_text(&elements, "Monday\nCall the plumber");
    let [x, y, width, height] = monday.frame[..] else {
        panic!("a frame has four values")
    };

    let around = vec![
        x - 5.0,
        y - 5.0,
        x + width + 5.0,
        y - 5.0,
        x + width + 5.0,
        y + height + 5.0,
        x - 5.0,
        y + height + 5.0,
    ];
    assert_eq!(
        workspace.inside_lasso(around).unwrap(),
        std::slice::from_ref(&monday.id)
    );
    assert_eq!(
        workspace.touched_at(x + 10.0, y + 10.0, 8.0).unwrap(),
        Some(monday.id.clone())
    );
    assert_eq!(workspace.touched_at(-5000.0, -5000.0, 8.0).unwrap(), None);
}

#[test]
fn a_locked_workspace_says_so() {
    let (_folder, path, _secrets, workspace) = sample();
    drop(workspace);
    let other_device = Arc::new(MemorySecrets::default());
    assert!(matches!(
        AtelierWorkspace::open(path, None, other_device),
        Err(FfiError::Locked)
    ));
}

#[test]
fn the_app_adds_joins_retitles_and_removes_elements_each_one_undo_step() {
    use atelier_ffi::{NewElement, NewElementKind};
    let (_folder, _path, _secrets, workspace) = sample();
    let before = workspace.elements().unwrap().len();
    let new = |kind, x: f32, text: &str, document_id: String| NewElement {
        kind,
        centre_x: x,
        centre_y: 2000.0,
        width: 0.0,
        height: 0.0,
        form: 2,
        color: 0,
        text: text.to_string(),
        document_id,
    };

    let note = workspace
        .add_element(new(
            NewElementKind::StickyNote,
            0.0,
            "Buy seeds",
            String::new(),
        ))
        .unwrap();
    assert_eq!(note.tag, ElementTag::Shape);
    assert_eq!(
        note.color,
        OptionColor::Yellow as u8,
        "a sticky note is yellow"
    );
    assert!(note.filled);
    assert!(note.is_sticky_note);
    assert_eq!(note.frame[2..], [180.0, 180.0]);
    assert_eq!(
        note.frame[0] + note.frame[2] / 2.0,
        0.0,
        "centred on the point"
    );
    let diamond = workspace
        .add_element(new(NewElementKind::Shape, 400.0, "Why?", String::new()))
        .unwrap();
    assert_eq!(diamond.form, 2);
    let page = workspace
        .add_element(new(NewElementKind::Page, 800.0, "Seed list", String::new()))
        .unwrap();
    assert_eq!(page.tag, ElementTag::Document);
    assert_eq!(page.text, "Seed list");
    let link = workspace
        .add_element(new(
            NewElementKind::Link,
            1200.0,
            "",
            page.document.clone().unwrap(),
        ))
        .unwrap();
    assert_eq!(link.tag, ElementTag::Link);
    assert!(matches!(
        workspace.add_element(new(NewElementKind::Link, 0.0, "", String::new())),
        Err(FfiError::Unsupported { .. })
    ));

    let arrow = workspace
        .connect(note.id.clone(), diamond.id.clone(), None, None)
        .unwrap();
    assert_eq!(arrow.tag, ElementTag::Connector);
    assert_eq!(arrow.held, [note.id.clone(), diamond.id.clone()]);
    let labelled = workspace
        .set_text(arrow.id.clone(), "then\nask".into())
        .unwrap();
    assert_eq!(
        labelled.unwrap().text,
        "then ask",
        "a label stays on one line"
    );
    assert!(
        workspace
            .set_text(page.id.clone(), "x".into())
            .unwrap()
            .is_none()
    );
    assert_eq!(workspace.elements().unwrap().len(), before + 5);

    // Removing the note leaves the arrow, which has a label, its end free;
    // undo brings the note back.
    workspace.remove(vec![note.id.clone()]).unwrap();
    let after_remove: Vec<String> = workspace
        .elements()
        .unwrap()
        .into_iter()
        .map(|e| e.id)
        .collect();
    assert!(!after_remove.contains(&note.id) && after_remove.contains(&arrow.id));
    assert!(workspace.undo().unwrap());
    assert_eq!(workspace.elements().unwrap().len(), before + 5);
    // Then each command alone: the label, the arrow, the link…
    assert!(workspace.undo().unwrap());
    assert_eq!(
        element_with_text(&workspace.elements().unwrap(), "").tag,
        ElementTag::Connector
    );
    assert!(workspace.undo().unwrap());
    assert_eq!(workspace.elements().unwrap().len(), before + 4);
}

#[test]
fn an_arrow_pulled_from_a_side_stays_on_it_wherever_the_new_shape_lands() {
    use atelier_ffi::{NewElement, NewElementKind, Side};
    let (_folder, _path, _secrets, workspace) = sample();
    let shape_at = |x: f32, y: f32| NewElement {
        kind: NewElementKind::Shape,
        centre_x: x,
        centre_y: y,
        width: 100.0,
        height: 100.0,
        form: 0,
        color: 0,
        text: String::new(),
        document_id: String::new(),
    };
    let first = workspace.add_element(shape_at(0.0, 3000.0)).unwrap();
    // The sibling lands on the left, but the arrow was pulled from the
    // bottom handle.
    let sibling = workspace.add_element(shape_at(-400.0, 3000.0)).unwrap();

    let pulled = workspace
        .connect(
            first.id.clone(),
            sibling.id.clone(),
            Some(Side::Bottom),
            None,
        )
        .unwrap();
    let start = (pulled.path[0], pulled.path[1]);
    assert_eq!(start, (0.0, 3050.0), "the middle of the bottom edge");

    // The end snapped to the top of the sibling, though it faces the right.
    let snapped = workspace
        .connect(
            first.id.clone(),
            sibling.id.clone(),
            Some(Side::Bottom),
            Some(Side::Top),
        )
        .unwrap();
    let end = snapped.path.len() - 2;
    assert_eq!(
        (snapped.path[end], snapped.path[end + 1]),
        (-400.0, 2950.0),
        "the middle of the top edge"
    );

    let facing = workspace
        .connect(first.id.clone(), sibling.id.clone(), None, None)
        .unwrap();
    assert_eq!((facing.path[0], facing.path[1]), (-50.0, 3000.0));
}

#[test]
fn shapes_and_arrowheads_come_with_the_lines_the_desktop_draws() {
    use atelier_core::{CanvasPoint, CanvasRect, CanvasSize, ShapeForm, arrowhead};
    use atelier_ffi::{NewElement, NewElementKind};
    let (_folder, _path, _secrets, workspace) = sample();
    let shape = |form: u8, x: f32| NewElement {
        kind: NewElementKind::Shape,
        centre_x: x,
        centre_y: 3000.0,
        width: 120.0,
        height: 80.0,
        form,
        color: 0,
        text: String::new(),
        document_id: String::new(),
    };
    let flat = |points: &[CanvasPoint]| -> Vec<f32> {
        points.iter().flat_map(|point| [point.x, point.y]).collect()
    };
    let cylinder_form = ShapeForm::ALL
        .iter()
        .position(|form| *form == ShapeForm::Cylinder)
        .unwrap() as u8;
    let cylinder = workspace.add_element(shape(cylinder_form, 0.0)).unwrap();
    let frame = CanvasRect::new(
        CanvasPoint::new(cylinder.frame[0], cylinder.frame[1]),
        CanvasSize::new(cylinder.frame[2], cylinder.frame[3]),
    );
    let outline = ShapeForm::Cylinder.outline(frame);
    assert_eq!(cylinder.outline, flat(&outline.edge));
    assert_eq!(cylinder.inner_line, flat(&outline.inner_line.unwrap()));
    assert!(cylinder.start_head.is_empty() && cylinder.end_head.is_empty());

    let rectangle = workspace.add_element(shape(0, 400.0)).unwrap();
    assert!(!rectangle.outline.is_empty());
    assert!(rectangle.inner_line.is_empty(), "only a cylinder has a lid");

    let arrow = workspace
        .connect(cylinder.id.clone(), rectangle.id.clone(), None, None)
        .unwrap();
    assert!(arrow.outline.is_empty());
    assert!(
        arrow.start_head.is_empty(),
        "an arrow points at its end only"
    );
    let drawn_path: Vec<CanvasPoint> = arrow
        .drawn_path
        .chunks(2)
        .map(|pair| CanvasPoint::new(pair[0], pair[1]))
        .collect();
    assert_eq!(arrow.end_head, flat(&arrowhead(&drawn_path).unwrap()));
    assert_eq!(
        &arrow.end_head[2..4],
        &arrow.drawn_path[arrow.drawn_path.len() - 2..]
    );
}

#[test]
fn an_arrow_is_drawn_outside_of_the_shapes_and_keeps_its_exact_anchors() {
    use atelier_core::ShapeForm;
    use atelier_ffi::{NewElement, NewElementKind};
    let (_folder, _path, _secrets, workspace) = sample();
    let shape = |form: ShapeForm, x: f32| NewElement {
        kind: NewElementKind::Shape,
        centre_x: x,
        centre_y: 3000.0,
        width: 100.0,
        height: 100.0,
        form: ShapeForm::ALL
            .iter()
            .position(|known| *known == form)
            .unwrap() as u8,
        color: 0,
        text: String::new(),
        document_id: String::new(),
    };
    let left = workspace
        .add_element(shape(ShapeForm::Rectangle, 0.0))
        .unwrap();
    let ellipse = workspace
        .add_element(shape(ShapeForm::Ellipse, 400.0))
        .unwrap();
    assert!(ellipse.drawn_path.is_empty(), "only an arrow has a path");

    let arrow = workspace
        .connect(left.id.clone(), ellipse.id.clone(), None, None)
        .unwrap();

    let ends = |path: &[f32]| (path[0], path[path.len() - 2]);
    assert_eq!(ends(&arrow.path), (50.0, 350.0), "the exact anchors");
    let (start, end) = ends(&arrow.drawn_path);
    assert!(start > 50.0, "the start is out of the rectangle: {start}");
    assert!(end < 350.0, "the tip is out of the ellipse: {end}");
}

#[test]
fn a_resize_moves_the_arrows_held_and_undo_takes_it_back() {
    use atelier_ffi::{NewElement, NewElementKind};
    let (_folder, _path, _secrets, workspace) = sample();
    let shape_at = |x: f32| NewElement {
        kind: NewElementKind::Shape,
        centre_x: x,
        centre_y: 3000.0,
        width: 100.0,
        height: 100.0,
        form: 0,
        color: 0,
        text: String::new(),
        document_id: String::new(),
    };
    let left = workspace.add_element(shape_at(0.0)).unwrap();
    let right = workspace.add_element(shape_at(400.0)).unwrap();
    let arrow = workspace
        .connect(left.id.clone(), right.id.clone(), None, None)
        .unwrap();
    // Before: the arrow ends on the right shape's left edge, x = 350.
    assert_eq!(arrow.path[arrow.path.len() - 2], 350.0);

    let resized = workspace
        .set_frame(right.id.clone(), 250.0, 2950.0, 300.0, 100.0)
        .unwrap()
        .unwrap();
    assert_eq!(resized.frame, [250.0, 2950.0, 300.0, 100.0]);
    let elements = workspace.elements().unwrap();
    let followed = elements
        .iter()
        .find(|element| element.id == arrow.id)
        .unwrap();
    assert_eq!(followed.path[followed.path.len() - 2], 250.0);

    // An arrow has no frame of its own, and a frame must be drawable.
    assert!(
        workspace
            .set_frame(arrow.id.clone(), 0.0, 0.0, 10.0, 10.0)
            .unwrap()
            .is_none()
    );
    assert!(
        workspace
            .set_frame(right.id.clone(), 0.0, 0.0, -10.0, 10.0)
            .unwrap()
            .is_none()
    );

    assert!(workspace.undo().unwrap());
    let elements = workspace.elements().unwrap();
    let back = elements
        .iter()
        .find(|element| element.id == right.id)
        .unwrap();
    assert_eq!(back.frame, [350.0, 2950.0, 100.0, 100.0]);
}

#[test]
fn the_app_makes_and_renames_scenes_each_one_undo_step() {
    let (_folder, _path, _secrets, workspace) = sample();
    let before = workspace.scenes().unwrap().len();
    let decide = element_with_text(&workspace.elements().unwrap(), "Decide?").clone();

    let scene = workspace
        .create_scene(vec![decide.id.clone()])
        .unwrap()
        .unwrap();
    assert!(scene.name.starts_with("Scene "));
    assert_eq!(scene.bounds, decide.frame);
    assert_eq!(workspace.scenes().unwrap().len(), before + 1);

    let renamed = workspace
        .rename_scene(scene.id.clone(), "The\nchoice".into())
        .unwrap()
        .unwrap();
    assert_eq!(renamed.name, "The choice");
    assert_eq!(
        workspace.scenes().unwrap().last().unwrap().name,
        "The choice"
    );

    let nowhere = uuid::Uuid::now_v7().to_string();
    assert!(
        workspace
            .create_scene(vec![nowhere.clone()])
            .unwrap()
            .is_none()
    );
    assert!(
        workspace
            .rename_scene(nowhere, "x".into())
            .unwrap()
            .is_none()
    );

    assert!(workspace.undo().unwrap());
    assert_eq!(workspace.scenes().unwrap().last().unwrap().name, scene.name);
    assert!(workspace.undo().unwrap());
    assert_eq!(workspace.scenes().unwrap().len(), before);
}

#[test]
fn a_scene_read_again_frames_its_elements_where_they_moved() {
    let (_folder, _path, _secrets, workspace) = sample();
    let decide = element_with_text(&workspace.elements().unwrap(), "Decide?").clone();
    let scene = workspace
        .create_scene(vec![decide.id.clone()])
        .unwrap()
        .unwrap();

    workspace
        .move_elements(vec![decide.id.clone()], 700.0, -300.0)
        .unwrap();

    let scenes = workspace.scenes().unwrap();
    let moved = scenes.iter().find(|known| known.id == scene.id).unwrap();
    let elements = workspace.elements().unwrap();
    assert_eq!(moved.bounds, element_with_text(&elements, "Decide?").frame);
    assert_eq!(moved.bounds[0], scene.bounds[0] + 700.0);
    assert_eq!(moved.bounds[1], scene.bounds[1] - 300.0);
}

#[test]
fn a_new_pill_takes_the_cores_size_for_its_form() {
    use atelier_core::{PILL_SIZE, ShapeForm};
    use atelier_ffi::{NewElement, NewElementKind};
    let (_folder, _path, _secrets, workspace) = sample();
    let pill_form = ShapeForm::ALL
        .iter()
        .position(|form| *form == ShapeForm::Pill)
        .unwrap() as u8;
    let pill = workspace
        .add_element(NewElement {
            kind: NewElementKind::Shape,
            centre_x: 0.0,
            centre_y: 3000.0,
            width: 0.0,
            height: 0.0,
            form: pill_form,
            color: 0,
            text: String::new(),
            document_id: String::new(),
        })
        .unwrap();
    assert_eq!(pill.frame[2..], [PILL_SIZE.width, PILL_SIZE.height]);
    assert_eq!(pill.frame[1], 3000.0 - PILL_SIZE.height / 2.0);
}

#[test]
fn a_rectangle_drawn_by_hand_becomes_a_shape_in_one_undo_step() {
    use atelier_ffi::recognise_shape;
    let (_folder, _path, _secrets, workspace) = sample();
    // A rectangle drawn round once, 300 by 150, at (2000, 3000).
    let corners = [
        (2000.0, 3000.0),
        (2300.0, 3000.0),
        (2300.0, 3150.0),
        (2000.0, 3150.0),
        (2000.0, 3000.0),
    ];
    let mut places = Vec::new();
    for pair in corners.windows(2) {
        for step in 0..12 {
            let t = step as f32 / 12.0;
            let (from, to): ((f32, f32), (f32, f32)) = (pair[0], pair[1]);
            places.push((from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t));
        }
    }
    let stroke = drawn_stroke(&places);
    workspace
        .apply_change(write_strokes([&stroke]), Vec::new())
        .unwrap();
    let before = workspace.elements().unwrap().len();

    let flat: Vec<f32> = places.iter().flat_map(|(x, y)| [*x, *y]).collect();
    let found = recognise_shape(flat).unwrap();
    assert_eq!(found.form, 0, "a rectangle");
    assert_eq!(
        [found.x, found.y, found.width, found.height],
        [2000.0, 3000.0, 300.0, 150.0]
    );
    assert_eq!(recognise_shape(vec![0.0, 0.0, 300.0, 10.0]), None);

    let shape = workspace
        .replace_stroke_with_shape(
            stroke.id.0.to_string(),
            found.form,
            3,
            found.x,
            found.y,
            found.width,
            found.height,
        )
        .unwrap()
        .unwrap();
    assert_eq!(shape.tag, ElementTag::Shape);
    assert_eq!(shape.frame, [2000.0, 3000.0, 300.0, 150.0]);
    assert_eq!(shape.color, 3);
    assert!(!shape.filled, "an outline only");
    assert_eq!(workspace.elements().unwrap().len(), before + 1);
    let ink_left = workspace.load_strokes().unwrap();

    // Once traded, the stroke is gone: a second trade does nothing.
    assert!(
        workspace
            .replace_stroke_with_shape(stroke.id.0.to_string(), 0, 0, 0.0, 0.0, 10.0, 10.0)
            .unwrap()
            .is_none()
    );

    // One undo brings the stroke back and takes the shape away.
    assert!(workspace.undo().unwrap());
    assert_eq!(workspace.elements().unwrap().len(), before);
    assert!(workspace.load_strokes().unwrap().len() > ink_left.len());
}

#[test]
fn a_filled_rectangle_is_no_sticky_note_but_the_samples_notes_are() {
    use atelier_ffi::{NewElement, NewElementKind};
    let (_folder, _path, _secrets, workspace) = sample();
    let blue = workspace
        .add_element(NewElement {
            kind: NewElementKind::Shape,
            centre_x: 0.0,
            centre_y: 3000.0,
            width: 0.0,
            height: 0.0,
            form: 0,
            color: OptionColor::Blue as u8,
            text: String::new(),
            document_id: String::new(),
        })
        .unwrap();
    assert!(blue.filled);
    assert!(
        !blue.is_sticky_note,
        "a filled blue rectangle stays a shape"
    );

    let elements = workspace.elements().unwrap();
    assert!(
        elements
            .iter()
            .any(|element| element.is_sticky_note && element.text.contains("undo")),
        "the welcome board's gesture notes are notes"
    );
}

#[test]
fn a_workspace_saved_by_atelier_0_1_0_is_backed_up_upgraded_and_opened() {
    use atelier_core::{
        KeyVault, MemoryKeyVault, OpenedFolder, OpenedWorkspace, RecoveryPhrase,
        open_workspace_folder,
    };
    let golden = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../tests/fixtures/workspaces/v0.1.0");
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("workspaces").join("from-0.1.0");
    std::fs::create_dir_all(&folder).unwrap();
    for name in ["workspace.db", "keys"] {
        std::fs::copy(golden.join(name), folder.join(name)).unwrap();
    }

    // Its key, as the Keychain would hold it after joining with the phrase.
    let phrase = std::fs::read_to_string(golden.join("phrase.txt")).unwrap();
    let phrase = RecoveryPhrase::parse(phrase.trim()).unwrap();
    let mut vault = MemoryKeyVault::default();
    let OpenedFolder::Locked(mut locked) = open_workspace_folder(&folder, &mut vault).unwrap()
    else {
        panic!("the golden workspace's key is on no device");
    };
    let OpenedWorkspace::NeedsUpgrade(pending) = locked.unlock(&phrase, &mut vault).unwrap() else {
        panic!("a workspace of 0.1.0 needs an upgrade");
    };
    let id = pending.workspace_id();
    drop(pending);
    let secrets = Arc::new(MemorySecrets::default());
    secrets
        .write_secret(
            format!("workspace-{}", id.0),
            vault.load(id).unwrap().unwrap().as_bytes().to_vec(),
        )
        .unwrap();

    let data_folder = root.path().to_string_lossy().to_string();
    let draft = AtelierDraft::new(data_folder.clone(), secrets.clone()).unwrap();
    assert!(draft.has_workspaces());
    let workspace = draft.create(None, false).unwrap();
    assert!(!workspace.tree().unwrap().is_empty());
    let backups = root.path().join("backups").join(id.0.to_string());
    assert_eq!(
        BackupFolder::new(&backups).list().unwrap().len(),
        1,
        "one backup from before the upgrade"
    );
    drop(workspace);

    // Opened again, it is in today's layout: nothing more to upgrade.
    let again = AtelierWorkspace::open(data_folder, None, secrets).unwrap();
    assert!(!again.tree().unwrap().is_empty());
    assert_eq!(BackupFolder::new(&backups).list().unwrap().len(), 1);
}

#[test]
fn the_app_changes_form_fill_and_colour_of_shapes_each_one_undo_step() {
    use atelier_ffi::{NewElement, NewElementKind};
    let (_folder, path, secrets, workspace) = sample();
    let new = |kind, x: f32, text: &str| NewElement {
        kind,
        centre_x: x,
        centre_y: 4000.0,
        width: 0.0,
        height: 0.0,
        form: 0,
        color: 0,
        text: text.to_string(),
        document_id: String::new(),
    };
    let left = workspace
        .add_element(new(NewElementKind::Shape, 0.0, "Left"))
        .unwrap();
    let right = workspace
        .add_element(new(NewElementKind::Shape, 400.0, "Right"))
        .unwrap();
    let note = workspace
        .add_element(new(NewElementKind::StickyNote, 800.0, "Note"))
        .unwrap();
    let label = workspace
        .add_element(new(NewElementKind::Text, 1200.0, "Free text"))
        .unwrap();
    let arrow = workspace
        .connect(left.id.clone(), right.id.clone(), None, None)
        .unwrap();
    let ids = vec![left.id.clone(), note.id.clone(), label.id.clone()];

    // Form: only the shape changes, as one undo step.
    let changed = workspace.set_shape_form(ids.clone(), 6).unwrap();
    assert_eq!(changed.len(), 1, "a note and a text keep their form");
    assert_eq!(changed[0].id, left.id);
    assert_eq!(changed[0].form, 6);
    assert_eq!(changed[0].frame, left.frame);
    assert_eq!(changed[0].text, "Left");
    assert!(!changed[0].inner_line.is_empty(), "a cylinder has its lid");
    assert!(
        workspace.set_shape_form(ids.clone(), 6).unwrap().is_empty(),
        "the form is already worn"
    );
    assert!(matches!(
        workspace.set_shape_form(ids.clone(), 99),
        Err(FfiError::Unsupported { .. })
    ));
    let arrows_still_held = workspace
        .elements()
        .unwrap()
        .into_iter()
        .find(|element| element.id == arrow.id)
        .unwrap();
    assert_eq!(arrows_still_held.held, [left.id.clone(), right.id.clone()]);
    assert!(!arrows_still_held.path.is_empty());

    // Fill: a note takes it too.
    let emptied = workspace.set_shape_filled(ids.clone(), false).unwrap();
    assert_eq!(emptied.len(), 2);
    assert!(emptied.iter().all(|element| !element.filled));

    // Colour: shapes and texts, as one step.
    let coloured = workspace
        .set_color(ids.clone(), OptionColor::Red as u8)
        .unwrap();
    assert_eq!(coloured.elements.len(), 3);
    assert!(
        coloured
            .elements
            .iter()
            .all(|element| element.color == OptionColor::Red as u8)
    );
    assert!(coloured.stroke_ids.is_empty());

    // Each call is one undo step.
    assert!(workspace.undo().unwrap());
    let elements = workspace.elements().unwrap();
    let shape = |id: &str| elements.iter().find(|element| element.id == id).unwrap();
    assert_eq!(shape(&left.id).color, 0);
    assert!(!shape(&left.id).filled, "undo took back the colour only");
    assert!(workspace.undo().unwrap());
    assert!(
        workspace
            .elements()
            .unwrap()
            .iter()
            .all(|element| element.id != left.id || element.filled)
    );
    assert!(workspace.undo().unwrap());
    let elements = workspace.elements().unwrap();
    assert_eq!(
        elements
            .iter()
            .find(|element| element.id == left.id)
            .unwrap()
            .form,
        0
    );
    assert!(workspace.redo().unwrap());
    workspace.save().unwrap();

    // The change survives reopening.
    drop(workspace);
    let reopened = AtelierWorkspace::open(path, None, secrets).unwrap();
    let welcome = reopened
        .boards()
        .unwrap()
        .into_iter()
        .find(|board| board.title == "Welcome board")
        .unwrap();
    reopened.open_whiteboard(welcome.id).unwrap();
    let elements = reopened.elements().unwrap();
    assert_eq!(
        elements
            .iter()
            .find(|element| element.id == left.id)
            .unwrap()
            .form,
        6
    );
}

#[test]
fn colouring_a_selection_with_ink_says_which_strokes_changed() {
    let (_folder, _path, _secrets, workspace) = sample();
    let stroke = drawn_stroke(&[(0.0, 5000.0), (50.0, 5010.0), (100.0, 5020.0)]);
    let stroke_id = stroke.id.0.to_string();
    workspace
        .apply_change(write_strokes([&stroke]), Vec::new())
        .unwrap();

    let report = workspace
        .set_color(vec![stroke_id.clone()], OptionColor::Green as u8)
        .unwrap();
    assert!(report.elements.is_empty());
    assert_eq!(report.stroke_ids, vec![stroke_id.clone()]);
    let bytes = workspace.strokes_in(-10.0, 4990.0, 200.0, 100.0).unwrap();
    let strokes = read_strokes(&bytes).unwrap();
    assert_eq!(
        strokes[0].color,
        StrokeColor::Named(OptionColor::Green),
        "the ink has its new colour"
    );
}

/// Two rectangles 100 by 100 far from the sample's own elements, centred
/// at x = 0 and x = 400, and the stroke drawn below them, whose bounds are
/// 100 by 100 too, centred at (0, 3400).
fn two_shapes_and_ink(workspace: &AtelierWorkspace) -> (BoardElement, BoardElement, String) {
    use atelier_ffi::{NewElement, NewElementKind};
    let shape_at = |x: f32| {
        workspace
            .add_element(NewElement {
                kind: NewElementKind::Shape,
                centre_x: x,
                centre_y: 3000.0,
                width: 100.0,
                height: 100.0,
                form: 0,
                color: 0,
                text: String::new(),
                document_id: String::new(),
            })
            .unwrap()
    };
    let ink = drawn_stroke(&[(-48.5, 3351.5), (48.5, 3448.5)]);
    workspace
        .apply_change(write_strokes([&ink]), Vec::new())
        .unwrap();
    (shape_at(0.0), shape_at(400.0), ink.id.0.to_string())
}

fn element_of(workspace: &AtelierWorkspace, id: &str) -> Option<BoardElement> {
    let elements = workspace.elements().unwrap();
    elements.into_iter().find(|element| element.id == id)
}

fn end_of(arrow: &BoardElement) -> (f32, f32) {
    let last = arrow.path.len() - 2;
    (arrow.path[last], arrow.path[last + 1])
}

#[test]
fn an_arrows_end_pulled_again_moves_without_a_second_arrow() {
    use atelier_ffi::{ArrowTarget, ArrowTip, HeldArrow, Side};
    let (folder, path, secrets, workspace) = sample();
    let (left, right, ink) = two_shapes_and_ink(&workspace);
    let arrow = workspace
        .connect(left.id.clone(), right.id.clone(), None, None)
        .unwrap();
    workspace.set_text(arrow.id.clone(), "then".into()).unwrap();
    let count = workspace.elements().unwrap().len();

    // The end is found where it is drawn, though it chose no side.
    let held = workspace
        .connector_end_at(right.id.clone(), Side::Left)
        .unwrap();
    assert_eq!(
        held,
        Some(HeldArrow {
            connector: arrow.id.clone(),
            tip: ArrowTip::End
        })
    );
    let at_the_top = workspace.connector_end_at(right.id.clone(), Side::Top);
    assert_eq!(at_the_top.unwrap(), None);

    let onto_ink = ArrowTarget::Held {
        id: ink.clone(),
        side: Some(Side::Top),
    };
    let moved = workspace
        .rebind_connector_end(arrow.id.clone(), ArrowTip::End, onto_ink)
        .unwrap()
        .unwrap();
    assert_eq!(
        (moved.id.as_str(), moved.text.as_str()),
        (&*arrow.id, "then")
    );
    assert_eq!(moved.held, [left.id.clone(), ink.clone()]);
    assert_eq!(end_of(&moved), (0.0, 3350.0));
    assert_eq!(workspace.elements().unwrap().len(), count);

    let let_go = workspace
        .rebind_connector_end(
            arrow.id.clone(),
            ArrowTip::Start,
            ArrowTarget::Point {
                x: 700.0,
                y: 3300.0,
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(let_go.held, [String::new(), ink.clone()]);
    assert_eq!(&let_go.path[..2], [700.0, 3300.0]);

    // Refused: an arrow, something unknown, and what is no arrow.
    let on = |id: &str| ArrowTarget::Held {
        id: id.to_string(),
        side: None,
    };
    for (connector, target) in [
        (&arrow.id, on(&arrow.id)),
        (&arrow.id, on(&ElementId::new().0.to_string())),
        (&left.id, on(&right.id)),
    ] {
        let refused = workspace.rebind_connector_end(connector.clone(), ArrowTip::End, target);
        assert!(refused.unwrap().is_none());
    }

    // Each was an undo step of its own, and saved.
    assert!(workspace.undo().unwrap());
    let undone = element_of(&workspace, &arrow.id).unwrap();
    assert_eq!(undone.held, [left.id.clone(), ink.clone()]);
    drop(workspace);
    let reopened = AtelierWorkspace::open(path, None, secrets).unwrap();
    let board = reopened.boards().unwrap().into_iter();
    let board = board.into_iter().find(|b| b.title == "Welcome board");
    reopened.open_whiteboard(board.unwrap().id).unwrap();
    assert_eq!(
        element_of(&reopened, &arrow.id).unwrap().held,
        [left.id, ink]
    );
    drop(folder);
}

#[test]
fn two_shapes_take_several_arrows_by_other_sides() {
    use atelier_ffi::Side;
    let (_folder, _path, _secrets, workspace) = sample();
    let (left, right, _) = two_shapes_and_ink(&workspace);
    let connect = |from: &str, to: &str, side: Side, to_side: Side| {
        workspace
            .connect(from.into(), to.into(), Some(side), Some(to_side))
            .unwrap()
    };
    let first = connect(&left.id, &right.id, Side::Bottom, Side::Bottom);
    let count = workspace.elements().unwrap().len();

    // Back from another side to another side: a second arrow.
    let back = connect(&right.id, &left.id, Side::Top, Side::Top);
    assert_ne!(back.id, first.id);
    assert_eq!(back.held, vec![right.id.clone(), left.id.clone()]);
    let kept = element_of(&workspace, &first.id).unwrap();
    assert_eq!(end_of(&kept), end_of(&first));
    assert_eq!(workspace.elements().unwrap().len(), count + 1);

    // On the same two points, the arrow there is enough.
    let same = connect(&right.id, &left.id, Side::Bottom, Side::Bottom);
    assert_eq!(same.id, first.id);
    assert_eq!(same.held, vec![left.id.clone(), right.id.clone()]);
    assert_eq!(workspace.elements().unwrap().len(), count + 1);

    // It made no undo step: one undo takes the second arrow back.
    assert!(workspace.undo().unwrap());
    assert!(element_of(&workspace, &back.id).is_none());
    assert!(element_of(&workspace, &first.id).is_some());
}

#[test]
fn an_end_moved_onto_the_points_of_an_arrow_leaves_one() {
    use atelier_ffi::{ArrowTarget, ArrowTip};
    let (_folder, _path, _secrets, workspace) = sample();
    let (left, right, ink) = two_shapes_and_ink(&workspace);
    let connect = |to: &str| {
        workspace
            .connect(left.id.clone(), to.to_string(), None, None)
            .unwrap()
            .id
    };
    let (there, moved) = (connect(&right.id), connect(&ink));
    workspace.set_text(there.clone(), "maybe".into()).unwrap();
    let onto_right = || ArrowTarget::Held {
        id: right.id.clone(),
        side: None,
    };
    let arrow = workspace
        .rebind_connector_end(moved.clone(), ArrowTip::End, onto_right())
        .unwrap()
        .unwrap();
    assert_eq!((&arrow.id, arrow.text.as_str()), (&moved, "maybe"));
    assert!(element_of(&workspace, &there).is_none());

    // One undo step brings both back as they were.
    assert!(workspace.undo().unwrap());
    assert_eq!(element_of(&workspace, &there).unwrap().text, "maybe");
    assert_eq!(element_of(&workspace, &moved).unwrap().text, "");

    // Two labels: neither is lost, the end stays where it was.
    workspace.set_text(moved.clone(), "then".into()).unwrap();
    let refused = workspace.rebind_connector_end(moved.clone(), ArrowTip::End, onto_right());
    assert!(refused.unwrap().is_none());
    assert_eq!(element_of(&workspace, &moved).unwrap().held[1], ink);
}

#[test]
fn an_arrow_joins_ink_and_follows_it() {
    use atelier_ffi::Side;
    let (_folder, _path, _secrets, workspace) = sample();
    let (left, _, ink) = two_shapes_and_ink(&workspace);
    let near = workspace.anchors_near(0.0, 3345.0, 20.0, None).unwrap();
    assert_eq!(near.len(), 1);
    assert_eq!((near[0].holder.as_str(), near[0].side), (&*ink, Side::Top));
    assert_eq!((near[0].x, near[0].y), (0.0, 3350.0));
    let without_it = workspace.anchors_near(0.0, 3345.0, 20.0, Some(ink.clone()));
    assert!(without_it.unwrap().is_empty());

    let arrow = workspace
        .connect(left.id.clone(), ink.clone(), None, None)
        .unwrap();
    assert_eq!(end_of(&arrow), (0.0, 3350.0));

    // Dragged by the core, then moved by the app's own inking engine.
    let report = workspace
        .move_elements(vec![ink.clone()], 0.0, 100.0)
        .unwrap();
    assert_eq!(report.changed.len(), 1);
    assert_eq!(end_of(&report.changed[0]), (0.0, 3450.0));
    let strokes = read_strokes(&workspace.load_strokes().unwrap()).unwrap();
    let mut stroke = strokes
        .into_iter()
        .find(|stroke| stroke.id.0.to_string() == ink)
        .unwrap();
    for point in &mut stroke.points {
        point.y += 50.0;
    }
    // Said to be both removed and put: it is replaced, its arrow stays.
    let report = workspace
        .apply_change(write_strokes([&stroke]), vec![ink.clone()])
        .unwrap();
    assert!(report.arrows_changed);
    assert_eq!((report.added, report.replaced, report.removed), (0, 1, 0));
    let followed = element_of(&workspace, &arrow.id).unwrap();
    assert_eq!(end_of(&followed), (0.0, 3500.0));

    // Ink that holds nothing changes no arrow.
    let other = drawn_stroke(&[(900.0, 3000.0), (910.0, 3000.0)]);
    let report = workspace
        .apply_change(write_strokes([&other]), Vec::new())
        .unwrap();
    assert!(!report.arrows_changed);
}

#[test]
fn an_arrow_joins_neither_a_section_nor_an_arrow() {
    let (_folder, _path, _secrets, workspace) = sample();
    let (left, right, _) = two_shapes_and_ink(&workspace);
    let arrow = workspace
        .connect(left.id.clone(), right.id.clone(), None, None)
        .unwrap();
    let section = workspace
        .elements()
        .unwrap()
        .into_iter()
        .find(|element| element.tag == ElementTag::Section)
        .unwrap();
    let count = workspace.elements().unwrap().len();
    for holder in [arrow.id, section.id] {
        assert!(matches!(
            workspace.connect(left.id.clone(), holder, None, None),
            Err(FfiError::Unsupported { .. })
        ));
    }
    assert_eq!(workspace.elements().unwrap().len(), count);
}

#[test]
fn an_arrow_goes_with_what_held_it_in_the_same_undo_step() {
    use atelier_ffi::{NewElement, NewElementKind};
    let (_folder, _path, _secrets, workspace) = sample();
    let (left, right, ink) = two_shapes_and_ink(&workspace);
    let third = workspace
        .add_element(NewElement {
            kind: NewElementKind::Shape,
            centre_x: -400.0,
            centre_y: 3000.0,
            width: 100.0,
            height: 100.0,
            form: 0,
            color: 0,
            text: String::new(),
            document_id: String::new(),
        })
        .unwrap();
    let join = |from: &str, to: &str, label: &str| {
        let arrow = workspace
            .connect(from.to_string(), to.to_string(), None, None)
            .unwrap();
        workspace.set_text(arrow.id.clone(), label.into()).unwrap();
        arrow.id
    };
    let (plain, labelled) = (
        join(&left.id, &right.id, ""),
        join(&third.id, &right.id, "then"),
    );
    let on_ink = join(&left.id, &ink, "");
    let before = workspace.elements().unwrap().len();
    let has = |id: &str| element_of(&workspace, id).is_some();

    workspace.remove(vec![right.id.clone()]).unwrap();
    assert!(!has(&plain) && has(&labelled) && has(&on_ink));
    let freed = element_of(&workspace, &labelled).unwrap();
    assert_eq!(freed.held, [third.id.clone(), String::new()]);
    assert_eq!(end_of(&freed), (350.0, 3000.0));
    assert!(workspace.undo().unwrap());
    assert_eq!(workspace.elements().unwrap().len(), before);

    // The eraser takes the ink: its arrow goes with it.
    let report = workspace
        .apply_change(write_strokes([]), vec![ink.clone()])
        .unwrap();
    assert!(report.arrows_changed);
    assert!(!has(&on_ink));
    assert!(workspace.undo().unwrap());
    assert!(has(&on_ink));

    // A whole selection, an arrow among it: one step too.
    workspace
        .remove(vec![
            left.id.clone(),
            right.id.clone(),
            third.id.clone(),
            plain.clone(),
        ])
        .unwrap();
    assert!(!has(&plain) && !has(&labelled) && !has(&on_ink));
    assert!(workspace.undo().unwrap());
    assert_eq!(workspace.elements().unwrap().len(), before);
}

#[test]
fn a_stroke_that_becomes_a_shape_hands_its_arrows_over() {
    let (_folder, _path, _secrets, workspace) = sample();
    let (left, _, ink) = two_shapes_and_ink(&workspace);
    let arrow = workspace
        .connect(left.id.clone(), ink.clone(), None, None)
        .unwrap();
    let shape = workspace
        .replace_stroke_with_shape(ink.clone(), 0, 0, -50.0, 3350.0, 100.0, 100.0)
        .unwrap()
        .unwrap();
    let moved = element_of(&workspace, &arrow.id).unwrap();
    assert_eq!(moved.held, [left.id.clone(), shape.id]);
    assert_eq!(moved.path, arrow.path);
    assert!(workspace.undo().unwrap());
    let undone = element_of(&workspace, &arrow.id).unwrap();
    assert_eq!(undone.held, [left.id, ink]);
}

#[test]
fn a_new_whiteboard_is_listed_last_and_opens() {
    let temporary = tempfile::tempdir().unwrap();
    let folder = temporary.path().join("Empty").to_string_lossy().to_string();
    let draft = AtelierDraft::new(folder, Arc::new(MemorySecrets::default())).unwrap();
    let workspace = draft.create(Some("Home".to_string()), false).unwrap();

    let id = workspace.create_whiteboard("Ideas".to_string()).unwrap();

    let last = workspace.tree().unwrap().pop().unwrap();
    assert_eq!(
        (last.id.as_str(), last.title.as_str()),
        (id.as_str(), "Ideas")
    );
    workspace.open_whiteboard(id).unwrap();
}

#[test]
fn arrows_change_route_as_one_undo_step_and_nothing_else_does() {
    use atelier_ffi::{ArrowRoute, ElementTag};
    let (_folder, _path, _secrets, workspace) = sample();
    let elements = workspace.elements().unwrap();
    let arrow = elements
        .iter()
        .find(|element| element.tag == ElementTag::Connector)
        .unwrap();
    let shape = element_with_text(&elements, "Decide?");
    assert_eq!(shape.route, None);
    let before = arrow.route.unwrap();
    let wanted = if before == ArrowRoute::Curved {
        ArrowRoute::Elbow
    } else {
        ArrowRoute::Curved
    };

    let changed = workspace
        .set_arrow_route(vec![shape.id.clone(), arrow.id.clone()], wanted)
        .unwrap();
    assert_eq!(changed.len(), 1);
    assert_eq!(changed[0].route, Some(wanted));
    assert_eq!(changed[0].held, arrow.held, "it still holds the same ends");

    assert!(workspace.undo().unwrap());
    let elements = workspace.elements().unwrap();
    let again = elements.iter().find(|element| element.id == arrow.id);
    assert_eq!(again.unwrap().route, Some(before));
}

#[test]
fn a_whiteboard_moves_and_goes_to_the_bin_and_undo_brings_it_back() {
    let (_folder, _path, _secrets, workspace) = sample();
    let boards = workspace.boards().unwrap();
    let welcome = boards
        .iter()
        .find(|board| board.title == "Welcome board")
        .unwrap()
        .id
        .clone();
    let parent_of = |id: &str| {
        let tree = workspace.tree().unwrap();
        tree.into_iter()
            .find(|entry| entry.id == id)
            .map(|entry| entry.parent)
    };
    let destinations = workspace.move_destinations(welcome.clone()).unwrap();
    assert!(!destinations.contains(&welcome));
    // What it holds can't hold it.
    let refused = workspace
        .tree()
        .unwrap()
        .into_iter()
        .find(|entry| entry.parent.as_ref() == Some(&welcome));
    if let Some(child) = refused {
        assert!(!destinations.contains(&child.id));
        assert!(
            !workspace
                .move_document(welcome.clone(), Some(child.id))
                .unwrap()
        );
    }
    let target = destinations.first().unwrap().clone();

    assert!(
        workspace
            .move_document(welcome.clone(), Some(target.clone()))
            .unwrap()
    );
    assert_eq!(parent_of(&welcome), Some(Some(target)));
    assert!(workspace.move_document(welcome.clone(), None).unwrap());
    assert_eq!(parent_of(&welcome), Some(None));

    let details = workspace
        .document_details(welcome.clone())
        .unwrap()
        .unwrap();
    assert!(details.saved_at.is_some() && details.size_in_bytes > 0);

    assert!(workspace.move_to_bin(welcome.clone()).unwrap());
    assert_eq!(parent_of(&welcome), None, "it left the tree");
    assert!(workspace.elements().is_err(), "and is no longer open");
    let other = workspace
        .tree()
        .unwrap()
        .into_iter()
        .find(|entry| entry.kind == atelier_ffi::DocumentTag::Whiteboard);
    workspace.open_whiteboard(other.unwrap().id).unwrap();
    assert!(workspace.undo().unwrap());
    assert_eq!(parent_of(&welcome), Some(None), "undo brings it back");
}

#[test]
fn a_selection_becomes_an_svg_with_the_text_the_app_placed() {
    use atelier_ffi::PlacedText;
    let (_folder, _path, _secrets, workspace) = sample();
    let decide = element_with_text(&workspace.elements().unwrap(), "Decide?").clone();
    let line = PlacedText {
        element: decide.id.clone(),
        text: "Decide?".into(),
        x: decide.frame[0] + 20.0,
        baseline: decide.frame[1] + 50.0,
        font_size: 16.0,
    };
    let svg = workspace
        .board_svg(vec![decide.id], vec![line])
        .unwrap()
        .unwrap();
    assert!(svg.contains(">Decide?</text>") && svg.trim_end().ends_with("</svg>"));
    assert_eq!(workspace.board_svg(Vec::new(), Vec::new()).unwrap(), None);
}

#[test]
fn an_arrow_s_text_takes_a_font_and_undo_gives_the_last_one_back() {
    use atelier_ffi::{ElementTag, PageFont};
    let (_folder, _path, _secrets, workspace) = sample();
    let elements = workspace.elements().unwrap();
    let is_arrow = |element: &&atelier_ffi::BoardElement| element.tag == ElementTag::Connector;
    let arrow = elements
        .iter()
        .filter(is_arrow)
        .find(|arrow| !arrow.text.is_empty())
        .unwrap();
    let all: Vec<String> = elements.iter().map(|element| element.id.clone()).collect();
    let with_text = elements
        .iter()
        .filter(is_arrow)
        .filter(|arrow| !arrow.text.is_empty())
        .count();
    assert_eq!(arrow.font, 0, "sans, until another font is chosen");

    let changed = workspace
        .set_arrow_font(all.clone(), PageFont::Mono)
        .unwrap();
    assert_eq!(changed.len(), with_text, "only the arrows with text");
    assert!(changed.iter().all(|arrow| arrow.font == 2));
    assert!(
        workspace
            .set_arrow_font(all, PageFont::Mono)
            .unwrap()
            .is_empty()
    );

    assert!(workspace.undo().unwrap());
    let elements = workspace.elements().unwrap();
    let again = elements.iter().find(|element| element.id == arrow.id);
    assert_eq!(again.unwrap().font, 0);
}
