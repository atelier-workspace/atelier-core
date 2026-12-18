//! The blocks of a page: a flat list in reading order, each giving its depth
//! in `indent`.

use std::collections::HashMap;

use serde_json::Value;

use super::super::{
    ExportFiles, ImportedBlock, ImportedDatabase, ImportedNote, ImportedTree, add_imported_note,
};
use super::List;
use super::markup::{self, DATE_ID, Parsed, text_of};
use super::views;
use crate::block::{Block, BlockKind, marks};
use crate::import::page_content::TABLE_STYLES_NOTE;
use crate::markdown::plain_text_of_cell;
use crate::page::is_openable_address;
use crate::text_table::TextTable;

/// A page being read.
pub(super) struct PageReading<'a> {
    pub export: &'a ExportFiles,
    pub tree: &'a ImportedTree,
    /// The databases read, by their place in the tree.
    pub databases: &'a HashMap<usize, ImportedDatabase>,
    /// What each collection and query lists, by its id.
    pub lists: &'a HashMap<String, List>,
    /// The object whose page is read.
    pub page: &'a Value,
    /// The path in the export of each file's content, by the file's id.
    pub files: &'a HashMap<String, String>,
    pub blocks: Vec<ImportedBlock>,
    pub notes: Vec<ImportedNote>,
}

impl PageReading<'_> {
    /// Reads a page's list of blocks.
    pub fn read(&mut self, blocks: &[Value]) {
        // The blocks holding the one being read: their `indent`, and the
        // depth their children get.
        let mut holders: Vec<(u64, usize)> = Vec::new();
        for block in blocks {
            let indent = block["indent"].as_u64().unwrap_or(0);
            while holders.last().is_some_and(|&(held, _)| held >= indent) {
                holders.pop();
            }
            let depth = holders.last().map_or(0, |&(_, depth)| depth);
            let child_depth = self.read_block(block, depth);
            holders.push((indent, child_depth));
        }
    }

    /// Reads one block, and returns the depth its children get.
    fn read_block(&mut self, block: &Value, depth: usize) -> usize {
        if !block["color"].is_null() || !block["background_color"].is_null() {
            self.note("colours were left out");
        }
        // Toggles are folded per device, not in the bundle: they open.
        let kind = match text_of(&block["type"]) {
            "paragraph" => BlockKind::Paragraph,
            "heading_1" => BlockKind::Heading1,
            "heading_2" => BlockKind::Heading2,
            "heading_3" => BlockKind::Heading3,
            "heading_4" => BlockKind::Heading4,
            "toggle" => BlockKind::Toggle { open: true },
            "toggle_heading_1" => BlockKind::ToggleHeading1 { open: true },
            "toggle_heading_2" => BlockKind::ToggleHeading2 { open: true },
            "toggle_heading_3" => BlockKind::ToggleHeading3 { open: true },
            "bulleted_list_item" => BlockKind::Bulleted,
            "numbered_list_item" => BlockKind::Numbered,
            "checkbox" => BlockKind::Todo {
                checked: block["checked"] == true,
            },
            "quote" => BlockKind::Quote,
            "callout" => {
                if !block["icon"].is_null() {
                    self.note("callout icons were left out");
                }
                BlockKind::Callout
            }
            "code" => {
                self.push_source(BlockKind::Code, text_of(&block["text"]), depth);
                return depth;
            }
            "embed" => {
                self.read_embed(block, depth);
                return depth;
            }
            "divider" => {
                self.push_empty(BlockKind::Divider, depth);
                return depth;
            }
            "image" | "file" | "pdf" | "audio" | "video" => {
                self.read_file(block, depth);
                return depth;
            }
            "bookmark" => {
                self.push_link(text_of(&block["url"]), depth);
                return depth;
            }
            "link" => {
                self.push_mention(text_of(&block["object_id"]), depth);
                return depth;
            }
            "table" => {
                self.read_table(block, depth);
                return depth;
            }
            // Layout only: what they hold takes their place.
            "row" => return depth,
            "column" => {
                self.note("columns were put one after the other");
                return depth;
            }
            "dataview" => {
                self.read_list(block, depth);
                return depth;
            }
            "table_of_contents" => {
                self.note("tables of contents were left out");
                return depth;
            }
            "property" => {
                self.note("properties shown in the text were left out");
                return depth;
            }
            _ => {
                self.note("blocks of an unknown type were left out or became text");
                if text_of(&block["text"]).is_empty() {
                    return depth;
                }
                BlockKind::Paragraph
            }
        };
        let parsed = markup::parse(text_of(&block["text"]), self.tree);
        self.push_text(kind, parsed, depth);
        if kind.can_have_children() {
            depth + 1
        } else {
            depth
        }
    }

    /// Adds a block holding `parsed`.
    fn push_text(&mut self, kind: BlockKind, parsed: Parsed, depth: usize) {
        for note in parsed.notes {
            self.note(note);
        }
        let mut block = Block::new(kind, parsed.text).at_depth(depth);
        block.marks = parsed.marks;
        marks::normalize(&mut block.marks);
        if !marks::are_valid(&block.marks, &block.text) {
            block.clear_styles();
        }
        self.blocks.push(ImportedBlock::Ready(block));
    }

    /// Adds a block whose text is taken as written: code or equation.
    fn push_source(&mut self, kind: BlockKind, source: &str, depth: usize) {
        let block = Block::new(kind, source.trim_end()).at_depth(depth);
        self.blocks.push(ImportedBlock::Ready(block));
    }

    /// Adds a block without text.
    fn push_empty(&mut self, kind: BlockKind, depth: usize) {
        let block = Block::new(kind, "").at_depth(depth);
        self.blocks.push(ImportedBlock::Ready(block));
    }

    /// Adds a paragraph linking to `address`.
    fn push_link(&mut self, address: &str, depth: usize) {
        if address.is_empty() {
            return;
        }
        if let Some(block) = super::super::web_blocks::web_block(address, false, depth) {
            self.blocks.push(ImportedBlock::Ready(block));
            return;
        }
        let mut parsed = Parsed {
            text: address.to_string(),
            ..Parsed::default()
        };
        if is_openable_address(address) {
            let url = address.to_string();
            parsed.marks.push(crate::block::TextMark::new(
                0..address.len(),
                crate::block::TextStyle::Link { url },
            ));
        }
        self.push_text(BlockKind::Paragraph, parsed, depth);
    }

    /// An equation, a diagram written as code, or the page of another app.
    fn read_embed(&mut self, block: &Value, depth: usize) {
        let text = text_of(&block["text"]);
        match block["processor"].as_str().unwrap_or("latex") {
            "latex" => self.push_source(BlockKind::Equation, text, depth),
            "mermaid" | "chart" | "graphviz" | "kroki" | "excalidraw" | "drawio" => {
                self.note("a diagram was kept as code, not drawn");
                self.push_source(BlockKind::Code, text, depth);
            }
            _ => {
                self.note("embedded content became a link");
                // Some apps give a whole frame: its address is kept.
                let address = text
                    .split_once("src=\"")
                    .and_then(|(_, after)| after.split_once('"'))
                    .map_or(text.trim(), |(address, _)| address);
                self.push_link(address, depth);
            }
        }
    }

    /// An image, video, audio or file block.
    fn read_file(&mut self, block: &Value, depth: usize) {
        let Some(path) = self.files.get(text_of(&block["object_id"])) else {
            self.note("an image or file the export doesn't hold was left out");
            return;
        };
        let is_image = block["type"] == "image";
        let name = match text_of(&block["name"]) {
            "" if is_image => "image",
            "" => "file",
            name => name,
        };
        self.blocks.push(ImportedBlock::File {
            path: path.clone(),
            name: name.to_string(),
            is_image,
            depth,
        });
    }

    /// A table. Its first row is its heading when the row says so.
    fn read_table(&mut self, table: &Value, depth: usize) {
        let source_rows = table["rows"].as_array().map_or(&[][..], Vec::as_slice);
        let mut has_styles = false;
        let mut rows = Vec::new();
        for row in source_rows {
            let mut cells = Vec::new();
            for cell in row["cells"].as_array().into_iter().flatten() {
                let parsed = markup::parse(cell_text(cell), self.tree);
                for note in parsed.notes {
                    self.note(note);
                }
                has_styles |= !parsed.marks.is_empty();
                cells.push(plain_text_of_cell(&parsed.text, &parsed.marks, &|id| {
                    self.tree.title_of(id)
                }));
            }
            rows.push(cells);
        }
        if has_styles {
            self.note(TABLE_STYLES_NOTE);
        }
        let has_header = source_rows
            .first()
            .is_some_and(|row| row["is_header"] == true);
        for table in TextTable::from_rows(rows, has_header) {
            let block = Block::of_table(table).at_depth(depth);
            self.blocks.push(ImportedBlock::Ready(block));
        }
    }

    /// A list of objects (`Null`: the page's own, without a block): a view
    /// block of a database, or mentions.
    pub fn read_list(&mut self, block: &Value, depth: usize) {
        // What it shows: another object, or the page's own.
        let target = text_of(&block["object_id"]);
        let own = if target.starts_with("type-") {
            Some(List::Query(target.to_string()))
        } else if target.is_empty() {
            let empty = || (block["is_collection"] == true).then(Vec::new);
            List::of(self.page).or_else(|| empty().map(List::Collection))
        } else {
            None
        };
        match own.as_ref().or_else(|| self.lists.get(target)) {
            Some(List::Query(kind)) => self.push_view(kind, block, depth),
            Some(List::Collection(items)) => {
                if !items.is_empty() {
                    self.note("a collection became the list of its objects");
                }
                for item in items {
                    self.push_mention(item, depth);
                }
            }
            None => self.note("a list of objects Atelier can't show was left out"),
        }
    }

    /// A view of the database of the type `kind`, with the block's views.
    fn push_view(&mut self, kind: &str, block: &Value, depth: usize) {
        let shown = self.tree.find(kind);
        let columns = shown.and_then(|shown| {
            let mut places = self.databases.iter();
            places.find(|(place, _)| self.tree.documents[**place].id == shown.id)
        });
        let (Some(shown), Some((_, columns))) = (shown, columns) else {
            self.note("a list of objects that aren't in a database was left out");
            return;
        };
        let mut notes = Vec::new();
        let views = views::read(&block["views"], columns, &mut notes);
        for note in notes {
            self.note(&note);
        }
        self.blocks.push(ImportedBlock::DatabaseView {
            database: shown.id,
            depth,
            views,
        });
    }

    /// A paragraph mentioning the document with the id `target`.
    fn push_mention(&mut self, target: &str, depth: usize) {
        if !target.starts_with(DATE_ID) && self.tree.find(target).is_none() {
            self.note("a link to a page that isn't imported was left out");
            return;
        }
        let written = format!("<mention object_id=\"{target}\"></mention>");
        let parsed = markup::parse(&written, self.tree);
        self.push_text(BlockKind::Paragraph, parsed, depth);
    }

    /// Notes a conversion of the block about to be added, or something left
    /// out there.
    pub fn note(&mut self, message: &str) {
        let next = self.blocks.len();
        add_imported_note(&mut self.notes, message, Some(next));
    }

    /// Notes what concerns the page as a whole.
    pub fn note_page(&mut self, message: &str) {
        add_imported_note(&mut self.notes, message, None);
    }
}

/// The text of a table's cell: a text, a block, or a list of blocks whose
/// first one is kept.
fn cell_text(cell: &Value) -> &str {
    match cell {
        Value::Array(blocks) => blocks.first().map_or("", |block| text_of(&block["text"])),
        Value::Object(_) => text_of(&cell["text"]),
        _ => text_of(cell),
    }
}
