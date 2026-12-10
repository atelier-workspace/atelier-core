//! The reader of a folder of Markdown notes linked to each other by name
//! (`[[Note]]`), with their attachments ([`ImportReader`] for them).
//!
//! - Each `.md` file is a page; each folder holding notes is a page too,
//!   unless it holds a note of its own name, which then stands for it.
//! - A note laid out as a board becomes a database with one card per row,
//!   shown in columns (`board`).
//! - A `.canvas` file becomes a whiteboard (`canvas`); a `.base` file, a
//!   page keeping its source.
//! - Hidden files and folders (settings) are ignored.
//! - Links are resolved by path, then by name, then by alias (`index`).
//!
//! `frontmatter` reads the properties at the top of a note, `blocks` its
//! lines and `inline` the text of a line.

mod blocks;
mod board;
mod canvas;
mod frontmatter;
mod index;
mod inline;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};

use self::board::Board;
use self::index::FolderIndex;
use super::{
    ExportFiles, ImportError, ImportReader, ImportedDatabase, ImportedDocument, ImportedKind,
    ImportedPage, ImportedTree, ImportedWhiteboard,
};
use crate::ids::DocumentId;

/// Reads a folder of linked Markdown notes.
#[derive(Default)]
pub(crate) struct MarkdownFolderReader {
    /// The names links are resolved with.
    index: FolderIndex,
    /// Whether the notes' aliases are in `index` (read at the first page).
    knows_aliases: bool,
    /// The attachments some note shows or links to.
    used_files: HashSet<String>,
    /// The boards, by their database's place in the tree.
    boards: HashMap<usize, Board>,
    /// The cards of each whiteboard, by its place in the tree.
    whiteboards: HashMap<usize, ImportedWhiteboard>,
    /// The text of each card made into a page, by its place in the tree.
    cards: HashMap<usize, String>,
}

/// Whether a file is part of the folder's content (not settings, nor what
/// an archiver added).
fn is_content(path: &str) -> bool {
    !path
        .split('/')
        .any(|part| part.starts_with('.') || part == "__MACOSX")
}

/// The folder every file is in, with its `/`, when it is the folder the
/// notes were in before being compressed: it has a settings folder of its
/// own. Empty otherwise.
fn wrapping_folder(paths: &[String]) -> String {
    let content: Vec<&String> = paths
        .iter()
        .filter(|path| !path.starts_with("__MACOSX/"))
        .collect();
    let Some((first, _)) = content.first().and_then(|path| path.split_once('/')) else {
        return String::new();
    };
    let prefix = format!("{first}/");
    let has_settings = content.iter().any(|path| {
        path.strip_prefix(&prefix)
            .is_some_and(|rest| rest.starts_with('.') && rest.contains('/'))
    });
    if has_settings && content.iter().all(|path| path.starts_with(&prefix)) {
        prefix
    } else {
        String::new()
    }
}

/// The extension of the files that become pages, if `path` is one.
fn page_extension(path: &str) -> Option<&'static str> {
    let lower = path.to_lowercase();
    [".md", ".canvas", ".base"]
        .into_iter()
        .find(|extension| lower.ends_with(extension))
}

/// The tree being built: documents added with the folders holding them.
#[derive(Default)]
struct TreeBuilder {
    tree: ImportedTree,
}

impl TreeBuilder {
    /// Adds a page under `parent` (`None`: at the top).
    fn add(
        &mut self,
        source_id: &str,
        title: &str,
        content_path: String,
        parent: Option<usize>,
    ) -> usize {
        let index = self.tree.documents.len();
        self.tree.documents.push(ImportedDocument {
            id: DocumentId::new(),
            source_id: source_id.to_string(),
            kind: ImportedKind::Page,
            title: title.to_string(),
            children: Vec::new(),
            content_path,
        });
        match parent {
            Some(parent) => self.tree.documents[parent].children.push(index),
            None => self.tree.top_level.push(index),
        }
        index
    }

    /// Takes the document at `index` from where it is and puts it under
    /// `parent`.
    fn move_under(&mut self, index: usize, parent: usize) {
        self.tree.top_level.retain(|&document| document != index);
        for document in &mut self.tree.documents {
            document.children.retain(|&child| child != index);
        }
        self.tree.documents[parent].children.push(index);
    }

    /// The page standing for `folder` (a path without a final `/`), added
    /// with its own parents if needed; `None` for the top.
    fn folder(&mut self, folder: &str, root: &str, notes: &HashSet<&str>) -> Option<usize> {
        if folder.is_empty() {
            return None;
        }
        if let Some(index) = self
            .tree
            .documents
            .iter()
            .position(|document| document.source_id == folder)
        {
            return Some(index);
        }
        let (above, name) = folder.rsplit_once('/').unwrap_or(("", folder));
        let parent = self.folder(above, root, notes);
        let own_note = format!("{folder}/{name}.md");
        let content_path = if notes.contains(own_note.as_str()) {
            format!("{root}{own_note}")
        } else {
            String::new()
        };
        Some(self.add(folder, name, content_path, parent))
    }
}

impl ImportReader for MarkdownFolderReader {
    fn read_tree(&mut self, export: &mut ExportFiles) -> Result<ImportedTree, ImportError> {
        let root = wrapping_folder(export.paths());
        // A copy: reading the boards borrows the export again.
        let paths = export.paths().to_vec();
        let files: Vec<&str> = paths
            .iter()
            .filter_map(|path| path.strip_prefix(&root))
            .filter(|path| is_content(path))
            .collect();
        let mut pages: Vec<&str> = files
            .iter()
            .copied()
            .filter(|path| page_extension(path).is_some())
            .collect();
        if !pages.iter().any(|path| page_extension(path) == Some(".md")) {
            return Err(ImportError::NothingToImport);
        }
        pages.sort_by_key(|path| path.to_lowercase());
        let notes: HashSet<&str> = pages.iter().copied().collect();
        let mut builder = TreeBuilder::default();
        self.index = FolderIndex::new(&root, &files);
        for path in pages {
            let extension = page_extension(path).unwrap_or_default();
            let stem = &path[..path.len() - extension.len()];
            let (folder, name) = stem.rsplit_once('/').unwrap_or(("", stem));
            let folder_name = folder.rsplit('/').next().unwrap_or_default();
            // A folder's own note is the folder's page.
            let document = if extension == ".md" && name == folder_name {
                builder.folder(folder, &root, &notes)
            } else {
                let parent = builder.folder(folder, &root, &notes);
                // A base keeps its extension: it often has a note's name.
                let title = match extension {
                    ".md" | ".canvas" => name.to_string(),
                    _ => format!("{name}{extension}"),
                };
                let index = builder.add(path, &title, format!("{root}{path}"), parent);
                if extension == ".md"
                    && let Some(board) = export
                        .read(&format!("{root}{path}"))
                        .ok()
                        .and_then(|bytes| Board::read(&String::from_utf8_lossy(&bytes)))
                {
                    builder.tree.documents[index].kind = ImportedKind::Database;
                    for card in board.cards() {
                        let source_id = format!("{path}#{}", self.cards.len());
                        let row = builder.add(
                            &source_id,
                            &card.title,
                            format!("{root}{path}"),
                            Some(index),
                        );
                        self.cards.insert(row, card.text.clone());
                    }
                    self.boards.insert(index, board);
                }
                Some(index)
            };
            if let Some(document) = document {
                self.index
                    .add_page(path, builder.tree.documents[document].id);
            }
        }
        self.place_cards(export, &root, &mut builder);
        Ok(builder.tree)
    }

    fn read_whiteboard(&mut self, _tree: &ImportedTree, whiteboard: usize) -> ImportedWhiteboard {
        self.whiteboards.remove(&whiteboard).unwrap_or_default()
    }

    fn read_database(
        &mut self,
        _export: &mut ExportFiles,
        tree: &ImportedTree,
        database: usize,
    ) -> ImportedDatabase {
        let rows = &tree.documents[database].children;
        // Only boards are databases here.
        self.boards
            .get(&database)
            .map(|board| board.database(rows))
            .unwrap_or_else(|| Board::default().database(&[]))
    }

    fn read_page(
        &mut self,
        export: &mut ExportFiles,
        tree: &ImportedTree,
        document: usize,
    ) -> Result<ImportedPage, ImportError> {
        if !self.knows_aliases {
            self.index.read_aliases(export);
            self.knows_aliases = true;
        }
        let imported = &tree.documents[document];
        let mut page = ImportedPage {
            title: imported.title.clone(),
            icon: None,
            cover: None,
            blocks: Vec::new(),
            notes: Vec::new(),
        };
        // A board's content is its rows; a card's is its own text.
        if imported.content_path.is_empty() || imported.kind == ImportedKind::Database {
            return Ok(page);
        }
        if let Some(text) = self.cards.get(&document) {
            if !text.is_empty() {
                let path = self.index.relative(&imported.content_path).to_string();
                let mut reading = blocks::NoteReading::new(&self.index, &path);
                reading.read_card(text);
                let (blocks, notes, used) = reading.finish();
                self.used_files.extend(used);
                page.blocks = blocks;
                page.notes = notes;
            }
            return Ok(page);
        }
        let bytes = export.read(&imported.content_path)?;
        let text = String::from_utf8_lossy(&bytes);
        let path = self.index.relative(&imported.content_path).to_string();
        let mut reading = blocks::NoteReading::new(&self.index, &path);
        match page_extension(&path) {
            Some(".md") => reading.read_note(&text),
            Some(".canvas") => reading.read_kept_file(
                None,
                "this canvas wasn't converted: its file is attached to the page",
            ),
            _ => reading.read_kept_file(
                Some(&text),
                "this view of the notes wasn't converted: its source is kept as code",
            ),
        }
        let (blocks, notes, used) = reading.finish();
        self.used_files.extend(used);
        page.blocks = blocks;
        page.notes = notes;
        Ok(page)
    }

    fn closing_notes(&self, _tree: &ImportedTree) -> Vec<String> {
        let unused = self
            .index
            .attachments()
            .filter(|path| !self.used_files.contains(*path))
            .count();
        let mut notes = vec!["the folder's settings and plugins weren't imported".to_string()];
        if unused > 0 {
            notes.push(format!("files no note uses weren't imported: {unused}"));
        }
        notes
    }
}
