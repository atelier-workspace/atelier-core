//! Tests of whole exports, written to a temporary folder and read back.

use std::path::Path;

use super::plan::follow_link;
use super::*;
use crate::block::{Block, BlockKind};
use crate::caret::Caret;
use crate::database::{NumberFormat, OptionColor, PropertyType, PropertyValue};
use crate::whiteboard::CanvasPoint;
use crate::workspace::ViewSource;

/// A small PNG: only its header is read.
const IMAGE: &[u8] = b"\x89PNG\r\n\x1a\n kyoto pixels";
const FILE: &[u8] = b"%PDF-1.7 the itinerary";

/// The documents of [`sample_workspace`].
struct Sample {
    workspace: Workspace,
    trip: DocumentId,
    temples: DocumentId,
    books: DocumentId,
    dune: DocumentId,
    board: DocumentId,
    binned: DocumentId,
    outside: DocumentId,
}

/// A trip page holding a sub-page, a mention, an image, a file, a styled
/// line and a view of a database made in it; a books database with
/// properties; a whiteboard; a page in the Bin; a page outside the trip.
fn sample_workspace() -> Sample {
    let mut workspace = Workspace::new();
    let outside = workspace.create_page("Outside");
    let trip = workspace.create_page("Trip to Kyoto");
    let temples = workspace.create_sub_page(trip, 1, "Temples").unwrap();
    let binned = workspace.create_sub_page(trip, 1, "Binned").unwrap();
    workspace.delete_page(binned);
    let image = workspace.add_image(IMAGE.to_vec()).unwrap();
    let file = workspace.add_file(FILE.to_vec()).unwrap();
    workspace.edit_page(trip, |page| {
        page.icon = Some(PageIcon::emoji("⛩️"));
        page.blocks
            .push(Block::new(BlockKind::Paragraph, "See  and "));
        let line = page.blocks.len() - 1;
        page.insert_mention(Caret::new(line, 4), temples);
        let end = page.blocks[line].text.len();
        page.insert_mention(Caret::new(line, end), outside);
        page.blocks
            .push(Block::new(BlockKind::Bulleted, "first line\nsecond line"));
        page.blocks.push(Block::new(BlockKind::Image { image }, ""));
        page.blocks.push(Block::new(
            BlockKind::File {
                file,
                size: FILE.len() as u64,
            },
            "itinerary.pdf",
        ));
        page.blocks
            .push(Block::new(BlockKind::Paragraph, "Tom & Jerry <3"));
    });
    let block_count = workspace.page(trip).unwrap().blocks.len();
    workspace
        .create_database_view(
            trip,
            block_count - 1,
            ViewSource::New {
                title: "Budget".to_string(),
            },
        )
        .unwrap();

    let books = workspace.create_database("Books");
    let status = workspace
        .add_property(
            books,
            "Status",
            PropertyType::Select {
                options: Vec::new(),
            },
        )
        .unwrap();
    let read = workspace
        .add_option(books, status, "Read", OptionColor::Green)
        .unwrap();
    let price = workspace
        .add_property(
            books,
            "Price",
            PropertyType::Number {
                format: NumberFormat::default(),
            },
        )
        .unwrap();
    let dune = workspace.add_database_row(books, "Dune").unwrap();
    workspace
        .set_property_value(dune, status, PropertyValue::Select(read))
        .unwrap();
    workspace
        .set_property_value(dune, price, PropertyValue::Number(9.5))
        .unwrap();
    workspace
        .add_database_row(books, "Hyperion, part 1")
        .unwrap();

    let board = workspace.create_whiteboard("Ideas");
    workspace
        .create_on_whiteboard(
            board,
            crate::workspace::DocumentKind::Page,
            "A card",
            CanvasPoint::new(100.0, 40.0),
        )
        .unwrap();
    Sample {
        workspace,
        trip,
        temples,
        books,
        dune,
        board,
        binned,
        outside,
    }
}

/// Runs a whole export into `folder/Export`.
fn export(
    workspace: &mut Workspace,
    roots: &[DocumentId],
    format: ExportFormat,
    folder: &Path,
) -> ExportReport {
    ExportJob::new(workspace, roots, format, &folder.join("Export"))
        .unwrap()
        .run(workspace)
        .unwrap()
}

fn read(folder: &Path, path: &str) -> String {
    std::fs::read_to_string(folder.join("Export").join(path))
        .unwrap_or_else(|error| panic!("{path}: {error}"))
}

/// Every relative link of `text` (in `(…)` for Markdown, `href="…"` and
/// `src="…"` for HTML) that isn't a web address.
fn local_links(text: &str) -> Vec<String> {
    let mut links = Vec::new();
    for (opening, closing) in [("](", ')'), ("href=\"", '"'), ("src=\"", '"')] {
        let mut rest = text;
        while let Some(start) = rest.find(opening) {
            let after = &rest[start + opening.len()..];
            let end = after.find(closing).unwrap_or(after.len());
            let link = &after[..end];
            if !link.contains("://") && !link.starts_with("mailto:") {
                links.push(link.replace("&amp;", "&"));
            }
            rest = &after[end..];
        }
    }
    links
}

/// Checks that every link of every file of the export leads to a file.
fn check_links(folder: &Path) {
    let root = folder.join("Export");
    let mut pending = vec![root.clone()];
    let mut checked = 0;
    while let Some(current) = pending.pop() {
        for entry in std::fs::read_dir(&current).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
                continue;
            }
            let relative = path
                .strip_prefix(&root)
                .unwrap()
                .to_string_lossy()
                .to_string();
            if !(relative.ends_with(".md") || relative.ends_with(".html")) {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            for link in local_links(&text) {
                let target = follow_link(&relative, &link);
                assert!(
                    root.join(&target).exists(),
                    "{relative} links to {link}, which isn't there"
                );
                checked += 1;
            }
        }
    }
    assert!(checked > 0, "some links were checked");
}

#[test]
fn a_markdown_export_writes_the_tree_with_working_links() {
    let mut sample = sample_workspace();
    let folder = tempfile::tempdir().unwrap();
    let report = export(
        &mut sample.workspace,
        &[sample.trip, sample.books, sample.board],
        ExportFormat::Markdown,
        folder.path(),
    );
    // Trip, Temples, Budget; Books, Dune, Hyperion; Ideas, A card.
    assert_eq!(report.documents, 8);
    assert_eq!(report.attachments, 2);
    assert_eq!(report.missing_attachments, 0);

    let trip = read(folder.path(), "Trip to Kyoto.md");
    assert!(
        trip.starts_with("---\nicon: \"⛩️\"\n---\n# Trip to Kyoto\n"),
        "{trip}"
    );
    assert!(
        trip.contains("[Temples](Trip%20to%20Kyoto/Temples.md)"),
        "{trip}"
    );
    assert!(trip.contains("See [Temples](Trip%20to%20Kyoto/Temples.md) and @Outside"));
    assert!(
        trip.contains("\n\n- first line<br>second line\n\n"),
        "{trip}"
    );
    assert!(trip.contains("![](attachments/image-"), "{trip}");
    assert!(trip.contains("[itinerary.pdf](attachments/itinerary.pdf)"));
    assert!(
        trip.contains("[Budget](Trip%20to%20Kyoto/Budget.md)"),
        "{trip}"
    );
    assert!(!trip.contains("Binned"));
    assert_eq!(
        std::fs::read(folder.path().join("Export/attachments/itinerary.pdf")).unwrap(),
        FILE
    );

    let dune = read(folder.path(), "Books/Dune.md");
    assert!(
        dune.starts_with("---\nStatus: \"Read\"\nPrice: 9.5\n---\n# Dune\n"),
        "{dune}"
    );
    let books = read(folder.path(), "Books.md");
    assert!(books.contains("| Name | Status | Price |"), "{books}");
    assert!(
        books.contains("| [Dune](Books/Dune.md) | Read | 9.5 |"),
        "{books}"
    );
    assert!(books.contains("[All rows and properties (CSV)](Books.csv)"));
    assert_eq!(
        read(folder.path(), "Books.csv"),
        "\u{feff}Name,Status,Price\r\nDune,Read,9.5\r\n\"Hyperion, part 1\",,\r\n"
    );
    let ideas = read(folder.path(), "Ideas.md");
    assert_eq!(ideas, "# Ideas\n\n- [A card](Ideas/A%20card.md)\n");
    check_links(folder.path());
}

#[test]
fn an_html_export_is_a_site_with_an_index() {
    let mut sample = sample_workspace();
    let folder = tempfile::tempdir().unwrap();
    export(
        &mut sample.workspace,
        &[sample.trip, sample.books, sample.board],
        ExportFormat::Html,
        folder.path(),
    );
    let trip = read(folder.path(), "Trip to Kyoto.html");
    assert!(trip.contains("<link rel=\"stylesheet\" href=\"style.css\">"));
    assert!(trip.contains("<h1 class=\"title\">Trip to Kyoto</h1>"));
    assert!(trip.contains("Tom &amp; Jerry &lt;3"), "text is escaped");
    assert!(trip.contains("first line<br>second line"));
    assert!(
        trip.contains("<a class=\"mention\" href=\"Trip%20to%20Kyoto/Temples.html\">Temples</a>")
    );
    assert!(trip.contains("@Outside"));
    assert!(!trip.contains("<script"));
    let temples = read(folder.path(), "Trip to Kyoto/Temples.html");
    assert!(temples.contains("href=\"../style.css\""));
    assert!(
        temples.contains("<a href=\"../Trip%20to%20Kyoto.html\">⛩️ Trip to Kyoto</a>"),
        "the way back up, with the icons"
    );
    assert!(temples.contains("<span>Temples</span></nav>"), "{temples}");
    let dune = read(folder.path(), "Books/Dune.html");
    assert!(
        dune.contains("<dt>Status</dt><dd><span class=\"chip opt-green\">Read</span></dd>"),
        "{dune}"
    );
    let index = read(folder.path(), "index.html");
    assert!(index.contains(
        "<a href=\"Books/Dune.html\"><span class=\"doc-icon\"></span>Dune<span class=\"kind\">Page</span></a>"
    ));
    assert!(index.contains("Books<span class=\"kind\">Database</span></a>"));
    assert!(index.contains("Ideas<span class=\"kind\">Whiteboard</span></a>"));
    assert!(
        index.contains("Database</span></a>\n<ul>\n<li><a href=\"Books/Dune.html\">"),
        "a database's rows are listed under it: {index}"
    );
    assert!(read(folder.path(), "Ideas.html").contains("class=\"card\""));
    assert!(read(folder.path(), "style.css").contains("prefers-color-scheme: dark"));
    check_links(folder.path());
}

#[test]
fn an_html_database_page_draws_its_values() {
    let mut sample = sample_workspace();
    let folder = tempfile::tempdir().unwrap();
    export(
        &mut sample.workspace,
        &[sample.books],
        ExportFormat::Html,
        folder.path(),
    );
    let books = read(folder.path(), "Books.html");
    assert!(
        books.contains("<tr><td class=\"row-title\"><a href=\"Books/Dune.html\">Dune</a></td><td><span class=\"chip opt-green\">Read</span></td><td class=\"number\"><span class=\"number\">9.5</span></td></tr>"),
        "{books}"
    );
    assert!(books.contains("2 rows · <a href=\"Books.csv\">All rows and properties (CSV)</a>"));
    check_links(folder.path());
}

#[test]
fn an_html_view_block_draws_its_views_as_tabs() {
    let mut sample = sample_workspace();
    let (_, block) = sample
        .workspace
        .create_database_view(
            sample.temples,
            1,
            ViewSource::Existing {
                database: sample.books,
                start: crate::workspace::ViewStart::NewView,
            },
        )
        .unwrap();
    let owner = crate::workspace::ViewsOwner::Block {
        page: sample.temples,
        block,
        database: sample.books,
    };
    sample
        .workspace
        .edit_views(owner, |views| {
            views.add_view(
                "By status",
                crate::database::ViewLayout::Board { group_by: None },
            );
            views.add_view("Covers", crate::database::ViewLayout::Gallery);
            Ok(())
        })
        .unwrap();
    let folder = tempfile::tempdir().unwrap();
    export(
        &mut sample.workspace,
        &[sample.trip, sample.books],
        ExportFormat::Html,
        folder.path(),
    );
    let temples = read(folder.path(), "Trip to Kyoto/Temples.html");
    assert!(
        temples.contains("<section class=\"database-view\">"),
        "{temples}"
    );
    assert_eq!(
        temples.matches("<input type=\"radio\"").count(),
        3,
        "one tab per view"
    );
    assert_eq!(temples.matches("<div class=\"view-panel\"").count(), 3);
    assert!(
        temples.contains("<td class=\"row-title\"><a href=\"../Books/Dune.html\">Dune</a></td>"),
        "the table links to the rows' pages: {temples}"
    );
    assert!(
        temples.contains("<header><span class=\"chip opt-green\">Read</span><span class=\"count\">1</span></header>"),
        "a board column per option"
    );
    assert!(temples.contains("<div class=\"gallery-view\">"));
    assert!(temples.contains("<div class=\"view-card\"><div class=\"card-cover\"></div>"));
    assert!(!temples.contains("<script"));
    check_links(folder.path());
}

#[test]
fn an_html_gallery_card_shows_its_row_s_cover() {
    let mut sample = sample_workspace();
    let image = sample.workspace.add_image(IMAGE.to_vec()).unwrap();
    sample.workspace.edit_page(sample.dune, |page| {
        page.cover = Some(PageCover::centered(image));
    });
    let (_, block) = sample
        .workspace
        .create_database_view(
            sample.temples,
            1,
            ViewSource::Existing {
                database: sample.books,
                start: crate::workspace::ViewStart::NewView,
            },
        )
        .unwrap();
    let owner = crate::workspace::ViewsOwner::Block {
        page: sample.temples,
        block,
        database: sample.books,
    };
    sample
        .workspace
        .edit_views(owner, |views| {
            views.add_view("Covers", crate::database::ViewLayout::Gallery);
            Ok(())
        })
        .unwrap();
    let folder = tempfile::tempdir().unwrap();
    export(
        &mut sample.workspace,
        &[sample.temples],
        ExportFormat::Html,
        folder.path(),
    );
    let temples = read(folder.path(), "Temples.html");
    assert!(
        temples
            .contains("<div class=\"view-card\"><div class=\"card-cover\"><img src=\"attachments/"),
        "the cover is written even though the row's page isn't exported: {temples}"
    );
    check_links(folder.path());
}

#[test]
fn an_html_cover_is_a_band_showing_its_saved_part() {
    let mut sample = sample_workspace();
    let image = sample.workspace.add_image(IMAGE.to_vec()).unwrap();
    sample.workspace.edit_page(sample.temples, |page| {
        page.cover = Some(PageCover::Image {
            image,
            vertical_position: 25,
        });
    });
    sample.workspace.edit_page(sample.trip, |page| {
        page.cover = Some(PageCover::Pattern(crate::page::CoverPattern::DotGrid));
    });
    let folder = tempfile::tempdir().unwrap();
    export(
        &mut sample.workspace,
        &[sample.trip],
        ExportFormat::Html,
        folder.path(),
    );
    let temples = read(folder.path(), "Trip to Kyoto/Temples.html");
    assert!(
        temples.contains("<div class=\"cover\"><img src=\"../attachments/"),
        "{temples}"
    );
    assert!(temples.contains("style=\"object-position: center 25%\"></div>\n<main>"));
    let trip = read(folder.path(), "Trip to Kyoto.html");
    assert!(trip.contains(
        "<div class=\"cover dot-grid\"></div>\n<main>\n<div class=\"page-icon\">⛩️</div>"
    ));
}

#[test]
fn html_lists_and_toggles_are_nested_elements() {
    let mut sample = sample_workspace();
    sample.workspace.edit_page(sample.temples, |page| {
        page.blocks
            .push(Block::new(BlockKind::Numbered, "Fushimi Inari"));
        let mut nested = Block::new(BlockKind::Numbered, "the gates");
        nested.depth = 1;
        page.blocks.push(nested);
        page.blocks
            .push(Block::new(BlockKind::Numbered, "Kinkaku-ji"));
        page.blocks.push(Block::new(
            BlockKind::Toggle { open: false },
            "Opening hours",
        ));
        let mut hidden = Block::new(BlockKind::Paragraph, "9 to 5");
        hidden.depth = 1;
        page.blocks.push(hidden);
    });
    let folder = tempfile::tempdir().unwrap();
    export(
        &mut sample.workspace,
        &[sample.temples],
        ExportFormat::Html,
        folder.path(),
    );
    let temples = read(folder.path(), "Temples.html");
    assert!(
        temples.contains(
            "<ol>\n<li>Fushimi Inari\n<div class=\"children\">\n<ol>\n<li>the gates</li>\n</ol>\n</div></li>\n<li>Kinkaku-ji</li>\n</ol>"
        ),
        "{temples}"
    );
    assert!(temples.contains(
        "<details class=\"toggle\"><summary><span>Opening hours</span></summary><div class=\"children\">\n<p>9 to 5</p>\n</div></details>"
    ));
}

#[test]
fn a_sub_page_exported_alone_mentions_its_parent_by_title() {
    let mut sample = sample_workspace();
    sample.workspace.edit_page(sample.temples, |page| {
        page.insert_mention(Caret::new(1, 0), sample.trip);
    });
    let folder = tempfile::tempdir().unwrap();
    let report = export(
        &mut sample.workspace,
        &[sample.temples],
        ExportFormat::Markdown,
        folder.path(),
    );
    assert_eq!(report.documents, 1);
    assert!(read(folder.path(), "Temples.md").contains("@Trip to Kyoto"));
}

#[test]
fn the_bin_and_unknown_documents_are_not_exported() {
    let mut sample = sample_workspace();
    let folder = tempfile::tempdir().unwrap();
    assert!(matches!(
        ExportJob::new(
            &sample.workspace,
            &[sample.binned, DocumentId::new()],
            ExportFormat::Markdown,
            &folder.path().join("Export"),
        ),
        Err(ExportError::NothingToExport)
    ));
    let roots = sample.workspace.root_documents().to_vec();
    let report = export(
        &mut sample.workspace,
        &roots,
        ExportFormat::Markdown,
        folder.path(),
    );
    assert_eq!(report.documents, 9, "every document but the binned page");
    let _ = (sample.dune, sample.outside);
}

#[test]
fn an_export_never_mixes_with_other_files() {
    let sample = sample_workspace();
    let folder = tempfile::tempdir().unwrap();
    let destination = folder.path().join("Export");
    std::fs::create_dir_all(&destination).unwrap();
    std::fs::write(destination.join("notes.txt"), "mine").unwrap();
    assert!(matches!(
        ExportJob::new(
            &sample.workspace,
            &[sample.trip],
            ExportFormat::Html,
            &destination
        ),
        Err(ExportError::DestinationNotEmpty(_))
    ));
}

#[test]
fn an_export_is_hidden_until_it_is_whole() {
    let mut sample = sample_workspace();
    let folder = tempfile::tempdir().unwrap();
    let destination = folder.path().join("Export");
    let mut job = ExportJob::new(
        &sample.workspace,
        &[sample.trip],
        ExportFormat::Markdown,
        &destination,
    )
    .unwrap();
    // One document per call, with a deadline already past.
    assert!(!job.work(&mut sample.workspace, Instant::now()).unwrap());
    assert_eq!(job.progress(), ExportProgress { done: 1, total: 3 });
    assert!(!destination.exists());
    job.cancel().unwrap();
    assert_eq!(
        std::fs::read_dir(folder.path()).unwrap().count(),
        0,
        "nothing left"
    );
}

#[test]
fn an_export_can_go_into_an_empty_folder_but_not_into_the_workspace() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.db");
    let mut store = crate::storage::SqlitePageStore::open(&path).unwrap();
    store
        .set_workspace_id(crate::ids::WorkspaceId::new())
        .unwrap();
    let mut workspace = Workspace::open(store).unwrap();
    let page = workspace.create_page("Page");
    workspace.save_changes().unwrap();
    assert_eq!(
        ExportJob::new(
            &workspace,
            &[page],
            ExportFormat::Markdown,
            &folder.path().join("exports/../Export"),
        )
        .err(),
        Some(ExportError::InsideWorkspace)
    );
    let elsewhere = tempfile::tempdir().unwrap();
    let report = export(
        &mut workspace,
        &[page],
        ExportFormat::Markdown,
        elsewhere.path(),
    );
    assert_eq!(report.documents, 1);
}

/// The Markdown of the page `title` of a one-page export.
fn exported_page(blocks: Vec<Block>) -> String {
    let mut workspace = Workspace::new();
    let page = workspace.create_page("Notes");
    workspace.edit_page(page, |exported| {
        exported.blocks.truncate(1);
        exported.blocks.extend(blocks);
    });
    let folder = tempfile::tempdir().unwrap();
    export(
        &mut workspace,
        &[page],
        ExportFormat::Markdown,
        folder.path(),
    );
    read(folder.path(), "Notes.md")
}

#[test]
fn a_callout_is_exported_as_an_obsidian_callout() {
    let markdown = exported_page(vec![
        Block::new(BlockKind::Callout, "Mind the gap"),
        Block::new(BlockKind::Callout, "Two\nlines"),
    ]);
    assert!(
        markdown.contains("\n> [!note] Mind the gap\n"),
        "{markdown}"
    );
    assert!(markdown.contains("> [!note] Two\n> lines"), "{markdown}");
}

#[test]
fn an_empty_callout_is_only_its_header() {
    let markdown = exported_page(vec![Block::new(BlockKind::Callout, "")]);
    assert!(markdown.ends_with("> [!note]\n"), "{markdown}");
}

#[test]
fn a_quote_stays_a_plain_quote() {
    let markdown = exported_page(vec![Block::new(BlockKind::Quote, "Said")]);
    assert!(markdown.contains("\n> Said\n"), "{markdown}");
    assert!(!markdown.contains("[!"), "{markdown}");
}

#[test]
fn a_nested_callout_keeps_its_indentation() {
    let markdown = exported_page(vec![
        Block::new(BlockKind::Bulleted, "Parent"),
        Block::new(BlockKind::Callout, "Child").at_depth(1),
    ]);
    assert!(markdown.contains("  > [!note] Child"), "{markdown}");
}

#[test]
fn a_date_property_is_a_yaml_date_and_a_period_stays_text() {
    let mut workspace = Workspace::new();
    let tasks = workspace.create_database("Tasks");
    let due = workspace
        .add_property(tasks, "Due", PropertyType::Date)
        .unwrap();
    let day = |day| crate::dates::CalendarDate::new(2026, 12, day).unwrap();
    let single = workspace.add_database_row(tasks, "Single").unwrap();
    workspace
        .set_property_value(
            single,
            due,
            PropertyValue::Date {
                start: day(25),
                end: None,
                reminder: None,
            },
        )
        .unwrap();
    let period = workspace.add_database_row(tasks, "Period").unwrap();
    workspace
        .set_property_value(
            period,
            due,
            PropertyValue::Date {
                start: day(24),
                end: Some(day(28)),
                reminder: None,
            },
        )
        .unwrap();
    let folder = tempfile::tempdir().unwrap();
    export(
        &mut workspace,
        &[tasks],
        ExportFormat::Markdown,
        folder.path(),
    );

    let single = read(folder.path(), "Tasks/Single.md");
    assert!(
        single.starts_with("---\nDue: 2026-12-25\n---\n"),
        "{single}"
    );
    let period = read(folder.path(), "Tasks/Period.md");
    assert!(
        period.starts_with("---\nDue: \"2026-12-24 → 2026-12-28\"\n---\n"),
        "{period}"
    );
}

// --- The `.base` file of a database (Obsidian's views, ADR 0064) ---

use crate::database::{SortDirection, ViewLayout};
use crate::ids::PropertyId;
use crate::workspace::ViewsOwner;

/// A Books database with a Status select (Read, Reading, To read), a Price
/// number and one row, and the id of its first view.
struct Shelf {
    workspace: Workspace,
    books: DocumentId,
    view: crate::ids::ViewId,
    status: PropertyId,
    price: PropertyId,
}

fn shelf() -> Shelf {
    let mut workspace = Workspace::new();
    let books = workspace.create_database("Books");
    let status = workspace
        .add_property(
            books,
            "Status",
            PropertyType::Select {
                options: Vec::new(),
            },
        )
        .unwrap();
    for name in ["Read", "Reading", "To read"] {
        workspace
            .add_option(books, status, name, OptionColor::Green)
            .unwrap();
    }
    let price = workspace
        .add_property(
            books,
            "Price",
            PropertyType::Number {
                format: NumberFormat::default(),
            },
        )
        .unwrap();
    workspace.add_database_row(books, "Dune").unwrap();
    let view = workspace.views(ViewsOwner::Database(books)).unwrap()[0].id;
    Shelf {
        workspace,
        books,
        view,
        status,
        price,
    }
}

fn exported_base(shelf: &mut Shelf) -> String {
    let folder = tempfile::tempdir().unwrap();
    export(
        &mut shelf.workspace,
        &[shelf.books],
        ExportFormat::Markdown,
        folder.path(),
    );
    read(folder.path(), "Books.base")
}

#[test]
fn a_database_gets_a_base_file_listing_its_columns() {
    let mut shelf = shelf();
    let base = exported_base(&mut shelf);
    assert_eq!(
        base,
        "filters:\n  and:\n    - 'file.folder == if(this.file.folder == \"/\" || this.file.folder == \"\", \"\", this.file.folder + \"/\") + this.file.basename'\nviews:\n  - type: table\n    name: \"Table\"\n    order:\n      - file.name\n      - Status\n      - Price\n"
    );
}

#[test]
fn a_base_file_follows_the_views_hidden_and_moved_columns() {
    let mut shelf = shelf();
    let (view, status, price) = (shelf.view, shelf.status, shelf.price);
    shelf
        .workspace
        .edit_views(ViewsOwner::Database(shelf.books), |views| {
            views.set_property_hidden(view, status, true)?;
            views.move_property(view, price, Some(status))
        })
        .unwrap();
    let base = exported_base(&mut shelf);
    assert!(
        base.contains("    order:\n      - file.name\n      - Price\n"),
        "{base}"
    );
    assert!(!base.contains("Status"), "{base}");
}

#[test]
fn a_base_file_keeps_the_sorts_of_a_view() {
    let mut shelf = shelf();
    let (view, price, status) = (shelf.view, shelf.price, shelf.status);
    let title = shelf
        .workspace
        .database(shelf.books)
        .unwrap()
        .source()
        .title_property()
        .id;
    shelf
        .workspace
        .edit_views(ViewsOwner::Database(shelf.books), |views| {
            views.set_sort(view, price, SortDirection::Descending)?;
            views.set_sort(view, title, SortDirection::Ascending)?;
            views.set_sort(view, status, SortDirection::Ascending)
        })
        .unwrap();
    let base = exported_base(&mut shelf);
    assert!(
        base.contains(
            "    sort:\n      - property: Price\n        direction: DESC\n      - property: file.name\n        direction: ASC\n      - property: Status\n        direction: ASC\n"
        ),
        "{base}"
    );
}

#[test]
fn a_gallery_becomes_cards() {
    let mut shelf = shelf();
    let view = shelf.view;
    shelf
        .workspace
        .edit_views(ViewsOwner::Database(shelf.books), |views| {
            views.set_view_layout(view, ViewLayout::Gallery)
        })
        .unwrap();
    let base = exported_base(&mut shelf);
    assert!(base.contains("  - type: cards\n"), "{base}");
}

#[test]
fn a_board_becomes_a_kanban_with_its_columns_in_menu_order() {
    let mut shelf = shelf();
    let (view, status) = (shelf.view, shelf.status);
    shelf
        .workspace
        .edit_views(ViewsOwner::Database(shelf.books), |views| {
            views.set_view_layout(
                view,
                ViewLayout::Board {
                    group_by: Some(status),
                },
            )
        })
        .unwrap();
    let base = exported_base(&mut shelf);
    assert!(base.contains("  - type: kanban\n"), "{base}");
    assert!(
        base.contains(
            "    groupBy:\n      property: Status\n      direction: ASC\n    groupOrder:\n      - \"Read\"\n      - \"Reading\"\n      - \"To read\"\n"
        ),
        "{base}"
    );
}

#[test]
fn a_board_without_a_property_to_group_by_is_written_as_a_table() {
    // No select or status property: the board has no columns to make.
    let mut workspace = Workspace::new();
    let books = workspace.create_database("Books");
    workspace
        .add_property(
            books,
            "Price",
            PropertyType::Number {
                format: NumberFormat::default(),
            },
        )
        .unwrap();
    let view = workspace.views(ViewsOwner::Database(books)).unwrap()[0].id;
    workspace
        .edit_views(ViewsOwner::Database(books), |views| {
            views.set_view_layout(view, ViewLayout::Board { group_by: None })
        })
        .unwrap();
    let folder = tempfile::tempdir().unwrap();
    export(
        &mut workspace,
        &[books],
        ExportFormat::Markdown,
        folder.path(),
    );
    let base = read(folder.path(), "Books.base");
    assert!(base.contains("  - type: table\n"), "{base}");
    assert!(!base.contains("kanban"), "{base}");
}

#[test]
fn every_view_of_a_database_is_in_the_base_file() {
    let mut shelf = shelf();
    shelf
        .workspace
        .edit_views(ViewsOwner::Database(shelf.books), |views| {
            views.add_view("Covers", ViewLayout::Gallery);
            Ok(())
        })
        .unwrap();
    let base = exported_base(&mut shelf);
    assert!(base.contains("name: \"Table\"\n"), "{base}");
    assert!(base.contains("name: \"Covers\"\n"), "{base}");
    assert_eq!(base.matches("  - type: ").count(), 2, "{base}");
}

#[test]
fn a_property_name_that_is_not_a_plain_word_is_written_as_a_note_property() {
    let mut shelf = shelf();
    shelf
        .workspace
        .add_property(shelf.books, "Due date", PropertyType::Date)
        .unwrap();
    let base = exported_base(&mut shelf);
    assert!(base.contains("      - 'note[\"Due date\"]'\n"), "{base}");
}

#[test]
fn a_base_file_sits_beside_its_page_and_finds_its_rows_wherever_the_export_goes() {
    // The filter names no path: it looks for the folder named like the base,
    // next to the base, so the exported folder can be put anywhere in a
    // vault, and the base works embedded in its page as well as on its own.
    let mut sample = sample_workspace();
    let folder = tempfile::tempdir().unwrap();
    export(
        &mut sample.workspace,
        &[sample.trip],
        ExportFormat::Markdown,
        folder.path(),
    );
    assert!(
        folder
            .path()
            .join("Export/Trip to Kyoto/Budget.md")
            .exists()
    );
    let base = read(folder.path(), "Trip to Kyoto/Budget.base");
    assert!(base.contains("this.file.basename"), "{base}");
    assert!(!base.contains("Trip to Kyoto"), "{base}");
    assert!(!base.contains("inFolder"), "{base}");
}

#[test]
fn the_page_of_a_database_shows_its_base_above_the_table() {
    let mut shelf = shelf();
    let folder = tempfile::tempdir().unwrap();
    export(
        &mut shelf.workspace,
        &[shelf.books],
        ExportFormat::Markdown,
        folder.path(),
    );
    let page = read(folder.path(), "Books.md");
    assert!(
        page.contains("# Books\n\n![[Books.base]]\n\n| Name |"),
        "{page}"
    );
}

#[test]
fn a_database_in_a_page_is_embedded_by_its_path_in_the_export() {
    let mut sample = sample_workspace();
    let folder = tempfile::tempdir().unwrap();
    export(
        &mut sample.workspace,
        &[sample.trip],
        ExportFormat::Markdown,
        folder.path(),
    );
    let page = read(folder.path(), "Trip to Kyoto/Budget.md");
    assert!(page.contains("![[Trip to Kyoto/Budget.base]]"), "{page}");
}

#[test]
fn a_name_a_wikilink_cannot_hold_is_not_embedded() {
    let mut workspace = Workspace::new();
    let tasks = workspace.create_database("Q4 [#1]");
    workspace.add_database_row(tasks, "First").unwrap();
    let folder = tempfile::tempdir().unwrap();
    export(
        &mut workspace,
        &[tasks],
        ExportFormat::Markdown,
        folder.path(),
    );
    let page = read(folder.path(), "Q4 [#1].md");
    assert!(!page.contains("![["), "{page}");
    // The base file is still written.
    assert!(folder.path().join("Export/Q4 [#1].base").exists());
}

#[test]
fn an_html_page_of_a_database_has_no_embed() {
    let mut shelf = shelf();
    let folder = tempfile::tempdir().unwrap();
    export(
        &mut shelf.workspace,
        &[shelf.books],
        ExportFormat::Html,
        folder.path(),
    );
    let page = read(folder.path(), "Books.html");
    assert!(!page.contains("![["), "{page}");
}

#[test]
fn an_html_export_has_no_base_file() {
    let mut shelf = shelf();
    let folder = tempfile::tempdir().unwrap();
    export(
        &mut shelf.workspace,
        &[shelf.books],
        ExportFormat::Html,
        folder.path(),
    );
    assert!(!folder.path().join("Export/Books.base").exists());
}

/// Imports an exported folder the way the app imports an Obsidian vault.
fn import_vault(folder: &Path) -> Workspace {
    let mut files = crate::ExportFiles::new();
    files.add_folder(&folder.join("Export")).unwrap();
    let mut job =
        crate::ImportJob::markdown_folder(files, crate::ImportDestination::TopLevel).unwrap();
    let mut imported = Workspace::new();
    let deadline = Instant::now() + std::time::Duration::from_secs(30);
    while !job.work(&mut imported, deadline) {}
    job.finish(&mut imported);
    imported
}

/// Every document of a workspace with its title, parents first.
fn titles(workspace: &Workspace) -> Vec<(DocumentId, String)> {
    let mut found = Vec::new();
    let mut pending: Vec<DocumentId> = workspace.root_documents().to_vec();
    pending.reverse();
    while let Some(id) = pending.pop() {
        let info = workspace.info(id).unwrap();
        found.push((id, info.title.clone()));
        pending.extend(info.children.iter().rev());
    }
    found
}

#[test]
fn an_exported_folder_opens_again_as_a_vault() {
    let mut sample = sample_workspace();
    sample.workspace.edit_page(sample.trip, |page| {
        page.blocks
            .push(Block::new(BlockKind::Callout, "Mind the gap"));
    });
    let folder = tempfile::tempdir().unwrap();
    export(
        &mut sample.workspace,
        &[sample.trip, sample.books],
        ExportFormat::Markdown,
        folder.path(),
    );
    // The `.base` file is there, and reading the folder does not choke on it.
    assert!(folder.path().join("Export/Books.base").exists());

    let imported = import_vault(folder.path());
    assert_eq!(imported.validate(), Ok(()));
    let found = titles(&imported);
    for title in ["Trip to Kyoto", "Temples", "Books", "Dune"] {
        assert!(
            found.iter().any(|(_, found_title)| found_title == title),
            "{title} is missing from {found:?}"
        );
    }
    let trip = found
        .iter()
        .find(|(_, title)| title == "Trip to Kyoto")
        .unwrap()
        .0;
    let callout = imported
        .page(trip)
        .unwrap()
        .blocks
        .iter()
        .find(|block| block.kind == BlockKind::Callout)
        .expect("the callout is a callout again");
    assert_eq!(callout.text, "Mind the gap");
}

/// The types of blocks Markdown has.
fn markdown_kind() -> impl proptest::strategy::Strategy<Value = BlockKind> {
    use proptest::prelude::*;
    prop_oneof![
        Just(BlockKind::Paragraph),
        Just(BlockKind::Heading1),
        Just(BlockKind::Heading2),
        Just(BlockKind::Heading3),
        Just(BlockKind::Heading4),
        Just(BlockKind::Bulleted),
        Just(BlockKind::Numbered),
        Just(BlockKind::Todo { checked: false }),
        Just(BlockKind::Todo { checked: true }),
        Just(BlockKind::Quote),
        Just(BlockKind::Divider),
        Just(BlockKind::Code),
        Just(BlockKind::Equation),
        Just(BlockKind::Table),
    ]
}

proptest::proptest! {
    /// A page of the types Markdown has, with plain text, exported then
    /// read back as Markdown gives the same types, texts and nesting: the
    /// empty lines an export puts between blocks change nothing.
    #[test]
    fn a_page_exported_to_markdown_reads_back_the_same(
        lines in proptest::collection::vec(
            (markdown_kind(), "[a-zé][a-zé ]{0,10}[a-zé]", 0..4usize),
            1..12,
        ),
    ) {
        let mut blocks: Vec<Block> = lines
            .into_iter()
            .map(|(kind, text, depth)| {
                let text = if kind.has_text() { text } else { String::new() };
                Block::new(kind, text).at_depth(depth)
            })
            .collect();
        // Depths the tree allows: at most one level under a block that can
        // have children, and the first block at the top.
        for index in 0..blocks.len() {
            let deepest = match index.checked_sub(1).map(|above| &blocks[above]) {
                None => 0,
                Some(above) if above.kind.can_have_children() => above.depth + 1,
                Some(above) => above.depth,
            };
            blocks[index].depth = blocks[index].depth.min(deepest);
        }
        let mut workspace = Workspace::new();
        let page = workspace.create_page("Exported");
        workspace.edit_page(page, |exported| {
            exported.blocks.truncate(1);
            exported.blocks.extend(blocks.iter().cloned());
        });
        let folder = tempfile::tempdir().unwrap();
        export(&mut workspace, &[page], ExportFormat::Markdown, folder.path());
        let read_back = crate::markdown::blocks_from_markdown(&read(folder.path(), "Exported.md"));
        let shape = |blocks: &[Block]| {
            blocks
                .iter()
                .map(|block| (block.kind, block.text.clone(), block.depth))
                .collect::<Vec<_>>()
        };
        proptest::prop_assert_eq!(read_back[0].text.as_str(), "Exported");
        proptest::prop_assert_eq!(shape(&read_back[1..]), shape(&blocks));
    }
}

/// A board with everything that has text, an arrow between its two pages
/// and a stroke, exported.
#[test]
fn a_boards_elements_are_exported_with_their_text_and_their_drawing() {
    use crate::ids::ElementId;
    use crate::text_table::TextTable;
    use crate::whiteboard::{
        CanvasRect, Connector, ConnectorEnd, ConnectorRoute, ElementKind, SHAPE_SIZE, Shape,
        ShapeForm, Stroke, StrokePoint, StrokeTool, WhiteboardElement,
    };
    let mut workspace = Workspace::new();
    let board = workspace.create_whiteboard("Ideas");
    for (title, x) in [("Kyoto", 0.0), ("Osaka", 400.0)] {
        workspace
            .create_on_whiteboard(
                board,
                crate::workspace::DocumentKind::Page,
                title,
                CanvasPoint::new(x, 0.0),
            )
            .unwrap();
    }
    workspace.edit_whiteboard(board, |board| {
        let held = |index: usize| ConnectorEnd::Attached {
            element: board.elements[index].id,
            side: None,
        };
        let mut arrow = Connector::new(held(0), held(1), ConnectorRoute::Straight, true);
        arrow.label = "by train".to_string();
        let mut shape = Shape::new(ShapeForm::Ellipse);
        shape.text = "Eat <here>".to_string();
        shape.font = crate::block::BlockFont::Serif;
        let mut table = TextTable::new(2, 2);
        table.set_cell(0, 0, "City");
        table.set_cell(1, 1, "3 | 4");
        table.has_header = true;
        let below = CanvasRect::new(CanvasPoint::new(0.0, 200.0), SHAPE_SIZE);
        for kind in [
            ElementKind::Connector(arrow),
            ElementKind::Shape(shape),
            ElementKind::Table(table),
        ] {
            board.add_element(WhiteboardElement::new(kind, below));
        }
        board.add_stroke(Stroke {
            id: ElementId::new(),
            layer: 0,
            tool: StrokeTool::Pen,
            color: crate::StrokeColor::Named(crate::database::OptionColor::Default),
            width: 32,
            started_at: 0.0 / 1000.0,
            transform: None,
            mask: None,
            random_seed: 0,
            engine: None,
            points: vec![StrokePoint::new(CanvasPoint::new(5.0, 400.0), 0)],
        });
    });

    let folder = tempfile::tempdir().unwrap();
    export(
        &mut workspace,
        &[board],
        ExportFormat::Markdown,
        folder.path(),
    );
    assert_eq!(
        read(folder.path(), "Ideas.md"),
        "# Ideas\n\n- [Kyoto](Ideas/Kyoto.md)\n- [Osaka](Ideas/Osaka.md)\n\nEat <here>\n\n\
         | City |  |\n| --- | --- |\n|  | 3 \\| 4 |\n\n\
         - [Kyoto](Ideas/Kyoto.md) → [Osaka](Ideas/Osaka.md): by train\n"
    );

    let folder = tempfile::tempdir().unwrap();
    export(&mut workspace, &[board], ExportFormat::Html, folder.path());
    let html = read(folder.path(), "Ideas.html");
    assert!(html.contains("<div class=\"shape-text serif\">Eat &lt;here&gt;"));
    assert!(html.contains("by train"));
    assert!(html.contains("<polygon "), "the shape");
    assert!(html.contains("5,400 5,400"), "the dot");
    assert!(html.contains("<th>City</th>"));
}

#[test]
fn a_scene_in_a_page_is_exported_as_a_link_to_its_board() {
    use crate::caret::Caret;
    let mut workspace = Workspace::new();
    let board = workspace.create_whiteboard("Ideas");
    workspace
        .create_on_whiteboard(
            board,
            crate::workspace::DocumentKind::Page,
            "Kyoto",
            CanvasPoint::default(),
        )
        .unwrap();
    let scene = workspace
        .edit_whiteboard(board, |board| {
            let card = board.elements[0].id;
            board.create_scene(&[card])
        })
        .flatten()
        .unwrap();
    let page = workspace.create_page("Trip");
    workspace.edit_page(page, |page| {
        page.insert_block_after(0, crate::block::BlockKind::Paragraph);
        page.insert_scene(Caret::new(1, 0), board, scene);
    });

    let folder = tempfile::tempdir().unwrap();
    export(
        &mut workspace,
        &[page, board],
        ExportFormat::Markdown,
        folder.path(),
    );
    let text = read(folder.path(), "Trip.md");
    assert!(text.contains("[Ideas - Scene 1](Ideas.md)"), "{text}");

    let folder = tempfile::tempdir().unwrap();
    export(
        &mut workspace,
        &[page, board],
        ExportFormat::Html,
        folder.path(),
    );
    let html = read(folder.path(), "Trip.html");
    assert!(html.contains("href=\"Ideas.html\">Ideas - Scene 1</a>"));
}

#[test]
fn a_table_in_a_page_is_exported_with_its_heading() {
    let mut block = Block::new(BlockKind::Table, "");
    let table = block.table.as_mut().unwrap();
    table.remove_row(2);
    table.remove_column(2);
    table.set_cell(0, 0, "City");
    table.set_cell(1, 1, "<3>\nnights");
    let after = Block::new(BlockKind::Paragraph, "After");
    assert_eq!(
        exported_page(vec![block.clone(), after]),
        "# Notes\n\n| City |  |\n| --- | --- |\n|  | <3><br>nights |\n\nAfter\n"
    );

    let mut workspace = Workspace::new();
    let page = workspace.create_page("Notes");
    workspace.edit_page(page, |exported| exported.blocks.push(block));
    let folder = tempfile::tempdir().unwrap();
    export(&mut workspace, &[page], ExportFormat::Html, folder.path());
    let html = read(folder.path(), "Notes.html");
    assert!(html.contains("<th>City</th>"), "{html}");
    assert!(html.contains("<td>&lt;3&gt;<br>nights</td>"), "{html}");
}

#[test]
fn a_linked_image_is_exported_as_its_address_until_a_copy_exists() {
    let address = "https://example.com/cat.jpg";
    let mut linked = Block::new(
        BlockKind::LinkedImage {
            preview: None,
            full: None,
        },
        address,
    );
    let markdown = exported_page(vec![linked.clone()]);
    assert!(markdown.contains(&format!("![]({address})")), "{markdown}");

    // With a copy in the workspace, the export holds the copy.
    let mut workspace = Workspace::new();
    let page = workspace.create_page("Notes");
    let preview = workspace.add_image(IMAGE.to_vec()).unwrap();
    linked.kind = BlockKind::LinkedImage {
        preview: Some(preview),
        full: None,
    };
    workspace.edit_page(page, |exported| exported.blocks.push(linked));
    let folder = tempfile::tempdir().unwrap();
    export(
        &mut workspace,
        &[page],
        ExportFormat::Markdown,
        folder.path(),
    );
    let markdown = read(folder.path(), "Notes.md");
    assert!(markdown.contains("![](attachments/image-"), "{markdown}");
    assert!(!markdown.contains(address), "{markdown}");
}

#[test]
fn images_added_one_after_the_other_get_names_of_their_own() {
    let mut workspace = Workspace::new();
    let page = workspace.create_page("Notes");
    let images: Vec<AssetId> = ["one", "two", "three"]
        .iter()
        .map(|pixels| {
            let mut bytes = IMAGE.to_vec();
            bytes.extend_from_slice(pixels.as_bytes());
            workspace.add_image(bytes).unwrap()
        })
        .collect();
    workspace.edit_page(page, |exported| {
        for image in &images {
            exported
                .blocks
                .push(Block::new(BlockKind::Image { image: *image }, ""));
        }
    });
    let folder = tempfile::tempdir().unwrap();
    export(
        &mut workspace,
        &[page],
        ExportFormat::Markdown,
        folder.path(),
    );
    let mut names: Vec<String> = std::fs::read_dir(folder.path().join("Export/attachments"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names.len(), 3);
    // Ids made one after the other share their start (it is a time): the
    // names come from their random end, never from a "2" or "3" added to
    // tell them apart.
    assert!(names.iter().all(|name| !name.contains(' ')), "{names:?}");
}

/// An arrow held by ink is drawn from the middle of the ink's side.
#[test]
fn an_arrow_held_by_ink_is_exported() {
    use crate::ids::ElementId;
    use crate::whiteboard::{
        CanvasRect, Connector, ConnectorEnd, ConnectorRoute, ElementKind, Stroke, StrokePoint,
        StrokeTool, WhiteboardElement,
    };
    let mut workspace = Workspace::new();
    let board = workspace.create_whiteboard("Ideas");
    workspace.edit_whiteboard(board, |board| {
        let ink = board.add_stroke(Stroke {
            id: ElementId::new(),
            layer: 0,
            tool: StrokeTool::Pen,
            color: crate::StrokeColor::Named(crate::database::OptionColor::Default),
            width: 32,
            started_at: 0.0,
            transform: None,
            mask: None,
            random_seed: 0,
            engine: None,
            points: vec![
                StrokePoint::new(CanvasPoint::new(1.0, 1.0), 0),
                StrokePoint::new(CanvasPoint::new(99.0, 99.0), 8),
            ],
        });
        let arrow = Connector::new(
            ConnectorEnd::Attached {
                element: ink,
                side: None,
            },
            ConnectorEnd::Free(CanvasPoint::new(300.0, 50.0)),
            ConnectorRoute::Straight,
            false,
        );
        board.add_element(WhiteboardElement::new(
            ElementKind::Connector(arrow),
            CanvasRect::default(),
        ));
    });
    let folder = tempfile::tempdir().unwrap();
    export(&mut workspace, &[board], ExportFormat::Html, folder.path());
    let html = read(folder.path(), "Ideas.html");
    assert!(html.contains("points=\"102,50 300,50\""), "{html}");
}
