//! Integration tests: backups of encrypted workspace folders, made and
//! restored through the public API only, the way the app does it
//! (ADR 0032).

use std::path::Path;
use std::time::{Duration, SystemTime};

use atelier_core::{
    BackupError, BackupFolder, BackupKind, Block, BlockKind, DATABASE_FILE_NAME, DocumentId,
    KeyVault, LockReason, MemoryKeyVault, OpenedFolder, RecoveryPhrase, StoreError, Workspace,
    inspect_backup, open_workspace_folder, restore_backup,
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

/// Opens the workspace in `folder` with the key this computer keeps.
fn reopen(folder: &Path, vault: &mut dyn KeyVault) -> Workspace {
    match open_workspace_folder(folder, vault).unwrap() {
        OpenedFolder::Unlocked(workspace) => workspace,
        other => panic!("expected the workspace to open, got {other:?}"),
    }
}

/// A small PNG: only its header is read.
const IMAGE: &[u8] = b"\x89PNG\r\n\x1a\n holiday pixels";

/// Writes a page titled `title` holding an image, and saves.
fn write_page_with_image(workspace: &mut Workspace, title: &str) -> DocumentId {
    let page_id = workspace.create_page(title);
    let image = workspace.add_image(IMAGE.to_vec()).unwrap();
    workspace.edit_page(page_id, |page| {
        page.blocks[1].text = format!("{title}, the content");
        page.blocks.push(Block::new(BlockKind::Image { image }, ""));
    });
    workspace.save_changes().unwrap();
    page_id
}

/// The text of the page's first text block, and whether its image reads.
fn page_and_image(workspace: &mut Workspace, page_id: DocumentId) -> (String, bool) {
    let page = workspace
        .open_page(page_id)
        .expect("the page is there")
        .clone();
    let image = page
        .blocks
        .iter()
        .find_map(|block| match block.kind {
            BlockKind::Image { image } => Some(image),
            _ => None,
        })
        .expect("the page shows an image");
    let image_reads = workspace.asset(image).as_deref() == Some(IMAGE);
    (page.blocks[1].text.clone(), image_reads)
}

#[test]
fn a_backup_opens_on_another_computer_with_the_phrase_alone() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("workspace");
    let mut vault = MemoryKeyVault::default();
    let (mut workspace, phrase) = create(&folder, &mut vault);
    let page_id = write_page_with_image(&mut workspace, "Kyoto");
    let backups = BackupFolder::new(root.path().join("backups"));
    let source = workspace.backup_source().unwrap().unwrap();
    let backup = backups
        .back_up(&source, BackupKind::Regular, SystemTime::now())
        .unwrap();
    drop(workspace);

    // Another computer: only the backup file, renamed into an empty folder.
    let other_folder = root.path().join("other computer");
    std::fs::create_dir_all(&other_folder).unwrap();
    std::fs::copy(backup.path(), other_folder.join(DATABASE_FILE_NAME)).unwrap();
    let mut other_vault = MemoryKeyVault::default();
    let OpenedFolder::Locked(mut locked) =
        open_workspace_folder(&other_folder, &mut other_vault).unwrap()
    else {
        panic!("the other computer needs the phrase");
    };
    assert_eq!(locked.reason(), &LockReason::KeysFileMissing);
    let mut opened = locked
        .unlock(&phrase, &mut other_vault)
        .unwrap()
        .into_ready()
        .unwrap();
    assert_eq!(
        page_and_image(&mut opened, page_id),
        ("Kyoto, the content".to_string(), true)
    );
}

#[test]
fn restoring_a_backup_brings_the_workspace_back_and_can_be_undone() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("workspace");
    let mut vault = MemoryKeyVault::default();
    let (mut workspace, _) = create(&folder, &mut vault);
    let page_id = write_page_with_image(&mut workspace, "Before");
    let backups = BackupFolder::new(root.path().join("backups"));
    let source = workspace.backup_source().unwrap().unwrap();
    let backup = backups
        .back_up(&source, BackupKind::Regular, SystemTime::now())
        .unwrap();
    workspace.edit_page(page_id, |page| page.blocks[1].text = "Changed".to_string());
    workspace.save_changes().unwrap();

    // While the app holds the workspace, nothing is replaced.
    assert!(matches!(
        restore_backup(&source, backup.path(), &backups, SystemTime::now()),
        Err(BackupError::Store(StoreError::AlreadyOpen(_)))
    ));

    workspace.close(Duration::from_secs(1)).unwrap();
    let before_restore =
        restore_backup(&source, backup.path(), &backups, SystemTime::now()).unwrap();
    let mut restored = reopen(&folder, &mut vault);
    assert_eq!(
        page_and_image(&mut restored, page_id),
        ("Before, the content".to_string(), true)
    );
    drop(restored);

    // The state before the restore is a backup too: restoring it undoes
    // the restore.
    let kinds: Vec<BackupKind> = backups.list().unwrap().iter().map(|b| b.kind()).collect();
    assert!(kinds.contains(&BackupKind::BeforeRestore));
    restore_backup(&source, before_restore.path(), &backups, SystemTime::now()).unwrap();
    let mut undone = reopen(&folder, &mut vault);
    assert_eq!(page_and_image(&mut undone, page_id).0, "Changed");
}

#[test]
fn a_missing_database_is_restored_from_a_backup() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("workspace");
    let mut vault = MemoryKeyVault::default();
    let (mut workspace, phrase) = create(&folder, &mut vault);
    let page_id = write_page_with_image(&mut workspace, "Lost then found");
    let backups = BackupFolder::new(root.path().join("backups"));
    let source = workspace.backup_source().unwrap().unwrap();
    let backup = backups
        .back_up(&source, BackupKind::Regular, SystemTime::now())
        .unwrap();
    workspace.close(Duration::from_secs(1)).unwrap();
    std::fs::remove_file(folder.join(DATABASE_FILE_NAME)).unwrap();

    // On a computer that doesn't keep the key: the phrase is needed.
    let mut other_vault = MemoryKeyVault::default();
    let OpenedFolder::DatabaseMissing(mut missing) =
        open_workspace_folder(&folder, &mut other_vault).unwrap()
    else {
        panic!("the database is missing");
    };
    assert!(matches!(
        missing.restore_backup(backup.path(), None, &mut other_vault),
        Err(BackupError::Store(StoreError::Key(_)))
    ));
    assert!(
        !folder.join(DATABASE_FILE_NAME).exists(),
        "nothing was put back"
    );
    let mut restored = missing
        .restore_backup(backup.path(), Some(&phrase), &mut other_vault)
        .unwrap()
        .into_ready()
        .unwrap();
    assert_eq!(
        page_and_image(&mut restored, page_id).0,
        "Lost then found, the content"
    );
}

#[test]
fn another_workspaces_backup_is_never_restored() {
    let root = tempfile::tempdir().unwrap();
    let mut vault = MemoryKeyVault::default();
    let mine = root.path().join("mine");
    let theirs = root.path().join("theirs");
    let (mut my_workspace, _) = create(&mine, &mut vault);
    write_page_with_image(&mut my_workspace, "Mine");
    let (their_workspace, _) = create(&theirs, &mut vault);
    let their_backups = BackupFolder::new(root.path().join("their backups"));
    let their_backup = their_backups
        .back_up(
            &their_workspace.backup_source().unwrap().unwrap(),
            BackupKind::Regular,
            SystemTime::now(),
        )
        .unwrap();
    let my_source = my_workspace.backup_source().unwrap().unwrap();
    drop(my_workspace);

    // Another phrase: the key doesn't even open it.
    let my_backups = BackupFolder::new(root.path().join("my backups"));
    assert_eq!(
        restore_backup(
            &my_source,
            their_backup.path(),
            &my_backups,
            SystemTime::now()
        ),
        Err(BackupError::NotABackup)
    );
    assert!(my_backups.list().unwrap().is_empty(), "nothing was done");
    let mut still_mine = reopen(&mine, &mut vault);
    assert_eq!(still_mine.documents_matching("Mine").len(), 1);
    let _ = still_mine.open_page(still_mine.documents_matching("Mine")[0]);
}

#[test]
fn backups_are_listed_newest_first_and_checked_with_the_key() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("workspace");
    let mut vault = MemoryKeyVault::default();
    let (mut workspace, phrase) = create(&folder, &mut vault);
    write_page_with_image(&mut workspace, "Listed");
    let backups = BackupFolder::new(root.path().join("backups"));
    let source = workspace.backup_source().unwrap().unwrap();
    let older = SystemTime::now() - Duration::from_secs(3 * 24 * 60 * 60);
    backups
        .back_up(&source, BackupKind::Regular, older)
        .unwrap();
    let newest = backups
        .back_up(&source, BackupKind::Regular, SystemTime::now())
        .unwrap();
    let listed = backups.list().unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0], newest);
    let summary = inspect_backup(newest.path(), &phrase.workspace_key().unwrap()).unwrap();
    assert_eq!(summary.workspace_id, Some(source.workspace_id()));
    assert_eq!(summary.document_count, 1);
}
