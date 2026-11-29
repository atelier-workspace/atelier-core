//! Reading real HTML page exports (ADR 0024), through the public API.
//!
//! The fixtures in `tests/fixtures/notion/` are exports of a test
//! workspace, without personal data: a page using most block types with
//! two sub-pages, a database with most property types, and a page showing
//! that database (whose export repeats the database's rows).

use std::path::PathBuf;

use atelier_core::{ExportFiles, ImportedKind, read_page_export};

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
fn a_page_export_gives_the_page_its_sub_pages_and_its_files() {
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
    let file_names: Vec<&str> = sample
        .files
        .iter()
        .map(|path| path.rsplit_once('/').unwrap().1)
        .collect();
    assert_eq!(
        file_names,
        [
            "placeholder-audio.wav",
            "placeholder-embed.html",
            "placeholder-file.txt",
            "placeholder-image.png",
            "placeholder-video.mp4",
            "placeholder.pdf",
        ]
    );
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
