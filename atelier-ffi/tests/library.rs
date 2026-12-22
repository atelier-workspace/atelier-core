//! The workspaces of the iPad, as the app handles them: made from a draft,
//! named, listed and taken off.

mod support;

use atelier_ffi::{WorkspaceDraft, remove_workspace, workspace_at, workspaces_under};
use support::MemorySecrets;

#[test]
fn nothing_is_written_before_the_draft_is_made_into_a_workspace() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("home").to_string_lossy().into_owned();
    let secrets = MemorySecrets::shared();

    let draft = WorkspaceDraft::new(folder.clone(), secrets.clone()).unwrap();

    assert_eq!(draft.phrase().split(' ').count(), 24);
    assert_eq!(workspace_at(folder, secrets.clone()).unwrap(), None);
    assert!(secrets.accounts().is_empty());
}

#[test]
fn a_made_workspace_is_named_listed_and_removed() {
    let root = tempfile::tempdir().unwrap();
    let under = root.path().to_string_lossy().into_owned();
    let folder = root.path().join("home").to_string_lossy().into_owned();
    let secrets = MemorySecrets::shared();
    let draft = WorkspaceDraft::new(folder.clone(), secrets.clone()).unwrap();

    let workspace = draft.create(false).unwrap();
    assert!(workspace.tree().unwrap().is_empty());
    assert_eq!(workspace.name().unwrap(), "");
    workspace.rename("  Home ".to_string()).unwrap();
    assert_eq!(workspace.name().unwrap(), "Home");
    assert!(draft.create(false).is_err());
    drop(workspace);

    let listed = workspaces_under(under.clone(), secrets.clone()).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name.as_deref(), Some("Home"));
    assert_eq!(listed[0].has_synced, Some(false));

    remove_workspace(folder, secrets.clone()).unwrap();
    assert!(workspaces_under(under, secrets.clone()).unwrap().is_empty());
    assert!(secrets.accounts().is_empty());
}
