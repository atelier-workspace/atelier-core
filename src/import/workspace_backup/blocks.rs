//! The blocks of a page: a tree, each block naming the list of its children
//! and the text it holds.

use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use serde_json::Value;

use super::super::{ExportFiles, ImportedBlock, ImportedTree};
use super::local_file;
use super::text::{Run, Text};
use crate::block::{Block, BlockKind, marks};
use crate::ids::DocumentId;
use crate::import::page_content::TABLE_STYLES_NOTE;
use crate::import::{ImportedNote, add_imported_note};
use crate::markdown::plain_text_of_cell;
use crate::text_table::TextTable;

/// A page's file.
#[derive(Deserialize)]
struct Document {
    page_id: String,
    blocks: HashMap<String, Node>,
    meta: Meta,
}

/// The lists the blocks point to.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Meta {
    children_map: HashMap<String, Vec<String>>,
    /// Each text, as a JSON list of runs.
    text_map: HashMap<String, String>,
}

/// One block of the file.
#[derive(Deserialize)]
struct Node {
    #[serde(rename = "ty")]
    kind: String,
    /// The key of its list of children.
    #[serde(default)]
    children: Option<String>,
    /// The key of its text.
    #[serde(default)]
    external_id: Option<String>,
    #[serde(default)]
    data: Value,
}

/// A page being read.
pub(super) struct PageReading<'a> {
    export: &'a ExportFiles,
    root: &'a str,
    tree: &'a ImportedTree,
    /// Each database's document, by the database's id.
    databases: &'a HashMap<String, DocumentId>,
    blocks: Vec<ImportedBlock>,
    notes: Vec<ImportedNote>,
}

impl<'a> PageReading<'a> {
    pub fn new(
        export: &'a ExportFiles,
        root: &'a str,
        tree: &'a ImportedTree,
        databases: &'a HashMap<String, DocumentId>,
    ) -> Self {
        Self {
            export,
            root,
            tree,
            databases,
            blocks: Vec::new(),
            notes: Vec::new(),
        }
    }

    /// The blocks read and what the report says about them.
    pub fn finish(self) -> (Vec<ImportedBlock>, Vec<ImportedNote>) {
        (self.blocks, self.notes)
    }

    /// Reads a page's file; `None` when it isn't one.
    pub fn read(&mut self, content: &[u8]) -> Option<()> {
        let document: Document = serde_json::from_slice(content).ok()?;
        // A block listed twice is read once, so a damaged file can't loop.
        let mut seen = HashSet::from([document.page_id.as_str()]);
        let mut pending: Vec<(&str, usize)> =
            children_of(&document, document.blocks.get(&document.page_id)?)
                .rev()
                .map(|id| (id, 0))
                .collect();
        while let Some((id, depth)) = pending.pop() {
            let Some(node) = document.blocks.get(id) else {
                continue;
            };
            if !seen.insert(id) {
                continue;
            }
            if let Some(child_depth) = self.read_block(&document, node, depth) {
                pending.extend(
                    children_of(&document, node)
                        .rev()
                        .map(|child| (child, child_depth)),
                );
            }
        }
        Some(())
    }

    /// Reads one block, and returns the depth of its children; `None` when
    /// they are already read.
    fn read_block(&mut self, document: &Document, node: &Node, depth: usize) -> Option<usize> {
        let data = &node.data;
        let mut text = self.text_of(document, node);
        if !data["align"].is_null() && data["align"] != "left" && node.external_id.is_some() {
            self.note("text alignment was left out");
        }
        if data["bgColor"]
            .as_str()
            .is_some_and(|colour| colour != "0x0" && !colour.is_empty())
        {
            self.note("colours were left out");
        }
        let open = data["collapsed"] != true;
        let kind = match node.kind.as_str() {
            "paragraph" => BlockKind::Paragraph,
            "heading" => match data["level"].as_u64() {
                Some(0 | 1) | None => BlockKind::Heading1,
                Some(2) => BlockKind::Heading2,
                Some(3) => BlockKind::Heading3,
                Some(_) => BlockKind::Heading4,
            },
            "toggle_list" => match data["level"].as_u64() {
                None | Some(0) => BlockKind::Toggle { open },
                Some(1) => BlockKind::ToggleHeading1 { open },
                Some(2) => BlockKind::ToggleHeading2 { open },
                Some(3) => BlockKind::ToggleHeading3 { open },
                Some(_) => BlockKind::ToggleHeading4 { open },
            },
            "bulleted_list" => BlockKind::Bulleted,
            "numbered_list" => BlockKind::Numbered,
            "todo_list" => BlockKind::Todo {
                checked: data["checked"] == true,
            },
            "quote" => BlockKind::Quote,
            "callout" => {
                if data["icon"]
                    .as_str()
                    .is_some_and(|icon| !icon.is_empty() && icon != "💡")
                {
                    self.note("callout icons other than 💡 were left out");
                }
                BlockKind::Callout
            }
            "code" => {
                if data["language"] == "mermaid" {
                    self.note("a diagram was kept as code, not drawn");
                }
                BlockKind::Code
            }
            "divider" => BlockKind::Divider,
            "math_equation" => {
                text = Text::default();
                text.push_plain(data["formula"].as_str().unwrap_or_default());
                BlockKind::Equation
            }
            "sub_page" => {
                self.read_sub_page(data, depth);
                return Some(depth);
            }
            "image" | "video" | "audio" | "file" | "pdf" => {
                self.read_file(node, depth);
                return Some(depth);
            }
            "multi_image" => {
                for image in data["images"].as_array().into_iter().flatten() {
                    self.read_address(image["url"].as_str(), "", true, depth);
                }
                return Some(depth);
            }
            "simple_table" => {
                self.read_table(document, node, depth);
                return None;
            }
            "grid" | "board" | "calendar" => {
                let database = data["database_id"]
                    .as_str()
                    .and_then(|id| self.databases.get(id));
                match database {
                    Some(&database) => self.blocks.push(ImportedBlock::DatabaseView {
                        database,
                        depth,
                        views: Vec::new(),
                    }),
                    None => self.note_on_last("a database shown in the page isn't in the backup"),
                }
                return Some(depth);
            }
            "outline" => {
                self.note_on_last("tables of contents were left out");
                return Some(depth);
            }
            // Containers: their content follows, at their own depth.
            "simple_columns" | "simple_column" | "columns" | "column" => {
                self.note("columns were put one after the other");
                return Some(depth);
            }
            "ai_meeting"
            | "ai_meeting_notes"
            | "ai_meeting_summary"
            | "ai_meeting_transcription" => {
                self.note("meeting blocks became plain text");
                if !text.text.is_empty() {
                    self.push_text(BlockKind::Paragraph, text, depth);
                }
                return Some(depth);
            }
            // A block of an unknown type: its address or its text is kept.
            unknown => {
                let address = data["url"].as_str().or_else(|| data["link"].as_str());
                // A bookmark (a link shown as a card) is a URL block.
                if matches!(unknown, "link_preview" | "bookmark")
                    && let Some(block) = address.and_then(|address| {
                        super::super::web_blocks::web_block(address, false, depth)
                    })
                {
                    self.blocks.push(ImportedBlock::Ready(block));
                    return Some(depth);
                }
                if let Some(address) = address.filter(|address| !address.is_empty()) {
                    let name = data["name"].as_str().or_else(|| data["title"].as_str());
                    text.push_link(name.unwrap_or_default(), address);
                    if unknown != "link_preview" {
                        self.note("embedded content became a link");
                    }
                } else {
                    self.note("blocks of an unknown type were left out or became text");
                }
                if text.text.is_empty() {
                    return Some(depth);
                }
                BlockKind::Paragraph
            }
        };
        self.push_text(kind, text, depth);
        Some(if kind.can_have_children() {
            depth + 1
        } else {
            depth
        })
    }

    /// The text of a block, empty when it has none.
    fn text_of(&mut self, document: &Document, node: &Node) -> Text {
        let mut text = Text::default();
        let runs: Vec<Run> = node
            .external_id
            .as_ref()
            .and_then(|key| document.meta.text_map.get(key))
            .and_then(|runs| serde_json::from_str(runs).ok())
            .unwrap_or_default();
        for run in &runs {
            text.push_run(run, self.tree);
        }
        text
    }

    /// Adds a block holding `text`, keeping only the styles its type holds.
    fn push_text(&mut self, kind: BlockKind, text: Text, depth: usize) {
        for note in text.notes {
            self.note(note);
        }
        let mut block = Block::new(kind, "").at_depth(depth);
        if kind.has_text() {
            block.text = text.text;
        }
        if kind.holds_styles() {
            block.marks = text.marks;
            marks::normalize(&mut block.marks);
            if !marks::are_valid(&block.marks, &block.text) {
                block.clear_styles();
            }
        } else if !text.marks.is_empty() {
            // Mentions and equations have a written form to keep.
            block.marks = text.marks;
            block.clear_styles();
        }
        self.blocks.push(ImportedBlock::Ready(block));
    }

    /// A page block for a sub-page.
    fn read_sub_page(&mut self, data: &Value, depth: usize) {
        let page = data["view_id"].as_str().and_then(|id| self.tree.find(id));
        match page {
            Some(page) => self.blocks.push(ImportedBlock::Ready(
                Block::new(BlockKind::Page { page: page.id }, "").at_depth(depth),
            )),
            None => self.note_on_last("a sub-page that isn't imported was left out"),
        }
    }

    /// An image, video, audio or file block.
    fn read_file(&mut self, node: &Node, depth: usize) {
        let name = node.data["name"].as_str().unwrap_or_default();
        self.read_address(node.data["url"].as_str(), name, node.kind == "image", depth);
    }

    /// A file of the backup becomes an image or file block; a web address,
    /// a link.
    fn read_address(&mut self, address: Option<&str>, name: &str, is_image: bool, depth: usize) {
        let Some(address) = address.filter(|address| !address.is_empty()) else {
            return;
        };
        if let Some(path) = local_file(self.export, self.root, address) {
            let name = match name {
                "" if is_image => "image",
                "" => "file",
                name => name,
            };
            self.blocks.push(ImportedBlock::File {
                path,
                name: name.to_string(),
                is_image,
                depth,
            });
        } else if is_image
            && let Some(block) = super::super::web_blocks::web_block(address, true, depth)
        {
            self.blocks.push(ImportedBlock::Ready(block));
        } else {
            let mut text = Text::default();
            text.push_link(name, address);
            self.push_text(BlockKind::Paragraph, text, depth);
            self.note_on_last("images and files kept on the web became links");
        }
    }

    /// A simple table. Its first row is its heading when the table says
    /// so.
    fn read_table(&mut self, document: &Document, table: &Node, depth: usize) {
        let nodes = |node: &Node| -> Vec<&Node> {
            children_of(document, node)
                .filter_map(|id| document.blocks.get(id))
                .collect()
        };
        let mut has_styles = false;
        let mut rows = Vec::new();
        for row in nodes(table) {
            let mut cells = Vec::new();
            for cell in nodes(row) {
                // Each block of a cell is a line of its text.
                let mut lines = Vec::new();
                for content in nodes(cell) {
                    let part = self.text_of(document, content);
                    for note in part.notes {
                        self.note(note);
                    }
                    has_styles |= !part.marks.is_empty();
                    lines.push(plain_text_of_cell(&part.text, &part.marks, &|id| {
                        self.tree.title_of(id)
                    }));
                }
                cells.push(lines.join("\n"));
            }
            rows.push(cells);
        }
        if has_styles {
            self.note(TABLE_STYLES_NOTE);
        }
        let has_header = table.data["enable_header_row"] == true;
        for table in TextTable::from_rows(rows, has_header) {
            let block = Block::of_table(table).at_depth(depth);
            self.blocks.push(ImportedBlock::Ready(block));
        }
    }

    /// Notes a conversion of the block about to be added.
    fn note(&mut self, message: &str) {
        let next = self.blocks.len();
        add_imported_note(&mut self.notes, message, Some(next));
    }

    /// Notes a conversion of the block just added, or something left out
    /// after it.
    fn note_on_last(&mut self, message: &str) {
        let last = self.blocks.len().saturating_sub(1);
        add_imported_note(&mut self.notes, message, Some(last));
    }
}

/// The ids of a block's children, in order.
fn children_of<'a>(
    document: &'a Document,
    node: &'a Node,
) -> impl DoubleEndedIterator<Item = &'a str> {
    node.children
        .as_ref()
        .and_then(|key| document.meta.children_map.get(key))
        .into_iter()
        .flatten()
        .map(String::as_str)
}
