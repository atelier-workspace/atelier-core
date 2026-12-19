//! The FFI layer used the way the iPad app uses it, on the Mac: make the
//! sample workspace, list its tree, open a board, draw, drag a shape with
//! the ink written on it, undo, redo, and find everything again after
//! reopening.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use atelier_core::{
    CanvasPoint, ElementId, OptionColor, Stroke, StrokeColor, StrokePoint, StrokeTool,
};
use atelier_ffi::stroke_bytes::{FRONT_LAYER, read_strokes, write_strokes};
use atelier_ffi::{AtelierWorkspace, BoardElement, DocumentTag, ElementTag, FfiError, SecretStore};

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

    let phrase = workspace.new_recovery_phrase().unwrap().unwrap();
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
    let reopened = AtelierWorkspace::open(path, secrets).unwrap();
    assert_eq!(reopened.new_recovery_phrase().unwrap(), None);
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
        AtelierWorkspace::open(path, other_device),
        Err(FfiError::Locked)
    ));
}
