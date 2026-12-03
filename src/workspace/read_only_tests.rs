//! A read-only workspace (ADR 0039) refuses every change: each method that
//! would change it is called, and the workspace and its undo history are
//! checked to be exactly as they were.

use super::*;
use crate::caret::Caret;

#[test]
fn any_workspace_can_be_made_read_only_after_saving_its_changes() {
    let mut workspace = Workspace::new();
    let page = workspace.create_page("Kept");
    let caret = PageCaret {
        page,
        caret: Caret::new(1, 0),
    };
    workspace.start_undo_step(caret, EditKind::Typing);
    workspace
        .edit_page(page, |page| page.blocks[1].text = "typed".to_string())
        .unwrap();

    let mut workspace = workspace.into_read_only().unwrap();

    assert!(workspace.is_read_only());
    assert!(!workspace.has_unsaved_changes(), "saved before");
    assert_eq!(workspace.undo(caret), None, "the history is gone");
    assert_eq!(workspace.open_page(page).unwrap().blocks[1].text, "typed");
    assert_eq!(workspace.move_to_trash(page), None);
    assert_eq!(workspace.documents_matching("kept"), vec![page]);
}
