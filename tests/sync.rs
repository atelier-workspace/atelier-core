//! Integration tests: two computers holding the same workspace exchange
//! sealed packets, through the public API only, the way the transport
//! does (ADR 0083).

use std::path::Path;
use std::time::SystemTime;

use atelier_core::{
    BackupFolder, BackupKind, DATABASE_FILE_NAME, KeyVault, MemoryKeyVault, OpenedFolder,
    RecoveryPhrase, SyncMessage, SyncPacketError, Workspace, open_workspace_folder,
};

/// A new workspace in `folder`: returns it with its recovery phrase.
fn create(folder: &Path, vault: &mut dyn KeyVault) -> (Workspace, RecoveryPhrase) {
    match open_workspace_folder(folder, vault).unwrap() {
        OpenedFolder::New(mut new) => {
            let workspace = new.create(vault).unwrap();
            let phrase = RecoveryPhrase::parse(&new.phrase().to_text()).unwrap();
            (workspace, phrase)
        }
        other => panic!("expected a new workspace, got {other:?}"),
    }
}

/// The same workspace on another computer: a backup of `workspace`,
/// opened in `other_folder` with the recovery phrase.
fn on_another_computer(
    workspace: &Workspace,
    phrase: &RecoveryPhrase,
    root: &Path,
    other_folder: &Path,
) -> Workspace {
    let backup = BackupFolder::new(root.join("backups"))
        .back_up(
            &workspace.backup_source().unwrap().unwrap(),
            BackupKind::Regular,
            SystemTime::now(),
        )
        .unwrap();
    std::fs::create_dir_all(other_folder).unwrap();
    std::fs::copy(backup.path(), other_folder.join(DATABASE_FILE_NAME)).unwrap();
    let mut vault = MemoryKeyVault::default();
    let OpenedFolder::Locked(mut locked) = open_workspace_folder(other_folder, &mut vault).unwrap()
    else {
        panic!("the other computer needs the phrase");
    };
    locked
        .unlock(phrase, &mut vault)
        .unwrap()
        .into_ready()
        .unwrap()
}

#[test]
fn two_computers_with_the_same_phrase_exchange_sealed_changes() {
    let root = tempfile::tempdir().unwrap();
    let mut vault = MemoryKeyVault::default();
    let (mut mac, phrase) = create(&root.path().join("mac"), &mut vault);
    mac.save_changes().unwrap();
    let mut imac = on_another_computer(&mac, &phrase, root.path(), &root.path().join("imac"));

    let journal = mac.create_page("Journal");
    mac.edit_page(journal, |page| page.replace_text(1, 0..0, "Sowed tomatoes"));
    mac.save_changes().unwrap();

    let mac_keys = mac.sync_keys().unwrap().unwrap();
    let imac_keys = imac.sync_keys().unwrap().unwrap();
    let versions = SyncMessage::Versions(imac.sync_versions().unwrap())
        .seal(&imac_keys)
        .unwrap();
    let SyncMessage::Versions(known) = SyncMessage::open(&versions, &mac_keys).unwrap() else {
        panic!("versions were sent");
    };
    let changes = SyncMessage::Changes(mac.changes_for(&known).unwrap())
        .seal(&mac_keys)
        .unwrap();
    let SyncMessage::Changes(received) = SyncMessage::open(&changes, &imac_keys).unwrap() else {
        panic!("changes were sent");
    };
    imac.receive_changes(&received).unwrap();

    assert_eq!(
        imac.open_page(journal).unwrap().blocks[1].text,
        "Sowed tomatoes"
    );
}

#[test]
fn another_workspace_cant_read_the_packets() {
    let root = tempfile::tempdir().unwrap();
    let mut vault = MemoryKeyVault::default();
    let (garden, _) = create(&root.path().join("garden"), &mut vault);
    let (kitchen, _) = create(&root.path().join("kitchen"), &mut vault);
    let packet = SyncMessage::Versions(garden.sync_versions().unwrap())
        .seal(&garden.sync_keys().unwrap().unwrap())
        .unwrap();

    assert_eq!(
        SyncMessage::open(&packet, &kitchen.sync_keys().unwrap().unwrap()),
        Err(SyncPacketError::NotThisWorkspace)
    );
}
