//! Integration tests of the page history (ADR 0079): a workspace saved to
//! a database file, through the public API only, the way the app uses it.

use std::path::Path;

use atelier_core::{
    Actor, Caret, DocumentId, EditKind, HistoryError, PageCaret, PropertyType, PropertyValue,
    SqlitePageStore, Workspace,
};

/// A time well after any real save (seconds since 1970).
const START: u64 = 1_900_000_000;
const MINUTE: u64 = 60;
const DAY: u64 = 24 * 60 * 60;

fn open(path: &Path) -> Workspace {
    Workspace::open(SqlitePageStore::open(path).unwrap()).unwrap()
}

fn caret(page: DocumentId) -> PageCaret {
    PageCaret {
        page,
        caret: Caret::new(1, 0),
    }
}

/// Sets the body of `page` and saves at `at`.
fn write(workspace: &mut Workspace, page: DocumentId, text: &str, at: u64) {
    workspace.start_undo_step(caret(page), EditKind::Other);
    workspace.edit_page(page, |page| page.blocks[1].text = text.to_string());
    workspace.save_changes_at(at).unwrap();
}

fn body(workspace: &mut Workspace, page: DocumentId) -> String {
    workspace.open_page(page).unwrap().blocks[1].text.clone()
}

#[test]
fn versions_survive_quitting_and_a_restore_works_in_the_next_session() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.db");
    let page = {
        let mut workspace = open(&path);
        let page = workspace.create_page("Notes");
        write(&mut workspace, page, "monday", START);
        write(&mut workspace, page, "tuesday", START + DAY);
        write(&mut workspace, page, "wednesday", START + 2 * DAY);
        workspace.close(std::time::Duration::from_secs(1)).unwrap();
        page
    };

    let mut workspace = open(&path);
    let versions = workspace.page_versions(page).unwrap();
    assert_eq!(versions.len(), 2, "monday and tuesday were each ended");
    assert_eq!(versions[0].taken_at, START + DAY, "newest first");
    let monday = versions[1].id;
    assert_eq!(
        workspace
            .page_version(page, monday)
            .unwrap()
            .unwrap()
            .blocks[1]
            .text,
        "monday"
    );

    workspace
        .restore_page_version_at(page, monday, caret(page), START + 3 * DAY)
        .unwrap();
    assert_eq!(body(&mut workspace, page), "monday");
    workspace.save_changes_at(START + 3 * DAY).unwrap();
    assert_eq!(body(&mut open_again(workspace, &path), page), "monday");
}

/// Closes the workspace and opens the same file again.
fn open_again(workspace: Workspace, path: &Path) -> Workspace {
    workspace.close(std::time::Duration::from_secs(1)).unwrap();
    open(path)
}

#[test]
fn a_day_of_work_keeps_at_most_fifty_versions() {
    let folder = tempfile::tempdir().unwrap();
    let mut workspace = open(&folder.path().join("workspace.db"));
    let page = workspace.create_page("Notes");
    // A session every ten minutes for twenty hours.
    for session in 0..120u64 {
        write(
            &mut workspace,
            page,
            &format!("session {session}"),
            START + session * 10 * MINUTE,
        );
    }
    let versions = workspace.page_versions(page).unwrap();
    assert_eq!(versions.len(), 50);
    assert!(
        versions
            .windows(2)
            .all(|pair| pair[0].taken_at > pair[1].taken_at)
    );
    let newest = workspace
        .page_version(page, versions[0].id)
        .unwrap()
        .unwrap();
    assert_eq!(
        newest.blocks[1].text, "session 118",
        "the one before the last save"
    );
}

#[test]
fn a_named_version_outlives_the_limits_and_goes_with_the_page() {
    let folder = tempfile::tempdir().unwrap();
    let mut workspace = open(&folder.path().join("workspace.db"));
    let page = workspace.create_page("Notes");
    write(&mut workspace, page, "the report", START);
    let named = workspace
        .name_page_version_at(page, "Sent to the client", START + 1)
        .unwrap();
    // A year of sessions, one a week.
    for week in 1..=52u64 {
        write(
            &mut workspace,
            page,
            &format!("week {week}"),
            START + week * 7 * DAY,
        );
    }
    let versions = workspace.page_versions(page).unwrap();
    let kept = versions.iter().find(|version| version.id == named).unwrap();
    assert_eq!(kept.name.as_deref(), Some("Sent to the client"));
    assert!(
        versions
            .iter()
            .filter(|version| version.name.is_none())
            .count()
            <= 30,
        "the app's own versions are thinned out"
    );

    workspace.delete_page(page);
    workspace.save_changes_at(START + 400 * DAY).unwrap();
    assert_eq!(workspace.page_versions(page).unwrap(), vec![]);
}

#[test]
fn deleting_a_version_removes_only_that_one() {
    let folder = tempfile::tempdir().unwrap();
    let mut workspace = open(&folder.path().join("workspace.db"));
    let page = workspace.create_page("Notes");
    write(&mut workspace, page, "one", START);
    let first = workspace
        .name_page_version_at(page, "First", START + 1)
        .unwrap();
    let second = workspace
        .name_page_version_at(page, "Second", START + 2)
        .unwrap();

    workspace.delete_page_version(page, first).unwrap();

    let ids: Vec<_> = workspace
        .page_versions(page)
        .unwrap()
        .into_iter()
        .map(|version| version.id)
        .collect();
    assert_eq!(ids, vec![second]);
    assert_eq!(
        workspace.restore_page_version_at(page, first, caret(page), START + 3),
        Err(HistoryError::NoSuchVersion)
    );
}

#[test]
fn the_values_of_a_database_row_come_back_with_its_version() {
    let folder = tempfile::tempdir().unwrap();
    let mut workspace = open(&folder.path().join("workspace.db"));
    let database = workspace.create_database("Tasks");
    let status = workspace
        .add_property(database, "Status", PropertyType::Text)
        .unwrap();
    let row = workspace.add_database_row(database, "Write").unwrap();
    workspace
        .set_property_value(row, status, PropertyValue::Text("todo".into()))
        .unwrap();
    workspace.save_changes_at(START).unwrap();
    let todo = workspace
        .name_page_version_at(row, "Todo", START + 1)
        .unwrap();
    // Only the values change: the content stays the same.
    workspace
        .set_property_value(row, status, PropertyValue::Text("done".into()))
        .unwrap();
    workspace.save_changes_at(START + DAY).unwrap();
    let versions = workspace.page_versions(row).unwrap();
    assert_eq!(
        versions.len(),
        2,
        "the change of a value alone made a version"
    );

    workspace
        .restore_page_version_at(row, todo, caret(row), START + 2 * DAY)
        .unwrap();

    assert_eq!(
        workspace
            .property_values(row)
            .unwrap()
            .entry(status)
            .map(|entry| &entry.value),
        Some(&PropertyValue::Text("todo".into()))
    );
}

#[test]
fn the_database_itself_has_no_version_to_restore_yet() {
    let mut workspace = Workspace::new();
    let database = workspace.create_database("Tasks");
    assert_eq!(
        workspace.name_page_version_at(database, "Nope", START),
        Err(HistoryError::NotAPage)
    );
}

#[test]
fn versions_say_who_made_the_work() {
    let folder = tempfile::tempdir().unwrap();
    let mut workspace = open(&folder.path().join("workspace.db"));
    let page = workspace.create_page("Notes");
    workspace.start_undo_step_as(Actor::Import, caret(page), EditKind::Other);
    workspace.edit_page(page, |page| page.blocks[1].text = "imported".to_string());
    workspace.save_changes_at(START).unwrap();
    write(&mut workspace, page, "typed", START + DAY);

    let versions = workspace.page_versions(page).unwrap();
    assert_eq!(versions[0].actor, Actor::Import);
}
