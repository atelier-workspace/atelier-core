use super::*;
use crate::storage::SqlitePageStore;
use crate::storage::crdt_copies::WORKSPACE_COPY;
use crate::workspace::Workspace;

/// A workspace saved in a database in memory, with two pages.
fn garden_workspace() -> (Workspace, DocumentId, DocumentId) {
    let mut workspace = Workspace::open(SqlitePageStore::open_in_memory().unwrap()).unwrap();
    let tomatoes = workspace.create_page("Tomatoes");
    let basil = workspace.create_page("Basil");
    workspace.save_changes().unwrap();
    (workspace, tomatoes, basil)
}

fn type_in(workspace: &mut Workspace, page_id: DocumentId, text: &str) {
    workspace.edit_page(page_id, |page| {
        let end = page.blocks[1].text.len();
        page.replace_text(1, end..end, text);
    });
}

fn documents_in(changes: &SyncChanges) -> Vec<DocumentId> {
    changes.documents.iter().map(|(id, _)| *id).collect()
}

#[test]
fn the_saved_version_is_the_version_of_the_opened_copy() {
    use crate::block::{Block, BlockKind};
    use crate::page::Page;
    use crate::workspace::{PageStore, StoreChanges};

    let mut store = SqlitePageStore::open_in_memory().unwrap();
    let mut page = Page::from_blocks(vec![
        Block::new(BlockKind::Title, "Tomatoes"),
        Block::new(BlockKind::Paragraph, ""),
    ]);
    // A snapshot, then rows of changes.
    for text in ["Sow", "Sow in", "Sow in March"] {
        page.blocks[1].text = text.into();
        store
            .save_changes(&StoreChanges {
                saved_pages: vec![&page],
                ..StoreChanges::default()
            })
            .unwrap();
    }

    let versions = store.sync_versions().unwrap();

    let rows = saved_rows(store.connection(), page.id).unwrap().unwrap();
    assert_eq!(rows.updates.len(), 2);
    let opened = RawCopy::open(&rows.snapshot, rows.updates.iter().map(Vec::as_slice)).unwrap();
    assert_eq!(versions.documents[&page.id], opened.version().to_bytes());
}

#[test]
fn a_device_that_has_nothing_receives_every_document_the_workspace_first() {
    let (mut workspace, tomatoes, basil) = garden_workspace();

    let changes = workspace.changes_for(&SyncVersions::default()).unwrap();

    let mut documents = documents_in(&changes);
    assert_eq!(documents[0], WORKSPACE_COPY);
    documents.sort();
    let mut expected = vec![WORKSPACE_COPY, tomatoes, basil];
    expected.sort();
    assert_eq!(documents, expected);
}

#[test]
fn a_device_that_has_everything_receives_nothing() {
    let (mut workspace, _, _) = garden_workspace();
    let versions = workspace.sync_versions().unwrap();
    assert_eq!(versions.len(), 3);

    assert!(workspace.changes_for(&versions).unwrap().is_empty());
}

#[test]
fn a_device_one_edit_behind_receives_only_that_edit() {
    let (mut workspace, tomatoes, _) = garden_workspace();
    let everything = workspace.changes_for(&SyncVersions::default()).unwrap();
    let versions = workspace.sync_versions().unwrap();

    // Unsaved: the exchange saves it first.
    type_in(&mut workspace, tomatoes, "Sow in March");
    let changes = workspace.changes_for(&versions).unwrap();

    assert_eq!(documents_in(&changes), [tomatoes]);
    let whole_page = &everything
        .documents
        .iter()
        .find(|(id, _)| *id == tomatoes)
        .unwrap()
        .1;
    assert!(changes.byte_count() < whole_page.len());
}

#[test]
fn a_version_that_cant_be_read_receives_everything() {
    let (mut workspace, tomatoes, _) = garden_workspace();
    let mut versions = workspace.sync_versions().unwrap();
    versions.documents.insert(tomatoes, vec![0xff; 3]);

    let changes = workspace.changes_for(&versions).unwrap();

    assert_eq!(documents_in(&changes), [tomatoes]);
}

#[test]
fn a_workspace_in_memory_exchanges_nothing() {
    let mut workspace = Workspace::new();
    workspace.create_page("Tomatoes");
    assert!(workspace.sync_versions().unwrap().is_empty());
    assert!(
        workspace
            .changes_for(&SyncVersions::default())
            .unwrap()
            .is_empty()
    );
}
