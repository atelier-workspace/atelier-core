//! Golden workspaces (ADR 0037): every new version of Atelier must open
//! the workspace each release left, upgrade it, and find exactly what it
//! held.
//!
//! Each folder of `tests/fixtures/workspaces/` (named after the version
//! that made it, `v0.1.0-rc.1`…) holds a workspace (`workspace.db`,
//! `keys`), its test recovery phrase (`phrase.txt`) and `expected.txt`, a
//! transcript of its content. These folders are never deleted. The first
//! one is made at `v0.1.0-rc.1`: before the first release, a change of
//! format refuses older workspaces (ADR 0009), so an earlier one would
//! break.
//!
//! The transcript walks the documents in their order (then the Bin) and
//! writes each one's full content as Rust's `{:#?}` prints it: every
//! field, so a field an upgrade loses shows in the diff. Files are
//! written as their size and a checksum.
//!
//! A migration that adds something changes the transcripts on purpose:
//! run `ATELIER_BLESS=1 cargo test --test golden` to write them again, and
//! commit them with the migration, where the diff shows the change.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use atelier_core::{
    AssetId, BackupFolder, Block, BlockKind, CanvasPoint, DocumentId, DocumentKind, MemoryKeyVault,
    OpenedFolder, OpenedWorkspace, RecoveryPhrase, Workspace, open_workspace_folder,
};

/// Where the golden workspaces are kept.
fn golden_folders() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/workspaces")
}

/// Set to write the transcripts instead of comparing them.
const BLESS_VARIABLE: &str = "ATELIER_BLESS";

// --- The transcript -----------------------------------------------------------

/// A readable, stable transcript of everything `workspace` holds.
fn transcript(workspace: &mut Workspace) -> String {
    let mut documents = Vec::new();
    let mut seen = HashSet::new();
    let mut to_visit: Vec<DocumentId> = workspace.root_documents().iter().rev().copied().collect();
    while let Some(document) = to_visit.pop() {
        if !seen.insert(document) {
            continue;
        }
        documents.push(document);
        if let Some(info) = workspace.info(document) {
            to_visit.extend(info.children.iter().rev().copied());
        }
    }
    let mut trashed = workspace.trash();
    trashed.retain(|document| !seen.contains(document));
    documents.extend(trashed);

    let mut text = String::new();
    writeln!(text, "Settings: {:#?}", workspace.settings()).unwrap();
    writeln!(text, "Created by: {:?}", workspace.versions().created_by).unwrap();
    for document in documents {
        let info = workspace
            .info(document)
            .expect("listed documents exist")
            .clone();
        writeln!(
            text,
            "\n=== {:?} {:?} ({:?})",
            info.kind, info.title, info.id
        )
        .unwrap();
        writeln!(text, "{info:#?}").unwrap();
        match info.kind {
            DocumentKind::Page | DocumentKind::Database => {
                if info.kind == DocumentKind::Database {
                    // Loads the rows' values with it.
                    workspace.open_database(document);
                }
                let page = workspace.open_page(document).expect("the page opens");
                writeln!(text, "{page:#?}").unwrap();
            }
            DocumentKind::Whiteboard => {
                let whiteboard = workspace
                    .open_whiteboard(document)
                    .expect("the whiteboard opens");
                writeln!(text, "{whiteboard:#?}").unwrap();
            }
        }
        let mut assets: Vec<AssetId> = info.block_assets.clone();
        assets.extend(info.cover);
        for asset in assets {
            let bytes = workspace
                .asset(asset)
                .expect("a file the document uses is kept");
            writeln!(
                text,
                "File {asset:?}: {} bytes, checksum {:016x}",
                bytes.len(),
                checksum(&bytes)
            )
            .unwrap();
        }
    }
    text
}

/// A checksum of a file's bytes (FNV-1a): enough to see it changed.
fn checksum(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

// --- Opening a golden workspace ----------------------------------------------

/// Copies the golden workspace in `golden` to `into` (the original is never
/// written), opens it with its phrase, and upgrades it if it needs it.
fn open_golden(golden: &Path, into: &Path) -> Workspace {
    std::fs::create_dir_all(into).unwrap();
    for name in ["workspace.db", "keys"] {
        std::fs::copy(golden.join(name), into.join(name))
            .unwrap_or_else(|error| panic!("{}: {error}", golden.join(name).display()));
    }
    let phrase_text = std::fs::read_to_string(golden.join("phrase.txt")).unwrap();
    let phrase = RecoveryPhrase::parse(phrase_text.trim()).unwrap();
    let mut vault = MemoryKeyVault::default();
    let OpenedFolder::Locked(mut locked) = open_workspace_folder(into, &mut vault).unwrap() else {
        panic!(
            "{}: its key is on no computer but its phrase",
            golden.display()
        );
    };
    match locked.unlock(&phrase, &mut vault).unwrap() {
        OpenedWorkspace::Ready(workspace) => *workspace,
        OpenedWorkspace::NeedsUpgrade(pending) => pending
            .upgrade(&BackupFolder::new(into.join("backups")), SystemTime::now())
            .unwrap()
            .open()
            .unwrap(),
        OpenedWorkspace::Newer(_) => panic!("{}: made by a newer Atelier", golden.display()),
    }
}

/// Every golden workspace, in name order.
fn golden_workspaces() -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(golden_folders()) else {
        return Vec::new();
    };
    let mut folders: Vec<PathBuf> = entries
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_dir())
        .collect();
    folders.sort();
    folders
}

#[test]
fn every_golden_workspace_opens_with_all_it_held() {
    let bless = std::env::var_os(BLESS_VARIABLE).is_some();
    let mut differences = Vec::new();
    for golden in golden_workspaces() {
        let temporary = tempfile::tempdir().unwrap();
        let mut workspace = open_golden(&golden, &temporary.path().join("workspace"));
        workspace.validate().expect("the workspace is valid");
        let found = transcript(&mut workspace);
        let expected_path = golden.join("expected.txt");
        if bless {
            std::fs::write(&expected_path, &found).unwrap();
            continue;
        }
        let expected = std::fs::read_to_string(&expected_path).unwrap_or_default();
        if found != expected {
            let found_path = temporary.keep().join("found.txt");
            std::fs::write(&found_path, &found).unwrap();
            differences.push(format!(
                "{}: compare {} with {}",
                golden.display(),
                expected_path.display(),
                found_path.display()
            ));
        }
    }
    assert!(
        differences.is_empty(),
        "golden workspaces changed (run with {BLESS_VARIABLE}=1 only if the change is \
         on purpose):\n{}",
        differences.join("\n")
    );
}

// --- The transcript itself ----------------------------------------------------

/// A little of each kind of document.
fn fill(workspace: &mut Workspace) {
    let page = workspace.create_page("Notes");
    workspace.edit_page(page, |page| {
        page.blocks
            .push(Block::new(BlockKind::Heading1, "A heading"));
        page.blocks
            .push(Block::new(BlockKind::Paragraph, "Some text."));
    });
    workspace.create_sub_page(page, 1, "Inside");
    let database = workspace.create_database("Tasks");
    workspace.add_database_row(database, "First task").unwrap();
    let whiteboard = workspace.create_whiteboard("Ideas");
    workspace.create_on_whiteboard(
        whiteboard,
        DocumentKind::Page,
        "A card",
        CanvasPoint::default(),
    );
    let old = workspace.create_page("Old notes");
    workspace.move_to_trash(old);
    workspace.save_changes().unwrap();
}

#[test]
fn a_workspace_reopened_has_the_same_transcript() {
    let folder = tempfile::tempdir().unwrap();
    let mut vault = MemoryKeyVault::default();
    let OpenedFolder::Created { mut workspace, .. } =
        open_workspace_folder(folder.path(), &mut vault).unwrap()
    else {
        panic!("a new folder creates a workspace");
    };
    fill(&mut workspace);
    let before = transcript(&mut workspace);
    workspace.close(Duration::from_secs(5)).unwrap();

    let OpenedFolder::Unlocked(mut workspace) =
        open_workspace_folder(folder.path(), &mut vault).unwrap()
    else {
        panic!("the key is kept");
    };
    let after = transcript(&mut workspace);
    assert_eq!(after, before);
    for kind in ["Page", "Database", "Whiteboard"] {
        assert!(
            before.contains(&format!("=== {kind} ")),
            "a {kind} is written"
        );
    }
    assert!(before.contains("\"Old notes\""), "the Bin is written");
}

#[test]
fn the_checksum_sees_a_changed_byte() {
    assert_ne!(checksum(b"atelier"), checksum(b"ateliex"));
    assert_eq!(checksum(b""), 0xcbf2_9ce4_8422_2325);
}

#[test]
fn a_golden_folder_opens_with_its_phrase_alone() {
    let temporary = tempfile::tempdir().unwrap();
    let golden = temporary.path().join("v0.0.0");
    let OpenedFolder::Created {
        mut workspace,
        phrase,
    } = open_workspace_folder(&golden, &mut MemoryKeyVault::default()).unwrap()
    else {
        panic!("a new folder creates a workspace");
    };
    fill(&mut workspace);
    let made = transcript(&mut workspace);
    workspace.close(Duration::from_secs(5)).unwrap();
    std::fs::write(golden.join("phrase.txt"), phrase.words().join(" ")).unwrap();

    let mut opened = open_golden(&golden, &temporary.path().join("copy"));
    assert_eq!(transcript(&mut opened), made);
}
