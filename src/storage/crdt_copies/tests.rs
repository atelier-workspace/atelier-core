use proptest::prelude::*;

use super::*;
use crate::block::{Block, BlockKind};
use crate::database::{Property, PropertyType, PropertyValue};
use crate::storage::SqlitePageStore;
use crate::workspace::{ItemCounts, PageStore, SavedWhiteboard, StoreChanges};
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
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.db");
    let mut page = page_with(&["Tomatoes"]);
    save(&mut SqlitePageStore::open(&path).unwrap(), &page);
    // Damaged while the workspace was closed.
    let mut store = SqlitePageStore::open(&path).unwrap();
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
fn a_failed_save_leaves_no_open_copy_ahead_of_the_database() {
    let mut store = SqlitePageStore::open_in_memory().unwrap();
    let mut page = page_with(&["Tomatoes"]);
    save(&mut store, &page);

    // A save that writes the page's copy, then fails on a whiteboard.
    page.blocks[1].text = "Cherry tomatoes".into();
    let board = sample_board();
    store
        .connection()
        .execute_batch("ALTER TABLE whiteboard_strokes RENAME TO elsewhere")
        .unwrap();
    assert!(
        store
            .save_changes(&StoreChanges {
                saved_pages: vec![&page],
                saved_whiteboards: vec![SavedWhiteboard {
                    whiteboard: &board,
                    strokes_before: None,
                }],
                ..StoreChanges::default()
            })
            .is_err()
    );
    store
        .connection()
        .execute_batch("ALTER TABLE elsewhere RENAME TO whiteboard_strokes")
        .unwrap();

    page.blocks[1].text = "Cherry tomatoes, in pots".into();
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
            workspace: None,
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
    write_page(store.connection(), &mut CopyWriter::new(), &other).unwrap();

    let check = store.check_sync_copies(plenty_of_time()).unwrap();

    assert_eq!(
        check.differences,
        vec![SyncCopyDifference {
            document: page.id,
            difference: CopyDifference::Blocks(ItemCounts {
                only_saved: 0,
                only_in_copy: 0,
                changed: 1,
            }),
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

// --- Whiteboards -------------------------------------------------------------

fn stroke_at(x: f32, y: f32) -> crate::whiteboard::Stroke {
    use crate::whiteboard::{CanvasPoint, StrokePoint, StrokeTool};
    crate::whiteboard::Stroke {
        id: crate::ids::ElementId::new(),
        layer: 0,
        tool: StrokeTool::Pen,
        color: crate::StrokeColor::Named(crate::database::OptionColor::Default),
        width: 48,
        started_at: 1_800_000_000_000.0 / 1000.0,
        transform: None,
        mask: None,
        random_seed: 0,
        engine: None,
        points: vec![
            StrokePoint::new(CanvasPoint::new(x, y), 0),
            StrokePoint::new(CanvasPoint::new(x + 20.0, y + 10.0), 10),
        ],
    }
}

/// A board with a document card and two strokes far apart.
fn sample_board() -> Whiteboard {
    let mut board = Whiteboard::new("Trip ideas");
    board.place_document_card(
        crate::ids::DocumentId::new(),
        crate::whiteboard::CanvasPoint::new(0.0, 0.0),
    );
    board.add_stroke(stroke_at(10.0, 10.0));
    board.add_stroke(stroke_at(5000.0, 5000.0));
    board
}

fn save_board(store: &mut SqlitePageStore, board: &Whiteboard, strokes_before: Option<&Strokes>) {
    store
        .save_changes(&StoreChanges {
            saved_whiteboards: vec![SavedWhiteboard {
                whiteboard: board,
                strokes_before,
            }],
            ..StoreChanges::default()
        })
        .unwrap();
}

fn board_copy(store: &SqlitePageStore, board: &Whiteboard) -> Option<Whiteboard> {
    load_whiteboard(store.connection(), board.id).unwrap()
}

#[test]
fn a_saved_whiteboard_has_a_loro_copy_equal_to_it() {
    let mut store = SqlitePageStore::open_in_memory().unwrap();
    let board = sample_board();
    save_board(&mut store, &board, None);
    assert_eq!(
        crate::workspace::compare_whiteboard_copy(&board, &board_copy(&store, &board).unwrap()),
        None
    );
}

#[test]
fn drawing_on_a_saved_whiteboard_adds_one_row_of_changes() {
    let mut store = SqlitePageStore::open_in_memory().unwrap();
    let mut board = sample_board();
    save_board(&mut store, &board, None);
    let strokes_before = board.strokes.clone();

    board.add_stroke(stroke_at(30.0, 30.0));
    save_board(&mut store, &board, Some(&strokes_before));

    let rows: i64 = store
        .connection()
        .query_row(
            "SELECT count(*) FROM crdt_updates WHERE document = ?1",
            params![board.id.0.as_bytes()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(rows, 1);
    assert_eq!(board_copy(&store, &board).unwrap().strokes.len(), 3);
    assert_eq!(
        store.check_sync_copies(plenty_of_time()),
        Ok(SyncCopyCheck {
            checked: 1,
            workspace: None,
            differences: Vec::new(),
        })
    );
}

#[test]
fn a_check_finds_a_whiteboard_copy_missing_a_stroke() {
    let mut store = SqlitePageStore::open_in_memory().unwrap();
    let board = sample_board();
    save_board(&mut store, &board, None);
    let mut fewer = board.clone();
    let erased = fewer.strokes.iter().next().unwrap().id;
    fewer.remove(&[erased]);
    write_whiteboard(store.connection(), &mut CopyWriter::new(), &fewer, None).unwrap();

    let check = store.check_sync_copies(plenty_of_time()).unwrap();

    assert_eq!(
        check.differences[0].difference,
        CopyDifference::Strokes(ItemCounts {
            only_saved: 1,
            only_in_copy: 0,
            changed: 0,
        })
    );
}

// --- The workspace's copy -----------------------------------------------------

/// What the check finds of the workspace's copy, in a workspace saved by
/// `workspace`'s own saves.
fn workspace_difference(workspace: &crate::workspace::Workspace) -> Option<CopyDifference> {
    workspace
        .check_sync_copies(std::time::Duration::from_secs(10))
        .unwrap()
        .workspace
}

#[test]
fn the_workspaces_copy_follows_every_change_of_the_sidebar() {
    use crate::workspace::{PagePlace, Workspace, WorkspaceSettings};

    let mut workspace = Workspace::open(SqlitePageStore::open_in_memory().unwrap()).unwrap();
    let step = |workspace: &mut Workspace, what: &str| {
        workspace.save_changes_at(1_800_000_000).unwrap();
        assert_eq!(workspace_difference(workspace), None, "after: {what}");
    };

    let garden = workspace.create_page("Garden");
    let travel = workspace.create_page("Travel");
    let tomatoes = workspace.create_sub_page(garden, 1, "Tomatoes").unwrap();
    let board = workspace.create_whiteboard("Plans");
    step(&mut workspace, "creating pages and a whiteboard");

    workspace.move_page(travel, PagePlace::Before(garden));
    workspace.move_page(tomatoes, PagePlace::Inside(travel));
    step(&mut workspace, "moving pages");

    workspace.add_to_favourites(garden);
    workspace.add_to_favourites(board);
    workspace.rename_workspace("Home");
    workspace.set_settings(WorkspaceSettings::default());
    step(&mut workspace, "favourites, name and settings");

    workspace.move_to_trash(garden);
    step(&mut workspace, "moving a page to the Bin");
    workspace.restore(garden);
    step(&mut workspace, "restoring it");
    workspace.move_to_trash(travel);
    workspace.empty_trash();
    step(&mut workspace, "emptying the Bin");
}

#[test]
fn a_check_finds_a_workspace_copy_with_another_title() {
    use crate::workspace::Workspace;

    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.db");
    let mut workspace = Workspace::open(SqlitePageStore::open(&path).unwrap()).unwrap();
    workspace.create_page("Garden");
    workspace.save_changes_at(1_800_000_000).unwrap();
    drop(workspace);
    // The title changed in the index behind the copy's back.
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute("UPDATE pages SET title = 'Orchard'", [])
        .unwrap();
    let workspace = Workspace::open(SqlitePageStore::open(&path).unwrap()).unwrap();

    assert_eq!(
        workspace_difference(&workspace),
        Some(CopyDifference::Documents(ItemCounts {
            only_saved: 0,
            only_in_copy: 0,
            changed: 1,
        }))
    );
}

#[test]
fn a_database_and_its_rows_pass_the_check() {
    use crate::workspace::Workspace;

    let mut workspace = Workspace::open(SqlitePageStore::open_in_memory().unwrap()).unwrap();
    let seeds = workspace.create_database("Seeds");
    let status = workspace
        .add_property(seeds, "Status", PropertyType::Text)
        .unwrap();
    for title in ["Tomatoes", "Basil", "Mint"] {
        let row = workspace.add_database_row(seeds, title).unwrap();
        workspace
            .set_property_value(row, status, PropertyValue::Text("Sown".into()))
            .unwrap();
    }
    workspace.save_changes_at(1_800_000_000).unwrap();

    let check = workspace
        .check_sync_copies(std::time::Duration::from_secs(10))
        .unwrap();

    assert_eq!(check.workspace, None);
    assert_eq!(check.checked, 4);
    assert_eq!(check.differences, Vec::new());
}

/// The peer ids that wrote the saved copy of `document_id`.
fn writers(store: &SqlitePageStore, document_id: DocumentId) -> Vec<u64> {
    let id = document_id.0.as_bytes().to_vec();
    let document = loro::LoroDoc::new();
    let snapshot: Vec<u8> = store
        .connection()
        .query_row(
            "SELECT snapshot FROM crdt_snapshots WHERE document = ?1",
            params![id],
            |row| row.get(0),
        )
        .unwrap();
    document.import(&snapshot).unwrap();
    let mut statement = store
        .connection()
        .prepare("SELECT changes FROM crdt_updates WHERE document = ?1")
        .unwrap();
    let updates: Vec<Vec<u8>> = statement
        .query_map(params![id], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    for changes in updates {
        document.import(&changes).unwrap();
    }
    document.oplog_vv().keys().copied().collect()
}

#[test]
fn the_copies_are_written_with_this_devices_peer_id() {
    let mut store = SqlitePageStore::open_in_memory().unwrap();
    let mut page = page_with(&["Tomatoes"]);
    save(&mut store, &page);
    let device = DevicePeerId::new(42).unwrap();
    store.write_copies_as(device);
    // An open copy too: it opens again with the device's id.
    page.blocks[1].text = "Basil".into();
    save(&mut store, &page);
    let writer = 42 ^ draw_of(&store, page.id).unwrap();
    assert!(writers(&store, page.id).contains(&writer));
    assert_eq!(loro_copy(&store, &page), Some(page));
}

/// The draw saved with the copy of `document_id`.
fn draw_of(store: &SqlitePageStore, document_id: DocumentId) -> Option<u64> {
    saved_draw(store.connection(), document_id)
        .unwrap()
        .map(|draw| u64::from_le_bytes(draw.to_le_bytes()))
}

fn remove_for_good(store: &mut SqlitePageStore, document_id: DocumentId) {
    store
        .save_changes(&StoreChanges {
            removed_documents: vec![document_id],
            ..StoreChanges::default()
        })
        .unwrap();
}

#[test]
fn a_copy_keeps_its_writer_from_one_opening_to_the_next() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.db");
    let device = DevicePeerId::new(42).unwrap();
    let mut page = page_with(&["Tomatoes"]);
    let mut store = SqlitePageStore::open(&path).unwrap();
    store.write_copies_as(device);
    save(&mut store, &page);
    let draw = draw_of(&store, page.id);
    drop(store);

    let mut store = SqlitePageStore::open(&path).unwrap();
    store.write_copies_as(device);
    page.blocks[1].text = "Basil".into();
    save(&mut store, &page);

    assert_eq!(draw_of(&store, page.id), draw);
    assert_eq!(writers(&store, page.id), vec![42 ^ draw.unwrap()]);
}

#[test]
fn a_copy_started_again_writes_under_a_peer_id_never_used_in_it() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.db");
    let device = DevicePeerId::new(42).unwrap();
    let page = page_with(&["Tomatoes"]);
    let mut store = SqlitePageStore::open(&path).unwrap();
    store.write_copies_as(device);
    save(&mut store, &page);
    let first_writer = writers(&store, page.id);
    remove_for_good(&mut store, page.id);
    drop(store);

    // Opened again: the removed copy is gone with the opening, and the
    // page, written again, gets a copy from scratch.
    let mut store = SqlitePageStore::open(&path).unwrap();
    store.write_copies_as(device);
    save(&mut store, &page);

    let second_writer = writers(&store, page.id);
    assert_eq!(second_writer.len(), 1);
    assert!(!first_writer.contains(&second_writer[0]));
    assert_eq!(loro_copy(&store, &page), Some(page));
}

#[test]
fn a_document_back_after_its_removal_goes_on_with_its_copy() {
    let mut store = SqlitePageStore::open_in_memory().unwrap();
    store.write_copies_as(DevicePeerId::new(42).unwrap());
    let mut page = page_with(&["Tomatoes"]);
    save(&mut store, &page);
    page.blocks[1].text = "Tomatoes and basil".into();
    save(&mut store, &page);
    let history = writers(&store, page.id);
    let draw = draw_of(&store, page.id);
    remove_for_good(&mut store, page.id);
    assert_eq!(
        saved_rows(store.connection(), page.id).unwrap().map(|_| ()),
        None
    );

    // Brought back in the same opening (an undo).
    page.blocks[1].text = "Tomatoes, basil and mint".into();
    save(&mut store, &page);

    assert_eq!(draw_of(&store, page.id), draw);
    assert_eq!(writers(&store, page.id), history);
    assert_eq!(loro_copy(&store, &page), Some(page));
}
