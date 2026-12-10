//! The blocks of a page: a flat list in reading order, each giving its depth
//! in `indent`.

use std::collections::HashMap;

use serde_json::Value;

use super::super::{ExportFiles, ImportedBlock, ImportedTree};
use super::markup::{self, DATE_ID, Parsed, text_of};
use crate::block::{Block, BlockKind, marks};
use crate::page::is_openable_address;

/// A page being read.
pub(super) struct PageReading<'a> {
    pub export: &'a ExportFiles,
    pub tree: &'a ImportedTree,
    /// The path in the export of each file's content, by the file's id.
    pub files: &'a HashMap<String, String>,
    pub blocks: Vec<ImportedBlock>,
    pub notes: Vec<String>,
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
                self.read_link(block, depth);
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
                self.note("lists of objects shown in pages weren't imported");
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

    /// A link to another document, or to a day.
    fn read_link(&mut self, block: &Value, depth: usize) {
        let target = text_of(&block["object_id"]);
        if !target.starts_with(DATE_ID) && self.tree.find(target).is_none() {
            self.note("a link to a page that isn't imported was left out");
            return;
        }
        let written = format!("<mention object_id=\"{target}\"></mention>");
        let parsed = markup::parse(&written, self.tree);
        self.push_text(BlockKind::Paragraph, parsed, depth);
    }

    /// A table: a bulleted line per row, its cells separated by " | ".
    fn read_table(&mut self, table: &Value, depth: usize) {
        self.note("simple tables became bulleted lists, a line per row");
        for row in table["rows"].as_array().into_iter().flatten() {
            let cells: Vec<&str> = row["cells"]
                .as_array()
                .into_iter()
                .flatten()
                .map(cell_text)
                .collect();
            let parsed = markup::parse(&cells.join(" | "), self.tree);
            self.push_text(BlockKind::Bulleted, parsed, depth);
        }
    }

    /// Adds a note for the report, once.
    pub fn note(&mut self, note: &str) {
        if !self.notes.iter().any(|kept| kept == note) {
            self.notes.push(note.to_string());
        }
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
