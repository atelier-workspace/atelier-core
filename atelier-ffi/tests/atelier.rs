//! An atelier made on the iPad, as the app handles it: drafted, made, opened
//! again on the workspace used last.

mod support;

use atelier_ffi::{AtelierDraft, AtelierWorkspace, FfiError};
use support::MemorySecrets;

#[test]
fn nothing_is_written_before_the_draft_is_made_into_an_atelier() {
    let data = tempfile::tempdir().unwrap();
    let folder = data.path().to_string_lossy().into_owned();
    let secrets = MemorySecrets::shared();

    let draft = AtelierDraft::new(folder.clone(), secrets.clone()).unwrap();

    assert_eq!(draft.phrase().split(' ').count(), 24);
    assert!(!draft.has_workspaces());
    assert!(secrets.accounts().is_empty());
    // Until it is dropped, the draft keeps the folder for itself.
    drop(draft);
    assert!(matches!(
        AtelierWorkspace::open(folder, None, secrets),
        Err(FfiError::NoAtelier)
    ));
}

#[test]
fn an_atelier_opens_again_on_the_workspace_used_last() {
    let data = tempfile::tempdir().unwrap();
    let folder = data.path().to_string_lossy().into_owned();
    let secrets = MemorySecrets::shared();
    let draft = AtelierDraft::new(folder.clone(), secrets.clone()).unwrap();
    let atelier = draft.create(Some("Home".to_string()), false).unwrap();
    assert!(draft.create(None, false).is_err());
    let home = atelier.open_workspace_id().unwrap();

    let work = atelier.create_workspace("Work".to_string()).unwrap();
    atelier.rename("  Studio ".to_string()).unwrap();
    assert_eq!(atelier.open_workspace_id().unwrap(), Some(work));
    drop(atelier);

    // Only the atelier's key and this device's own secrets are kept.
    assert!(secrets.accounts().len() <= 3, "{:?}", secrets.accounts());
    let atelier = AtelierWorkspace::open(folder, home.clone(), secrets).unwrap();
    assert_eq!(atelier.open_workspace_id().unwrap(), home);
    let names: Vec<String> = atelier
        .workspaces()
        .unwrap()
        .into_iter()
        .map(|workspace| workspace.name)
        .collect();
    assert_eq!(names, ["Home", "Studio"]);
}
