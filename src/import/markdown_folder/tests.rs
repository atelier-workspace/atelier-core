//! A whole folder through the writer.

use proptest::prelude::*;

use crate::block::{BlockKind, TextStyle};
use crate::import::ImportError;
use crate::test_support::zip_of;
use crate::{ExportFiles, ImportDestination, ImportJob, ImportReport, Page, Workspace};

/// Imports a folder holding these files, as one compressed with its
/// settings folder, and checks the workspace's rules.
fn import(files: &[(&str, &[u8])]) -> (Workspace, ImportReport) {
    let mut entries = vec![("Notes/.settings/app.json".to_string(), b"{}".to_vec())];
    entries.extend(
        files
            .iter()
            .map(|(path, bytes)| (format!("Notes/{path}"), bytes.to_vec())),
    );
    let entries: Vec<(&str, &[u8])> = entries
        .iter()
        .map(|(path, bytes)| (path.as_str(), bytes.as_slice()))
        .collect();
    let mut export = ExportFiles::keeping_inner_archives();
    export.add_zip_bytes(zip_of(&entries), "Notes.zip").unwrap();
    let mut workspace = Workspace::new();
    let report = ImportJob::markdown_folder(export, ImportDestination::TopLevel)
        .unwrap()
        .finish(&mut workspace);
    assert_eq!(workspace.validate(), Ok(()));
    (workspace, report)
}

fn page_titled<'workspace>(
    workspace: &'workspace Workspace,
    report: &ImportReport,
    title: &str,
) -> &'workspace Page {
    report
        .created
        .iter()
        .filter_map(|&id| workspace.page(id))
        .find(|page| page.blocks[0].text == title)
        .unwrap()
}

/// The blocks after the title, as (kind, text, depth).
fn blocks_of(page: &Page) -> Vec<(BlockKind, &str, usize)> {
    page.blocks[1..]
        .iter()
        .map(|block| (block.kind, block.text.as_str(), block.depth))
        .collect()
}

fn mentions(page: &Page) -> Vec<crate::DocumentId> {
    page.blocks
        .iter()
        .flat_map(|block| &block.marks)
        .filter_map(|mark| match mark.style {
            TextStyle::Mention { page } => Some(page),
            _ => None,
        })
        .collect()
}

#[test]
fn folders_become_pages_and_a_folders_own_note_stands_for_it() {
    let (workspace, report) = import(&[
        ("Projects/Projects.md", b"Own note"),
        ("Projects/One.md", b""),
        ("Loose/Two.md", b""),
    ]);
    let titles: Vec<&str> = report
        .created
        .iter()
        .map(|&id| workspace.page(id).unwrap().blocks[0].text.as_str())
        .collect();
    assert_eq!(titles, ["Loose", "Two", "Projects", "One"]);
    let projects = page_titled(&workspace, &report, "Projects");
    assert_eq!(projects.blocks[1].text, "Own note");
}

#[test]
fn links_are_resolved_by_path_name_and_alias() {
    let (workspace, report) = import(&[
        ("A/Meeting.md", b""),
        ("B/Meeting.md", b""),
        ("Dog.md", b"---\naliases:\n  - Woofer\n---\n"),
        (
            "B/Start.md",
            b"[[Meeting]] [[A/Meeting]] [[woofer]] [x](../Dog.md) [[Nowhere|gone]]",
        ),
    ]);
    let id = |title: &str, folder: &str| {
        report
            .created
            .iter()
            .copied()
            .find(|&id| {
                let page = workspace.page(id).unwrap();
                page.blocks[0].text == title
                    && page.parent.is_none_or(|parent| {
                        workspace.page(parent).unwrap().blocks[0].text == folder
                    })
            })
            .unwrap()
    };
    let start = page_titled(&workspace, &report, "Start");
    assert_eq!(
        mentions(start),
        [
            id("Meeting", "B"),
            id("Meeting", "A"),
            id("Dog", ""),
            id("Dog", "")
        ]
    );
    assert!(start.blocks[1].text.ends_with("gone"));
}

#[test]
fn blocks_are_read() {
    let note = b"# Title\nline one\nline two\n\n- a\n\t- [x] b\n- [?] c\n\n> quote\n\n> [!tip]- Folded\n> inside\n\n~~~js\ncode\n~~~\n$$\nx\n$$\n---\n| a | b |\n|---|---|\n| 1 | 2 |\n\nsimple ^id\n";
    let (workspace, report) = import(&[("N.md", note)]);
    let page = page_titled(&workspace, &report, "N");
    assert_eq!(
        blocks_of(page),
        [
            (BlockKind::Heading1, "Title", 0),
            (BlockKind::Paragraph, "line one\nline two", 0),
            (BlockKind::Bulleted, "a", 0),
            (BlockKind::Todo { checked: true }, "b", 1),
            (BlockKind::Todo { checked: false }, "c", 0),
            (BlockKind::Quote, "quote", 0),
            (BlockKind::Toggle { open: false }, "Folded", 0),
            (BlockKind::Paragraph, "inside", 1),
            (BlockKind::Code, "code", 0),
            (BlockKind::Equation, "x", 0),
            (BlockKind::Divider, "", 0),
            (BlockKind::Bulleted, "a · b", 0),
            (BlockKind::Bulleted, "1 · 2", 0),
            (BlockKind::Paragraph, "simple", 0),
        ]
    );
}

#[test]
fn styles_comments_and_footnotes_are_read() {
    let note = b"**b** __c__ ==h== %%hidden%% \\*no\\* a[^1]\n\n[^1]: The note.\n";
    let (workspace, report) = import(&[("N.md", note)]);
    let page = page_titled(&workspace, &report, "N");
    assert_eq!(page.blocks[1].text, "b c h  *no* a[1]");
    assert_eq!(page.blocks[1].marks.len(), 2);
    assert_eq!(page.blocks[3].text, "[1] The note.");
}

#[test]
fn attachments_are_copied_and_the_unused_ones_are_counted() {
    let (workspace, report) = import(&[
        ("N.md", b"before ![[a.zip]] after"),
        ("Files/a.zip", b"PK"),
        ("Files/unused.txt", b""),
    ]);
    let page = page_titled(&workspace, &report, "N");
    assert!(matches!(page.blocks[2].kind, BlockKind::File { .. }));
    assert!(
        report
            .notes
            .contains(&"files no note uses weren't imported: 1".to_string())
    );
}

#[test]
fn dollars_on_two_lines_are_not_an_equation() {
    let (workspace, report) = import(&[("N.md", b"a $x\ny$")]);
    let page = page_titled(&workspace, &report, "N");
    assert_eq!(page.blocks[1].text, "a $x\ny$");
}

#[test]
fn three_stars_are_bold_and_italic() {
    let (workspace, report) = import(&[("N.md", b"***both***")]);
    let page = page_titled(&workspace, &report, "N");
    assert_eq!(page.blocks[1].text, "both");
    assert_eq!(page.blocks[1].marks.len(), 2);
}

#[test]
fn an_indented_line_continues_a_footnote() {
    let (workspace, report) = import(&[("N.md", b"a[^1]\n\n[^1]: one\n    two\n")]);
    let page = page_titled(&workspace, &report, "N");
    assert_eq!(
        blocks_of(page),
        [
            (BlockKind::Paragraph, "a[1]", 0),
            (BlockKind::Divider, "", 0),
            (BlockKind::Paragraph, "[1] one\ntwo", 0),
        ]
    );
}

#[test]
fn a_tag_alone_on_its_line_leaves_no_empty_line() {
    let (workspace, report) = import(&[("N.md", b"<div>\ninside\n</div>")]);
    let page = page_titled(&workspace, &report, "N");
    assert_eq!(page.blocks[1].text, "inside");
}

#[test]
fn a_drawing_keeps_its_texts_and_its_file() {
    let (workspace, report) = import(&[(
        "D.excalidraw.md",
        b"## Text Elements\nHello ^abc\n\n%%\n## Drawing\n%%\n",
    )]);
    let page = page_titled(&workspace, &report, "D.excalidraw");
    assert_eq!(page.blocks[1].text, "Hello");
    assert!(matches!(page.blocks[2].kind, BlockKind::File { .. }));
    assert_eq!(report.pages[0].notes.len(), 1);
}

#[test]
fn a_folder_without_notes_is_refused() {
    let mut export = ExportFiles::new();
    export
        .add_zip_bytes(zip_of(&[("a.txt", b"")]), "a.zip")
        .unwrap();
    assert!(matches!(
        ImportJob::markdown_folder(export, ImportDestination::TopLevel),
        Err(ImportError::NothingToImport)
    ));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn any_note_gives_a_valid_workspace(
        note in r"([-#>*_`~=\[\]!^|$%<>(){}:\\ \t\na-z0-9é📅]|\[\[|\]\]|---|```){0,200}",
    ) {
        import(&[("N.md", note.as_bytes()), ("Other.md", b"")]);
    }
}
