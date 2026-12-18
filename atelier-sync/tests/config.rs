//! The configuration the app starts the sync with, read from an opened
//! workspace and this device's keychain.

use atelier_core::{
    KeyVault, MemoryKeyVault, OpenedFolder, SqlitePageStore, Workspace, open_workspace_folder,
};
use atelier_sync::{SyncConfig, SyncRole, SyncService};

fn new_workspace(folder: &std::path::Path, vault: &mut dyn KeyVault) -> Workspace {
    match open_workspace_folder(folder, vault).unwrap() {
        OpenedFolder::New(mut new) => new.create(vault).unwrap(),
        other => panic!("expected a new workspace, got {other:?}"),
    }
}

#[test]
fn a_device_keeps_its_id_from_one_start_to_the_next() {
    let root = tempfile::tempdir().unwrap();
    let mut vault = MemoryKeyVault::default();
    let workspace = new_workspace(&root.path().join("garden"), &mut vault);

    let first = SyncService::start(
        SyncConfig::for_workspace(&workspace, &mut vault, false)
            .unwrap()
            .unwrap(),
    )
    .unwrap()
    .device();
    let second = SyncService::start(
        SyncConfig::for_workspace(&workspace, &mut vault, false)
            .unwrap()
            .unwrap(),
    )
    .unwrap()
    .device();

    assert_eq!(first, second);
}

#[test]
fn a_device_has_another_id_in_another_workspace() {
    let root = tempfile::tempdir().unwrap();
    let mut vault = MemoryKeyVault::default();
    let garden = new_workspace(&root.path().join("garden"), &mut vault);
    let kitchen = new_workspace(&root.path().join("kitchen"), &mut vault);
    let device_in = |workspace: &Workspace, vault: &mut MemoryKeyVault| {
        SyncService::start(
            SyncConfig::for_workspace(workspace, vault, false)
                .unwrap()
                .unwrap(),
        )
        .unwrap()
        .device()
    };

    assert_ne!(
        device_in(&garden, &mut vault),
        device_in(&kitchen, &mut vault)
    );
}

#[test]
fn a_workspace_in_memory_doesnt_sync() {
    let workspace = Workspace::open(SqlitePageStore::open_in_memory().unwrap()).unwrap();
    assert!(
        SyncConfig::for_workspace(&workspace, &mut MemoryKeyVault::default(), false)
            .unwrap()
            .is_none()
    );
}

#[test]
fn each_config_says_what_the_device_does() {
    let root = tempfile::tempdir().unwrap();
    let mut vault = MemoryKeyVault::default();
    let workspace = new_workspace(&root.path().join("garden"), &mut vault);
    let member = SyncConfig::for_workspace(&workspace, &mut vault, false)
        .unwrap()
        .unwrap();
    let workspace_id = workspace.backup_source().unwrap().unwrap().workspace_id();
    assert_eq!(member.role, SyncRole::Member(workspace_id));

    let phrase = atelier_core::RecoveryPhrase::generate().unwrap();
    let OpenedFolder::New(new) =
        open_workspace_folder(&root.path().join("new"), &mut vault).unwrap()
    else {
        panic!("empty folder");
    };
    let joining = new.join(&phrase).unwrap();
    let config = SyncConfig::for_joining(&joining, false).unwrap();
    assert_eq!(config.role, SyncRole::Joining);
}
