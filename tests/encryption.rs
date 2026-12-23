//! Integration tests: encrypted workspace folders, through the public API
//! only, the way the app opens them (ADR 0007).

use std::path::Path;

use atelier_core::{
    DATABASE_FILE_NAME, DevicePeerId, DeviceSyncSecret, DocumentId, KEYS_FILE_NAME, KeyError,
    KeyVault, KeysFile, LockReason, MemoryKeyVault, OpenedFolder, RecoveryPhrase, SqlitePageStore,
    StoreError, Workspace, WorkspaceId, WorkspaceKey, open_workspace_folder,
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

/// Writes a page titled `title` and saves; returns its id.
fn write_page(workspace: &mut Workspace, title: &str) -> DocumentId {
    let page_id = workspace.create_page(title);
    workspace.edit_page(page_id, |page| {
        page.blocks[1].text = format!("{title}, the content");
    });
    workspace.save_changes().unwrap();
    page_id
}

/// Copies the files of a workspace folder (not the lock), like a backup
/// copied to another computer.
fn copy_folder(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for name in [DATABASE_FILE_NAME, KEYS_FILE_NAME] {
        std::fs::copy(from.join(name), to.join(name)).unwrap();
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[test]
fn a_new_workspace_is_encrypted_and_opens_again_on_this_computer() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("workspace");
    let mut vault = MemoryKeyVault::default();
    let page_id = {
        let (mut workspace, phrase) = create(&folder, &mut vault);
        assert_eq!(workspace.document_count(), 0);
        assert_eq!(phrase.words().len(), 24);
        write_page(&mut workspace, "Secret Kyoto plans")
    };

    for name in [DATABASE_FILE_NAME, KEYS_FILE_NAME] {
        let bytes = std::fs::read(folder.join(name)).unwrap();
        assert!(!contains(&bytes, b"Kyoto"), "{name} holds no readable text");
        assert!(
            !bytes.starts_with(b"SQLite format 3"),
            "{name} isn't plain SQLite"
        );
    }

    match open_workspace_folder(&folder, &mut vault).unwrap() {
        OpenedFolder::Unlocked(workspace) => {
            assert_eq!(workspace.info(page_id).unwrap().title, "Secret Kyoto plans");
        }
        other => panic!("this computer has the key: {other:?}"),
    }
}

#[test]
fn a_copy_on_another_computer_opens_with_the_phrase_only() {
    let root = tempfile::tempdir().unwrap();
    let original = root.path().join("original");
    let copy = root.path().join("copy");
    let mut this_computer = MemoryKeyVault::default();
    let (page_id, phrase_text) = {
        let (mut workspace, phrase) = create(&original, &mut this_computer);
        let page_id = write_page(&mut workspace, "Travel");
        (page_id, phrase.to_text().to_string())
    };
    copy_folder(&original, &copy);

    let mut other_computer = MemoryKeyVault::default();
    let OpenedFolder::Locked(mut locked) =
        open_workspace_folder(&copy, &mut other_computer).unwrap()
    else {
        panic!("the other computer doesn't have the key");
    };
    assert_eq!(locked.reason(), &LockReason::KeyNotOnThisComputer);

    // A wrong phrase: refused, and the folder can be tried again.
    let wrong = RecoveryPhrase::generate().unwrap();
    assert_eq!(
        locked.unlock(&wrong, &mut other_computer).err(),
        Some(StoreError::Key(KeyError::WrongPhrase))
    );
    let phrase = RecoveryPhrase::parse(&phrase_text).unwrap();
    let mut workspace = locked
        .unlock(&phrase, &mut other_computer)
        .unwrap()
        .into_ready()
        .unwrap();
    assert_eq!(
        workspace.open_page(page_id).unwrap().blocks[1].text,
        "Travel, the content"
    );
    drop(workspace);

    // The other computer now keeps the key: no phrase next time.
    assert!(matches!(
        open_workspace_folder(&copy, &mut other_computer).unwrap(),
        OpenedFolder::Unlocked(_)
    ));
}

#[test]
fn a_workspace_saved_before_encryption_is_encrypted_without_losing_anything() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("workspace");
    std::fs::create_dir_all(&folder).unwrap();
    let (parent, child) = {
        let mut workspace =
            Workspace::open(SqlitePageStore::open(&folder.join(DATABASE_FILE_NAME)).unwrap())
                .unwrap();
        let parent = write_page(&mut workspace, "Plain notes");
        let child = workspace.create_sub_page(parent, 1, "Plain child").unwrap();
        workspace.save_changes().unwrap();
        (parent, child)
    };

    let mut vault = MemoryKeyVault::default();
    let (mut workspace, _phrase) = create(&folder, &mut vault);
    assert_eq!(workspace.info(parent).unwrap().children, [child]);
    assert_eq!(
        workspace.open_page(parent).unwrap().blocks[1].text,
        "Plain notes, the content",
        "the content survived"
    );
    assert_eq!(workspace.validate(), Ok(()));
    drop(workspace);

    let bytes = std::fs::read(folder.join(DATABASE_FILE_NAME)).unwrap();
    assert!(!contains(&bytes, b"Plain"));
    assert!(matches!(
        open_workspace_folder(&folder, &mut vault).unwrap(),
        OpenedFolder::Unlocked(_)
    ));
}

#[test]
fn a_lost_keys_file_is_made_again_from_the_phrase() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("workspace");
    let (page_id, phrase_text) = {
        let (mut workspace, phrase) = create(&folder, &mut MemoryKeyVault::default());
        (
            write_page(&mut workspace, "Precious"),
            phrase.to_text().to_string(),
        )
    };
    let database_before = std::fs::read(folder.join(DATABASE_FILE_NAME)).unwrap();
    std::fs::remove_file(folder.join(KEYS_FILE_NAME)).unwrap();

    // Another computer even: no key kept anywhere, only the phrase.
    let mut vault = MemoryKeyVault::default();
    let OpenedFolder::Locked(mut locked) = open_workspace_folder(&folder, &mut vault).unwrap()
    else {
        panic!("the phrase is needed");
    };
    assert_eq!(locked.reason(), &LockReason::KeysFileMissing);
    assert_eq!(
        std::fs::read(folder.join(DATABASE_FILE_NAME)).unwrap(),
        database_before,
        "nothing written before the phrase"
    );
    assert_eq!(
        locked
            .unlock(&RecoveryPhrase::generate().unwrap(), &mut vault)
            .err(),
        Some(StoreError::Key(KeyError::WrongPhrase))
    );
    let phrase = RecoveryPhrase::parse(&phrase_text).unwrap();
    let mut workspace = locked
        .unlock(&phrase, &mut vault)
        .unwrap()
        .into_ready()
        .unwrap();
    assert_eq!(
        workspace.open_page(page_id).unwrap().blocks[1].text,
        "Precious, the content"
    );
    drop(workspace);

    assert!(folder.join(KEYS_FILE_NAME).exists(), "written again");
    assert!(matches!(
        open_workspace_folder(&folder, &mut vault).unwrap(),
        OpenedFolder::Unlocked(_)
    ));
}

#[test]
fn a_missing_database_is_reported_and_nothing_is_created() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("workspace");
    let mut vault = MemoryKeyVault::default();
    let page_id = {
        let (mut workspace, _) = create(&folder, &mut vault);
        write_page(&mut workspace, "Moved away")
    };
    let moved = root.path().join("moved.db");
    std::fs::rename(folder.join(DATABASE_FILE_NAME), &moved).unwrap();

    match open_workspace_folder(&folder, &mut vault).unwrap() {
        OpenedFolder::DatabaseMissing(missing) => {
            assert!(missing.has_key());
            assert_eq!(missing.folder(), folder);
        }
        other => panic!("the database is missing: {other:?}"),
    }
    assert!(!folder.join(DATABASE_FILE_NAME).exists(), "no new database");

    // Put back: everything is there again.
    std::fs::rename(&moved, folder.join(DATABASE_FILE_NAME)).unwrap();
    match open_workspace_folder(&folder, &mut vault).unwrap() {
        OpenedFolder::Unlocked(mut workspace) => {
            assert!(workspace.open_page(page_id).is_some());
        }
        other => panic!("the database is back: {other:?}"),
    }
}

#[test]
fn starting_over_keeps_the_same_phrase() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("workspace");
    let mut vault = MemoryKeyVault::default();
    let phrase_text = {
        let (mut workspace, phrase) = create(&folder, &mut vault);
        write_page(&mut workspace, "Lost");
        phrase.to_text().to_string()
    };
    std::fs::remove_file(folder.join(DATABASE_FILE_NAME)).unwrap();

    let OpenedFolder::DatabaseMissing(mut missing) =
        open_workspace_folder(&folder, &mut vault).unwrap()
    else {
        panic!("the database is missing");
    };
    let workspace = missing.start_over(None, &mut vault).unwrap();
    assert_eq!(workspace.document_count(), 0, "an empty workspace");
    drop(workspace);

    // The same phrase still opens it, on another computer.
    let copy = root.path().join("copy");
    copy_folder(&folder, &copy);
    let mut other_computer = MemoryKeyVault::default();
    let OpenedFolder::Locked(mut locked) =
        open_workspace_folder(&copy, &mut other_computer).unwrap()
    else {
        panic!("the other computer needs the phrase");
    };
    let phrase = RecoveryPhrase::parse(&phrase_text).unwrap();
    assert!(locked.unlock(&phrase, &mut other_computer).is_ok());
}

#[test]
fn starting_over_without_the_key_needs_the_right_phrase() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("workspace");
    let phrase_text = {
        let (_, phrase) = create(&folder, &mut MemoryKeyVault::default());
        phrase.to_text().to_string()
    };
    std::fs::remove_file(folder.join(DATABASE_FILE_NAME)).unwrap();

    let mut vault = MemoryKeyVault::default();
    let OpenedFolder::DatabaseMissing(mut missing) =
        open_workspace_folder(&folder, &mut vault).unwrap()
    else {
        panic!("the database is missing");
    };
    assert!(!missing.has_key());
    assert_eq!(
        missing.start_over(None, &mut vault).err(),
        Some(StoreError::Key(KeyError::WrongPhrase))
    );
    let wrong = RecoveryPhrase::generate().unwrap();
    assert_eq!(
        missing.start_over(Some(&wrong), &mut vault).err(),
        Some(StoreError::Key(KeyError::WrongPhrase))
    );
    let phrase = RecoveryPhrase::parse(&phrase_text).unwrap();
    assert!(missing.start_over(Some(&phrase), &mut vault).is_ok());
}

#[test]
fn another_workspaces_database_is_recognized() {
    let root = tempfile::tempdir().unwrap();
    let first = root.path().join("first");
    let second = root.path().join("second");
    let mut vault = MemoryKeyVault::default();
    drop(create(&first, &mut vault));
    drop(create(&second, &mut vault));
    // The second workspace's pages put into the first folder.
    std::fs::copy(
        second.join(DATABASE_FILE_NAME),
        first.join(DATABASE_FILE_NAME),
    )
    .unwrap();

    assert_eq!(
        open_workspace_folder(&first, &mut vault).err(),
        Some(StoreError::WrongDatabase)
    );
}

#[test]
fn a_damaged_keys_file_is_reported() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("workspace");
    let mut vault = MemoryKeyVault::default();
    drop(create(&folder, &mut vault));
    std::fs::write(folder.join(KEYS_FILE_NAME), b"ATELIER-KEYS\x01\x00garbage").unwrap();
    assert!(matches!(
        open_workspace_folder(&folder, &mut vault).err(),
        Some(StoreError::Key(KeyError::DamagedKeysFile(_)))
    ));
}

#[test]
fn a_kept_key_that_no_longer_opens_falls_back_to_the_phrase() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("workspace");
    let mut vault = MemoryKeyVault::default();
    let phrase_text = {
        let (_, phrase) = create(&folder, &mut vault);
        phrase.to_text().to_string()
    };
    // The keychain holds another key for this workspace id.
    let keys_file = KeysFile::decode(&std::fs::read(folder.join(KEYS_FILE_NAME)).unwrap()).unwrap();
    vault
        .store(keys_file.workspace_id(), &WorkspaceKey::generate().unwrap())
        .unwrap();

    let OpenedFolder::Locked(mut locked) = open_workspace_folder(&folder, &mut vault).unwrap()
    else {
        panic!("the kept key doesn't open the database");
    };
    let phrase = RecoveryPhrase::parse(&phrase_text).unwrap();
    assert!(locked.unlock(&phrase, &mut vault).is_ok());
}

/// A keychain that refuses everything, like one whose access was denied.
struct RefusingVault;

impl KeyVault for RefusingVault {
    fn forget(&mut self, _: WorkspaceId) -> Result<(), KeyError> {
        Err(KeyError::Vault("access denied".to_string()))
    }

    fn load(&self, _: WorkspaceId) -> Result<Option<WorkspaceKey>, KeyError> {
        Err(KeyError::Vault("access denied".to_string()))
    }

    fn store(&mut self, _: WorkspaceId, _: &WorkspaceKey) -> Result<(), KeyError> {
        Err(KeyError::Vault("access denied".to_string()))
    }

    fn load_peer_id(&self, _: WorkspaceId) -> Result<Option<DevicePeerId>, KeyError> {
        Err(KeyError::Vault("access denied".to_string()))
    }

    fn store_peer_id(&mut self, _: WorkspaceId, _: DevicePeerId) -> Result<(), KeyError> {
        Err(KeyError::Vault("access denied".to_string()))
    }

    fn load_sync_secret(&self, _: WorkspaceId) -> Result<Option<DeviceSyncSecret>, KeyError> {
        Err(KeyError::Vault("access denied".to_string()))
    }

    fn store_sync_secret(&mut self, _: WorkspaceId, _: &DeviceSyncSecret) -> Result<(), KeyError> {
        Err(KeyError::Vault("access denied".to_string()))
    }
}

#[test]
fn a_refusing_keychain_stops_creation_but_never_blocks_the_phrase() {
    let root = tempfile::tempdir().unwrap();

    // Creating needs the keychain: otherwise the key would only live in the
    // phrase, and nothing would be written.
    let refused = root.path().join("refused");
    let OpenedFolder::New(mut new) = open_workspace_folder(&refused, &mut RefusingVault).unwrap()
    else {
        panic!("a new folder");
    };
    assert_eq!(
        new.create(&mut RefusingVault).err(),
        Some(StoreError::Key(KeyError::Vault(
            "access denied".to_string()
        )))
    );
    assert!(!refused.join(KEYS_FILE_NAME).exists());
    // The same phrase works once the keychain allows it.
    assert!(new.create(&mut MemoryKeyVault::default()).is_ok());

    // An existing workspace still opens with its phrase.
    let folder = root.path().join("workspace");
    let phrase_text = {
        let (_, phrase) = create(&folder, &mut MemoryKeyVault::default());
        phrase.to_text().to_string()
    };
    let OpenedFolder::Locked(mut locked) =
        open_workspace_folder(&folder, &mut RefusingVault).unwrap()
    else {
        panic!("the keychain gave nothing");
    };
    assert!(matches!(locked.reason(), LockReason::KeychainFailed(_)));
    let phrase = RecoveryPhrase::parse(&phrase_text).unwrap();
    assert!(locked.unlock(&phrase, &mut RefusingVault).is_ok());
}

#[test]
fn a_workspace_open_in_another_app_is_refused_even_while_locked() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("workspace");
    drop(create(&folder, &mut MemoryKeyVault::default()));

    // The first app is waiting for the phrase: the folder is still its own.
    let first = open_workspace_folder(&folder, &mut MemoryKeyVault::default()).unwrap();
    assert!(matches!(first, OpenedFolder::Locked(_)));
    assert!(matches!(
        open_workspace_folder(&folder, &mut MemoryKeyVault::default()).err(),
        Some(StoreError::AlreadyOpen(_))
    ));
    drop(first);
    assert!(open_workspace_folder(&folder, &mut MemoryKeyVault::default()).is_ok());
}

#[test]
fn nothing_is_written_until_the_new_workspace_is_created() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("workspace");
    let mut vault = MemoryKeyVault::default();
    let OpenedFolder::New(new) = open_workspace_folder(&folder, &mut vault).unwrap() else {
        panic!("a new folder");
    };
    let first_phrase = new.phrase().to_text();
    assert!(!folder.join(KEYS_FILE_NAME).exists());
    assert!(!folder.join(DATABASE_FILE_NAME).exists());
    drop(new);

    // Left before the end: the folder is new again, with another phrase.
    let OpenedFolder::New(again) = open_workspace_folder(&folder, &mut vault).unwrap() else {
        panic!("still a new folder");
    };
    assert_ne!(*again.phrase().to_text(), *first_phrase);
}

#[test]
fn a_new_workspace_stays_locked_and_is_created_only_once() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("workspace");
    let mut vault = MemoryKeyVault::default();
    let OpenedFolder::New(mut new) = open_workspace_folder(&folder, &mut vault).unwrap() else {
        panic!("a new folder");
    };
    assert!(matches!(
        open_workspace_folder(&folder, &mut vault),
        Err(StoreError::AlreadyOpen(_))
    ));
    let workspace = new.create(&mut vault).unwrap();
    assert!(new.create(&mut vault).is_err());
    drop(workspace);
}

/// The workspace in `folder`, opened with the key `vault` keeps.
fn reopen(folder: &Path, vault: &mut dyn KeyVault) -> Workspace {
    match open_workspace_folder(folder, vault).unwrap() {
        OpenedFolder::Unlocked(workspace) => workspace,
        other => panic!("this computer has the key: {other:?}"),
    }
}

#[test]
fn this_device_keeps_its_peer_id_across_openings() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("workspace");
    let mut vault = MemoryKeyVault::default();
    let first = {
        let (mut workspace, _) = create(&folder, &mut vault);
        workspace.use_this_device_peer_id(&mut vault).unwrap()
    };
    assert!(first.is_some());
    let mut workspace = reopen(&folder, &mut vault);
    assert_eq!(
        workspace.use_this_device_peer_id(&mut vault).unwrap(),
        first
    );
}

#[test]
fn another_workspace_gets_another_peer_id() {
    let root = tempfile::tempdir().unwrap();
    let mut vault = MemoryKeyVault::default();
    let (mut first, _) = create(&root.path().join("first"), &mut vault);
    let (mut second, _) = create(&root.path().join("second"), &mut vault);
    assert_ne!(
        first.use_this_device_peer_id(&mut vault).unwrap(),
        second.use_this_device_peer_id(&mut vault).unwrap()
    );
}

#[test]
fn a_copied_folder_on_another_device_gets_another_peer_id() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("workspace");
    let mut this_computer = MemoryKeyVault::default();
    let (mut workspace, _) = create(&folder, &mut this_computer);
    let here = workspace
        .use_this_device_peer_id(&mut this_computer)
        .unwrap();
    drop(workspace);
    // The other computer has the key (from the phrase), not the peer id.
    let copy = root.path().join("copy");
    copy_folder(&folder, &copy);
    let keys_file = KeysFile::decode(&std::fs::read(folder.join(KEYS_FILE_NAME)).unwrap()).unwrap();
    let key = this_computer
        .load(keys_file.workspace_id())
        .unwrap()
        .unwrap();
    let mut other_computer = MemoryKeyVault::default();
    other_computer
        .store(keys_file.workspace_id(), &key)
        .unwrap();
    let mut copied = reopen(&copy, &mut other_computer);
    assert_ne!(
        copied.use_this_device_peer_id(&mut other_computer).unwrap(),
        here
    );
}

#[test]
fn without_a_keychain_the_workspace_still_saves() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("workspace");
    let mut vault = MemoryKeyVault::default();
    let (mut workspace, _) = create(&folder, &mut vault);
    assert!(matches!(
        workspace.use_this_device_peer_id(&mut RefusingVault),
        Err(StoreError::Key(KeyError::Vault(_)))
    ));
    // Written with the peer id drawn for this opening.
    let page_id = write_page(&mut workspace, "Kyoto");
    drop(workspace);
    assert_eq!(
        reopen(&folder, &mut vault).info(page_id).unwrap().title,
        "Kyoto"
    );
}
