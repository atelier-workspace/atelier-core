//! The files of a Markdown export: one `.md` file per document, and a CSV
//! file per database.
//!
//! Written so other apps read them as well as possible, Obsidian first:
//!
//! - links are standard Markdown links with relative paths
//!   (`[Temples](Trip%20to%20Kyoto/Temples.md)`), which Obsidian follows
//!   too, rather than its own `[[wikilinks]]`;
//! - a page's icon, its cover and, for a row of a database, its property
//!   values go in a YAML front matter, which Obsidian shows as the note's
//!   properties;
//! - a single day in a row's property is a plain YAML date (`Due: 2026-12-25`),
//!   which Obsidian sorts and filters as a date; a period stays text;
//! - the page of a database embeds its `.base` file (`![[Books/Books.base]]`),
//!   which Obsidian draws as the live views, above the table other readers see;
//! - a callout is `> [!note] its first line`, then its other lines quoted,
//!   which Obsidian draws as a boxed note (other readers show a quote);
//! - equations are `$…$` and `$$…$$`, which Obsidian draws as formulas;
//! - a line break inside a block (Shift+Enter) is `<br>`, so a block stays
//!   one line of Markdown.

use crate::block::Block;
use crate::database::{Database, PropertyType, PropertyValue};
use crate::dates::CalendarDate;
use crate::ids::{DocumentId, SceneId};
use crate::markdown::{MarkdownLinks, ObjectLine, blocks_to_markdown_with};
use crate::page::{PageCover, PageIcon};
use crate::whiteboard::{BoardTable, ElementKind, Whiteboard, WhiteboardElement};
use crate::workspace::Workspace;

use super::base_file;
use super::plan::ExportPlan;
use super::values::{ValueStyle, csv_file, is_exported, value_text};
use super::{DocumentContent, FileLinks};

/// The Markdown file of a document.
pub(super) fn document(
    workspace: &mut Workspace,
    plan: &ExportPlan,
    content: &DocumentContent,
    links: &FileLinks,
) -> String {
    match content {
        DocumentContent::Page { page, database } => {
            let mut front_matter = FrontMatter::default();
            front_matter.icon(page.icon.as_ref());
            if let Some(PageCover::Image { image, .. }) = &page.cover
                && let Some(link) = links.attachment(*image)
            {
                front_matter.text("cover", link);
            }
            if let Some(database) = database {
                front_matter.properties(database, &page.properties);
            }
            let body = blocks_to_markdown_with(&page.blocks, &ExportLinks { links });
            format!("{}{body}\n", front_matter.finish())
        }
        DocumentContent::Database {
            id,
            title,
            icon,
            database,
        } => database_page(workspace, plan, *id, title, icon.as_ref(), database, links),
        DocumentContent::Whiteboard(whiteboard) => {
            let mut lines = vec![heading(&whiteboard.title)];
            lines.extend(board_lines(whiteboard, links));
            let mut front_matter = FrontMatter::default();
            front_matter.icon(whiteboard.icon.as_ref());
            format!("{}{}\n", front_matter.finish(), lines.join("\n"))
        }
        DocumentContent::Unreadable { title } => format!("{}\n", heading(title)),
    }
}

/// A database's file: its title, and its first view as a table (the rows
/// it shows, in its order, with the properties it shows), then a link to
/// the CSV file holding every row and property.
fn database_page(
    workspace: &mut Workspace,
    plan: &ExportPlan,
    database_id: DocumentId,
    title: &str,
    icon: Option<&PageIcon>,
    database: &Database,
    links: &FileLinks,
) -> String {
    let mut front_matter = FrontMatter::default();
    front_matter.icon(icon);
    let mut lines = vec![heading(title), String::new()];
    // In Obsidian the page shows the database's live views; the table below
    // stays for every other reader.
    if let Some(planned) = plan.document(database_id)
        && let Some(embed) = base_embed(&base_file::base_path(&planned.stem))
    {
        lines.push(embed);
        lines.push(String::new());
    }
    let table = view_table(workspace, database_id, database);
    let header = table
        .header
        .iter()
        .map(|name| table_cell(name))
        .collect::<Vec<_>>();
    lines.push(format!("| {} |", header.join(" | ")));
    lines.push(format!("|{}", " --- |".repeat(header.len())));
    for (row, cells) in &table.rows {
        let mut written = vec![document_link(links, *row)];
        written.extend(cells.iter().map(|cell| table_cell(cell)));
        lines.push(format!("| {} |", written.join(" | ")));
    }
    if let Some(planned) = plan.document(database_id) {
        lines.push(String::new());
        lines.push(format!(
            "[All rows and properties (CSV)]({})",
            links.csv(&planned.stem)
        ));
    }
    format!("{}{}\n", front_matter.finish(), lines.join("\n"))
}

/// `![[Books/Books.base]]`: Obsidian shows a `.base` file where it is
/// embedded. `None` when the path holds a character a wikilink can't
/// (`[`, `]`, `#`, `^`, `|`).
fn base_embed(base_path: &str) -> Option<String> {
    if base_path.contains(['[', ']', '#', '^', '|']) {
        return None;
    }
    Some(format!("![[{base_path}]]"))
}

/// A database's first view as rows of text: the title column's name and
/// the other shown properties' names, then each row with its cells (the
/// title column is the row itself).
pub(super) struct ViewTable {
    pub(super) header: Vec<String>,
    pub(super) rows: Vec<(DocumentId, Vec<String>)>,
}

/// The table of a database's first view (see [`ViewTable`]).
pub(super) fn view_table(
    workspace: &Workspace,
    database_id: DocumentId,
    database: &Database,
) -> ViewTable {
    let source = database.source();
    let first_view = database.views().first();
    let shown: Vec<_> = source
        .properties()
        .iter()
        .skip(1)
        .filter(|property| is_exported(property))
        .filter(|property| first_view.is_none_or(|view| view.shows(property.id)))
        .collect();
    let mut header = vec![source.title_property().name.clone()];
    header.extend(shown.iter().map(|property| property.name.clone()));
    let row_ids = first_view
        .and_then(|view| {
            workspace
                .rows_in_view(database_id, view.id, CalendarDate::today())
                .ok()
        })
        .unwrap_or_else(|| source.rows().to_vec());
    let rows = row_ids
        .into_iter()
        .map(|row| {
            let values = workspace.property_values(row);
            let cells = shown
                .iter()
                .map(|property| {
                    let value = values.and_then(|values| source.visible_value(values, property.id));
                    value_text(property, value, ValueStyle::Reading)
                })
                .collect();
            (row, cells)
        })
        .collect();
    ViewTable { header, rows }
}

/// The CSV file of a database: every row in the database's own order, and
/// every property (the title first). `None` for another document.
pub(super) fn database_csv(workspace: &Workspace, content: &DocumentContent) -> Option<String> {
    let DocumentContent::Database { database, .. } = content else {
        return None;
    };
    let source = database.source();
    let properties: Vec<_> = source
        .properties()
        .iter()
        .filter(|property| is_exported(property))
        .collect();
    let mut rows = vec![
        properties
            .iter()
            .map(|property| property.name.clone())
            .collect::<Vec<_>>(),
    ];
    for &row in source.rows() {
        let values = workspace.property_values(row);
        rows.push(
            properties
                .iter()
                .map(|property| {
                    if property.kind == PropertyType::Title {
                        return workspace
                            .info(row)
                            .map(|info| info.title.clone())
                            .unwrap_or_default();
                    }
                    let value = values.and_then(|values| source.visible_value(values, property.id));
                    value_text(property, value, ValueStyle::Spreadsheet)
                })
                .collect(),
        );
    }
    Some(csv_file(&rows))
}

/// `# Title` ("Untitled" for an empty title, as the apps show it).
fn heading(title: &str) -> String {
    let title = if title.trim().is_empty() {
        "Untitled"
    } else {
        title
    };
    format!("# {title}")
}

/// What a whiteboard holds, in reading order (from the top, then from the
/// left): its documents as a list, then everything with text, its images
/// and its files, then the documents its arrows join. Markdown can't hold
/// the drawing itself: strokes, and shapes without text, are left out (the
/// HTML export draws them).
fn board_lines(whiteboard: &Whiteboard, links: &FileLinks) -> Vec<String> {
    let mut elements: Vec<_> = whiteboard.elements.iter().collect();
    elements.sort_by(|first, second| {
        let place = |element: &WhiteboardElement| (element.frame.origin.y, element.frame.origin.x);
        place(first)
            .partial_cmp(&place(second))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let documents: Vec<String> = elements
        .iter()
        .filter_map(|element| element.shown_document())
        .map(|document| format!("- {}", document_link(links, document)))
        .collect();
    let mut lines = Vec::new();
    if !documents.is_empty() {
        lines.push(String::new());
        lines.extend(documents);
    }
    for element in &elements {
        let text = match &element.kind {
            ElementKind::Section { title, .. } if !title.trim().is_empty() => {
                format!("## {title}")
            }
            ElementKind::Shape(_) | ElementKind::Text(_) => {
                element.text().unwrap_or_default().trim().to_string()
            }
            ElementKind::Table(table) => board_table(table),
            ElementKind::Image { image } => links
                .attachment(*image)
                .map(|link| format!("![]({link})"))
                .unwrap_or_default(),
            ElementKind::File { file, name, .. } => match links.attachment(*file) {
                Some(link) => format!("[{}]({link})", link_text(name)),
                None => link_text(name),
            },
            _ => String::new(),
        };
        if !text.is_empty() {
            lines.extend([String::new(), text]);
        }
    }
    let connections = whiteboard.document_connections();
    if !connections.is_empty() {
        lines.push(String::new());
    }
    for connection in connections {
        let arrow = if connection.goes_both_ways {
            "↔"
        } else {
            "→"
        };
        let label = match connection.label.trim() {
            "" => String::new(),
            label => format!(": {label}"),
        };
        lines.push(format!(
            "- {} {arrow} {}{label}",
            document_link(links, connection.from),
            document_link(links, connection.to)
        ));
    }
    lines
}

/// A whiteboard's table. Markdown tables always have a header: a table
/// without one gets empty titles.
fn board_table(table: &BoardTable) -> String {
    let row = |cells: &[String]| {
        let cells: Vec<String> = cells.iter().map(|cell| table_cell(cell)).collect();
        format!("| {} |", cells.join(" | "))
    };
    let separator = format!("|{}", " --- |".repeat(table.column_count()));
    let mut rows = table.rows().iter();
    let header = if table.has_header {
        rows.next().map(|cells| row(cells)).unwrap_or_default()
    } else {
        row(&vec![String::new(); table.column_count()])
    };
    let mut lines = vec![header, separator];
    lines.extend(rows.map(|cells| row(cells)));
    lines.join("\n")
}

/// A link to `document` (`[Title](path.md)`), or its title alone when it
/// isn't exported.
fn document_link(links: &FileLinks, document: DocumentId) -> String {
    let (title, link) = links.document(document);
    let title = if title.trim().is_empty() {
        "Untitled"
    } else {
        title
    };
    match link {
        Some(link) => format!("[{}]({link})", link_text(title)),
        None => link_text(title),
    }
}

/// Text inside a link's brackets: brackets and backslashes escaped, line
/// breaks as spaces.
fn link_text(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '[' | ']' | '\\' => {
                escaped.push('\\');
                escaped.push(character);
            }
            '\n' => escaped.push(' '),
            _ => escaped.push(character),
        }
    }
    escaped
}

/// A table cell: `|` escaped, line breaks as `<br>`.
fn table_cell(text: &str) -> String {
    text.replace('|', "\\|").replace('\n', "<br>")
}

/// How an export writes mentions and the blocks that show other things.
struct ExportLinks<'links> {
    links: &'links FileLinks,
}

impl MarkdownLinks for ExportLinks<'_> {
    fn mention(&self, page: DocumentId) -> String {
        match self.links.document(page) {
            (title, Some(link)) => format!("[{}]({link})", link_text(title)),
            (title, None) => format!("@{title}"),
        }
    }

    fn scene(&self, whiteboard: DocumentId, scene: SceneId) -> String {
        let (title, link) = self.links.scene(whiteboard, scene);
        match link {
            Some(link) => format!("[{}]({link})", link_text(&title)),
            None => title,
        }
    }

    fn object_line(&self, block: &Block) -> ObjectLine {
        use crate::block::BlockKind;
        match block.kind {
            BlockKind::Page { page } | BlockKind::DatabaseView { database: page } => {
                ObjectLine::Line(document_link(self.links, page))
            }
            BlockKind::Image { image } => match self.links.attachment(image) {
                Some(link) => ObjectLine::Line(format!("![]({link})")),
                None => ObjectLine::LeftOut,
            },
            BlockKind::File { file, .. } => match self.links.attachment(file) {
                Some(link) => ObjectLine::Line(format!("[{}]({link})", link_text(&block.text))),
                None => ObjectLine::AsText,
            },
            _ => ObjectLine::AsText,
        }
    }

    fn line_break(&self) -> &str {
        "<br>"
    }

    fn separates_blocks(&self) -> bool {
        true
    }

    fn callout_header(&self) -> Option<&str> {
        Some("[!note]")
    }
}

/// A YAML front matter (`---` lines around `key: value` lines), written
/// only if it holds something.
#[derive(Default)]
struct FrontMatter {
    lines: Vec<String>,
    keys: Vec<String>,
}

impl FrontMatter {
    /// `icon: "📘"` for an emoji icon (a symbol of the apps' icon set has
    /// no text to write).
    fn icon(&mut self, icon: Option<&PageIcon>) {
        if let Some(PageIcon::Emoji(emoji)) = icon {
            self.text("icon", emoji);
        }
    }

    /// `key: "text"`. A key already written is left out: YAML refuses
    /// twice the same key.
    fn text(&mut self, key: &str, text: &str) {
        self.raw(key, yaml_string(text));
    }

    fn raw(&mut self, key: &str, value: String) {
        let lowercase = key.to_lowercase();
        if self.keys.contains(&lowercase) {
            return;
        }
        self.keys.push(lowercase);
        self.lines.push(format!("{}: {value}", yaml_key(key)));
    }

    /// The values of a row of `database`: every exported property but the
    /// title, as YAML text, numbers, booleans or lists. Empty cells are
    /// left out.
    fn properties(&mut self, database: &Database, values: &crate::database::PagePropertiesValues) {
        let source = database.source();
        for property in source.properties().iter().skip(1) {
            if !is_exported(property) {
                continue;
            }
            let Some(value) = source.visible_value(values, property.id) else {
                continue;
            };
            let written = match value {
                PropertyValue::Number(number) if number.is_finite() => number.to_string(),
                PropertyValue::Checkbox(checked) => checked.to_string(),
                // A single day is a YAML date, which Obsidian sorts and
                // filters as one. A period has no such type: it stays text.
                PropertyValue::Date {
                    start, end: None, ..
                } => start.to_string(),
                PropertyValue::MultiSelect(options) => {
                    let names: Vec<String> = options
                        .iter()
                        .filter_map(|option| super::values::option_name(&property.kind, *option))
                        .map(|name| yaml_string(&name))
                        .collect();
                    format!("[{}]", names.join(", "))
                }
                _ => yaml_string(&value_text(property, Some(value), ValueStyle::Reading)),
            };
            self.raw(&property.name, written);
        }
    }

    /// The front matter with the line after it, or nothing.
    fn finish(self) -> String {
        if self.lines.is_empty() {
            String::new()
        } else {
            format!("---\n{}\n---\n", self.lines.join("\n"))
        }
    }
}

/// A YAML key: as is when it is plain words, quoted otherwise.
fn yaml_key(key: &str) -> String {
    let plain = !key.is_empty()
        && key
            .chars()
            .all(|character| character.is_alphanumeric() || " _-".contains(character))
        && !key.starts_with([' ', '-'])
        && !key.ends_with(' ');
    if plain {
        key.to_string()
    } else {
        yaml_string(key)
    }
}

/// A YAML double-quoted string: backslashes, quotes and control
/// characters escaped.
pub(super) fn yaml_string(text: &str) -> String {
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('"');
    for character in text.chars() {
        match character {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            '\n' => quoted.push_str("\\n"),
            '\t' => quoted.push_str("\\t"),
            control if control.is_control() => {
                quoted.push_str(&format!("\\u{:04x}", u32::from(control)));
            }
            other => quoted.push(other),
        }
    }
    quoted.push('"');
    quoted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yaml_strings_and_keys_are_quoted_safely() {
        assert_eq!(yaml_string("plain"), "\"plain\"");
        assert_eq!(yaml_string("say \"hi\"\n"), "\"say \\\"hi\\\"\\n\"");
        assert_eq!(yaml_key("Due date"), "Due date");
        assert_eq!(yaml_key("Price: €"), "\"Price: €\"");
        assert_eq!(yaml_key("- dash"), "\"- dash\"");
    }

    #[test]
    fn link_text_escapes_brackets() {
        assert_eq!(link_text("a [b] c"), "a \\[b\\] c");
    }

    #[test]
    fn table_cells_escape_pipes_and_line_breaks() {
        assert_eq!(table_cell("a | b\nc"), "a \\| b<br>c");
    }

    #[test]
    fn a_repeated_front_matter_key_is_written_once() {
        let mut front_matter = FrontMatter::default();
        front_matter.text("icon", "📘");
        front_matter.text("Icon", "other");
        assert_eq!(front_matter.finish(), "---\nicon: \"📘\"\n---\n");
    }
}
