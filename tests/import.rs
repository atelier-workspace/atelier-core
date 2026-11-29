//! Reading real HTML page exports (ADR 0024), through the public API.
//!
//! The fixtures in `tests/fixtures/notion/` are exports of a test
//! workspace, without personal data: a page using most block types with
//! two sub-pages, a database with most property types, a page showing
//! that database (whose export repeats the database's rows), and the whole
//! workspace in one export.

use std::path::PathBuf;

use atelier_core::{
    BlockKind, ExportFiles, ImportedBlock, ImportedIcon, ImportedKind, read_page_content,
    read_page_export,
};

const PROJECTS_DATABASE: &str = "426c94dd1d5b8012ab69df40a59fc557";
const SAMPLE_PAGE: &str = "426c94dd1d5b809280adfe75968638a0";
const PAGE_SHOWING_PROJECTS: &str = "426c94dd1d5b80c59780cb894df92a38";

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/notion")
        .join(name)
}

fn export_of(names: &[&str]) -> ExportFiles {
    let mut export = ExportFiles::new();
    for name in names {
        export.add_zip_file(&fixture(name)).unwrap();
    }
    export
}

#[test]
fn a_page_export_gives_the_page_and_its_sub_pages() {
    let tree = read_page_export(&export_of(&["sample-page.zip"])).unwrap();
    let sample = tree.find(SAMPLE_PAGE).unwrap();
    assert_eq!(sample.title, "Sample page");
    assert_eq!(sample.kind, ImportedKind::Page);
    // Their order comes from the page's content, read in a later step.
    let mut sub_pages: Vec<&str> = sample
        .children
        .iter()
        .map(|&child| tree.documents[child].title.as_str())
        .collect();
    sub_pages.sort();
    assert_eq!(
        sub_pages,
        ["Child page placeholder", "Meeting notes placeholder"]
    );
}

#[test]
fn a_workspace_export_gives_every_top_level_page_and_database() {
    let tree = read_page_export(&export_of(&["workspace.zip"])).unwrap();
    let mut top_level: Vec<(&str, ImportedKind)> = tree
        .top_level
        .iter()
        .map(|&index| {
            let document = &tree.documents[index];
            (document.title.as_str(), document.kind)
        })
        .collect();
    top_level.sort_by_key(|(title, _)| *title);
    assert_eq!(
        top_level,
        [
            ("About Sample Person", ImportedKind::Page),
            ("Empty database", ImportedKind::Database),
            ("Memories", ImportedKind::Database),
            ("Page imbrication", ImportedKind::Page),
            ("People", ImportedKind::Database),
            ("Project view in a Page", ImportedKind::Page),
            ("Projects - Database sample", ImportedKind::Database),
            ("Sample page", ImportedKind::Page),
        ]
    );
    // Pages nest as deep as they were.
    let mut deepest = tree
        .top_level
        .iter()
        .map(|&index| &tree.documents[index])
        .find(|document| document.title == "Page imbrication")
        .unwrap();
    let mut depth = 0;
    while let Some(&child) = deepest.children.first() {
        deepest = &tree.documents[child];
        depth += 1;
    }
    assert_eq!((deepest.title.as_str(), depth), ("Page Lvl 3", 3));
    // This export leaves out the meeting notes: one sub-page only.
    assert_eq!(tree.find(SAMPLE_PAGE).unwrap().children.len(), 1);
    assert_eq!(tree.find(PROJECTS_DATABASE).unwrap().children.len(), 4);
}

#[test]
fn a_database_and_a_page_showing_it_give_the_database_once() {
    let tree = read_page_export(&export_of(&[
        "projects-database.zip",
        "linked-view.zip",
        "sample-page.zip",
    ]))
    .unwrap();
    let projects = tree.find(PROJECTS_DATABASE).unwrap();
    assert_eq!(projects.kind, ImportedKind::Database);
    assert!(projects.content_path.ends_with(".html"));
    // Its three rows, and its template (an untitled page), each once.
    assert_eq!(projects.children.len(), 4);
    let databases = tree
        .documents
        .iter()
        .filter(|document| document.kind == ImportedKind::Database)
        .count();
    assert_eq!(databases, 1);
    let top_level: Vec<&str> = tree
        .top_level
        .iter()
        .map(|&index| tree.documents[index].source_id.as_str())
        .collect();
    assert_eq!(
        top_level,
        [PROJECTS_DATABASE, PAGE_SHOWING_PROJECTS, SAMPLE_PAGE]
    );
}

#[test]
fn the_sample_page_reads_into_blocks_files_and_notes() {
    let mut export = export_of(&["sample-page.zip"]);
    let tree = read_page_export(&export).unwrap();
    let index = tree
        .documents
        .iter()
        .position(|document| document.source_id == SAMPLE_PAGE)
        .unwrap();
    let page = read_page_content(&mut export, &tree, index).unwrap();
    assert_eq!(page.title, "Sample page");
    assert_eq!(page.icon, Some(ImportedIcon::Emoji("👋".into())));
    let kinds: Vec<BlockKind> = page
        .blocks
        .iter()
        .filter_map(|block| match block {
            ImportedBlock::Ready(block) => Some(block.kind),
            _ => None,
        })
        .collect();
    for expected in [
        BlockKind::Heading4,
        BlockKind::Todo { checked: true },
        BlockKind::Callout,
        BlockKind::ToggleHeading3 { open: true },
        BlockKind::Code,
        BlockKind::Equation,
        BlockKind::Divider,
    ] {
        assert!(kinds.contains(&expected), "{expected:?} is read");
    }
    let files = page
        .blocks
        .iter()
        .filter(|block| matches!(block, ImportedBlock::File { .. }))
        .count();
    assert_eq!(files, 6, "image, file, PDF, audio, video, embed");
    // Both sub-pages, in the page's order.
    let sub_pages: Vec<&str> = page
        .blocks
        .iter()
        .filter_map(|block| match block {
            ImportedBlock::Ready(block) => match block.kind {
                BlockKind::Page { page } => tree
                    .documents
                    .iter()
                    .find(|document| document.id == page)
                    .map(|document| document.title.as_str()),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(
        sub_pages,
        ["Meeting notes placeholder", "Child page placeholder"]
    );
    assert!(page.notes.contains(&"tabs became toggles".to_string()));
}

#[test]
fn a_workspace_export_finds_files_in_its_attachments_and_views_by_link() {
    let mut export = export_of(&["workspace.zip"]);
    let tree = read_page_export(&export).unwrap();
    let position = |source_id: &str| {
        tree.documents
            .iter()
            .position(|document| document.source_id == source_id)
            .unwrap()
    };
    let sample = read_page_content(&mut export, &tree, position(SAMPLE_PAGE)).unwrap();
    let image = sample
        .blocks
        .iter()
        .find_map(|block| match block {
            ImportedBlock::File {
                path,
                is_image: true,
                ..
            } => Some(path.as_str()),
            _ => None,
        })
        .unwrap();
    assert!(image.contains("/attachments/"));
    let showing = read_page_content(&mut export, &tree, position(PAGE_SHOWING_PROJECTS)).unwrap();
    assert_eq!(
        showing.blocks,
        [ImportedBlock::DatabaseView {
            database: tree.find(PROJECTS_DATABASE).unwrap().id,
            depth: 0,
        }]
    );
}
