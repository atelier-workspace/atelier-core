use proptest::prelude::*;

use super::*;
use crate::block::{Block, BlockKind};
use crate::database::{Property, PropertyType, PropertyValue};
use crate::storage::SqlitePageStore;
use crate::workspace::{PageStore, StoreChanges};
use std::time::Instant;

/// A page with a title and one paragraph per text.
fn page_with(texts: &[&str]) -> Page {
    let mut blocks = vec![Block::new(BlockKind::Title, "Garden")];
    blocks.extend(
        texts
            .iter()
            .map(|text| Block::new(BlockKind::Paragraph, *text)),
    );
    Page::from_blocks(blocks)
}

fn save(store: &mut SqlitePageStore, page: &Page) {
    store
        .save_changes(&StoreChanges {
            saved_pages: vec![page],
            ..StoreChanges::default()
        })
        .unwrap();
}

fn loro_copy(store: &SqlitePageStore, page: &Page) -> Option<Page> {
    load_page(store.connection(), page.id).unwrap()
}

fn update_rows(store: &SqlitePageStore, page: &Page) -> usize {
    store
        .connection()
        .query_row(
            "SELECT count(*) FROM crdt_updates WHERE document = ?1",
            params![page.id.0.as_bytes()],
            |row| row.get::<_, i64>(0),
        )
        .unwrap()
        .try_into()
        .unwrap()
}

#[test]
fn a_saved_page_has_a_loro_copy_equal_to_it() {
    let mut store = SqlitePageStore::open_in_memory().unwrap();
    let mut row = page_with(&["Sow in March"]);
    row.properties.set(
        &Property::new("Status", PropertyType::Text),
        PropertyValue::Text("Sown".into()),
    );
    save(&mut store, &row);
    assert_eq!(loro_copy(&store, &row), Some(row));
}

#[test]
fn saving_an_edit_adds_one_row_of_changes_and_saving_again_none() {
    let mut store = SqlitePageStore::open_in_memory().unwrap();
    let mut page = page_with(&["Tomatoes"]);
    save(&mut store, &page);
    assert_eq!(update_rows(&store, &page), 0, "a new page is one snapshot");

    page.blocks[1].text = "Cherry tomatoes".into();
    save(&mut store, &page);
    save(&mut store, &page);

    assert_eq!(update_rows(&store, &page), 1);
    assert_eq!(loro_copy(&store, &page), Some(page));
}

#[test]
fn many_saves_are_folded_into_the_snapshot() {
    let mut store = SqlitePageStore::open_in_memory().unwrap();
    let mut page = page_with(&["Tomatoes"]);
    save(&mut store, &page);
    for number in 0..UPDATES_BEFORE_COMPACTING {
        page.blocks[1].text = format!("Tomatoes, row {number}");
        save(&mut store, &page);
    }
    assert!(update_rows(&store, &page) < UPDATES_BEFORE_COMPACTING);
    assert_eq!(loro_copy(&store, &page), Some(page));
}

#[test]
fn a_deleted_document_loses_its_copy() {
    let mut store = SqlitePageStore::open_in_memory().unwrap();
    let mut page = page_with(&["Tomatoes"]);
    save(&mut store, &page);
    page.blocks[1].text = "Basil".into();
    save(&mut store, &page);

    store
        .save_changes(&StoreChanges {
            removed_documents: vec![page.id],
            ..StoreChanges::default()
        })
        .unwrap();

    assert_eq!(loro_copy(&store, &page), None);
    assert_eq!(update_rows(&store, &page), 0);
}

#[test]
fn a_damaged_copy_is_started_again_at_the_next_save() {
    let mut store = SqlitePageStore::open_in_memory().unwrap();
    let mut page = page_with(&["Tomatoes"]);
    save(&mut store, &page);
    store
        .connection()
        .execute("UPDATE crdt_snapshots SET snapshot = x'0100ff'", [])
        .unwrap();
    assert!(matches!(
        load_page(store.connection(), page.id),
        Err(StoreError::DamagedPage(..))
    ));

    page.blocks[1].text = "Basil".into();
    save(&mut store, &page);

    assert_eq!(loro_copy(&store, &page), Some(page));
}

#[test]
fn a_reopened_workspace_goes_on_writing_the_same_copy() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.db");
    let mut page = page_with(&["Tomatoes"]);
    save(&mut SqlitePageStore::open(&path).unwrap(), &page);

    let mut reopened = SqlitePageStore::open(&path).unwrap();
    page.blocks[1].text = "Basil".into();
    save(&mut reopened, &page);

    assert_eq!(update_rows(&reopened, &page), 1);
    assert_eq!(loro_copy(&reopened, &page), Some(page));
}

/// One edit of a page, between two saves.
#[derive(Clone, Debug)]
enum Edit {
    Type { block: usize, text: String },
    Add { at: usize, text: String },
    Remove { block: usize },
    Move { from: usize, to: usize },
}

fn any_edit() -> impl Strategy<Value = Edit> {
    prop_oneof![
        (any::<usize>(), "[a-z ]{0,12}").prop_map(|(block, text)| Edit::Type { block, text }),
        (any::<usize>(), "[a-z ]{0,12}").prop_map(|(at, text)| Edit::Add { at, text }),
        any::<usize>().prop_map(|block| Edit::Remove { block }),
        (any::<usize>(), any::<usize>()).prop_map(|(from, to)| Edit::Move { from, to }),
    ]
}

/// Applies `edit` to the blocks after the title, keeping at least one.
fn apply(page: &mut Page, edit: &Edit) {
    let count = page.blocks.len() - 1;
    match edit {
        Edit::Type { block, text } => page.blocks[1 + block % count].text = text.clone(),
        Edit::Add { at, text } => page.blocks.insert(
            1 + at % (count + 1),
            Block::new(BlockKind::Paragraph, text.as_str()),
        ),
        Edit::Remove { block } if count > 1 => {
            page.blocks.remove(1 + block % count);
        }
        Edit::Remove { .. } => {}
        Edit::Move { from, to } => {
            let moved = page.blocks.remove(1 + from % count);
            page.blocks.insert(1 + to % count, moved);
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    /// Whatever is saved, the Loro copy gives back the saved page.
    #[test]
    fn the_loro_copy_always_gives_back_the_saved_page(
        edits in proptest::collection::vec(any_edit(), 1..40)
    ) {
        let mut store = SqlitePageStore::open_in_memory().unwrap();
        let mut page = page_with(&["Tomatoes", "Basil"]);
        save(&mut store, &page);
        for edit in &edits {
            apply(&mut page, edit);
            save(&mut store, &page);
            prop_assert_eq!(loro_copy(&store, &page), Some(page.clone()));
        }
    }
}

/// Long enough for the few pages of a test.
fn plenty_of_time() -> Instant {
    Instant::now() + std::time::Duration::from_secs(10)
}

#[test]
fn a_check_of_saved_pages_finds_nothing() {
    let mut store = SqlitePageStore::open_in_memory().unwrap();
    for text in ["Tomatoes", "Basil", "Mint"] {
        save(&mut store, &page_with(&[text]));
    }
    assert_eq!(
        store.check_sync_copies(plenty_of_time()),
        Ok(SyncCopyCheck {
            checked: 3,
            differences: Vec::new(),
        })
    );
}

#[test]
fn a_check_finds_a_copy_that_differs_from_the_saved_page() {
    let mut store = SqlitePageStore::open_in_memory().unwrap();
    let page = page_with(&["Tomatoes"]);
    save(&mut store, &page);
    let mut other = page.clone();
    other.blocks[1].text = "Basil".into();
    write_page(store.connection(), &other, opening_peer_id()).unwrap();

    let check = store.check_sync_copies(plenty_of_time()).unwrap();

    assert_eq!(
        check.differences,
        vec![SyncCopyDifference {
            document: page.id,
            difference: CopyDifference::Blocks {
                only_saved: 0,
                only_in_copy: 0,
                changed: 1,
            },
        }]
    );
}

#[test]
fn a_check_finds_a_missing_copy() {
    let mut store = SqlitePageStore::open_in_memory().unwrap();
    let page = page_with(&["Tomatoes"]);
    save(&mut store, &page);
    remove(store.connection(), page.id).unwrap();

    let check = store.check_sync_copies(plenty_of_time()).unwrap();

    assert_eq!(check.differences[0].difference, CopyDifference::Missing);
}

#[test]
fn a_check_with_no_time_left_checks_nothing() {
    let mut store = SqlitePageStore::open_in_memory().unwrap();
    save(&mut store, &page_with(&["Tomatoes"]));
    assert_eq!(
        store.check_sync_copies(Instant::now()),
        Ok(SyncCopyCheck::default())
    );
}
