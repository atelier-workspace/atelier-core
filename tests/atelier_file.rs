//! Integration tests: an Atelier file (ADR 0091), exported then imported
//! through the public API only, the way the app does.

#[path = "support/golden_content.rs"]
mod golden_content;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use atelier_core::{
    Block, BlockFont, BlockKind, DocumentId, DocumentKind, ExportError, ExportFiles, ExportFormat,
    ExportJob, ImportDestination, ImportJob, ImportReport, Workspace, encode_page,
    encode_whiteboard,
};

/// Exports `roots` of `workspace` to `folder/name.atelier`.
fn export_file(workspace: &mut Workspace, roots: &[DocumentId], folder: &Path) -> PathBuf {
    let path = folder.join(format!("export {}.atelier", roots.len()));
    ExportJob::new(workspace, roots, ExportFormat::Atelier, &path)
        .unwrap()
        .run(workspace)
        .unwrap();
    path
}

/// Imports the Atelier file at `path` into `workspace`.
fn import_file(
    workspace: &mut Workspace,
    path: &Path,
    destination: ImportDestination,
) -> ImportReport {
    let mut export = ExportFiles::new();
    export.add_zip_file(path).unwrap();
    let report = ImportJob::atelier_file(export, destination)
        .unwrap()
        .finish(workspace);
    assert_eq!(workspace.validate(), Ok(()), "{report:?}");
    report
}

/// What a document holds, ids left out: what must come back the same.
fn summary(workspace: &mut Workspace, document: DocumentId) -> String {
    let info = workspace.info(document).unwrap().clone();
    match info.kind {
        DocumentKind::Whiteboard => {
            let board = workspace.open_whiteboard(document).unwrap();
            format!(
                "board {:?}: {} elements, {} scenes, {} strokes",
                board.title,
                board.elements.len(),
                board.scenes.len(),
                board.strokes.len()
            )
        }
        DocumentKind::Page | DocumentKind::Database => {
            let page = workspace.open_page(document).unwrap();
            let blocks: Vec<String> = page
                .blocks
                .iter()
                .map(|block| format!("{}:{}:{}", block.text, block.marks.len(), block.depth))
                .collect();
            format!(
                "page {:?} {:?} cover {} rows {} values {:?}: {}",
                page.title(),
                page.icon,
                page.cover.is_some(),
                page.database
                    .as_ref()
                    .map_or(0, |database| database.source().rows().len()),
                page.properties,
                blocks.join(" | ")
            )
        }
    }
}

/// The summaries of `documents` and everything under them, sorted.
fn summaries(workspace: &mut Workspace, documents: &[DocumentId]) -> Vec<String> {
    let mut all = Vec::new();
    let mut pending = documents.to_vec();
    while let Some(document) = pending.pop() {
        if workspace.is_in_trash(document) {
            continue;
        }
        all.push(summary(workspace, document));
        pending.extend(workspace.info(document).unwrap().children.clone());
    }
    all.sort();
    all
}

#[test]
fn an_atelier_file_brings_every_kind_of_content_back_with_new_ids() {
    let folder = tempfile::tempdir().unwrap();
    let mut source = Workspace::new();
    golden_content::fill_every_kind(&mut source);
    let roots: Vec<DocumentId> = source
        .root_documents()
        .iter()
        .copied()
        .filter(|&root| !source.is_in_trash(root))
        .collect();
    let path = export_file(&mut source, &roots, folder.path());

    let mut target = Workspace::new();
    let report = import_file(&mut target, &path, ImportDestination::TopLevel);
    assert_eq!(report.notes, Vec::<String>::new(), "nothing lost");
    assert_eq!(report.report_page, None);
    let imported_roots = target.root_documents().to_vec();
    assert_eq!(
        summaries(&mut source, &roots),
        summaries(&mut target, &imported_roots)
    );

    // No id of the source names a document or an asset in the copies: every
    // place holding one was rewritten.
    let source_ids: Vec<[u8; 16]> = source
        .documents_matching("")
        .into_iter()
        .map(|document| *document.0.as_bytes())
        .collect();
    // The check below sees an id where one is: the source's own pages hold
    // theirs.
    let first_root = encode_page(source.open_page(roots[0]).unwrap());
    let own_id = *roots[0].0.as_bytes();
    assert!(first_root.windows(16).any(|window| window == own_id));
    for &created in &report.created {
        let bytes = match target.info(created).unwrap().kind {
            DocumentKind::Whiteboard => encode_whiteboard(target.open_whiteboard(created).unwrap()),
            _ => encode_page(target.open_page(created).unwrap()),
        };
        for id in &source_ids {
            assert!(
                !bytes.windows(16).any(|window| window == id),
                "{} still names a document of the source",
                summary(&mut target, created)
            );
        }
    }
}

#[test]
fn importing_the_same_file_twice_gives_two_copies() {
    let folder = tempfile::tempdir().unwrap();
    let mut workspace = Workspace::new();
    let trip = workspace.create_page("Trip");
    workspace.create_sub_page(trip, 1, "Temples").unwrap();
    let path = export_file(&mut workspace, &[trip], folder.path());

    let first = import_file(&mut workspace, &path, ImportDestination::TopLevel);
    let second = import_file(&mut workspace, &path, ImportDestination::TopLevel);
    assert_eq!(first.created.len(), 2);
    assert_eq!(second.created.len(), 2);
    let all: HashSet<DocumentId> = [trip]
        .into_iter()
        .chain(first.created.iter().copied())
        .chain(second.created.iter().copied())
        .collect();
    assert_eq!(all.len(), 5, "every copy has ids of its own");
    let titles: Vec<String> = workspace
        .root_documents()
        .iter()
        .map(|&root| workspace.info(root).unwrap().title.clone())
        .collect();
    assert_eq!(titles, ["Trip", "Trip", "Trip"]);
}

#[test]
fn an_atelier_file_goes_under_the_page_chosen() {
    let folder = tempfile::tempdir().unwrap();
    let mut workspace = Workspace::new();
    let trip = workspace.create_page("Trip");
    let path = export_file(&mut workspace, &[trip], folder.path());
    let home = workspace.create_page("Home");

    let report = import_file(&mut workspace, &path, ImportDestination::Under(home));
    let copy = report.created[0];
    assert_eq!(workspace.info(copy).unwrap().parent, Some(home));
    let home_page = workspace.open_page(home).unwrap();
    assert!(
        home_page
            .blocks
            .iter()
            .any(|block| block.kind == BlockKind::Page { page: copy })
    );
}

#[test]
fn a_mention_of_a_page_left_out_is_kept_where_the_page_exists_and_removed_elsewhere() {
    let folder = tempfile::tempdir().unwrap();
    let mut workspace = Workspace::new();
    let elsewhere = workspace.create_page("Elsewhere");
    let notes = workspace.create_page("Notes");
    workspace.edit_page(notes, |page| {
        page.blocks[1].text = "See ".to_string();
        let end = page.blocks[1].text.len();
        page.insert_mention(atelier_core::Caret::new(1, end), elsewhere)
            .unwrap();
    });
    let path = export_file(&mut workspace, &[notes], folder.path());

    // Back into the workspace it came from: the mention still leads there.
    let back = import_file(&mut workspace, &path, ImportDestination::TopLevel);
    let copy = workspace.open_page(back.created[0]).unwrap();
    assert_eq!(copy.mentioned_pages(), [elsewhere]);
    assert_eq!(back.notes, Vec::<String>::new());

    // Into another one: it goes, and the report says so.
    let mut other = Workspace::new();
    let report = import_file(&mut other, &path, ImportDestination::TopLevel);
    let copy = other.open_page(report.created[0]).unwrap();
    assert_eq!(copy.mentioned_pages(), Vec::<DocumentId>::new());
    assert_eq!(copy.blocks[1].text, "See ");
    assert_eq!(
        report.notes,
        ["1 link to a document that isn't in this workspace was removed"]
    );
    assert!(report.report_page.is_some());
}

#[test]
fn a_sub_page_in_the_bin_is_left_out_with_its_page_block() {
    let folder = tempfile::tempdir().unwrap();
    let mut workspace = Workspace::new();
    let trip = workspace.create_page("Trip");
    let binned = workspace.create_sub_page(trip, 1, "Binned").unwrap();
    workspace.move_to_trash(binned).unwrap();
    // The page block stays in the Bin's keeping; add one by hand to be sure.
    workspace.edit_page(trip, |page| {
        page.blocks.push(Block::new(BlockKind::Paragraph, "after"));
    });
    let path = export_file(&mut workspace, &[trip], folder.path());

    let mut other = Workspace::new();
    let report = import_file(&mut other, &path, ImportDestination::TopLevel);
    assert_eq!(report.created.len(), 1);
    let copy = other.open_page(report.created[0]).unwrap();
    assert!(
        !copy
            .blocks
            .iter()
            .any(|block| matches!(block.kind, BlockKind::Page { .. }))
    );
}

#[test]
fn an_atelier_file_never_replaces_a_file() {
    let folder = tempfile::tempdir().unwrap();
    let mut workspace = Workspace::new();
    let trip = workspace.create_page("Trip");
    let path = folder.path().join("Trip.atelier");
    std::fs::write(&path, b"already here").unwrap();
    assert!(matches!(
        ExportJob::new(&workspace, &[trip], ExportFormat::Atelier, &path),
        Err(ExportError::DestinationNotEmpty(_))
    ));
    assert_eq!(std::fs::read(&path).unwrap(), b"already here");
}

#[test]
fn a_cancelled_atelier_file_leaves_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let mut workspace = Workspace::new();
    let trip = workspace.create_page("Trip");
    let path = folder.path().join("Trip.atelier");
    let job = ExportJob::new(&workspace, &[trip], ExportFormat::Atelier, &path).unwrap();
    job.cancel().unwrap();
    assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
}

#[test]
fn an_export_of_another_app_is_not_an_atelier_file() {
    let folder = tempfile::tempdir().unwrap();
    let mut workspace = Workspace::new();
    let trip = workspace.create_page("Trip");
    let markdown = folder.path().join("Markdown");
    ExportJob::new(&workspace, &[trip], ExportFormat::Markdown, &markdown)
        .unwrap()
        .run(&mut workspace)
        .unwrap();
    let mut export = ExportFiles::new();
    export.add_folder(&markdown).unwrap();
    assert!(ImportJob::atelier_file(export, ImportDestination::TopLevel).is_err());
}

/// A copy of the Atelier file at `path` whose entry `damaged` holds
/// `bytes` instead.
fn with_entry_replaced(path: &Path, damaged: &str, bytes: &[u8]) -> PathBuf {
    use std::io::{Read, Write};
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    let copy = path.with_file_name("damaged.atelier");
    let mut writer = zip::ZipWriter::new(std::fs::File::create(&copy).unwrap());
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).unwrap();
        let name = entry.name().unwrap().to_string();
        let mut content = Vec::new();
        entry.read_to_end(&mut content).unwrap();
        writer
            .start_file(name.as_str(), zip::write::SimpleFileOptions::default())
            .unwrap();
        writer
            .write_all(if name == damaged { bytes } else { &content })
            .unwrap();
    }
    writer.finish().unwrap();
    copy
}

#[test]
fn a_damaged_document_is_left_out_and_the_rest_imported() {
    let folder = tempfile::tempdir().unwrap();
    let mut workspace = Workspace::new();
    let trip = workspace.create_page("Trip");
    let temples = workspace.create_sub_page(trip, 1, "Temples").unwrap();
    let path = export_file(&mut workspace, &[trip], folder.path());
    let damaged = with_entry_replaced(
        &path,
        &format!("documents/{}.page", temples.0),
        b"\x00\x12not a page",
    );

    let mut other = Workspace::new();
    let report = import_file(&mut other, &damaged, ImportDestination::TopLevel);
    assert_eq!(report.created.len(), 1);
    let copy = other.open_page(report.created[0]).unwrap();
    assert_eq!(copy.title(), "Trip");
    assert!(
        !copy
            .blocks
            .iter()
            .any(|block| matches!(block.kind, BlockKind::Page { .. })),
        "no page block leads to the page left out"
    );
    assert_eq!(
        report.notes,
        ["1 document of the file couldn't be read and was left out"]
    );
}

// --- Files of older versions ---------------------------------------------------

/// The Atelier files kept from older versions, each made by that version
/// itself from `golden_content`. They are never deleted: every new version
/// reads every file made since 0.1.0 (ADR 0108).
fn files_of_older_versions() -> Vec<PathBuf> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/atelier_files");
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "atelier")
        })
        .collect();
    files.sort();
    files
}

#[test]
fn every_file_made_since_0_1_0_is_read_whole() {
    let files = files_of_older_versions();
    assert!(files.len() >= 2, "{files:?}");
    for file in files {
        let mut workspace = Workspace::new();
        let report = import_file(&mut workspace, &file, ImportDestination::TopLevel);
        assert_eq!(report.notes, Vec::<String>::new(), "{file:?}: nothing lost");
        assert_eq!(report.report_page, None, "{file:?}");
        let boards: Vec<DocumentId> = report
            .created
            .iter()
            .copied()
            .filter(|&id| workspace.info(id).unwrap().kind == DocumentKind::Whiteboard)
            .collect();
        let mut arrow_fonts = Vec::new();
        let mut strokes = 0;
        for board in boards {
            let board = workspace.open_whiteboard(board).unwrap();
            strokes += board.strokes.len();
            arrow_fonts.extend(
                board
                    .elements
                    .iter()
                    .filter(|element| element.text() == Some("leads to"))
                    .map(|element| element.font()),
            );
        }
        assert_eq!(arrow_fonts, [Some(BlockFont::Sans)], "{file:?}");
        assert!(strokes > 0, "{file:?}");
    }
}
