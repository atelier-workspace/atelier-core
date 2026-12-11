//! Reading real HTML page exports (ADR 0024), through the public API.
//!
//! The fixtures in `tests/fixtures/notion/` are exports of a test
//! workspace, without personal data: a page using most block types with
//! two sub-pages, a database with most property types, a page showing
//! that database (whose export repeats the database's rows), and the whole
//! workspace in one export.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use atelier_core::{
    BlockKind, Currency, DocumentId, DocumentKind, ExportFiles, ImportDestination, ImportJob,
    ImportedBlock, ImportedIcon, ImportedKind, NumberFormat, NumberStyle, OptionColor, PageIcon,
    PropertyType, PropertyValue, SqlitePageStore, TextStyle, Workspace, linked_block,
    read_page_content, read_page_export,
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
    assert!(page.notes.iter().any(|note| *note == "tabs became toggles"));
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
            views: Vec::new(),
        }]
    );
}

/// The title of a document of the workspace.
fn title_in(workspace: &Workspace, document: DocumentId) -> String {
    workspace.info(document).unwrap().title.clone()
}

#[test]
fn importing_a_whole_workspace_creates_its_pages_files_and_databases() {
    let mut workspace = Workspace::new();
    let report = workspace
        .import_export(export_of(&["workspace.zip"]))
        .unwrap();
    assert_eq!(workspace.validate(), Ok(()));
    let mut top_level: Vec<String> = workspace
        .top_level_in_sidebar()
        .into_iter()
        .map(|document| title_in(&workspace, document))
        .collect();
    top_level.sort();
    assert_eq!(
        top_level,
        [
            "About Sample Person",
            "Empty database",
            "Import report",
            "Memories",
            "Page imbrication",
            "People",
            "Project view in a Page",
            "Projects - Database sample",
            "Sample page",
        ]
    );
    // Sub-pages keep their places.
    let imbrication = workspace
        .root_documents()
        .iter()
        .copied()
        .find(|&document| title_in(&workspace, document) == "Page imbrication")
        .unwrap();
    let level_1 = workspace.info(imbrication).unwrap().children[0];
    let level_2 = workspace.info(level_1).unwrap().children[0];
    let level_3 = workspace.info(level_2).unwrap().children[0];
    assert_eq!(title_in(&workspace, level_3), "Page Lvl 3");

    // The sample page holds its blocks and its files, copied in.
    let sample = workspace
        .root_documents()
        .iter()
        .copied()
        .find(|&document| title_in(&workspace, document) == "Sample page")
        .unwrap();
    let page = workspace.open_page(sample).unwrap().clone();
    assert!(
        page.blocks
            .iter()
            .any(|block| matches!(block.kind, BlockKind::Image { .. }))
    );
    let files = page
        .blocks
        .iter()
        .filter(|block| matches!(block.kind, BlockKind::File { .. }))
        .count();
    assert_eq!(files, 5, "file, PDF, audio, video, embed");
    assert!(page.icon.is_some());
    // Every conversion is reported for its page.
    let sample_notes = report
        .pages
        .iter()
        .find(|notes| notes.page == sample)
        .unwrap();
    assert!(
        sample_notes
            .notes
            .iter()
            .any(|note| *note == "tabs became toggles")
    );
    // The top level (less the report), 4 sub-pages and 4 database rows.
    assert_eq!(
        report.created.len(),
        workspace.root_documents().len() - 1 + 8
    );
}

#[test]
fn a_page_showing_a_database_gets_a_view_block_on_it() {
    let mut workspace = Workspace::new();
    workspace
        .import_export(export_of(&["workspace.zip"]))
        .unwrap();
    let find = |workspace: &Workspace, title: &str| {
        workspace
            .root_documents()
            .iter()
            .copied()
            .find(|&document| title_in(workspace, document) == title)
            .unwrap()
    };
    let projects = find(&workspace, "Projects - Database sample");
    let showing = find(&workspace, "Project view in a Page");
    let page = workspace.open_page(showing).unwrap();
    assert_eq!(
        page.blocks[1].kind,
        BlockKind::DatabaseView { database: projects }
    );
    assert_eq!(page.blocks[1].views.len(), 1);
    assert_eq!(workspace.validate(), Ok(()));
}

#[test]
fn page_exports_of_related_pages_import_their_database_once() {
    let mut workspace = Workspace::new();
    workspace
        .import_export(export_of(&[
            "projects-database.zip",
            "linked-view.zip",
            "sample-page.zip",
        ]))
        .unwrap();
    assert_eq!(workspace.validate(), Ok(()));
    let databases = workspace
        .root_documents()
        .iter()
        .filter(|&&document| workspace.info(document).unwrap().kind == DocumentKind::Database)
        .count();
    assert_eq!(databases, 1);
}

#[test]
fn an_import_survives_saving_and_reopening() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.db");
    let count = {
        let mut workspace = Workspace::open(SqlitePageStore::open(&path).unwrap()).unwrap();
        workspace
            .import_export(export_of(&["workspace.zip"]))
            .unwrap();
        workspace.save_changes().unwrap();
        workspace.root_documents().len()
    };
    let reopened = Workspace::open(SqlitePageStore::open(&path).unwrap()).unwrap();
    assert_eq!(reopened.root_documents().len(), count);
    assert_eq!(reopened.validate(), Ok(()));
}

#[test]
fn a_linked_view_in_page_exports_shows_the_database_not_a_row() {
    // The view's table links its rows first: the database is found
    // through them, never taken for one of them.
    let mut workspace = Workspace::new();
    workspace
        .import_export(export_of(&["projects-database.zip", "linked-view.zip"]))
        .unwrap();
    assert_eq!(workspace.validate(), Ok(()));
    let showing = workspace
        .root_documents()
        .iter()
        .copied()
        .find(|&document| title_in(&workspace, document) == "Project view in a Page")
        .unwrap();
    let BlockKind::DatabaseView { database } = workspace.page(showing).unwrap().blocks[1].kind
    else {
        panic!("a view block");
    };
    assert_eq!(
        workspace.info(database).unwrap().kind,
        DocumentKind::Database
    );
}

#[test]
fn an_imported_database_gets_its_properties_rows_and_values() {
    let mut workspace = Workspace::new();
    workspace
        .import_export(export_of(&["projects-database.zip"]))
        .unwrap();
    assert_eq!(workspace.validate(), Ok(()));
    let projects = workspace.root_documents()[0];
    let database = workspace.open_database(projects).unwrap().clone();
    let source = database.source();
    assert_eq!(source.title_property().name, "Project name");
    // Its three rows in the table's order; the template is left out.
    let rows: Vec<String> = source
        .rows()
        .iter()
        .map(|&row| title_in(&workspace, row))
        .collect();
    assert_eq!(
        rows,
        [
            "Quarterly sales planning",
            "Revamp new hire onboarding",
            "Public launch of iOS app",
        ]
    );
    let property = |name: &str| {
        source
            .properties()
            .iter()
            .find(|property| property.name == name)
            .unwrap()
            .clone()
    };
    let budget = property("Budget");
    assert_eq!(
        budget.kind,
        PropertyType::Number {
            format: NumberFormat {
                style: NumberStyle::Currency(Currency::Dollar),
                decimal_places: None,
            }
        }
    );
    let priority = property("Priority");
    let PropertyType::Select { options } = &priority.kind else {
        panic!("a select");
    };
    let medium = options
        .iter()
        .find(|option| option.name == "Medium")
        .unwrap();
    assert_eq!(medium.color, OptionColor::Yellow);
    let quarterly = source.rows()[0];
    let values = workspace.property_values(quarterly).unwrap();
    assert_eq!(
        source.visible_value(values, budget.id),
        Some(&PropertyValue::Number(12000.))
    );
    assert_eq!(
        source.visible_value(values, priority.id),
        Some(&PropertyValue::Select(medium.id))
    );
    assert_eq!(
        source.visible_value(values, property("Assignee").id),
        Some(&PropertyValue::Text("Sample Person".into()))
    );
    // The files of its file properties sit at the top of its page.
    let page = workspace.open_page(quarterly).unwrap();
    assert!(matches!(page.blocks[1].kind, BlockKind::Image { .. }));
    assert!(matches!(page.blocks[2].kind, BlockKind::File { .. }));
}

#[test]
fn an_import_job_works_a_little_at_a_time_and_counts_its_progress() {
    let mut workspace = Workspace::new();
    let mut job =
        ImportJob::new(export_of(&["workspace.zip"]), ImportDestination::TopLevel).unwrap();
    let mut slices = 0;
    // A deadline already passed: one piece of work per call.
    while !job.work(&mut workspace, Instant::now()) {
        slices += 1;
        let progress = job.progress();
        assert!(progress.done <= progress.total);
    }
    assert!(slices > 10, "the work was split");
    let progress = job.progress();
    assert_eq!(progress.done, progress.total);
    // Nothing reaches the tree before the end.
    assert!(workspace.root_documents().is_empty());
    let report = job.finish(&mut workspace);
    // Eight imported at the top level, then the report.
    assert_eq!(workspace.root_documents().len(), 9);
    assert_eq!(report.created.len(), 16);
    assert_eq!(workspace.validate(), Ok(()));
}

#[test]
fn a_page_export_can_go_under_a_page() {
    let mut workspace = Workspace::new();
    let notes = workspace.create_page("Notes");
    let job = ImportJob::new(
        export_of(&["sample-page.zip"]),
        ImportDestination::Under(notes),
    )
    .unwrap();
    // The page receiving the import and its ancestors must stay.
    assert!(job.protects(&workspace, notes));
    let report = job.finish(&mut workspace);
    assert_eq!(workspace.validate(), Ok(()));
    assert_eq!(workspace.root_documents(), [notes]);
    let sample = report.created[0];
    assert_eq!(workspace.info(sample).unwrap().parent, Some(notes));
    let report_page = report.report_page.unwrap();
    assert_eq!(
        workspace.info(notes).unwrap().children,
        [sample, report_page]
    );
}

#[test]
fn an_import_whose_page_went_away_goes_to_the_top_level() {
    let mut workspace = Workspace::new();
    let notes = workspace.create_page("Notes");
    let job = ImportJob::new(
        export_of(&["sample-page.zip"]),
        ImportDestination::Under(notes),
    )
    .unwrap();
    workspace.move_to_trash(notes).unwrap();
    let report = job.finish(&mut workspace);
    assert_eq!(workspace.validate(), Ok(()));
    assert_eq!(workspace.info(report.created[0]).unwrap().parent, None);
    assert_eq!(
        report.notes,
        ["the page chosen to receive the import is gone: the import went to the top level"]
    );
}

#[test]
fn dropping_an_import_job_leaves_the_tree_as_it_was() {
    let mut workspace = Workspace::new();
    let notes = workspace.create_page("Notes");
    let mut job =
        ImportJob::new(export_of(&["workspace.zip"]), ImportDestination::TopLevel).unwrap();
    job.work(&mut workspace, Instant::now() + Duration::from_millis(5));
    assert!(!job.protects(&workspace, notes));
    drop(job);
    assert_eq!(workspace.root_documents(), [notes]);
    assert_eq!(workspace.validate(), Ok(()));
}

#[test]
fn exported_symbols_become_the_closest_atelier_symbols() {
    let mut workspace = Workspace::new();
    let report = workspace
        .import_export(export_of(&["projects-database.zip"]))
        .unwrap();
    let projects = workspace.root_documents()[0];
    assert_eq!(
        workspace.info(projects).unwrap().icon,
        Some(PageIcon::symbol("layers"))
    );
    let notes = report
        .pages
        .iter()
        .find(|notes| notes.page == projects)
        .unwrap();
    assert!(
        notes
            .notes
            .iter()
            .any(|note| *note == "its icon became the closest Atelier symbol")
    );
    // An emoji stays an emoji.
    let quarterly = workspace.open_database(projects).unwrap().source().rows()[0];
    assert_eq!(
        workspace.info(quarterly).unwrap().icon,
        Some(PageIcon::emoji("📖"))
    );
}

#[test]
fn each_note_of_the_report_leads_to_the_block_it_concerns() {
    let folder = tempfile::tempdir().unwrap();
    let note = "Intro\n\n==Bright== idea\n\n![[missing.png]]\n\nEnd\n\n##### Small\n";
    std::fs::write(folder.path().join("Note.md"), note).unwrap();
    let mut export = ExportFiles::keeping_inner_archives();
    export.add_folder(folder.path()).unwrap();
    let mut workspace = Workspace::new();
    let report = ImportJob::markdown_folder(export, ImportDestination::TopLevel)
        .unwrap()
        .finish(&mut workspace);

    let page = workspace.page(report.created[0]).unwrap().clone();
    let text_of = |id| {
        let block = page.blocks.iter().find(|block| block.id == id).unwrap();
        block.text.clone()
    };
    let places: Vec<(String, Vec<String>)> = report.pages[0]
        .notes
        .iter()
        .map(|note| {
            let texts = note.blocks.iter().map(|&id| text_of(id)).collect();
            (note.message.clone(), texts)
        })
        .collect();
    assert_eq!(
        places,
        [
            (
                "highlighting was left out".to_string(),
                vec!["Bright idea".to_string()]
            ),
            (
                "a link to a note or file that doesn't exist became text".to_string(),
                vec!["missing.png".to_string()]
            ),
            (
                "small headings became heading 4".to_string(),
                vec!["Small".to_string()]
            ),
        ]
    );
    // The report's page links to those very blocks.
    let report_page = workspace.page(report.report_page.unwrap()).unwrap();
    let linked: Vec<_> = report_page
        .blocks
        .iter()
        .flat_map(|block| &block.marks)
        .filter_map(|mark| match &mark.style {
            TextStyle::Link { url } => linked_block(url),
            _ => None,
        })
        .collect();
    let concerned: Vec<_> = report.pages[0]
        .notes
        .iter()
        .flat_map(|note| note.blocks.clone())
        .collect();
    assert_eq!(linked, concerned);
}
