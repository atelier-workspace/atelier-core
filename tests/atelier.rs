//! Integration tests: an atelier and its keyring on one device, through the
//! public API only (ADR 0106).

use std::path::Path;
use std::time::SystemTime;

use atelier_core::{
    Atelier, BackupFolder, BackupKind, DATABASE_FILE_NAME, KEYS_FILE_NAME, KeyVault, KeysFile,
    MemoryKeyVault, NewAtelier, OpenedAtelier, OpenedFolder, RecoveryPhrase, Workspace,
    WorkspaceId, open_atelier, open_workspace_folder,
};

fn new_atelier(data: &Path, vault: &mut dyn KeyVault) -> NewAtelier {
    match open_atelier(data, vault).unwrap() {
        OpenedAtelier::New(new) => new,
        other => panic!("expected no atelier, got {other:?}"),
    }
}

fn ready(data: &Path, vault: &mut dyn KeyVault) -> Atelier {
    match open_atelier(data, vault).unwrap() {
        OpenedAtelier::Ready(atelier) => atelier,
        other => panic!("expected an atelier, got {other:?}"),
    }
}

fn opened(atelier: &Atelier, id: WorkspaceId, vault: &mut dyn KeyVault) -> Workspace {
    match atelier.open_workspace(id, vault).unwrap() {
        OpenedFolder::Unlocked(workspace) => workspace,
        other => panic!("expected an open workspace, got {other:?}"),
    }
}

/// A workspace made before ateliers, called `name`: its id and its phrase.
fn workspace_of_before(
    data: &Path,
    name: &str,
    vault: &mut dyn KeyVault,
) -> (WorkspaceId, RecoveryPhrase) {
    let folder = data
        .join("workspaces")
        .join(WorkspaceId::new().0.to_string());
    let OpenedFolder::New(mut new) = open_workspace_folder(&folder, vault).unwrap() else {
        panic!("an empty folder is new");
    };
    let mut workspace = new.create(vault).unwrap();
    workspace.create_page("Kept");
    workspace.rename_workspace(name);
    workspace.save_changes().unwrap();
    let (id, _) = workspace.key_to_give().unwrap().unwrap();
    let phrase = RecoveryPhrase::parse(&new.phrase().to_text()).unwrap();
    (id, phrase)
}

#[test]
fn an_atelier_opens_its_workspaces_with_one_key_on_the_device() {
    let data = tempfile::tempdir().unwrap();
    let mut vault = MemoryKeyVault::default();
    let mut atelier = new_atelier(data.path(), &mut vault)
        .create(&mut vault)
        .unwrap();
    let first = atelier.create_workspace("Home").unwrap();
    let (first_id, first_key) = first.key_to_give().unwrap().unwrap();
    let second = atelier.create_workspace("Work").unwrap();
    let (second_id, second_key) = second.key_to_give().unwrap().unwrap();
    assert_ne!(first_key.as_bytes(), second_key.as_bytes());
    drop((first, second, atelier));

    let atelier = ready(data.path(), &mut vault);

    let names: Vec<(WorkspaceId, String)> = atelier
        .workspaces()
        .unwrap()
        .into_iter()
        .map(|workspace| (workspace.id, workspace.name))
        .collect();
    assert_eq!(
        names,
        [(first_id, "Home".into()), (second_id, "Work".into())]
    );
    assert_eq!(opened(&atelier, second_id, &mut vault).name(), "Work");
    assert!(vault.load(atelier.id()).unwrap().is_some());
    assert!(vault.load(first_id).unwrap().is_none());
    assert!(vault.load(second_id).unwrap().is_none());
}

#[test]
fn workspaces_made_before_ateliers_join_with_their_pages_and_keys() {
    let data = tempfile::tempdir().unwrap();
    let mut vault = MemoryKeyVault::default();
    let (id, own_phrase) = workspace_of_before(data.path(), "Old notes", &mut vault);
    let key = vault.load(id).unwrap().unwrap();

    let mut new = new_atelier(data.path(), &mut vault);
    assert!(new.has_workspaces());
    let atelier_phrase = RecoveryPhrase::parse(&new.phrase().to_text()).unwrap();
    let atelier = new.create(&mut vault).unwrap();

    let listed = atelier.workspaces().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!((listed[0].id, listed[0].name.as_str()), (id, "Old notes"));
    assert_eq!(listed[0].key.as_ref().unwrap().as_bytes(), key.as_bytes());
    // Without the old entry of the keychain: the keyring gives the key.
    vault.forget(id).unwrap();
    assert_eq!(opened(&atelier, id, &mut vault).document_count(), 1);

    let keys = std::fs::read(atelier.folder_of(id).unwrap().join(KEYS_FILE_NAME)).unwrap();
    let keys = KeysFile::decode(&keys).unwrap();
    for phrase in [own_phrase, atelier_phrase] {
        assert_eq!(keys.key_from(&phrase).unwrap().as_bytes(), key.as_bytes());
    }
}

#[test]
fn the_phrase_opens_the_atelier_on_a_device_without_its_key() {
    let data = tempfile::tempdir().unwrap();
    let mut vault = MemoryKeyVault::default();
    let mut new = new_atelier(data.path(), &mut vault);
    let phrase = RecoveryPhrase::parse(&new.phrase().to_text()).unwrap();
    let mut atelier = new.create(&mut vault).unwrap();
    let id = atelier
        .create_workspace("Home")
        .unwrap()
        .key_to_give()
        .unwrap()
        .unwrap()
        .0;
    drop(atelier);

    let mut other_vault = MemoryKeyVault::default();
    let OpenedAtelier::Locked(mut locked) = open_atelier(data.path(), &mut other_vault).unwrap()
    else {
        panic!("the key isn't there");
    };
    assert!(
        locked
            .unlock(&RecoveryPhrase::generate().unwrap(), &mut other_vault)
            .is_err()
    );
    let atelier = locked.unlock(&phrase, &mut other_vault).unwrap();

    assert_eq!(opened(&atelier, id, &mut other_vault).name(), "Home");
}

#[test]
fn a_lost_keyring_finds_its_workspaces_again() {
    let data = tempfile::tempdir().unwrap();
    let mut vault = MemoryKeyVault::default();
    let mut atelier = new_atelier(data.path(), &mut vault)
        .create(&mut vault)
        .unwrap();
    let workspace = atelier.create_workspace("Home").unwrap();
    let id = workspace.key_to_give().unwrap().unwrap().0;
    drop((workspace, atelier));
    std::fs::remove_file(data.path().join("atelier/workspace.db")).unwrap();

    let atelier = ready(data.path(), &mut vault);

    assert_eq!(atelier.workspaces().unwrap()[0].name, "Home");
    assert_eq!(opened(&atelier, id, &mut vault).name(), "Home");
}

#[test]
fn the_phrase_can_be_shown_again_and_checked() {
    let data = tempfile::tempdir().unwrap();
    let mut vault = MemoryKeyVault::default();
    let mut new = new_atelier(data.path(), &mut vault);
    let words = new.phrase().to_text();
    drop(new.create(&mut vault).unwrap());

    let atelier = ready(data.path(), &mut vault);

    let shown = atelier.phrase().unwrap().unwrap();
    assert_eq!(*shown.to_text(), *words);
    assert!(atelier.is_phrase(&shown).unwrap());
    assert!(
        !atelier
            .is_phrase(&RecoveryPhrase::generate().unwrap())
            .unwrap()
    );
}

#[test]
fn a_renamed_workspace_is_renamed_in_the_keyring() {
    let data = tempfile::tempdir().unwrap();
    let mut vault = MemoryKeyVault::default();
    let mut atelier = new_atelier(data.path(), &mut vault)
        .create(&mut vault)
        .unwrap();
    let workspace = atelier.create_workspace("Home").unwrap();
    let id = workspace.key_to_give().unwrap().unwrap().0;

    atelier.name_workspace(id, "House").unwrap();
    // One the atelier doesn't have is left alone.
    atelier
        .name_workspace(WorkspaceId::new(), "Nobody")
        .unwrap();

    let listed = atelier.workspaces().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name, "House");
}

#[test]
fn a_backup_opens_on_another_computer_with_the_phrase_of_the_atelier() {
    let data = tempfile::tempdir().unwrap();
    let mut vault = MemoryKeyVault::default();
    let mut new = new_atelier(data.path(), &mut vault);
    let phrase = RecoveryPhrase::parse(&new.phrase().to_text()).unwrap();
    let mut atelier = new.create(&mut vault).unwrap();
    let workspace = atelier.create_workspace("Home").unwrap();
    let backups = data.path().join("backups");
    let backup = BackupFolder::new(&backups)
        .back_up(
            &workspace.backup_source().unwrap().unwrap(),
            BackupKind::Regular,
            SystemTime::now(),
        )
        .unwrap();

    // Every device is lost: only the backups' folder is left.
    let elsewhere = tempfile::tempdir().unwrap();
    std::fs::copy(backup.path(), elsewhere.path().join(DATABASE_FILE_NAME)).unwrap();
    std::fs::copy(
        backups.join(KEYS_FILE_NAME),
        elsewhere.path().join(KEYS_FILE_NAME),
    )
    .unwrap();
    let mut other_vault = MemoryKeyVault::default();
    let OpenedFolder::Locked(mut locked) =
        open_workspace_folder(elsewhere.path(), &mut other_vault).unwrap()
    else {
        panic!("the key isn't there");
    };

    let restored = locked.unlock(&phrase, &mut other_vault).unwrap();
    assert_eq!(restored.into_ready().unwrap().name(), "Home");
}
