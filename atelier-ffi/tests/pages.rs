//! Pages read through the FFI layer as the iPad app reads them.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use atelier_ffi::{
    AtelierWorkspace, BlockContent, DocumentIcon, DocumentTag, FfiError, PageFont, RunKind,
    SecretStore, TextRun,
};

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

    fn delete_secret(&self, account: String) -> Result<(), FfiError> {
        self.entries.lock().unwrap().remove(&account);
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

#[test]
fn the_showcase_page_holds_every_block_and_text_style() {
    let (_folder, workspace) = sample();
    let page = workspace
        .page(document(&workspace, "Page showcase"))
        .unwrap();

    assert_eq!(
        page.icon,
        Some(DocumentIcon::Emoji {
            emoji: "🌿".to_string()
        })
    );
    let found: HashSet<_> = page
        .blocks
        .iter()
        .map(|block| std::mem::discriminant(&block.content))
        .collect();
    // Every variant of `BlockContent`.
    assert_eq!(found.len(), 18);
    for level in 1..=4 {
        for folding in [false, true] {
            assert!(
                page.blocks.iter().any(|block| matches!(
                    block.content,
                    BlockContent::Heading { level: found, open }
                        if found == level && open.is_some() == folding
                )),
                "heading {level}, folding: {folding}"
            );
        }
    }
    let runs: Vec<&TextRun> = page.blocks.iter().flat_map(|block| &block.runs).collect();
    assert!(runs.iter().any(|run| run.bold));
    assert!(runs.iter().any(|run| run.italic));
    assert!(runs.iter().any(|run| run.underline));
    assert!(runs.iter().any(|run| run.strikethrough));
    assert!(runs.iter().any(|run| run.code));
    assert!(runs.iter().any(|run| run.link.is_some()));
    for kind in [
        RunKind::Mention,
        RunKind::Date,
        RunKind::Equation,
        RunKind::Scene,
    ] {
        assert!(runs.iter().any(|run| run.kind == kind), "{kind:?}");
    }
    for font in [PageFont::Serif, PageFont::Mono] {
        assert!(page.blocks.iter().any(|block| block.font == font));
    }
}

#[test]
fn the_showcase_page_leads_to_documents_that_are_there() {
    let (_folder, workspace) = sample();
    let page = workspace
        .page(document(&workspace, "Page showcase"))
        .unwrap();
    let targets: Vec<(&str, Option<&str>)> = page
        .blocks
        .iter()
        .filter_map(|block| match &block.content {
            BlockContent::SubPage { target }
            | BlockContent::DatabaseView { target }
            | BlockContent::File { target }
            | BlockContent::WhiteboardEmbed { target, .. } => {
                assert!(target.available, "{}", target.title);
                Some((target.title.as_str(), target.detail.as_deref()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        targets,
        [
            ("seed-list.txt", None),
            ("Packing list", None),
            ("Thoughts", Some("Table")),
            ("Welcome board", Some("This week")),
        ]
    );
}

#[test]
fn the_showcase_pictures_and_file_are_read_by_their_ids() {
    let (_folder, workspace) = sample();
    let page = workspace
        .page(document(&workspace, "Page showcase"))
        .unwrap();
    let cover = page.cover.expect("the showcase has a cover");
    let bytes = workspace.asset(cover.asset_id).unwrap().unwrap();
    assert!(bytes.starts_with(b"\x89PNG"));
    for block in &page.blocks {
        match &block.content {
            BlockContent::Image { asset_id, .. } => {
                let asset_id = asset_id.clone().expect("the sample keeps a copy");
                assert_eq!(workspace.asset(asset_id).unwrap(), Some(bytes.clone()));
            }
            BlockContent::File { target } => {
                let file = workspace.asset(target.id.clone()).unwrap().unwrap();
                assert_eq!(target.size, Some(file.len() as u64));
            }
            _ => {}
        }
    }
}
