//! Imports of small bundles written by the tests, and properties of the
//! text parser.

use proptest::prelude::*;
use serde_json::{Value, json};

use super::markup;
use crate::block::{BlockKind, INLINE_OBJECT_CHARACTER, TextMark, TextStyle, marks};
use crate::database::{PropertyValue, ViewLayout};
use crate::import::ImportedTree;
use crate::page::Page;
use crate::test_support::zip_of;
use crate::{ExportFiles, ImportDestination, ImportError, ImportJob, ImportReport, Workspace};

const DICTIONARY: &str = r#"{"properties": [
    {"property": "Status", "internal_key": "status", "format": "select",
     "options": [{"name": "To Do", "color": "ice"}, {"name": "Done", "color": "lime"}]},
    {"property": "Rating", "internal_key": "r1", "format": "number"},
    {"property": "Author", "internal_key": "a1", "format": "objects"},
    {"property": "Cover art", "internal_key": "c1", "format": "files"}
]}"#;
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n rest of the image";

/// A bundle of these objects, with one image, `photo`.
fn bundle(version: &str, objects: Vec<Value>) -> ExportFiles {
    let index = json!({"formatVersion": version,
                       "manifest": {"files": {"photo": "files/photo.png"}}})
    .to_string();
    let objects: Vec<(String, String)> = objects
        .into_iter()
        .enumerate()
        .map(|(at, object)| (format!("objects/{at}.json"), object.to_string()))
        .collect();
    let mut files: Vec<(&str, &[u8])> = vec![
        ("index.json", index.as_bytes()),
        ("properties.json", DICTIONARY.as_bytes()),
        ("files/photo.png", PNG),
    ];
    files.extend(
        objects
            .iter()
            .map(|(path, object)| (path.as_str(), object.as_bytes())),
    );
    let mut export = ExportFiles::keeping_inner_archives();
    export.add_zip_bytes(zip_of(&files), "bundle.zip").unwrap();
    export
}

fn object(id: &str, name: &str, blocks: Value) -> Value {
    json!({"id": id, "type": "Page", "properties": {"Name": name}, "blocks": blocks})
}

fn import(objects: Vec<Value>) -> (Workspace, ImportReport) {
    let mut workspace = Workspace::new();
    let report = ImportJob::object_bundle(bundle("2.0", objects), ImportDestination::TopLevel)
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

/// The kind, depth and text of each block of the page titled `title`.
fn blocks_of(
    workspace: &Workspace,
    report: &ImportReport,
    title: &str,
) -> Vec<(BlockKind, usize, String)> {
    page_titled(workspace, report, title).blocks[1..]
        .iter()
        .map(|block| (block.kind, block.depth, block.text.clone()))
        .collect()
}

fn parsed(source: &str) -> (String, Vec<(std::ops::Range<usize>, TextStyle)>) {
    let mut result = markup::parse(source, &ImportedTree::default());
    marks::normalize(&mut result.marks);
    let marks = result
        .marks
        .into_iter()
        .map(|TextMark { range, style }| (range, style))
        .collect();
    (result.text, marks)
}

#[test]
fn inline_styles_are_read() {
    assert_eq!(
        parsed("**bold** *it* ~~no~~ <u>under</u> `a*b`"),
        (
            "bold it no under a*b".to_string(),
            vec![
                (0..4, TextStyle::Bold),
                (5..7, TextStyle::Italic),
                (8..10, TextStyle::Strikethrough),
                (11..16, TextStyle::Underline),
                (17..20, TextStyle::Code),
            ]
        )
    );
    let url = "https://example.com/a_(b)".to_string();
    assert_eq!(
        parsed("😀 [***site***](https://example.com/a_\\(b\\))").1,
        [
            (5..9, TextStyle::Bold),
            (5..9, TextStyle::Italic),
            (5..9, TextStyle::Link { url }),
        ]
    );
}

#[test]
fn what_is_not_markup_stays_text() {
    for (source, text) in [
        ("2 * 3 ** 4", "2 * 3 ** 4"),
        ("snake_case_name", "snake_case_name"),
        ("a **never closed", "a **never closed"),
        ("[no address] and <b>", "[no address] and <b>"),
        (r"\*kept\* &lt;u&gt;", "*kept* <u>"),
        ("<font color=\"red\">red</font>", "red"),
    ] {
        assert_eq!(parsed(source), (text.to_string(), Vec::new()), "{source}");
    }
}

#[test]
fn a_style_left_open_inside_a_mention_goes_with_its_text() {
    let source = "<mention object_id=\"_date_2026-12-10\">😀<u></mention>";
    assert_eq!(parsed(source).0, INLINE_OBJECT_CHARACTER.to_string());
}

#[test]
fn blocks_keep_their_nesting_without_the_columns() {
    let blocks = json!([
        {"type": "bulleted_list_item", "text": "list"},
        {"type": "row", "indent": 1},
        {"type": "column", "indent": 2},
        {"type": "paragraph", "indent": 3, "text": "in a column"},
        {"type": "checkbox", "checked": true, "text": "done"},
    ]);
    let (workspace, report) = import(vec![object("a", "Page", blocks)]);
    assert_eq!(
        blocks_of(&workspace, &report, "Page"),
        [
            (BlockKind::Bulleted, 0, "list".to_string()),
            (BlockKind::Paragraph, 1, "in a column".to_string()),
            (BlockKind::Todo { checked: true }, 0, "done".to_string()),
        ]
    );
}

#[test]
fn embeds_become_equations_code_or_links() {
    let frame = "<iframe src=\"https://open.spotify.com/embed/1\"></iframe>";
    let blocks = json!([
        {"type": "embed", "text": "x^2 \n"},
        {"type": "embed", "processor": "mermaid", "text": "graph TD"},
        {"type": "embed", "processor": "spotify", "text": frame},
    ]);
    let (workspace, report) = import(vec![object("a", "Page", blocks)]);
    assert_eq!(
        blocks_of(&workspace, &report, "Page"),
        [
            (BlockKind::Equation, 0, "x^2".to_string()),
            (BlockKind::Code, 0, "graph TD".to_string()),
            (
                BlockKind::Paragraph,
                0,
                "https://open.spotify.com/embed/1".to_string()
            ),
        ]
    );
}

#[test]
fn links_between_objects_become_mentions_and_files_are_added() {
    let blocks = json!([
        {"type": "paragraph",
         "text": "see <mention object_id=\"b\">Other</mention>"},
        {"type": "link", "object_id": "b"},
        {"type": "image", "object_id": "photo", "name": "photo.png"},
        {"type": "pdf"},
    ]);
    let (workspace, report) = import(vec![
        object("a", "Page", blocks),
        object("b", "Other", json!([])),
    ]);
    let blocks = blocks_of(&workspace, &report, "Page");
    let mention = INLINE_OBJECT_CHARACTER.to_string();
    assert_eq!(blocks[0].2, format!("see {mention}"));
    assert_eq!(blocks[1].2, mention);
    assert!(matches!(blocks[2].0, BlockKind::Image { .. }));
    assert_eq!(blocks.len(), 3);
    assert!(
        report
            .pages
            .iter()
            .flat_map(|page| &page.notes)
            .any(|note| note.message.contains("doesn't hold"))
    );
}

#[test]
fn archived_objects_templates_and_types_are_not_pages() {
    let mut archived = object("b", "Old", json!([]));
    archived["properties"]["Archived"] = json!(true);
    let template = json!({"id": "c", "kind": "template", "properties": {}});
    let kind = json!({"id": "d", "kind": "object_type", "properties": {}});
    let note = object(
        "e",
        "",
        json!([{"type": "paragraph", "text": "**First** line"}]),
    );
    let (workspace, report) = import(vec![
        object("a", "Kept", json!([])),
        archived,
        template,
        kind,
        note,
    ]);
    assert_eq!(report.created.len(), 2);
    page_titled(&workspace, &report, "Kept");
    page_titled(&workspace, &report, "First line");
}

#[test]
fn the_objects_of_a_type_become_the_rows_of_a_database() {
    let kind = json!({"id": "type-k", "kind": "object_type", "internal_key": "k",
    "properties": {"Name": "Book"},
    "type_settings": {"property_definitions": [
        {"property": "Rating", "format": "number"},
            {"property": "Object type", "internal_key": "type", "format": "objects"},
        {"property": "Creation date", "format": "date"},
        {"property": "Hidden one", "format": "text", "section": "hidden"},
    ]}});
    let book = json!({"id": "b", "type": "Book", "type_internal_key": "k",
        "properties": {"Name": "Dune", "Rating": 5, "Status": ["Done"],
                       "Author": ["h"], "Cover art": ["photo"]}});
    let author = object("h", "Herbert", json!([]));
    let (workspace, report) = import(vec![kind, book, author]);

    let database = page_titled(&workspace, &report, "Book");
    let source = database.database.as_ref().unwrap().source();
    let names: Vec<&str> = source
        .properties()
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(names, ["Name", "Rating", "Author", "Status"]);

    let row = page_titled(&workspace, &report, "Dune");
    assert_eq!(row.parent, Some(database.id));
    let value = |name: &str| {
        let property = source.properties().iter().find(|p| p.name == name);
        row.properties
            .entry(property.unwrap().id)
            .map(|e| e.value.clone())
    };
    assert_eq!(value("Rating"), Some(PropertyValue::Number(5.0)));
    let author = PropertyValue::Text("Herbert".to_string());
    assert_eq!(value("Author"), Some(author));
    assert!(matches!(value("Status"), Some(PropertyValue::Status(_))));
    assert!(matches!(row.blocks[1].kind, BlockKind::Image { .. }));
}

#[test]
fn lists_in_pages_become_view_blocks_with_their_views_or_mentions() {
    let view = json!({"name": "Late", "type": "kanban", "group_by": "Status",
        "columns": [{"property": "Name", "width": 300},
                    {"property": "Rating", "hidden": true},
                    {"property": "Status"}],
        "sorts": [{"property": "Rating", "direction": "desc"},
                  {"property": "Last modified date"}],
        "filters": [{"property": "Status", "condition": "in", "value": ["Done"]}]});
    let book = json!({"id": "b", "type": "Book", "type_internal_key": "k",
        "properties": {"Name": "Dune", "Rating": 5, "Status": ["Done"]}});
    let shelf = json!({"id": "s", "type": "Collection",
        "properties": {"Name": "Shelf"}, "collection_items": ["b"]});
    let blocks = json!([
        {"type": "dataview", "object_id": "type-k", "views": [view]},
        {"type": "dataview", "object_id": "s", "is_collection": true},
    ]);
    let (workspace, report) = import(vec![book, shelf, object("p", "Page", blocks)]);

    let page = page_titled(&workspace, &report, "Page");
    let database = page_titled(&workspace, &report, "Book");
    assert_eq!(
        page.blocks[1].kind,
        BlockKind::DatabaseView {
            database: database.id
        }
    );
    let shown = &page.blocks[1].views[0];
    assert_eq!(shown.name, "Late");
    assert!(matches!(
        shown.layout,
        ViewLayout::Board { group_by: Some(_) }
    ));
    assert_eq!((shown.sorts.len(), shown.filters.len()), (1, 1));
    // The database keeps its own table.
    assert_eq!(
        database.database.as_ref().unwrap().views()[0].filters.len(),
        0
    );
    assert_eq!(page.blocks[2].text, INLINE_OBJECT_CHARACTER.to_string());

    let shelf = blocks_of(&workspace, &report, "Shelf");
    assert_eq!(shelf.len(), 1);
}

#[test]
fn a_formula_between_dollars_becomes_an_inline_equation() {
    let object = INLINE_OBJECT_CHARACTER;
    let latex = "x^2 = z".to_string();
    assert_eq!(
        parsed("so $x^2 = z$."),
        (
            format!("so {object}."),
            vec![(3..3 + object.len_utf8(), TextStyle::Equation { latex })]
        )
    );
    for text in ["it costs $5 and $10", "$ alone $", "`$a$`", r"\$a$"] {
        let (_, marks) = parsed(text);
        assert!(
            !marks
                .iter()
                .any(|(_, style)| matches!(style, TextStyle::Equation { .. })),
            "{text}"
        );
    }
}

#[test]
fn the_date_and_author_a_listing_shows_are_columns() {
    let listing = json!({"type": "dataview", "views": [{"name": "All", "columns": [
        {"property": "Name"}, {"property": "Creation date"}, {"property": "Created by"}]}]});
    let kind = json!({"id": "type-k", "kind": "object_type", "internal_key": "k",
    "properties": {"Name": "Book"}, "blocks": [listing],
    "type_settings": {"property_definitions": [
        {"property": "Creation date", "internal_key": "createdDate", "format": "date"},
        {"property": "Created by", "internal_key": "creator", "format": "objects"},
    ]}});
    let author = json!({"id": "m", "kind": "participant", "properties": {"Name": "Ada"}});
    let book = json!({"id": "b", "type": "Book", "type_internal_key": "k",
        "properties": {"Name": "Dune", "Creation date": "2026-03-05T12:00:00Z",
                       "Created by": "m"}});
    let (workspace, report) = import(vec![kind, author, book]);

    let database = page_titled(&workspace, &report, "Book");
    let source = database.database.as_ref().unwrap().source();
    let names: Vec<&str> = source
        .properties()
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(names, ["Name", "Creation date", "Created by"]);
    assert_eq!(
        page_titled(&workspace, &report, "Dune")
            .properties
            .entries()
            .len(),
        2
    );
}

#[test]
fn another_version_of_the_format_is_refused() {
    let export = bundle("3.0", vec![object("a", "Page", json!([]))]);
    let refused = ImportJob::object_bundle(export, ImportDestination::TopLevel).map(|_| ());
    assert_eq!(
        refused,
        Err(ImportError::UnsupportedVersion {
            version: "3.0".to_string()
        })
    );
}

proptest! {
    /// Whatever a text holds, reading it never panics and its styles fit.
    #[test]
    fn any_text_is_read_with_styles_that_fit(
        source in r#"([a é😀*_~`\[\]()<>/\\&;#]|<u>|</u>|<font c="r">|</font>|<mention object_id="_date_2026-12-10">|</mention>|https://){0,40}"#,
    ) {
        let mut result = markup::parse(&source, &ImportedTree::default());
        marks::normalize(&mut result.marks);
        let fits = result.marks.iter().all(|mark| {
            mark.range.end <= result.text.len()
                && result.text.is_char_boundary(mark.range.start)
                && result.text.is_char_boundary(mark.range.end)
        });
        prop_assert!(fits);
    }
}

#[test]
fn a_table_keeps_its_cells() {
    let blocks = json!([
        {"type": "table", "rows": [
            {"is_header": true, "cells": ["Place", "Day"]},
            {"cells": ["**Kyoto**", {"text": "1"}]},
        ]},
    ]);
    let (workspace, report) = import(vec![object("o1", "Trip", blocks)]);
    let page = page_titled(&workspace, &report, "Trip");
    let table = page.blocks[1].table.as_ref().unwrap();
    assert_eq!(table.rows(), [["Place", "Day"], ["Kyoto", "1"]]);
    assert!(table.has_header);
}
