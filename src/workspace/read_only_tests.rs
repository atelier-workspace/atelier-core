//! A read-only workspace (ADR 0039) refuses every change: each method that
//! would change it is called, and the workspace, its undo history and its
//! database file are checked to be exactly as they were.

use std::path::Path;
use std::time::Duration;

use super::*;
use crate::caret::Caret;
use crate::crypto::WorkspaceKey;
use crate::database::DatabaseError;
use crate::database::{OptionColor, PropertyType, PropertyValue};
use crate::ids::{PropertyId, SelectOptionId, ViewId};
use crate::import::{ExportFiles, ImportError};
use crate::page::BlockPlace;
use crate::storage::SqlitePageStore;
use crate::whiteboard::{CanvasOffset, CanvasPoint, DocumentDisplay};

/// The documents of the workspace the test reads.
#[derive(Clone, Copy)]
struct Documents {
    page: DocumentId,
    child: DocumentId,
    database: DocumentId,
    row: DocumentId,
    whiteboard: DocumentId,
    card: DocumentId,
    trashed: DocumentId,
}

/// Saves, in an encrypted database at `path`, a workspace with a page and
/// its sub-page, a database and a row, a whiteboard and a card, a file
/// and a page in the Bin.
fn save_a_workspace(path: &Path, key: &WorkspaceKey) -> Documents {
    let mut workspace =
        Workspace::open(SqlitePageStore::open_encrypted(path, key).unwrap()).unwrap();
    let page = workspace.create_page("Notes");
    workspace
        .edit_page(page, |page| {
            page.blocks[1].text = "Read me, never change me".to_string()
        })
        .unwrap();
    let child = workspace.create_sub_page(page, 1, "Child").unwrap();
    let database = workspace.create_database("Books");
    let row = workspace.add_database_row(database, "Dune").unwrap();
    workspace
        .add_property(database, "Author", PropertyType::Text)
        .unwrap();
    let whiteboard = workspace.create_whiteboard("Board");
    let card = workspace
        .create_on_whiteboard(
            whiteboard,
            DocumentKind::Page,
            "Card",
            CanvasPoint { x: 10.0, y: 20.0 },
        )
        .unwrap();
    workspace.add_file(b"a file".to_vec()).unwrap();
    let trashed = workspace.create_page("Old");
    workspace.move_to_trash(trashed).unwrap();
    workspace.rename_workspace("Mine");
    workspace.close(Duration::from_secs(5)).unwrap();
    Documents {
        page,
        child,
        database,
        row,
        whiteboard,
        card,
        trashed,
    }
}

/// Everything the workspace shows, as text: the index, the content of
/// every document, the Bin, the settings, the name and the revision.
fn transcript(workspace: &mut Workspace, documents: &Documents) -> String {
    let mut ids: Vec<DocumentId> = workspace.index.keys().copied().collect();
    ids.sort_by_key(|id| id.0);
    let mut text = String::new();
    for id in ids {
        text.push_str(&format!("{:#?}\n", workspace.info(id)));
    }
    for id in [
        documents.page,
        documents.child,
        documents.row,
        documents.card,
    ] {
        text.push_str(&format!("{:#?}\n", workspace.open_page(id)));
    }
    text.push_str(&format!(
        "{:#?}\n",
        workspace.open_database(documents.database)
    ));
    text.push_str(&format!(
        "{:#?}\n",
        workspace.open_whiteboard(documents.whiteboard)
    ));
    text.push_str(&format!(
        "{:?} {:?} {:?} {:?} {}\n",
        workspace.root_documents,
        workspace.trash(),
        workspace.settings(),
        workspace.name(),
        workspace.revision(),
    ));
    text
}

/// Every file of `folder`, by name, with its bytes.
fn files_of(folder: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<(String, Vec<u8>)> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (
                entry.file_name().to_string_lossy().into_owned(),
                std::fs::read(entry.path()).unwrap(),
            )
        })
        .collect();
    files.sort();
    files
}

#[test]
fn a_read_only_workspace_refuses_every_change_and_writes_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.db");
    let key = WorkspaceKey::generate().unwrap();
    let documents = save_a_workspace(&path, &key);
    let files_before = files_of(folder.path());
    let mut workspace =
        Workspace::open(SqlitePageStore::open_read_only(&path, &key).unwrap()).unwrap();
    assert!(workspace.is_read_only());
    let before = transcript(&mut workspace, &documents);
    let Documents {
        page,
        child,
        database,
        row,
        whiteboard,
        card,
        trashed,
    } = documents;
    let caret = PageCaret {
        page,
        caret: Caret::new(1, 0),
    };
    let here = CanvasPoint { x: 0.0, y: 0.0 };
    let views = ViewsOwner::Database(database);

    // Creating.
    let new_page = workspace.create_page("New");
    assert_eq!(
        workspace.info(new_page),
        None,
        "the id belongs to no document"
    );
    let new_database = workspace.create_database("New");
    assert_eq!(workspace.info(new_database), None);
    let new_whiteboard = workspace.create_whiteboard("New");
    assert_eq!(workspace.info(new_whiteboard), None);
    assert_eq!(workspace.create_sub_page(page, 1, "New"), None);
    assert_eq!(workspace.create_sub_database(page, 1, "New"), None);
    assert_eq!(workspace.create_sub_whiteboard(page, 1, "New"), None);
    assert_eq!(
        workspace.create_on_whiteboard(whiteboard, DocumentKind::Page, "New", here),
        None
    );
    assert_eq!(workspace.copy_page(page, PagePlace::After(page)), None);
    assert_eq!(
        workspace.copy_page_without_rows(database, PagePlace::After(page)),
        None
    );
    assert_eq!(workspace.collapse_blocks_to_page(page, 1..2), None);
    assert_eq!(workspace.collapse_cards_to_page(whiteboard, &[card]), None);
    assert!(matches!(
        workspace.import_export(ExportFiles::new()),
        Err(ImportError::ReadOnly)
    ));

    // Editing.
    workspace.start_undo_step(caret, EditKind::Typing);
    assert_eq!(
        workspace.edit_page(page, |page| page.blocks[1].text.clear()),
        None
    );
    assert_eq!(workspace.delete_blocks(page, 1..2), None);
    assert_eq!(workspace.set_document_icon(page, None), None);
    assert_eq!(
        workspace.edit_whiteboard(whiteboard, |board| board.title.clear()),
        None
    );
    assert_eq!(workspace.rename_whiteboard(whiteboard, "Renamed"), None);
    workspace.rename_workspace("Renamed");
    let mut settings = *workspace.settings();
    settings.default_reminder_time = crate::dates::TimeOfDay::new(6, 15).unwrap();
    workspace.set_settings(settings);
    assert_eq!(workspace.undo(caret), None);
    assert_eq!(workspace.redo(caret), None);

    // Moving.
    assert!(!workspace.move_page(child, PagePlace::After(page)));
    assert!(!workspace.move_pages(&[child], PagePlace::After(page)));
    assert!(!workspace.move_page_into_page(
        child,
        page,
        BlockPlace {
            before: 1,
            depth: 0
        }
    ));
    assert!(!workspace.move_page_onto_whiteboard(child, whiteboard, here));
    assert!(!workspace.move_page_into_database(child, database));
    assert!(!workspace.move_whiteboard_card(whiteboard, card, here));
    let element = workspace.whiteboard(whiteboard).unwrap().elements[0].id;
    let clip = workspace.whiteboard(whiteboard).unwrap().copy(&[element]);
    assert!(
        workspace
            .paste_on_whiteboard(whiteboard, &clip, CanvasOffset { x: 1.0, y: 1.0 })
            .is_empty()
    );
    assert!(!workspace.remove_from_whiteboard(whiteboard, &[element]));
    assert!(!workspace.show_on_whiteboard(whiteboard, element, DocumentDisplay::Content));
    assert_eq!(
        workspace.place_link_on_whiteboard(whiteboard, page, here),
        None
    );

    // Databases.
    let refused = Err(DatabaseError::ReadOnlyWorkspace);
    assert_eq!(
        workspace.add_database_row(database, "New").map(|_| ()),
        refused
    );
    assert_eq!(
        workspace
            .add_property(database, "New", PropertyType::Text)
            .map(|_| ()),
        refused
    );
    assert_eq!(
        workspace
            .add_option(database, PropertyId::new(), "New", OptionColor::Default)
            .map(|_| ()),
        refused
    );
    assert_eq!(workspace.edit_database(database, |_, _| Ok(())), refused);
    assert_eq!(workspace.set_database_locked(database, true), refused);
    assert_eq!(
        workspace.set_property_value(row, PropertyId::new(), PropertyValue::Text("x".into())),
        refused
    );
    assert_eq!(
        workspace.clear_property_value(row, PropertyId::new()),
        refused
    );
    assert_eq!(
        workspace.move_card(views, ViewId::new(), row, Some(SelectOptionId::new()), None),
        refused
    );
    assert_eq!(workspace.edit_views(views, |_| Ok(())), refused);
    assert_eq!(
        workspace
            .push_view_to_data_source(views, ViewId::new())
            .map(|_| ()),
        refused
    );
    assert_eq!(
        workspace
            .create_database_view(
                page,
                1,
                ViewSource::New {
                    title: "New".into()
                }
            )
            .map(|_| ()),
        refused
    );

    // The Bin and the files.
    assert_eq!(workspace.move_to_trash(child), None);
    assert_eq!(workspace.delete_page(child), None);
    assert_eq!(workspace.restore(trashed), None);
    assert_eq!(workspace.empty_trash(), 0);
    assert_eq!(
        workspace.add_file(b"new".to_vec()),
        Err(AssetError::ReadOnly)
    );
    assert_eq!(workspace.add_image(Vec::new()), Err(AssetError::ReadOnly));
    assert_eq!(workspace.remove_unused_images(), Err(StoreError::ReadOnly));

    assert_eq!(transcript(&mut workspace, &documents), before);
    assert_eq!(workspace.save_changes(), Ok(()));
    assert!(matches!(
        workspace.close(Duration::from_secs(5)),
        Ok(TidyUp {
            removed_assets: 0,
            finished: true
        })
    ));
    assert_eq!(files_of(folder.path()), files_before);
}

#[test]
fn any_workspace_can_be_made_read_only_after_saving_its_changes() {
    let mut workspace = Workspace::new();
    let page = workspace.create_page("Kept");
    let caret = PageCaret {
        page,
        caret: Caret::new(1, 0),
    };
    workspace.start_undo_step(caret, EditKind::Typing);
    workspace
        .edit_page(page, |page| page.blocks[1].text = "typed".to_string())
        .unwrap();

    let mut workspace = workspace.into_read_only().unwrap();

    assert!(workspace.is_read_only());
    assert!(!workspace.has_unsaved_changes(), "saved before");
    assert_eq!(workspace.undo(caret), None, "the history is gone");
    assert_eq!(workspace.open_page(page).unwrap().blocks[1].text, "typed");
    assert_eq!(workspace.move_to_trash(page), None);
    assert_eq!(workspace.documents_matching("kept"), vec![page]);
}
