//! Two devices of one workspace, each with its own database and peer id,
//! exchanging changes the way the transport will.

use super::*;
use crate::caret::Caret;
use crate::ids::DevicePeerId;
use crate::storage::SqlitePageStore;
use crate::whiteboard::Whiteboard;
use crate::workspace::{DocumentInfo, EditKind, PageCaret, PagePlace, WorkspaceSettings};

/// A device: a workspace saved in its own database, written with its own
/// peer id.
fn device(peer_id: u64) -> Workspace {
    let mut workspace = Workspace::open(SqlitePageStore::open_in_memory().unwrap()).unwrap();
    workspace
        .store
        .write_copies_as(DevicePeerId::new(peer_id).unwrap());
    workspace
}

/// The two devices catch up: each tells its versions, sends what the
/// other lacks, and merges what it receives.
fn sync(mac: &mut Workspace, tablet: &mut Workspace) {
    let mac_versions = mac.sync_versions().unwrap();
    let tablet_versions = tablet.sync_versions().unwrap();
    let to_tablet = mac.changes_for(&tablet_versions).unwrap();
    let to_mac = tablet.changes_for(&mac_versions).unwrap();
    tablet.receive_changes(&to_tablet).unwrap();
    mac.receive_changes(&to_mac).unwrap();
}

/// One document as the user sees it.
#[derive(Debug, PartialEq)]
enum Content {
    Page(Page),
    Whiteboard(Whiteboard),
}

/// What the user sees of a workspace: every document, where it is and
/// what it holds, the sidebar, the name, the settings and the favourites.
#[derive(Debug, PartialEq)]
struct Seen {
    documents: Vec<(DocumentInfo, Content)>,
    root_documents: Vec<DocumentId>,
    name: String,
    settings: WorkspaceSettings,
    favourites: Vec<DocumentId>,
}

fn seen(workspace: &mut Workspace) -> Seen {
    assert_eq!(workspace.validate(), Ok(()));
    let mut ids: Vec<DocumentId> = workspace.index.keys().copied().collect();
    ids.sort();
    let documents = ids
        .into_iter()
        .map(|document_id| {
            let info = workspace.info(document_id).unwrap().clone();
            let content = match info.kind {
                DocumentKind::Whiteboard => {
                    Content::Whiteboard(workspace.open_whiteboard(document_id).unwrap().clone())
                }
                _ => Content::Page(workspace.open_page(document_id).unwrap().clone()),
            };
            (info, content)
        })
        .collect();
    Seen {
        documents,
        root_documents: workspace.root_documents().to_vec(),
        name: workspace.name().to_string(),
        settings: *workspace.settings(),
        favourites: workspace.favourites(),
    }
}

fn type_at_end(workspace: &mut Workspace, page_id: DocumentId, block_index: usize, text: &str) {
    workspace.edit_page(page_id, |page| {
        let end = page.blocks[block_index].text.len();
        page.replace_text(block_index, end..end, text);
    });
}

/// A workspace with a bit of everything, on the Mac.
fn garden_on_mac() -> (Workspace, DocumentId) {
    let mut mac = device(1);
    mac.rename_workspace("Garden");
    let journal = mac.create_page("Journal");
    type_at_end(&mut mac, journal, 1, "Sowed tomatoes");
    let seeds = mac.create_sub_page(journal, 1, "Seeds").unwrap();
    type_at_end(&mut mac, seeds, 1, "Cherry, Roma");
    let plants = mac.create_database("Plants");
    mac.add_database_row(plants, "Basil").unwrap();
    mac.add_database_row(plants, "Mint").unwrap();
    mac.create_whiteboard("Beds");
    mac.add_to_favourites(seeds);
    mac.save_changes().unwrap();
    (mac, journal)
}

#[test]
fn a_new_device_receives_the_whole_workspace() {
    let (mut mac, _) = garden_on_mac();
    let mut tablet = device(2);

    sync(&mut mac, &mut tablet);

    assert_eq!(seen(&mut tablet), seen(&mut mac));
}

#[test]
fn edits_of_two_blocks_on_two_devices_are_both_kept() {
    let (mut mac, journal) = garden_on_mac();
    let mut tablet = device(2);
    sync(&mut mac, &mut tablet);

    type_at_end(&mut mac, journal, 0, " 2027");
    type_at_end(&mut tablet, journal, 1, " and basil");
    sync(&mut mac, &mut tablet);

    let page = mac.open_page(journal).unwrap();
    assert_eq!(page.title(), "Journal 2027");
    assert_eq!(page.blocks[1].text, "Sowed tomatoes and basil");
    assert_eq!(seen(&mut tablet), seen(&mut mac));
}

#[test]
fn a_page_moved_on_one_device_and_edited_on_the_other_is_both() {
    let (mut mac, journal) = garden_on_mac();
    let mut tablet = device(2);
    sync(&mut mac, &mut tablet);
    let seeds = mac.info(journal).unwrap().children[0];
    let ideas = mac.create_page("Ideas");
    mac.save_changes().unwrap();
    sync(&mut mac, &mut tablet);

    assert!(mac.move_page(seeds, PagePlace::Inside(ideas)));
    type_at_end(&mut tablet, seeds, 1, ", San Marzano");
    sync(&mut mac, &mut tablet);

    assert_eq!(tablet.info(seeds).unwrap().parent, Some(ideas));
    assert_eq!(tablet.info(ideas).unwrap().children, [seeds]);
    assert!(tablet.info(journal).unwrap().children.is_empty());
    assert_eq!(
        tablet.open_page(seeds).unwrap().blocks[1].text,
        "Cherry, Roma, San Marzano"
    );
    assert_eq!(seen(&mut tablet), seen(&mut mac));
}

#[test]
fn a_page_deleted_on_one_device_loses_the_mention_made_on_the_other() {
    let (mut mac, journal) = garden_on_mac();
    let mut tablet = device(2);
    let old_notes = mac.create_page("Old notes");
    mac.save_changes().unwrap();
    sync(&mut mac, &mut tablet);

    mac.delete_page(old_notes);
    tablet.edit_page(journal, |page| {
        page.insert_mention(Caret::new(1, 0), old_notes)
    });
    sync(&mut mac, &mut tablet);
    // The tablet's repair reaches the Mac at the next exchange.
    sync(&mut mac, &mut tablet);

    assert!(tablet.info(old_notes).is_none());
    assert!(tablet.info(journal).unwrap().mentions.is_empty());
    assert_eq!(seen(&mut tablet), seen(&mut mac));
}

#[test]
fn a_page_open_on_a_device_shows_the_changes_it_receives() {
    let (mut mac, journal) = garden_on_mac();
    let mut tablet = device(2);
    sync(&mut mac, &mut tablet);
    tablet.open_page(journal);

    type_at_end(&mut mac, journal, 1, " and basil");
    mac.save_changes().unwrap();
    let to_tablet = mac.changes_for(&tablet.sync_versions().unwrap()).unwrap();
    let received = tablet.receive_changes(&to_tablet).unwrap();

    assert_eq!(received.saved_documents, [journal]);
    assert_eq!(
        tablet.page(journal).unwrap().blocks[1].text,
        "Sowed tomatoes and basil"
    );
}

#[test]
fn receiving_the_same_changes_twice_changes_nothing() {
    let (mut mac, _) = garden_on_mac();
    let mut tablet = device(2);
    let everything = mac.changes_for(&SyncVersions::default()).unwrap();
    tablet.receive_changes(&everything).unwrap();
    let revision = tablet.revision();

    let received = tablet.receive_changes(&everything).unwrap();

    assert!(received.is_empty());
    assert_eq!(tablet.revision(), revision);
    assert!(
        mac.changes_for(&tablet.sync_versions().unwrap())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn undo_forgets_the_steps_on_a_document_another_device_changed() {
    let (mut mac, journal) = garden_on_mac();
    let mut tablet = device(2);
    sync(&mut mac, &mut tablet);
    let other = tablet.create_page("Shopping");
    let caret = PageCaret {
        page: journal,
        caret: Caret::new(1, 0),
    };
    tablet.start_undo_step(caret, EditKind::Other);
    type_at_end(&mut tablet, other, 1, "Compost");
    tablet.start_undo_step(caret, EditKind::Other);
    type_at_end(&mut tablet, journal, 1, " on the tablet");

    type_at_end(&mut mac, journal, 0, " 2027");
    sync(&mut mac, &mut tablet);

    // The step on the journal, and the one before it, are gone.
    assert!(!tablet.history.can_undo());
    assert_eq!(
        tablet.page(journal).unwrap().blocks[1].text,
        "Sowed tomatoes on the tablet"
    );
}

#[test]
fn a_read_only_workspace_refuses_changes() {
    let (mut mac, _) = garden_on_mac();
    let everything = mac.changes_for(&SyncVersions::default()).unwrap();
    let mut tablet = device(2);
    tablet.store = Box::new(super::super::store::ReadOnlyStore(std::mem::replace(
        &mut tablet.store,
        Box::new(crate::workspace::MemoryPageStore::default()),
    )));

    assert_eq!(
        tablet.receive_changes(&everything),
        Err(StoreError::ReadOnly)
    );
}

#[test]
fn rows_added_to_a_database_on_two_devices_are_all_kept() {
    let (mut mac, _) = garden_on_mac();
    let mut tablet = device(2);
    sync(&mut mac, &mut tablet);
    let plants = *mac
        .root_documents()
        .iter()
        .find(|id| mac.info(**id).unwrap().kind == DocumentKind::Database)
        .unwrap();

    let thyme = mac.add_database_row(plants, "Thyme").unwrap();
    let sage = tablet.add_database_row(plants, "Sage").unwrap();
    sync(&mut mac, &mut tablet);

    let rows = &mac.info(plants).unwrap().children;
    assert_eq!(rows.len(), 4);
    assert!(rows.contains(&thyme) && rows.contains(&sage));
    assert_eq!(seen(&mut tablet), seen(&mut mac));
}

#[test]
fn a_page_moved_to_the_bin_on_one_device_keeps_the_edit_of_the_other() {
    let (mut mac, journal) = garden_on_mac();
    let mut tablet = device(2);
    sync(&mut mac, &mut tablet);
    let seeds = mac.info(journal).unwrap().children[0];

    mac.move_to_trash(seeds);
    type_at_end(&mut tablet, seeds, 1, ", San Marzano");
    sync(&mut mac, &mut tablet);

    assert!(tablet.info(seeds).unwrap().trashed_at.is_some());
    assert!(tablet.info(journal).unwrap().children.is_empty());
    assert_eq!(
        mac.open_page(seeds).unwrap().blocks[1].text,
        "Cherry, Roma, San Marzano"
    );
    assert_eq!(seen(&mut tablet), seen(&mut mac));
}

/// One thing a user does on one of the two devices, or the two devices
/// catching up. Pages are picked by their place among that device's pages.
#[derive(Clone, Debug)]
enum Action {
    Type {
        on_mac: bool,
        page: usize,
    },
    CreatePage {
        on_mac: bool,
    },
    CreateSubPage {
        on_mac: bool,
        parent: usize,
    },
    Move {
        on_mac: bool,
        page: usize,
        into: usize,
    },
    Trash {
        on_mac: bool,
        page: usize,
    },
    Delete {
        on_mac: bool,
        page: usize,
    },
    Sync,
}

fn any_action() -> impl proptest::strategy::Strategy<Value = Action> {
    use proptest::prelude::*;
    prop_oneof![
        3 => (any::<bool>(), 0..8_usize).prop_map(|(on_mac, page)| Action::Type { on_mac, page }),
        1 => any::<bool>().prop_map(|on_mac| Action::CreatePage { on_mac }),
        2 => (any::<bool>(), 0..8_usize)
            .prop_map(|(on_mac, parent)| Action::CreateSubPage { on_mac, parent }),
        2 => (any::<bool>(), 0..8_usize, 0..8_usize)
            .prop_map(|(on_mac, page, into)| Action::Move { on_mac, page, into }),
        1 => (any::<bool>(), 0..8_usize).prop_map(|(on_mac, page)| Action::Trash { on_mac, page }),
        1 => (any::<bool>(), 0..8_usize).prop_map(|(on_mac, page)| Action::Delete { on_mac, page }),
        2 => Just(Action::Sync),
    ]
}

/// The pages of `workspace` that are not in the Bin, in a fixed order.
fn pages_of(workspace: &Workspace) -> Vec<DocumentId> {
    let mut pages: Vec<DocumentId> = workspace
        .index
        .values()
        .filter(|info| info.kind == DocumentKind::Page && info.trashed_at.is_none())
        .map(|info| info.id)
        .collect();
    pages.sort();
    pages
}

fn act(mac: &mut Workspace, tablet: &mut Workspace, action: &Action) {
    let pick = |workspace: &Workspace, place: usize| {
        let pages = pages_of(workspace);
        (!pages.is_empty()).then(|| pages[place % pages.len()])
    };
    match *action {
        Action::Sync => sync(mac, tablet),
        Action::Type { on_mac, page } => {
            let workspace = if on_mac { mac } else { tablet };
            if let Some(page_id) = pick(workspace, page) {
                type_at_end(workspace, page_id, 0, if on_mac { "m" } else { "t" });
            }
        }
        Action::CreatePage { on_mac } => {
            let workspace = if on_mac { mac } else { tablet };
            workspace.create_page("Notes");
        }
        Action::CreateSubPage { on_mac, parent } => {
            let workspace = if on_mac { mac } else { tablet };
            if let Some(parent_id) = pick(workspace, parent) {
                let last_block = workspace.open_page(parent_id).unwrap().blocks.len() - 1;
                workspace.create_sub_page(parent_id, last_block, "Sub-page");
            }
        }
        Action::Move { on_mac, page, into } => {
            let workspace = if on_mac { mac } else { tablet };
            if let (Some(page_id), Some(target)) = (pick(workspace, page), pick(workspace, into)) {
                workspace.move_page(page_id, PagePlace::Inside(target));
            }
        }
        Action::Trash { on_mac, page } => {
            let workspace = if on_mac { mac } else { tablet };
            if let Some(page_id) = pick(workspace, page) {
                workspace.move_to_trash(page_id);
            }
        }
        Action::Delete { on_mac, page } => {
            let workspace = if on_mac { mac } else { tablet };
            if let Some(page_id) = pick(workspace, page) {
                workspace.delete_page(page_id);
            }
        }
    }
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(48))]

    #[test]
    fn two_devices_that_catch_up_show_the_same_workspace(
        actions in proptest::collection::vec(any_action(), 1..24)
    ) {
        let (mut mac, _) = garden_on_mac();
        let mut tablet = device(2);
        sync(&mut mac, &mut tablet);
        for action in &actions {
            act(&mut mac, &mut tablet, action);
        }
        // Until nothing changes: the repairs one device makes reach the
        // other at the next exchange, and so does a document moved back
        // while the other deleted it.
        for _ in 0..4 {
            sync(&mut mac, &mut tablet);
        }
        proptest::prop_assert_eq!(seen(&mut tablet), seen(&mut mac));
    }
}

#[test]
fn a_page_brought_back_after_its_deletion_was_saved_reaches_the_other_device_whole() {
    let mut mac = device(1);
    let journal = mac.create_page("Journal");
    // Many saves: the copy's first history numbers many of the Mac's
    // changes, more than the new copy will.
    for word in ["Sowed", " tomatoes", " in", " March", " and", " April"] {
        type_at_end(&mut mac, journal, 1, word);
        mac.save_changes().unwrap();
    }
    let mut tablet = device(2);
    sync(&mut mac, &mut tablet);

    // Deleted for good and saved: its copy goes. Undo brings it back, and
    // its new copy is written from scratch.
    let caret = PageCaret {
        page: journal,
        caret: Caret::new(1, 0),
    };
    mac.start_undo_step(caret, EditKind::Other);
    mac.delete_page(journal);
    mac.save_changes().unwrap();
    mac.undo(caret);
    mac.save_changes().unwrap();
    type_at_end(&mut mac, journal, 1, " and basil");
    sync(&mut mac, &mut tablet);

    assert_eq!(
        tablet.open_page(journal).unwrap().blocks[1].text,
        "Sowed tomatoes in March and April and basil"
    );
    assert_eq!(seen(&mut tablet), seen(&mut mac));
}

#[test]
fn changes_name_the_documents_they_are_for_but_not_the_workspace() {
    let (mut mac, journal) = garden_on_mac();
    let tablet = device(2);
    let changes = mac.changes_for(&tablet.sync_versions().unwrap()).unwrap();
    let documents = changes.document_ids();
    assert!(documents.contains(&journal));
    assert!(documents.iter().all(|document_id| !document_id.0.is_nil()));
    assert_eq!(documents.len() + 1, changes.document_count());
}
