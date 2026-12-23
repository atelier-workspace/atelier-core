//! Integration tests: a workspace saved to a database file, closed and opened
//! again, through the public API only, the way the app does (ADR 0007).

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use atelier_core::{
    AssetId, AssetReader, BlockKind, CalendarDate, Caret, CloseError, CoverPattern, DocumentId,
    EditKind, Page, PageCaret, PageCover, PageIcon, PagePropertiesValues, PageStore, Reminder,
    SearchableText, SqlitePageStore, StoreChanges, StoreError, StoredDocument, TextDate, TidyUp,
    TimeOfDay, Whiteboard, Workspace, WorkspaceError, WorkspaceKey, WorkspaceSettings,
};

/// Opens (or creates) the workspace saved in `path`.
fn open(path: &Path) -> Workspace {
    Workspace::open(SqlitePageStore::open(path).unwrap()).unwrap()
}

/// The ids, titles and parents of every document, in sidebar order: what
/// the user sees of the tree.
fn tree(workspace: &Workspace) -> Vec<(DocumentId, String, Option<DocumentId>)> {
    let mut documents = Vec::new();
    let mut pending: Vec<DocumentId> = workspace.root_documents().iter().rev().copied().collect();
    while let Some(document_id) = pending.pop() {
        let info = workspace.info(document_id).unwrap();
        documents.push((document_id, info.title.clone(), info.parent));
        pending.extend(info.children.iter().rev());
    }
    documents
}

fn caret_in(page: DocumentId) -> PageCaret {
    PageCaret {
        page,
        caret: Caret::new(0, 0),
    }
}

#[test]
fn a_user_writes_quits_and_finds_everything_back() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.db");

    let (travel, japan, kyoto, inbox, tree_before, japan_page_before) = {
        let mut workspace = open(&path);
        let travel = workspace.create_page("Travel");
        workspace.edit_page(travel, |page| {
            page.icon = Some(PageIcon::emoji("🌍"));
            page.replace_text(1, 0..0, "Ideas for next year")
        });
        let japan = workspace.create_sub_page(travel, 1, "Japan").unwrap();
        let kyoto = workspace.create_sub_page(japan, 1, "Kyoto").unwrap();
        workspace.edit_page(japan, |page| {
            let below = page.split(Caret::new(0, 5));
            page.turn_into(below.block, BlockKind::Todo { checked: false });
            page.replace_text(below.block, 0..0, "Book the ryokan 🏯");
        });
        let inbox = workspace.create_page("Inbox");
        workspace.save_changes().unwrap();
        let tree_before = tree(&workspace);
        let japan_page_before = workspace.open_page(japan).unwrap().clone();
        (travel, japan, kyoto, inbox, tree_before, japan_page_before)
    };

    let mut reopened = open(&path);
    assert_eq!(reopened.validate(), Ok(()));
    assert_eq!(reopened.root_documents(), [travel, inbox]);
    assert_eq!(tree(&reopened), tree_before);
    assert_eq!(
        reopened.info(travel).unwrap().icon,
        Some(PageIcon::emoji("🌍"))
    );
    assert_eq!(reopened.info(japan).unwrap().children, [kyoto]);
    // Page contents are read only when opened.
    assert!(!reopened.is_loaded(japan));
    assert_eq!(reopened.open_page(japan), Some(&japan_page_before));
    assert_eq!(reopened.validate(), Ok(()));
}

#[test]
fn settings_come_back_after_quitting() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.db");
    let settings = WorkspaceSettings {
        default_reminder_time: TimeOfDay::new(6, 45).unwrap(),
    };
    {
        let mut workspace = open(&path);
        assert_eq!(*workspace.settings(), WorkspaceSettings::default());
        workspace.set_settings(settings);
        workspace.save_changes().unwrap();
    }
    assert_eq!(*open(&path).settings(), settings);
}

#[test]
fn a_pattern_cover_comes_back_after_quitting() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.db");
    let page = {
        let mut workspace = open(&path);
        let page = workspace.create_page("Notes");
        workspace.edit_page(page, |page| {
            page.cover = Some(PageCover::Pattern(CoverPattern::DotGrid))
        });
        workspace.save_changes().unwrap();
        page
    };
    assert_eq!(
        open(&path).open_page(page).unwrap().cover,
        Some(PageCover::Pattern(CoverPattern::DotGrid))
    );
}

#[test]
fn a_cover_image_comes_back_after_quitting() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.db");
    let image_bytes = b"\x89PNG\r\n\x1a\n pixels".to_vec();
    let (page, image) = {
        let mut workspace = open(&path);
        let page = workspace.create_page("Trip");
        let image = workspace.add_image(image_bytes.clone()).unwrap();
        workspace.edit_page(page, |page| page.cover = Some(PageCover::centered(image)));
        workspace.save_changes().unwrap();
        (page, image)
    };
    let mut reopened = open(&path);
    assert_eq!(
        reopened.open_page(page).unwrap().cover.unwrap().image(),
        Some(image)
    );
    assert_eq!(
        reopened.asset(image).as_deref(),
        Some(image_bytes.as_slice())
    );
}

#[test]
fn changes_not_saved_before_closing_are_lost() {
    // This is why the app saves 1 second after the last change.
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.db");
    let page_id = {
        let mut workspace = open(&path);
        let page_id = workspace.create_page("Saved title");
        workspace.save_changes().unwrap();
        workspace.edit_page(page_id, |page| {
            page.blocks[0].text = "Never saved".to_string()
        });
        page_id
    };
    let reopened = open(&path);
    assert_eq!(reopened.info(page_id).unwrap().title, "Saved title");
}

#[test]
fn sub_pages_keep_their_order() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.db");
    let (parent, order_before) = {
        let mut workspace = open(&path);
        let parent = workspace.create_page("Parent");
        workspace.edit_page(parent, |page| {
            page.replace_text(1, 0..0, "first line");
        });
        // Created last, but placed first (under the title).
        let later = workspace
            .create_sub_page(parent, 1, "Below the text")
            .unwrap();
        let earlier = workspace
            .create_sub_page(parent, 0, "Right under the title")
            .unwrap();
        workspace.save_changes().unwrap();
        let order = workspace.info(parent).unwrap().children.clone();
        assert_eq!(order, [earlier, later]);
        (parent, order)
    };
    let reopened = open(&path);
    assert_eq!(reopened.info(parent).unwrap().children, order_before);
}

#[test]
fn deleted_pages_and_their_sub_pages_stay_deleted() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.db");
    let (kept, deleted, deleted_child) = {
        let mut workspace = open(&path);
        let kept = workspace.create_page("Kept");
        let deleted = workspace.create_page("Deleted");
        let deleted_child = workspace.create_sub_page(deleted, 1, "Child").unwrap();
        workspace.save_changes().unwrap();
        workspace.delete_page(deleted);
        workspace.save_changes().unwrap();
        (kept, deleted, deleted_child)
    };
    let mut reopened = open(&path);
    assert_eq!(reopened.root_documents(), [kept]);
    assert_eq!(reopened.info(deleted), None);
    assert_eq!(reopened.open_page(deleted_child), None);
    assert_eq!(reopened.document_count(), 1);
}

#[test]
fn undo_and_redo_after_a_save_are_saved_too() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.db");
    let mut workspace = open(&path);
    let parent = workspace.create_page("Parent");
    workspace.save_changes().unwrap();

    workspace.start_undo_step(caret_in(parent), EditKind::Other);
    let child = workspace.create_sub_page(parent, 1, "Child").unwrap();
    workspace.save_changes().unwrap();

    workspace.undo(caret_in(child));
    workspace.save_changes().unwrap();
    assert_eq!(open(&path).info(child), None, "undone, then saved");

    workspace.redo(caret_in(parent));
    workspace.save_changes().unwrap();
    let mut reopened = open(&path);
    assert_eq!(reopened.info(parent).unwrap().children, [child]);
    assert!(reopened.open_page(child).is_some());
    assert_eq!(reopened.validate(), Ok(()));
}

#[test]
fn deleting_a_saved_page_that_is_not_loaded_can_be_undone() {
    // The page is only in the database: undo must read it back from there.
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.db");
    let page_id = {
        let mut workspace = open(&path);
        let page_id = workspace.create_page("Only on disk");
        workspace.edit_page(page_id, |page| page.blocks[1].text = "content".to_string());
        workspace.save_changes().unwrap();
        page_id
    };
    let mut workspace = open(&path);
    assert!(!workspace.is_loaded(page_id));
    workspace.start_undo_step(caret_in(page_id), EditKind::Other);
    workspace.delete_page(page_id);
    workspace.undo(caret_in(page_id));
    workspace.save_changes().unwrap();

    let mut reopened = open(&path);
    assert_eq!(
        reopened.open_page(page_id).unwrap().blocks[1].text,
        "content"
    );
}

#[test]
fn a_damaged_page_is_reported_and_the_others_still_open() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.db");
    let (damaged, healthy) = {
        let mut workspace = open(&path);
        let damaged = workspace.create_page("Damaged");
        let healthy = workspace.create_page("Healthy");
        workspace.save_changes().unwrap();
        (damaged, healthy)
    };
    let connection = rusqlite::Connection::open(&path).unwrap();
    connection
        .execute(
            "UPDATE page_content SET content = x'0100ffff' WHERE id = ?1",
            [damaged.0.as_bytes().as_slice()],
        )
        .unwrap();
    drop(connection);

    let mut workspace = open(&path);
    assert_eq!(
        workspace.info(damaged).unwrap().title,
        "Damaged",
        "still listed"
    );
    assert_eq!(workspace.open_page(damaged), None);
    assert!(matches!(
        workspace.take_load_errors().as_slice(),
        [StoreError::DamagedPage(id, _)] if *id == damaged
    ));
    assert!(workspace.open_page(healthy).is_some());
    assert!(workspace.take_load_errors().is_empty());
}

#[test]
fn backlinks_come_back_without_loading_the_pages() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.db");
    let (kyoto, travel) = {
        let mut workspace = open(&path);
        let kyoto = workspace.create_page("Kyoto");
        let travel = workspace.create_page("Travel");
        workspace.edit_page(travel, |page| page.insert_mention(Caret::new(1, 0), kyoto));
        workspace.save_changes().unwrap();
        (kyoto, travel)
    };
    let workspace = open(&path);
    assert_eq!(workspace.backlinks(kyoto), [travel]);
    assert!(workspace.page(travel).is_none(), "read from the index only");
}

#[test]
fn a_workspace_whose_pages_dont_form_a_tree_is_not_opened() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.db");
    drop(open(&path));
    // A sub-page whose parent doesn't exist.
    let connection = rusqlite::Connection::open(&path).unwrap();
    connection
        .execute(
            "INSERT INTO pages (id, kind, parent, position, title, mentions, block_assets, view_blocks, made_in_a_page, reminders) \
             VALUES (?1, 'page', ?2, 0, 'Orphan', x'', x'', x'00', 0, x'00')",
            [
                DocumentId::new().0.as_bytes().as_slice(),
                DocumentId::new().0.as_bytes().as_slice(),
            ],
        )
        .unwrap();
    drop(connection);

    let result = Workspace::open(SqlitePageStore::open(&path).unwrap());
    assert!(matches!(
        result.err(),
        Some(StoreError::InconsistentIndex(
            WorkspaceError::MisplacedDocument(_)
        ))
    ));
}

#[test]
fn hundreds_of_nested_pages_come_back_intact() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.db");
    let tree_before = {
        let mut workspace = open(&path);
        let mut parents = vec![workspace.create_page("Root")];
        for number in 0..500 {
            let parent = parents[number % parents.len()];
            let last_block = workspace.open_page(parent).unwrap().blocks.len() - 1;
            let child = workspace
                .create_sub_page(parent, last_block, format!("Page {number}"))
                .unwrap();
            parents.push(child);
            // Save now and then, as the app does.
            if number % 50 == 0 {
                workspace.save_changes().unwrap();
            }
        }
        workspace.save_changes().unwrap();
        tree(&workspace)
    };
    let reopened = open(&path);
    assert_eq!(reopened.document_count(), 501);
    assert_eq!(tree(&reopened), tree_before);
    assert_eq!(reopened.validate(), Ok(()));
}

/// A file of `size` bytes that doesn't compress, like a photo or a zip.
fn incompressible_file(size: usize) -> Vec<u8> {
    (0..size as u32)
        .map(|index| (index.wrapping_mul(2_654_435_761) >> 24) as u8)
        .collect()
}

#[test]
fn a_deleted_file_leaves_the_database_and_the_disk_when_the_app_closes() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.db");
    let key = WorkspaceKey::generate().unwrap();
    let open_encrypted =
        || Workspace::open(SqlitePageStore::open_encrypted(&path, &key).unwrap()).unwrap();
    let file_size = || std::fs::metadata(&path).unwrap().len();

    let mut workspace = open_encrypted();
    let page = workspace.create_page("Trip");
    let archive = workspace.add_file(incompressible_file(3_000_000)).unwrap();
    let photo = workspace
        .add_image(b"\x89PNG\r\n\x1a\n pixels".to_vec())
        .unwrap();
    workspace.edit_page(page, |page| {
        page.place_file_block(0, archive, 3_000_000, "Photos.zip");
        page.place_image_block(1, photo);
    });
    workspace.save_changes().unwrap();
    workspace.start_undo_step(caret_in(page), EditKind::Other);
    workspace.edit_page(page, |page| {
        page.blocks
            .retain(|block| !matches!(block.kind, BlockKind::File { .. }))
    });
    // Closed with something to undo: the undo history goes with the
    // workspace, so the file can go.
    assert_eq!(
        workspace.close(Duration::from_secs(5)).unwrap(),
        TidyUp {
            removed_assets: 1,
            finished: true
        }
    );
    assert!(file_size() < 1_000_000, "its space went back to the disk");

    let mut reopened = open_encrypted();
    assert!(reopened.asset(archive).is_none());
    assert!(reopened.asset(photo).is_some(), "still in a block");
}

#[test]
fn what_closing_has_no_time_for_waits_for_the_next_closing() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.db");
    let open = || Workspace::open(SqlitePageStore::open(&path).unwrap()).unwrap();
    let mut workspace = open();
    let unused = workspace.add_file(b"PK archive".to_vec()).unwrap();
    assert_eq!(
        workspace.close(Duration::ZERO).unwrap(),
        TidyUp {
            removed_assets: 0,
            finished: false
        },
        "saved, but no time to delete"
    );
    let mut reopened = open();
    assert!(reopened.asset(unused).is_some());
    assert_eq!(
        reopened.close(Duration::from_secs(5)).unwrap(),
        TidyUp {
            removed_assets: 1,
            finished: true
        }
    );
}

#[test]
fn the_space_goes_back_even_after_images_were_read_on_another_thread() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.db");
    let key = WorkspaceKey::generate().unwrap();
    let open_encrypted =
        || Workspace::open(SqlitePageStore::open_encrypted(&path, &key).unwrap()).unwrap();
    let mut workspace = open_encrypted();
    let page = workspace.create_page("Trip");
    let photo = workspace
        .add_image(b"\x89PNG\r\n\x1a\n pixels".to_vec())
        .unwrap();
    let archive = workspace.add_file(incompressible_file(3_000_000)).unwrap();
    workspace.edit_page(page, |page| page.place_image_block(0, photo));
    workspace.save_changes().unwrap();
    // The app shows the photo: its reader opens a second connection.
    let pending = workspace.pending_asset(photo);
    let read = std::thread::spawn(move || pending.read()).join().unwrap();
    assert!(read.unwrap().is_some());
    assert_eq!(
        workspace.close(Duration::from_secs(5)).unwrap(),
        TidyUp {
            removed_assets: 1,
            finished: true
        }
    );
    let wal = folder.path().join("workspace.db-wal");
    let size_on_disk = std::fs::metadata(&path).unwrap().len()
        + std::fs::metadata(&wal).map_or(0, |metadata| metadata.len());
    assert!(
        size_on_disk < 1_000_000,
        "{size_on_disk} bytes left on disk"
    );
    assert!(open_encrypted().asset(archive).is_none());
}

/// The files of the workspace folder, by name.
fn files_in(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn closing_leaves_only_the_database_even_after_images_were_shown() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.db");
    let mut workspace = open(&path);
    let page = workspace.create_page("Trip");
    let photo = workspace
        .add_image(b"\x89PNG\r\n\x1a\n pixels".to_vec())
        .unwrap();
    workspace.edit_page(page, |page| page.place_image_block(0, photo));
    workspace.save_changes().unwrap();
    // The app shows the photo: its reader opens its own connection.
    let pending = workspace.pending_asset(photo);
    let read = std::thread::spawn(move || pending.read()).join().unwrap();
    assert!(read.unwrap().is_some());
    workspace.close(Duration::from_secs(5)).unwrap();
    assert_eq!(
        files_in(folder.path()),
        ["workspace.db"],
        "the write-ahead log and its shared memory are gone"
    );
}

#[test]
fn an_image_read_after_closing_fails_and_leaves_the_folder_tidy() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.db");
    let mut workspace = open(&path);
    let page = workspace.create_page("Trip");
    let photo = workspace
        .add_image(b"\x89PNG\r\n\x1a\n pixels".to_vec())
        .unwrap();
    workspace.edit_page(page, |page| page.place_image_block(0, photo));
    workspace.save_changes().unwrap();
    // An image still waiting to be read when the app quits.
    let shown_before = workspace.pending_asset(photo);
    let late = workspace.pending_asset(photo);
    assert!(shown_before.read().unwrap().is_some());
    workspace.close(Duration::from_secs(5)).unwrap();
    assert!(late.read().is_err(), "the workspace is closed");
    assert_eq!(files_in(folder.path()), ["workspace.db"]);
    assert!(open(&path).asset(photo).is_some(), "nothing was lost");
}

/// A database file whose saves can be made to fail, like a full disk.
struct FailingStore {
    database: SqlitePageStore,
    saves_fail: Arc<AtomicBool>,
}

impl PageStore for FailingStore {
    fn load_index(&self) -> Result<Vec<StoredDocument>, StoreError> {
        self.database.load_index()
    }
    fn load_page(&self, page_id: DocumentId) -> Result<Option<Page>, StoreError> {
        self.database.load_page(page_id)
    }
    fn load_whiteboard(&self, whiteboard_id: DocumentId) -> Result<Option<Whiteboard>, StoreError> {
        self.database.load_whiteboard(whiteboard_id)
    }
    fn load_property_values(
        &self,
        page_ids: &[DocumentId],
    ) -> Result<Vec<(DocumentId, PagePropertiesValues)>, StoreError> {
        self.database.load_property_values(page_ids)
    }
    fn load_settings(&self) -> Result<Option<WorkspaceSettings>, StoreError> {
        self.database.load_settings()
    }
    fn load_workspace_name(&self) -> Result<Option<String>, StoreError> {
        self.database.load_workspace_name()
    }
    fn load_asset(&self, asset_id: AssetId) -> Result<Option<Vec<u8>>, StoreError> {
        self.database.load_asset(asset_id)
    }
    fn asset_reader(&self) -> Option<AssetReader> {
        self.database.asset_reader()
    }
    fn remove_assets_except(&mut self, kept: &[AssetId]) -> Result<usize, StoreError> {
        self.database.remove_assets_except(kept)
    }
    fn tidy_up(&mut self, kept: &[AssetId], deadline: Instant) -> Result<TidyUp, StoreError> {
        self.database.tidy_up(kept, deadline)
    }
    fn search_content(&self, words: &[String]) -> Result<Vec<DocumentId>, StoreError> {
        self.database.search_content(words)
    }
    fn load_searchable_text(
        &self,
        document_id: DocumentId,
    ) -> Result<Option<SearchableText>, StoreError> {
        self.database.load_searchable_text(document_id)
    }
    fn save_changes(&mut self, changes: &StoreChanges<'_>) -> Result<(), StoreError> {
        if self.saves_fail.load(Ordering::SeqCst) {
            return Err(StoreError::Database("database or disk is full".to_string()));
        }
        self.database.save_changes(changes)
    }
}

#[test]
fn closing_when_saving_fails_gives_the_workspace_back_with_its_changes() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.db");
    let saves_fail = Arc::new(AtomicBool::new(false));
    let mut workspace = Workspace::open(FailingStore {
        database: SqlitePageStore::open(&path).unwrap(),
        saves_fail: Arc::clone(&saves_fail),
    })
    .unwrap();
    let page = workspace.create_page("Diary");
    workspace.save_changes().unwrap();
    workspace.edit_page(page, |page| page.blocks[0].text = "Last words".to_string());

    saves_fail.store(true, Ordering::SeqCst);
    let Err(CloseError::NotSaved { workspace, error }) = workspace.close(Duration::from_secs(5))
    else {
        panic!("closing can't succeed without saving");
    };
    assert_eq!(
        error,
        StoreError::Database("database or disk is full".to_string())
    );
    assert!(workspace.has_unsaved_changes(), "the changes are kept");

    // Room on the disk again: the app tries again.
    saves_fail.store(false, Ordering::SeqCst);
    workspace.close(Duration::from_secs(5)).unwrap();
    let mut reopened = open(&path);
    assert_eq!(
        reopened.open_page(page).unwrap().blocks[0].text,
        "Last words"
    );
}

/// A page saved with a block deeper than the tree allows (a bug of an
/// editing operation) still opens: its depths are repaired, nothing is
/// lost, the repair is reported, and the next save writes it repaired
/// (ADR 0026).
#[test]
fn a_page_saved_with_a_misplaced_depth_opens_repaired() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.db");
    let mut broken = Page::new("Notes");
    broken
        .blocks
        .push(atelier_core::Block::new(BlockKind::Divider, ""));
    broken
        .blocks
        .push(atelier_core::Block::new(BlockKind::Paragraph, "Too deep").at_depth(1));
    let too_deep = broken.blocks.len() - 1;
    assert_eq!(
        broken.validate(),
        Err(atelier_core::InvariantError::MisplacedDepth(too_deep))
    );
    SqlitePageStore::open(&path)
        .unwrap()
        .save_changes(&StoreChanges {
            saved_pages: vec![&broken],
            ..StoreChanges::default()
        })
        .unwrap();

    let mut workspace = open(&path);
    let page = workspace.open_page(broken.id).expect("the page opens");
    assert_eq!(page.blocks[too_deep].text, "Too deep", "nothing is lost");
    assert_eq!(page.blocks[too_deep].depth, 0);
    assert_eq!(
        workspace.take_page_repairs(),
        [(
            broken.id,
            atelier_core::InvariantError::MisplacedDepth(too_deep)
        )]
    );
    assert!(workspace.take_load_errors().is_empty());
    workspace.save_changes().unwrap();
    drop(workspace);

    let store = SqlitePageStore::open(&path).unwrap();
    let saved = store.load_page(broken.id).expect("saved repaired").unwrap();
    assert_eq!(saved.blocks[too_deep].depth, 0);
}

#[test]
fn reminders_are_found_from_the_index_after_reopening() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.db");
    let christmas = CalendarDate::new(2026, 12, 25).unwrap();
    let travel = {
        let mut workspace = open(&path);
        let travel = workspace.create_page("Travel");
        let date = TextDate {
            reminder: Some(Reminder::AtTime),
            ..christmas.into()
        };
        workspace.edit_page(travel, |page| page.insert_date(Caret::new(1, 0), date));
        workspace.save_changes().unwrap();
        travel
    };
    let workspace = open(&path);
    let upcoming = workspace.upcoming_reminders(CalendarDate::new(2026, 12, 1).unwrap());
    assert_eq!(upcoming.len(), 1);
    assert_eq!(upcoming[0].page, travel);
    assert!(workspace.page(travel).is_none(), "read from the index only");
}

#[test]
fn the_facts_of_a_board_count_its_ink_and_its_images_once_saved() {
    let folder = tempfile::tempdir().unwrap();
    let mut workspace = open(&folder.path().join("workspace.db"));
    let board = workspace.create_whiteboard("Plan");
    assert_eq!(workspace.document_facts(board), Ok(None), "not saved yet");

    workspace.save_changes().unwrap();
    let empty = workspace.document_facts(board).unwrap().unwrap();
    assert!(empty.saved_at.is_some());
    assert!(empty.size_in_bytes > 0);

    let stroke = atelier_core::Stroke {
        id: atelier_core::ElementId::new(),
        layer: 0,
        tool: atelier_core::StrokeTool::Pen,
        color: atelier_core::StrokeColor::Named(atelier_core::OptionColor::Blue),
        width: 32,
        started_at: 0.0,
        transform: None,
        mask: None,
        random_seed: 0,
        engine: None,
        points: (0..200u32)
            .map(|step| {
                let place = atelier_core::CanvasPoint::new(step as f32, (step % 7) as f32);
                atelier_core::StrokePoint::new(place, step * 8)
            })
            .collect(),
    };
    workspace.edit_whiteboard(board, |board| board.add_stroke(stroke));
    workspace.save_changes().unwrap();
    let drawn = workspace.document_facts(board).unwrap().unwrap();
    assert!(drawn.size_in_bytes > empty.size_in_bytes);
}
