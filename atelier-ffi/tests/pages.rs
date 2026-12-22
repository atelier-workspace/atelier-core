//! Pages read through the FFI layer as the iPad app reads them.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use atelier_ffi::{AtelierWorkspace, DocumentTag, FfiError, SecretStore};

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

/// The sample workspace in a new temporary folder.
fn sample() -> (tempfile::TempDir, Arc<AtelierWorkspace>) {
    let folder = tempfile::tempdir().unwrap();
    let path = folder
        .path()
        .join("Workspace")
        .to_string_lossy()
        .to_string();
    let secrets = Arc::new(MemorySecrets::default());
    let workspace = AtelierWorkspace::open_sample(path, secrets).unwrap();
    (folder, workspace)
}

/// The id of the first document of the tree called `title`.
fn document(workspace: &AtelierWorkspace, title: &str) -> String {
    workspace
        .tree()
        .unwrap()
        .into_iter()
        .find(|entry| entry.title == title)
        .unwrap_or_else(|| panic!("no document {title:?}"))
        .id
}

#[test]
fn a_page_is_read_by_its_id_and_reading_it_changes_nothing() {
    let (_folder, workspace) = sample();
    let read_me = document(&workspace, "Read me");
    let tree_before = workspace.tree().unwrap().len();
    let undo_before = workspace.undo_state().unwrap();

    let first = workspace.page(read_me.clone()).unwrap();
    let second = workspace.page(read_me.clone()).unwrap();

    assert_eq!(
        (first.id.as_str(), first.title.as_str()),
        (&*read_me, "Read me")
    );
    assert_eq!(first.blocks.len(), 2);
    assert_eq!(first.blocks, second.blocks);
    assert_eq!(workspace.tree().unwrap().len(), tree_before);
    let undo_after = workspace.undo_state().unwrap();
    assert_eq!(
        (undo_after.can_undo, undo_after.can_redo),
        (undo_before.can_undo, undo_before.can_redo)
    );
}

#[test]
fn only_a_page_can_be_read_as_one() {
    let (_folder, workspace) = sample();
    for entry in workspace.tree().unwrap() {
        if entry.kind != DocumentTag::Page {
            assert!(matches!(
                workspace.page(entry.id),
                Err(FfiError::Unsupported { .. })
            ));
        }
    }
    assert!(matches!(
        workspace.page(uuid::Uuid::new_v4().to_string()),
        Err(FfiError::Store { .. })
    ));
    assert!(matches!(
        workspace.page("not an id".to_string()),
        Err(FfiError::Unsupported { .. })
    ));
}

#[test]
fn an_asset_that_is_not_there_reads_as_nothing() {
    let (_folder, workspace) = sample();
    assert_eq!(
        workspace.asset(uuid::Uuid::new_v4().to_string()).unwrap(),
        None
    );
    assert!(workspace.asset("not an id".to_string()).is_err());
}
