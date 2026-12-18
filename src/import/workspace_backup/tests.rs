//! Imports of small backups written by the tests.

use serde_json::{Value, json};

use crate::block::{BlockKind, INLINE_OBJECT_CHARACTER, TextStyle};
use crate::test_support::zip_of;
use crate::{
    ExportFiles, ImportDestination, ImportError, ImportJob, ImportReport, PageIcon, PropertyValue,
    ViewLayout, Workspace,
};

const WORKSPACE: &str = "workspace";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n rest of the image";

/// A view of the index.
fn view(id: &str, parent: &str, name: &str, layout: u32, children: &[&str]) -> (String, Value) {
    (
        id.to_string(),
        json!({"view_id": id, "name": name, "layout": layout, "parent_id": parent,
               "children": children, "collab_object_id": id, "created_at": 1}),
    )
}

/// A block of a page: its type, data, runs of text and children.
struct Part {
    kind: &'static str,
    data: Value,
    runs: Option<Value>,
    children: Vec<Part>,
}

fn part(kind: &'static str, data: Value) -> Part {
    Part {
        kind,
        data,
        runs: None,
        children: Vec::new(),
    }
}

fn written(kind: &'static str, text: &str) -> Part {
    Part {
        runs: Some(json!([{"insert": text}])),
        ..part(kind, json!({}))
    }
}

/// A page's file holding these blocks.
fn page_file(parts: Vec<Part>) -> Value {
    fn add(
        parts: Vec<Part>,
        blocks: &mut serde_json::Map<String, Value>,
        children_map: &mut serde_json::Map<String, Value>,
        text_map: &mut serde_json::Map<String, Value>,
    ) -> Vec<String> {
        parts
            .into_iter()
            .map(|part| {
                let id = format!("b{}", blocks.len());
                blocks.insert(id.clone(), Value::Null);
                let external = part.runs.map(|runs| {
                    text_map.insert(id.clone(), Value::String(runs.to_string()));
                    id.clone()
                });
                let children = add(part.children, blocks, children_map, text_map);
                children_map.insert(id.clone(), json!(children));
                blocks.insert(
                    id.clone(),
                    json!({"ty": part.kind, "data": part.data, "children": id, "external_id": external}),
                );
                id
            })
            .collect()
    }
    let (mut blocks, mut children_map, mut text_map) = Default::default();
    let top = add(parts, &mut blocks, &mut children_map, &mut text_map);
    blocks.insert("page".into(), json!({"ty": "page", "children": "page"}));
    children_map.insert("page".into(), json!(top));
    json!({"page_id": "page", "blocks": blocks,
           "meta": {"children_map": children_map, "text_map": text_map}})
}

/// A backup of these views, pages and files.
fn backup(
    views: Vec<(String, Value)>,
    pages: Vec<(&str, Value)>,
    files: &[(&str, &[u8])],
) -> ExportFiles {
    let views: serde_json::Map<String, Value> = views.into_iter().collect();
    let index = json!({"workspace_id": WORKSPACE, "views": views}).to_string();
    let pages: Vec<(String, String)> = pages
        .into_iter()
        .map(|(id, page)| {
            (
                format!("collab_jsons/documents/{id}.json"),
                page.to_string(),
            )
        })
        .collect();
    let mut entries: Vec<(&str, &[u8])> = vec![("relation_map.json", index.as_bytes())];
    entries.extend(
        pages
            .iter()
            .map(|(path, page)| (path.as_str(), page.as_bytes())),
    );
    entries.extend_from_slice(files);
    let mut export = ExportFiles::new();
    export
        .add_zip_bytes(zip_of(&entries), "backup.zip")
        .unwrap();
    export
}

/// Imports a backup of one page holding `parts`.
fn import_page(parts: Vec<Part>, files: &[(&str, &[u8])]) -> (Workspace, ImportReport) {
    import(backup(
        vec![view("one", WORKSPACE, "One", 0, &[])],
        vec![("one", page_file(parts))],
        files,
    ))
}

fn import(export: ExportFiles) -> (Workspace, ImportReport) {
    let mut workspace = Workspace::new();
    let report = ImportJob::workspace_backup(export, ImportDestination::TopLevel)
        .unwrap()
        .finish(&mut workspace);
    assert_eq!(workspace.validate(), Ok(()));
    (workspace, report)
}

/// The blocks of the first page imported, its title left out.
fn blocks(workspace: &Workspace, report: &ImportReport) -> Vec<(BlockKind, String, usize)> {
    workspace.page(report.created[0]).unwrap().blocks[1..]
        .iter()
        .map(|block| (block.kind, block.text.clone(), block.depth))
        .collect()
}

#[test]
fn spaces_and_their_pages_keep_their_places_and_names() {
    let (space_id, mut space) = view("space", WORKSPACE, "General", 0, &["page", "binned"]);
    space["extra"] = json!(r#"{"is_space":true}"#);
    let (page_id, mut page) = view("page", "space", "Notes", 0, &["sub"]);
    page["icon"] = json!({"ty": 0, "value": "🌟"});
    page["extra"] = json!(r#"{"cover":{"type":"color","value":"tint"}}"#);
    let (workspace, report) = import(backup(
        vec![
            (space_id, space),
            (page_id, page),
            view("sub", "page", "Below", 0, &[]),
        ],
        vec![
            ("space", page_file(vec![])),
            ("page", page_file(vec![])),
            ("sub", page_file(vec![])),
        ],
        &[],
    ));
    let [space, page, sub] = [0, 1, 2].map(|index| workspace.page(report.created[index]).unwrap());
    // The import's report comes after what it imported.
    assert_eq!(
        workspace.root_documents(),
        [space.id, report.report_page.unwrap()]
    );
    assert_eq!(space.blocks[0].text, "General");
    assert_eq!(page.parent, Some(space.id));
    assert_eq!(page.icon, Some(PageIcon::emoji("🌟")));
    assert_eq!(page.cover, None);
    assert_eq!(report.pages[0].notes, ["a colour cover was left out"]);
    assert_eq!(sub.parent, Some(page.id));
    assert_eq!(space.blocks[1].kind, BlockKind::Page { page: page.id });
}

#[test]
fn text_blocks_keep_their_types_and_nesting() {
    let mut toggle = written("toggle_list", "More");
    toggle.data = json!({"collapsed": true, "level": 2});
    toggle.children = vec![written("bulleted_list", "inside")];
    let mut heading = written("heading", "Title");
    heading.data = json!({"level": 3});
    let (workspace, report) = import_page(
        vec![
            heading,
            toggle,
            part("divider", json!({})),
            part("math_equation", json!({"formula": "E = mc^2"})),
            written("code", "let a = 1;"),
        ],
        &[],
    );
    assert_eq!(
        blocks(&workspace, &report),
        [
            (BlockKind::Heading3, "Title".into(), 0),
            (BlockKind::ToggleHeading2 { open: false }, "More".into(), 0),
            (BlockKind::Bulleted, "inside".into(), 1),
            (BlockKind::Divider, String::new(), 0),
            (BlockKind::Equation, "E = mc^2".into(), 0),
            (BlockKind::Code, "let a = 1;".into(), 0),
        ]
    );
}

#[test]
fn styles_links_and_mentions_are_kept_colours_are_reported() {
    let mut line = part("paragraph", json!({}));
    line.runs = Some(json!([
        {"insert": "bold", "attributes": {"bold": true, "font_color": "0xff00b5ff"}},
        {"insert": " site", "attributes": {"href": "https://example.com"}},
        {"insert": "$", "attributes": {"mention": {"type": "page", "page_id": "one"}}},
        {"insert": "$", "attributes": {"mention": {"type": "date", "date": "2026-03-04T10:00:00"}}},
    ]));
    let (workspace, report) = import_page(vec![line], &[]);
    let page = workspace.page(report.created[0]).unwrap();
    let block = &page.blocks[1];
    let object = INLINE_OBJECT_CHARACTER;
    assert_eq!(block.text, format!("bold site{object}{object}"));
    let styles: Vec<&TextStyle> = block.marks.iter().map(|mark| &mark.style).collect();
    assert_eq!(styles[0], &TextStyle::Bold);
    assert!(styles[1].is_link());
    assert_eq!(styles[2].mentioned_page(), Some(page.id));
    assert_eq!(styles[3].date().unwrap().to_string(), "2026-03-04");
    assert!(
        report.pages[0]
            .notes
            .iter()
            .any(|note| *note == "colours were left out")
    );
}

#[test]
fn files_of_the_backup_are_added_and_web_images_become_linked_images() {
    let (workspace, report) = import_page(
        vec![
            part("image", json!({"url": "one/abc=.1", "name": "photo.png"})),
            part("file", json!({"url": "one/def=.2", "name": "list.txt"})),
            part("image", json!({"url": "https://example.com/a.png"})),
        ],
        &[("local_files/abc=.1", PNG), ("local_files/def=.2", b"eggs")],
    );
    let read = blocks(&workspace, &report);
    assert!(matches!(read[0].0, BlockKind::Image { .. }), "{read:?}");
    assert!(
        matches!(read[1].0, BlockKind::File { size: 4, .. }),
        "{read:?}"
    );
    assert_eq!(read[1].1, "list.txt");
    assert_eq!(
        read[2],
        (
            BlockKind::LinkedImage {
                preview: None,
                full: None
            },
            "https://example.com/a.png".into(),
            0
        )
    );
}

#[test]
fn an_embedded_block_of_an_unknown_type_becomes_a_link() {
    let (workspace, report) = import_page(
        vec![part(
            "google_drive",
            json!({"url": "https://drive.google.com/x", "name": "Budget"}),
        )],
        &[],
    );
    let page = workspace.page(report.created[0]).unwrap();
    assert_eq!(page.blocks[1].text, "Budget");
    assert!(page.blocks[1].marks[0].style.is_link());
}

#[test]
fn a_simple_table_keeps_its_cells_and_its_heading() {
    let cell = |text| Part {
        children: vec![written("paragraph", text)],
        ..part("simple_table_cell", json!({}))
    };
    let mut row = part("simple_table_row", json!({}));
    row.children = vec![cell("a"), cell("b")];
    let mut table = part("simple_table", json!({}));
    table.children = vec![row];
    table.data = json!({ "enable_header_row": true });
    let (workspace, report) = import_page(vec![table], &[]);
    assert_eq!(
        blocks(&workspace, &report),
        [(BlockKind::Table, String::new(), 0)]
    );
    let page = workspace.page(report.created[0]).unwrap();
    let table = page.blocks[1].table.as_ref().unwrap();
    assert_eq!(table.rows(), [["a", "b"]]);
    assert!(table.has_header);
}

/// A cell of a database file.
fn cell(data: Value) -> Value {
    json!({ "data": data })
}

/// A database with one row, shown by the views `base` (its container) and
/// `table`, in the page `one`.
fn database_backup(layout: u32) -> ExportFiles {
    let database = |id: &str, parent: &str, extra: &str| {
        let (key, mut value) = view(id, parent, "Base", layout, &[]);
        value["extra"] = json!(extra);
        (key, value)
    };
    let (base, mut container) = database(
        "base",
        "one",
        r#"{"database_id":"db","is_database_container":true}"#,
    );
    container["children"] = json!(["table", "board", "days"]);
    let (row_view, mut row_page) = view("written", WORKSPACE, "", 0, &[]);
    row_page["extra"] = json!(r#"{"row_document":{"source":{"row_id":"r1"}}}"#);
    let options = json!({"content": json!({"options": [
        {"id": "a", "name": "Alpha", "color": "Pink"},
        {"id": "b", "name": "Beta", "color": "Aqua"},
    ]}).to_string()});
    let field = |id: &str, name: &str, kind: i64| {
        json!({"id": id, "name": name, "field_type": kind,
               "is_primary": id == "title", "type_options": {"3": options, "4": options}})
    };
    let file = json!({
        "database_id": "db",
        "fields": [
            field("title", "Name", 0), field("one", "Pick", 3), field("many", "Tags", 4),
            field("done", "Done", 5), field("when", "When", 2), field("count", "Count", 1),
            field("list", "Steps", 7), field("link", "Related", 10),
        ],
        "rows": [{"id": "r1", "cells": {
            "title": cell(json!("First")),
            "one": cell(json!("a")),
            "many": cell(json!("a,b")),
            "done": cell(json!("Yes")),
            // Noon in UTC: the same day in nearly every time zone.
            "when": cell(json!("1767268800")),
            "count": cell(json!("-1.5")),
            "list": cell(json!(json!({
                "options": [{"id": "x", "name": "Pack"}, {"id": "y", "name": "Go"}],
                "selected_option_ids": ["x"],
            }).to_string())),
            "link": cell(json!(["r1"])),
        }}],
        "views": [
            {"id": "table", "name": "All", "layout": 0,
             "sorts": [{"field_id": "count", "condition": 1}],
             "filters": [
                 {"field_id": "title", "condition": 2, "content": "fir", "ty": 0},
                 {"ty": 1, "children": [
                     {"field_id": "one", "condition": 0, "content": "a", "ty": 0},
                 ]},
                 {"ty": 2, "children": []},
             ],
             "field_settings": {"many": {"visibility": 2}, "one": {"width": 150}}},
            {"id": "board", "name": "By pick", "layout": 1,
             "group_settings": [{"field_id": "one"}],
             "field_orders": [{"id": "count"}, {"id": "one"}]},
            {"id": "days", "name": "Days", "layout": 2},
        ],
    })
    .to_string();
    let row_file = page_file(vec![written("paragraph", "Inside the row")]).to_string();
    let grid = part("grid", json!({"database_id": "db"}));
    backup(
        vec![
            view("one", WORKSPACE, "One", 0, &["base"]),
            (base, container),
            database("table", "base", r#"{"database_id":"db"}"#),
            database("board", "base", r#"{"database_id":"db"}"#),
            database("days", "base", r#"{"database_id":"db"}"#),
            (row_view, row_page),
        ],
        vec![("one", page_file(vec![grid]))],
        &[
            ("collab_jsons/databases/table.json", file.as_bytes()),
            (
                "collab_jsons/databases/table/row_documents/written.json",
                row_file.as_bytes(),
            ),
        ],
    )
}

#[test]
fn a_database_is_imported_once_with_its_values_and_its_rows_pages() {
    let (workspace, report) = import(database_backup(1));
    let [one, base, row] = [0, 1, 2].map(|index| workspace.page(report.created[index]).unwrap());
    assert_eq!(report.created.len(), 3);
    assert_eq!(
        one.blocks[1].kind,
        BlockKind::DatabaseView { database: base.id }
    );
    let source = base.database.as_ref().unwrap().source();
    let names: Vec<&str> = source
        .properties()
        .iter()
        .map(|property| property.name.as_str())
        .collect();
    assert_eq!(
        names,
        ["Name", "Pick", "Tags", "Done", "When", "Count", "Related"]
    );
    assert_eq!(row.blocks[0].text, "First");
    let value = |name: &str| {
        let property = source.properties().iter().find(|p| p.name == name).unwrap();
        row.properties
            .entry(property.id)
            .map(|entry| entry.value.clone())
    };
    assert_eq!(value("Done"), Some(PropertyValue::Checkbox(true)));
    assert_eq!(value("Count"), Some(PropertyValue::Number(-1.5)));
    assert_eq!(value("Related"), Some(PropertyValue::Text("First".into())));
    assert!(matches!(value("Tags"), Some(PropertyValue::MultiSelect(tags)) if tags.len() == 2));
    assert!(matches!(value("Pick"), Some(PropertyValue::Select(_))));
    assert!(matches!(value("When"), Some(PropertyValue::Date { .. })));
    let written: Vec<(BlockKind, &str)> = row.blocks[1..]
        .iter()
        .map(|block| (block.kind, block.text.as_str()))
        .collect();
    assert_eq!(
        written,
        [
            (BlockKind::Paragraph, "Steps"),
            (BlockKind::Todo { checked: true }, "Pack"),
            (BlockKind::Todo { checked: false }, "Go"),
            (BlockKind::Paragraph, "Inside the row"),
        ]
    );
}

#[test]
fn every_view_keeps_its_name_layout_sorts_filters_and_columns() {
    let (workspace, report) = import(database_backup(1));
    let base = workspace.page(report.created[1]).unwrap();
    let database = base.database.as_ref().unwrap();
    let id_of = |name: &str| {
        let properties = database.source().properties();
        properties.iter().find(|p| p.name == name).unwrap().id
    };
    let [all, board, days] = database.views() else {
        panic!("three views: {:?}", database.views());
    };
    assert_eq!(
        [&all.name, &board.name, &days.name],
        ["All", "By pick", "Days"]
    );
    assert_eq!(all.layout, ViewLayout::Table);
    assert_eq!(all.sorts[0].property, id_of("Count"));
    let filtered: Vec<_> = all.filters.iter().map(|filter| filter.property).collect();
    assert_eq!(filtered, [id_of("Name"), id_of("Pick")]);
    assert_eq!(all.hidden_properties, [id_of("Tags")]);
    assert_eq!(all.column_width(id_of("Pick")), Some(150.));
    assert_eq!(
        board.layout,
        ViewLayout::Board {
            group_by: Some(id_of("Pick"))
        }
    );
    let first_two: Vec<_> = database
        .source()
        .ordered_properties(board)
        .skip(1)
        .take(2)
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(first_two, ["Count", "Pick"]);
    assert_eq!(days.layout, ViewLayout::Table);
    let notes = &report
        .pages
        .iter()
        .find(|page| page.page == base.id)
        .unwrap()
        .notes;
    assert!(
        notes
            .iter()
            .any(|note| *note == "filters joined by “or” were left out")
    );
    assert!(
        notes
            .iter()
            .any(|note| *note == "calendar, list and chart views became tables")
    );
}

#[test]
fn a_diagram_is_kept_as_code_and_reported() {
    let mut diagram = written("code", "graph TD\n  A --> B");
    diagram.data = json!({"language": "mermaid"});
    let (workspace, report) = import_page(vec![diagram], &[]);
    assert_eq!(
        blocks(&workspace, &report),
        [(BlockKind::Code, "graph TD\n  A --> B".into(), 0)]
    );
    assert_eq!(
        report.pages[0].notes,
        ["a diagram was kept as code, not drawn"]
    );
}

#[test]
fn an_archive_that_is_not_a_backup_is_refused() {
    let mut export = ExportFiles::new();
    export
        .add_zip_bytes(zip_of(&[("Notes.md", b"")]), "notes.zip")
        .unwrap();
    assert!(matches!(
        ImportJob::workspace_backup(export, ImportDestination::TopLevel),
        Err(ImportError::NothingToImport)
    ));
}
