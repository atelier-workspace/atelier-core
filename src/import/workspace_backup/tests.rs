//! Imports of small backups written by the tests.

use serde_json::{Value, json};

use crate::block::{BlockKind, INLINE_OBJECT_CHARACTER, TextStyle};
use crate::test_support::zip_of;
use crate::{
    ExportFiles, ImportDestination, ImportError, ImportJob, ImportReport, PageIcon, Workspace,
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
    assert_eq!(workspace.root_documents(), [space.id]);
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
            .contains(&"colours were left out".to_string())
    );
}

#[test]
fn files_of_the_backup_are_added_and_web_ones_become_links() {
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
        (BlockKind::Paragraph, "https://example.com/a.png".into(), 0)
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
fn a_simple_table_becomes_a_line_per_row() {
    let cell = |text| Part {
        children: vec![written("paragraph", text)],
        ..part("simple_table_cell", json!({}))
    };
    let mut row = part("simple_table_row", json!({}));
    row.children = vec![cell("a"), cell("b")];
    let mut table = part("simple_table", json!({}));
    table.children = vec![row];
    let (workspace, report) = import_page(vec![table], &[]);
    assert_eq!(
        blocks(&workspace, &report),
        [(BlockKind::Bulleted, "a | b".into(), 0)]
    );
}

#[test]
fn databases_and_row_pages_are_left_out_and_reported() {
    let (row_id, mut row) = view("row", WORKSPACE, "", 0, &[]);
    row["extra"] = json!(r#"{"row_document":{"source":{}}}"#);
    let (workspace, report) = import(backup(
        vec![
            view("one", WORKSPACE, "One", 0, &["base"]),
            view("base", "one", "Base", 1, &[]),
            (row_id, row),
        ],
        vec![("one", page_file(vec![part("grid", json!({}))]))],
        &[],
    ));
    assert_eq!(report.created.len(), 1);
    assert!(
        report
            .notes
            .contains(&"databases aren't imported yet: 1".to_string())
    );
    assert_eq!(blocks(&workspace, &report), []);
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
