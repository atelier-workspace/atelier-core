//! Canvas files: cards placed on a plane. Each becomes a whiteboard.
//!
//! A document has one place in the tree, so a card showing a note moves the
//! note onto the first whiteboard showing it. Everything else a card can
//! hold (text, a web address, a file, a note placed elsewhere) becomes a
//! small page on the board.

use std::collections::HashSet;

use serde::Deserialize;

use super::board::plain;
use super::index::Target;
use super::{MarkdownFolderReader, TreeBuilder};
use crate::import::{ExportFiles, ImportedKind, ImportedWhiteboard};
use crate::whiteboard::CanvasPoint;

/// A canvas file: only what a whiteboard can hold is read.
#[derive(Deserialize)]
pub(super) struct Canvas {
    #[serde(default)]
    nodes: Vec<Node>,
    #[serde(default)]
    edges: Vec<serde::de::IgnoredAny>,
}

/// One thing on a canvas.
#[derive(Deserialize)]
struct Node {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    x: f32,
    #[serde(default)]
    y: f32,
    text: Option<String>,
    file: Option<String>,
    url: Option<String>,
}

/// What a card that is not a note moved here becomes: a page.
struct CardPage {
    title: String,
    text: String,
}

impl Node {
    /// The page holding what the card shows; `None` for a group.
    fn as_page(&self) -> Option<CardPage> {
        let page = |title: &str, text: String| CardPage {
            title: title.to_string(),
            text,
        };
        match self.kind.as_str() {
            "text" => {
                let text = self.text.clone().unwrap_or_default();
                let first = text.lines().find(|line| !line.trim().is_empty());
                let title = plain(
                    first
                        .unwrap_or_default()
                        .trim_start_matches(['#', '>', ' ']),
                );
                // A text that is only its title has no content.
                let kept = if text.trim() == title {
                    String::new()
                } else {
                    text
                };
                Some(page(&title, kept))
            }
            "link" => {
                let url = self.url.clone().unwrap_or_default();
                Some(page(&url.clone(), url))
            }
            "file" => {
                let path = self.file.as_deref().unwrap_or_default();
                let name = path.rsplit('/').next().unwrap_or(path);
                let name = name.strip_suffix(".md").unwrap_or(name);
                let embed = if path.ends_with(".md") { "" } else { "!" };
                Some(page(name, format!("{embed}[[{path}]]")))
            }
            _ => None,
        }
    }
}

impl MarkdownFolderReader {
    /// Turns every canvas that can be read into a whiteboard: moves the
    /// notes its cards show onto it, and adds the pages of its other cards.
    /// Called once every file has its document.
    pub(super) fn place_cards(
        &mut self,
        export: &mut ExportFiles,
        root: &str,
        builder: &mut TreeBuilder,
    ) {
        let canvases: Vec<(usize, String)> = builder
            .tree
            .documents
            .iter()
            .enumerate()
            .filter(|(_, document)| document.content_path.ends_with(".canvas"))
            .map(|(index, document)| (index, document.content_path.clone()))
            .collect();
        let mut moved = HashSet::new();
        for (whiteboard, path) in canvases {
            let Some(canvas) = export
                .read(&path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Canvas>(&bytes).ok())
            else {
                continue;
            };
            builder.tree.documents[whiteboard].kind = ImportedKind::Whiteboard;
            let mut read = ImportedWhiteboard::default();
            let mut lost_links = !canvas.edges.is_empty();
            for node in &canvas.nodes {
                let note = self.movable_note(node, path.strip_prefix(root), builder);
                let card = match note.filter(|&note| moved.insert(note)) {
                    Some(note) => {
                        builder.move_under(note, whiteboard);
                        note
                    }
                    None => {
                        let Some(page) = node.as_page() else {
                            lost_links = true;
                            continue;
                        };
                        let source_id = format!("{path}#{}", self.cards.len());
                        let card =
                            builder.add(&source_id, &page.title, path.clone(), Some(whiteboard));
                        self.cards.insert(card, page.text);
                        card
                    }
                };
                read.cards.push((card, CanvasPoint::new(node.x, node.y)));
            }
            if lost_links {
                read.notes
                    .push("the arrows and groups of a canvas were left out".to_string());
            }
            self.whiteboards.insert(whiteboard, read);
        }
    }

    /// The note a card shows, if it can move onto the whiteboard: a page or
    /// a board of its own, without sub-pages.
    fn movable_note(
        &self,
        node: &Node,
        from: Option<&str>,
        builder: &TreeBuilder,
    ) -> Option<usize> {
        let written = node.file.as_deref().filter(|file| file.ends_with(".md"))?;
        let Target::Page(id) = self.index.resolve(written, from?)? else {
            return None;
        };
        builder
            .tree
            .documents
            .iter()
            .position(|document| document.id == id)
            .filter(|&index| {
                builder.tree.documents[index].children.is_empty()
                    || builder.tree.documents[index].kind == ImportedKind::Database
            })
    }
}
