//! Integration tests: two computers holding the same workspace exchange
//! sealed packets, through the public API only, the way the transport
//! does (ADR 0083).

use std::path::Path;
use std::time::SystemTime;

use atelier_core::{
    BackupFolder, BackupKind, Block, BlockKind, DATABASE_FILE_NAME, KeyVault, MemoryKeyVault,
    OpenedFolder, RecoveryPhrase, SyncMessage, SyncPacketError, Workspace, WorkspaceId,
    open_workspace_folder,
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

/// Sends `from` the changes `to` lacks, sealed and opened as on the
/// network.
fn send_changes(from: &mut Workspace, to: &mut Workspace) {
    let from_keys = from.sync_keys().unwrap().unwrap();
    let to_keys = to.sync_keys().unwrap().unwrap();
    let versions = SyncMessage::Versions(to.sync_versions().unwrap())
        .seal(&to_keys)
        .unwrap();
    let SyncMessage::Versions(known) = SyncMessage::open(&versions, &from_keys).unwrap() else {
        panic!("versions were sent");
    };
    let changes = SyncMessage::Changes(from.changes_for(&known).unwrap())
        .seal(&from_keys)
        .unwrap();
    let SyncMessage::Changes(received) = SyncMessage::open(&changes, &to_keys).unwrap() else {
        panic!("changes were sent");
    };
    to.receive_changes(&received).unwrap();
}

#[test]
fn a_computer_joining_with_the_phrase_gets_the_workspace_whole() {
    let root = tempfile::tempdir().unwrap();
    let mut mac_vault = MemoryKeyVault::default();
    let (mut mac, phrase) = create(&root.path().join("mac"), &mut mac_vault);
    mac.rename_workspace("Garden");
    let journal = mac.create_page("Journal");
    mac.edit_page(journal, |page| page.replace_text(1, 0..0, "Sowed tomatoes"));
    let plans = mac.create_sub_page(journal, 1, "Plans").unwrap();
    mac.save_changes().unwrap();
    let workspace_id = mac.backup_source().unwrap().unwrap().workspace_id();

    // The new computer has only the phrase: it proves the key with the
    // sync keys, then learns the id from the Mac.
    let mut linux_vault = MemoryKeyVault::default();
    let OpenedFolder::New(new) =
        open_workspace_folder(&root.path().join("linux"), &mut linux_vault).unwrap()
    else {
        panic!("the new computer's folder is empty");
    };
    let mut joining = new.join(&phrase).unwrap();
    let about = SyncMessage::About(workspace_id)
        .seal(&mac.sync_keys().unwrap().unwrap())
        .unwrap();
    let SyncMessage::About(told_id) = SyncMessage::open(&about, &joining.sync_keys()).unwrap()
    else {
        panic!("the Mac told its workspace");
    };
    let mut linux = joining.create(told_id, &mut linux_vault).unwrap();
    assert!(linux.is_waiting_for_its_pages().unwrap());

    send_changes(&mut mac, &mut linux);
    assert!(!linux.is_waiting_for_its_pages().unwrap());
    send_changes(&mut linux, &mut mac);
    send_changes(&mut mac, &mut linux);

    for workspace in [&mut mac, &mut linux] {
        assert_eq!(workspace.name(), "Garden");
        assert_eq!(workspace.root_documents(), [journal]);
        assert_eq!(
            workspace.open_page(journal).unwrap().blocks[1].text,
            "Sowed tomatoes"
        );
        assert!(workspace.open_page(plans).is_some());
    }
    assert_eq!(mac.sync_versions().unwrap(), linux.sync_versions().unwrap());
    // The new computer keeps the key: it opens without the phrase.
    drop(linux);
    assert!(matches!(
        open_workspace_folder(&root.path().join("linux"), &mut linux_vault).unwrap(),
        OpenedFolder::Unlocked(_)
    ));
}

#[test]
fn a_joined_workspace_still_waits_for_its_pages_after_a_restart() {
    let root = tempfile::tempdir().unwrap();
    let mut vault = MemoryKeyVault::default();
    let (_, phrase) = create(&root.path().join("mac"), &mut vault);
    let folder = root.path().join("linux");
    let OpenedFolder::New(new) = open_workspace_folder(&folder, &mut vault).unwrap() else {
        panic!("empty folder");
    };
    drop(
        new.join(&phrase)
            .unwrap()
            .create(WorkspaceId::new(), &mut vault)
            .unwrap(),
    );

    let OpenedFolder::Unlocked(linux) = open_workspace_folder(&folder, &mut vault).unwrap() else {
        panic!("the key is kept");
    };
    assert!(linux.is_waiting_for_its_pages().unwrap());
    assert_eq!(linux.document_count(), 0);
}

#[test]
fn a_folder_with_pages_cant_join() {
    let root = tempfile::tempdir().unwrap();
    let mut vault = MemoryKeyVault::default();
    let (_, phrase) = create(&root.path().join("mac"), &mut vault);
    let folder = root.path().join("old");
    std::fs::create_dir_all(&folder).unwrap();
    // A database saved before encryption: plain, so the folder is "new".
    drop(atelier_core::SqlitePageStore::open(&folder.join(DATABASE_FILE_NAME)).unwrap());
    let OpenedFolder::New(new) = open_workspace_folder(&folder, &mut vault).unwrap() else {
        panic!("a plain database opens as new");
    };
    assert!(new.join(&phrase).is_err());
}

#[test]
fn the_sync_keys_dont_depend_on_the_workspace_id() {
    let root = tempfile::tempdir().unwrap();
    let mut vault = MemoryKeyVault::default();
    let (mac, phrase) = create(&root.path().join("mac"), &mut vault);
    let OpenedFolder::New(new) =
        open_workspace_folder(&root.path().join("linux"), &mut vault).unwrap()
    else {
        panic!("empty folder");
    };
    let joining = new.join(&phrase).unwrap();
    let packet = SyncMessage::About(WorkspaceId::new())
        .seal(&mac.sync_keys().unwrap().unwrap())
        .unwrap();
    assert!(SyncMessage::open(&packet, &joining.sync_keys()).is_ok());
}

#[test]
fn giving_up_joining_leaves_the_folder_ready_for_a_new_workspace() {
    let root = tempfile::tempdir().unwrap();
    let mut vault = MemoryKeyVault::default();
    let (_, phrase) = create(&root.path().join("mac"), &mut vault);
    let folder = root.path().join("linux");
    let OpenedFolder::New(new) = open_workspace_folder(&folder, &mut vault).unwrap() else {
        panic!("empty folder");
    };
    let mut new = new.join(&phrase).unwrap().give_up().unwrap();
    assert_ne!(new.phrase().to_text(), phrase.to_text());
    let workspace = new.create(&mut vault).unwrap();
    assert!(!workspace.is_waiting_for_its_pages().unwrap());
}

/// A PNG small enough for a test: only its header is checked.
const PHOTO: &[u8] = b"\x89PNG\r\n\x1a\n tomatoes in the greenhouse";

#[test]
fn an_image_reaches_the_other_computer_once_its_page_has() {
    let root = tempfile::tempdir().unwrap();
    let mut vault = MemoryKeyVault::default();
    let (mut mac, phrase) = create(&root.path().join("mac"), &mut vault);
    mac.save_changes().unwrap();
    let mut imac = on_another_computer(&mac, &phrase, root.path(), &root.path().join("imac"));

    let journal = mac.create_page("Journal");
    let photo = mac.add_image(PHOTO.to_vec()).unwrap();
    mac.edit_page(journal, |page| {
        page.blocks
            .push(Block::new(BlockKind::Image { image: photo }, ""));
    });
    send_changes(&mut mac, &mut imac);

    // The page came, not its image: the iMac asks for it.
    let wanted = imac.missing_assets().unwrap();
    assert_eq!(wanted, [photo]);
    let message = SyncMessage::WantAssets(wanted)
        .seal(&imac.sync_keys().unwrap().unwrap())
        .unwrap();
    let SyncMessage::WantAssets(wanted) =
        SyncMessage::open(&message, &mac.sync_keys().unwrap().unwrap()).unwrap()
    else {
        panic!("the iMac asked for assets");
    };
    for pending in mac.assets_for(&wanted) {
        let asset_id = pending.asset_id();
        let bytes = pending.read().unwrap().unwrap();
        let message = SyncMessage::Asset(asset_id, bytes.to_vec())
            .seal(&mac.sync_keys().unwrap().unwrap())
            .unwrap();
        let SyncMessage::Asset(asset_id, bytes) =
            SyncMessage::open(&message, &imac.sync_keys().unwrap().unwrap()).unwrap()
        else {
            panic!("the Mac sent an asset");
        };
        assert!(imac.receive_asset(asset_id, &bytes).unwrap());
    }

    assert_eq!(imac.asset(photo).as_deref(), Some(PHOTO));
    assert!(imac.missing_assets().unwrap().is_empty());
}

#[test]
fn only_an_asset_a_page_uses_and_this_computer_lacks_is_kept() {
    let root = tempfile::tempdir().unwrap();
    let mut vault = MemoryKeyVault::default();
    let (mut mac, _) = create(&root.path().join("mac"), &mut vault);
    let journal = mac.create_page("Journal");
    let photo = mac.add_image(PHOTO.to_vec()).unwrap();
    mac.edit_page(journal, |page| {
        page.blocks
            .push(Block::new(BlockKind::Image { image: photo }, ""));
    });
    mac.save_changes().unwrap();

    // One no page uses: refused.
    let stranger = atelier_core::AssetId::new();
    assert!(!mac.receive_asset(stranger, b"anything").unwrap());
    assert!(mac.asset(stranger).is_none());
    // One already here: kept as it was.
    assert!(!mac.receive_asset(photo, b"other bytes").unwrap());
    assert_eq!(mac.asset(photo).as_deref(), Some(PHOTO));
    // Only what pages use is given to another device.
    assert_eq!(mac.assets_for(&[photo, stranger]).len(), 1);
}

#[test]
fn the_list_of_devices_reaches_every_computer() {
    let root = tempfile::tempdir().unwrap();
    let mut vault = MemoryKeyVault::default();
    let (mut mac, phrase) = create(&root.path().join("mac"), &mut vault);
    mac.save_changes().unwrap();
    let mut imac = on_another_computer(&mac, &phrase, root.path(), &root.path().join("imac"));
    let mac_id = atelier_core::SyncDeviceId([1; 32]);
    let imac_id = atelier_core::SyncDeviceId([2; 32]);

    assert!(mac.name_sync_device(mac_id, "  MacBook ").unwrap());
    assert!(
        !mac.name_sync_device(mac_id, "MacBook").unwrap(),
        "already so"
    );
    assert!(imac.name_sync_device(imac_id, "iMac").unwrap());
    send_changes(&mut mac, &mut imac);
    send_changes(&mut imac, &mut mac);

    let names = |workspace: &Workspace| -> Vec<(String, bool)> {
        workspace
            .sync_devices()
            .unwrap()
            .into_iter()
            .map(|device| (device.name, device.removed))
            .collect()
    };
    assert_eq!(
        names(&mac),
        [("iMac".to_string(), false), ("MacBook".to_string(), false)]
    );
    assert_eq!(names(&imac), names(&mac));

    // When the iMac was last connected stays on the Mac only.
    mac.sync_device_seen(imac_id, 1_800_000_000).unwrap();
    send_changes(&mut mac, &mut imac);
    let last_seen = |workspace: &Workspace, id| {
        workspace
            .sync_devices()
            .unwrap()
            .into_iter()
            .find(|device| device.id == id)
            .and_then(|device| device.last_seen)
    };
    assert_eq!(last_seen(&mac, imac_id), Some(1_800_000_000));
    assert_eq!(last_seen(&imac, imac_id), None);

    // Removed on the Mac: the iMac learns it too.
    mac.remove_sync_device(imac_id).unwrap();
    send_changes(&mut mac, &mut imac);
    assert!(imac.is_sync_device_removed(imac_id).unwrap());
    assert!(!imac.is_sync_device_removed(mac_id).unwrap());
}

#[test]
fn a_removed_device_takes_a_new_identity_for_its_own_workspace_only() {
    let folder = tempfile::tempdir().unwrap();
    let mut vault = MemoryKeyVault::default();
    let (workspace, _) = create(folder.path(), &mut vault);
    let (workspace_id, _) = workspace.key_to_give().unwrap().unwrap();
    let before = vault.device_sync_secret(workspace_id).unwrap();

    assert!(
        !workspace
            .rejoin_sync(WorkspaceId::new(), &mut vault)
            .unwrap()
    );
    let kept = vault.device_sync_secret(workspace_id).unwrap();
    assert_eq!(kept.as_bytes(), before.as_bytes());

    assert!(workspace.rejoin_sync(workspace_id, &mut vault).unwrap());
    let renewed = vault.device_sync_secret(workspace_id).unwrap();
    assert_ne!(renewed.as_bytes(), before.as_bytes());
}
