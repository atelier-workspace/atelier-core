//! A whole folder through the writer.

use proptest::prelude::*;

use crate::block::{BlockKind, TextStyle};
use crate::import::ImportError;
use crate::test_support::zip_of;
use crate::{
    CalendarDate, ExportFiles, ImportDestination, ImportJob, ImportReport, Page, PropertyType,
    ViewLayout, Workspace,
};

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
            (BlockKind::Table, "", 0),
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
            .iter()
            .any(|note| *note == "files no note uses weren't imported: 1")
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

fn link_urls(page: &Page) -> Vec<&str> {
    page.blocks
        .iter()
        .flat_map(|block| &block.marks)
        .filter_map(|mark| match &mark.style {
            TextStyle::Link { url } => Some(url.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_bare_web_address_becomes_a_link() {
    let (workspace, report) = import(&[(
        "N.md",
        b"see https://example.org/a_b_c. (http://x.org) `https://code.org`",
    )]);
    let page = page_titled(&workspace, &report, "N");
    assert_eq!(
        link_urls(page),
        ["https://example.org/a_b_c", "http://x.org"]
    );
    assert_eq!(
        page.blocks[1].text,
        "see https://example.org/a_b_c. (http://x.org) https://code.org"
    );
}

#[test]
fn an_address_naming_a_note_of_the_folder_mentions_it() {
    let (workspace, report) = import(&[
        ("Sub/My note.md", b""),
        (
            "N.md",
            b"[open](obsidian://open?vault=V&file=Sub%2FMy%20note) [gone](obsidian://open?file=No)",
        ),
    ]);
    let page = page_titled(&workspace, &report, "N");
    let note = page_titled(&workspace, &report, "My note");
    assert_eq!(mentions(page).len(), 1);
    assert_eq!(
        page.blocks[1].marks[0].style,
        TextStyle::Mention {
            page: report
                .created
                .iter()
                .copied()
                .find(|&id| workspace.page(id).unwrap().blocks[0].text == note.blocks[0].text)
                .unwrap()
        }
    );
    assert!(link_urls(page).is_empty());
    assert!(page.blocks[1].text.ends_with("gone"));
}

fn dates(page: &Page) -> Vec<(u8, bool)> {
    page.blocks
        .iter()
        .flat_map(|block| &block.marks)
        .filter_map(|mark| mark.style.date())
        .map(|date| (date.start.day(), date.reminder.is_some()))
        .collect()
}

#[test]
fn the_dates_of_tasks_become_dates_and_due_ones_remind() {
    let (workspace, report) = import(&[(
        "N.md",
        "- [ ] a \u{2795} 2026-12-01 \u{23F3} 2026-12-02 \u{1F6EB} 2026-12-03\n- [ ] b \u{1F4C5} 2026-12-04 [due:: 2026-12-05]\n- [x] c \u{2705} 2026-12-06 \u{274C} 2026-12-07\n"
            .as_bytes(),
    )]);
    let page = page_titled(&workspace, &report, "N");
    assert_eq!(
        dates(page),
        [
            (1, false),
            (2, false),
            (3, false),
            (4, true),
            (5, true),
            (6, false),
            (7, false)
        ]
    );
}

#[test]
fn a_board_note_becomes_a_database_with_columns() {
    let note = "---\nkanban-plugin: board\n---\n\n## To do\n\n- [ ] Plain\n- [ ] See [[Other]] @{2026-12-20} @@{14:30}\n\tmore\n\n## Done\n\n**Complete**\n- [x] **Old**\n\n## Empty\n\n***\n\n## Archive\n\n- [ ] Gone\n\n%% kanban:settings\n```\n{}\n```\n%%\n";
    let (workspace, report) = import(&[("Plan.md", note.as_bytes()), ("Other.md", b"")]);
    let board = page_titled(&workspace, &report, "Plan");
    let database = board.database.as_ref().unwrap();
    assert!(matches!(
        database.views()[0].layout,
        ViewLayout::Board { group_by: Some(_) }
    ));
    assert_eq!(database.views().len(), 1);
    let names: Vec<&str> = database
        .source()
        .properties()
        .iter()
        .map(|property| property.name.as_str())
        .collect();
    assert_eq!(names, ["Name", "Status", "Date", "Done"]);
    let PropertyType::Select { options } = &database.source().properties()[1].kind else {
        panic!("columns come from a select property");
    };
    let columns: Vec<&str> = options.iter().map(|option| option.name.as_str()).collect();
    assert_eq!(columns, ["To do", "Done", "Empty", "Archive"]);
    assert_eq!(database.source().rows().len(), 4);
    let card = page_titled(&workspace, &report, "See Other");
    assert_eq!(mentions(card).len(), 1);
    assert_eq!(card.blocks[1].text.lines().count(), 2);
    // A card that is only its title has no content.
    assert_eq!(page_titled(&workspace, &report, "Plain").blocks.len(), 1);
    assert_eq!(page_titled(&workspace, &report, "Old").blocks.len(), 2);
    let now = CalendarDate::new(2026, 12, 1).unwrap();
    assert_eq!(workspace.upcoming_reminders(now).len(), 1);
}

#[test]
fn a_cards_line_break_tag_ends_its_title() {
    let note = b"---\nkanban-plugin: board\n---\n## A\n- [ ] one<br>two\n";
    let (workspace, report) = import(&[("B.md", note)]);
    assert_eq!(
        page_titled(&workspace, &report, "one").blocks[1].text,
        "one\ntwo"
    );
}

#[test]
fn a_canvas_becomes_a_whiteboard_of_cards() {
    let canvas = br###"{"nodes":[
        {"id":"g","type":"group","x":0,"y":0,"width":9,"height":9,"label":"G"},
        {"id":"t","type":"text","x":10,"y":20,"text":"## Idea\nmore"},
        {"id":"n","type":"file","x":300,"y":20,"file":"Sub/Note.md"},
        {"id":"i","type":"file","x":600,"y":20,"file":"a.zip"},
        {"id":"l","type":"link","x":900,"y":20,"url":"https://example.org"}],
        "edges":[{"id":"e","fromNode":"t","toNode":"n"}]}"###;
    let again = br#"{"nodes":[{"id":"n","type":"file","x":1,"y":2,"file":"Sub/Note.md"}]}"#;
    let (mut workspace, report) = import(&[
        ("Board.canvas", canvas),
        ("Second.canvas", again),
        ("Sub/Note.md", b"hello"),
        ("a.zip", b"PK"),
    ]);
    let titled = |workspace: &Workspace, title: &str| {
        report
            .created
            .iter()
            .copied()
            .filter(|&id| workspace.info(id).unwrap().title == title)
            .collect::<Vec<_>>()
    };
    let board = titled(&workspace, "Board")[0];
    let board = workspace.open_whiteboard(board).unwrap().clone();
    let shown: Vec<(String, f32)> = board
        .elements
        .iter()
        .map(|card| {
            let info = workspace.info(card.document().unwrap()).unwrap();
            (info.title.clone(), card.frame.origin.x)
        })
        .collect();
    assert_eq!(
        shown,
        [
            ("Idea".to_string(), 10.0),
            ("Note".to_string(), 300.0),
            ("a.zip".to_string(), 600.0),
            ("https://example.org".to_string(), 900.0),
        ]
    );
    // The note moved onto the first board showing it; the second one
    // mentions it.
    let notes = titled(&workspace, "Note");
    assert_eq!(notes.len(), 2);
    let moved = board.elements[1].document().unwrap();
    let second = titled(&workspace, "Second")[0];
    let second = workspace.open_whiteboard(second).unwrap().clone();
    let stand_in = second.elements[0].document().unwrap();
    assert_eq!(mentions(workspace.page(stand_in).unwrap()), [moved]);
    assert!(report.pages.iter().any(|page| {
        page.notes
            .iter()
            .any(|note| *note == "the arrows and groups of a canvas were left out")
    }));
}

#[test]
fn a_canvas_that_cant_be_read_stays_a_page_with_its_file() {
    let (workspace, report) = import(&[("B.canvas", b"{oops"), ("N.md", b"")]);
    let page = page_titled(&workspace, &report, "B");
    assert!(matches!(page.blocks[1].kind, BlockKind::File { .. }));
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

#[test]
fn a_table_keeps_its_cells_and_its_heading() {
    let note = b"| Place | Day |\n|:---|---:|\n| **Kyoto** [map](https://example.org) | 1 \\| 2<br>late |\n| [[Other]] |\nAfter\n";
    let (workspace, report) = import(&[("N.md", note), ("Other.md", b"")]);
    let page = page_titled(&workspace, &report, "N");
    assert_eq!(
        blocks_of(page),
        [
            (BlockKind::Table, "", 0),
            (BlockKind::Paragraph, "After", 0)
        ]
    );
    let table = page.blocks[1].table.as_ref().unwrap();
    assert!(table.has_header);
    assert_eq!(
        table.rows(),
        [
            ["Place", "Day"],
            ["Kyoto map (https://example.org)", "1 | 2\nlate"],
            ["Other", ""]
        ]
    );
}

#[test]
fn web_images_are_linked_and_a_bare_address_is_a_url_block() {
    let note = b"See ![](https://example.com/cat.png)\n\nhttps://example.com/post\n\nA [named](https://example.com/x) link";
    let (workspace, report) = import(&[("Web.md", note)]);
    let page = page_titled(&workspace, &report, "Web");
    let blocks = blocks_of(page);
    assert_eq!(blocks[0], (BlockKind::Paragraph, "See ", 0));
    assert_eq!(
        blocks[1],
        (
            BlockKind::LinkedImage {
                preview: None,
                full: None
            },
            "https://example.com/cat.png",
            0
        )
    );
    assert_eq!(blocks[2], (BlockKind::Url, "https://example.com/post", 0));
    assert_eq!(blocks[3], (BlockKind::Paragraph, "A named link", 0));
    assert_eq!(page.validate(), Ok(()));
}
