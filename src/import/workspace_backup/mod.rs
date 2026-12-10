//! The reader of a workspace backup: a `.zip` holding the documents of a
//! workspace as JSON ([`ImportReader`] for it).
//!
//! - `relation_map.json` gives the documents (called *views* there) and how
//!   they nest;
//! - `collab_jsons/documents/<id>.json` holds a page's blocks;
//! - `local_files/` holds the files added to pages.
//!
//! A space becomes a top-level page. Databases aren't read yet: they are
//! left out, with a note.
//!
//! `blocks` reads the blocks of a page and `text` their text.

mod blocks;
mod text;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use serde_json::Value;

use super::{
    ExportFiles, ImportError, ImportReader, ImportedDatabase, ImportedDocument, ImportedIcon,
    ImportedKind, ImportedPage, ImportedTree,
};
use crate::ids::DocumentId;

/// The file listing the documents, at the root of the backup.
const INDEX_FILE: &str = "relation_map.json";
/// The layout number of a page.
const PAGE_LAYOUT: u32 = 0;
/// The layout number of a chat.
const CHAT_LAYOUT: u32 = 4;

/// The list of documents of a backup.
#[derive(Deserialize)]
struct Index {
    workspace_id: String,
    views: HashMap<String, View>,
}

/// One document as the index describes it.
#[derive(Default, Deserialize)]
#[serde(default)]
struct View {
    name: String,
    layout: u32,
    parent_id: String,
    children: Vec<String>,
    collab_object_id: String,
    created_at: i64,
    /// Settings, as a JSON text.
    extra: Option<String>,
    icon: Option<Icon>,
}

/// A document's icon: an emoji (type 0) or one of the app's symbols.
#[derive(Deserialize)]
struct Icon {
    ty: u32,
    value: String,
}

impl View {
    /// The settings of the view, `Null` when it has none.
    fn settings(&self) -> Value {
        self.extra
            .as_deref()
            .and_then(|extra| serde_json::from_str(extra).ok())
            .unwrap_or(Value::Null)
    }
}

/// What a page keeps from the index until its content is read.
#[derive(Default)]
struct PageLook {
    icon: Option<ImportedIcon>,
    /// The cover image's address, as written in the backup.
    cover: Option<String>,
    /// Whether the cover is a colour, which Atelier doesn't have.
    colour_cover: bool,
}

/// Reads a workspace backup.
#[derive(Default)]
pub(crate) struct WorkspaceBackupReader {
    /// The folder of the archive the backup is in, with its `/`; usually
    /// empty.
    root: String,
    /// The icon and cover of each document, by its place in the tree.
    looks: HashMap<usize, PageLook>,
    databases_left_out: usize,
    chats_left_out: usize,
    has_favourites: bool,
}

impl ImportReader for WorkspaceBackupReader {
    fn read_tree(&mut self, export: &mut ExportFiles) -> Result<ImportedTree, ImportError> {
        let index_path = export
            .paths()
            .iter()
            .filter(|path| !path.starts_with("__MACOSX/"))
            .find(|path| *path == INDEX_FILE || path.ends_with(&format!("/{INDEX_FILE}")))
            .cloned()
            .ok_or(ImportError::NothingToImport)?;
        self.root = index_path[..index_path.len() - INDEX_FILE.len()].to_string();
        let index: Index = serde_json::from_slice(&export.read(&index_path)?).map_err(|_| {
            ImportError::UnreadableFile {
                path: index_path.clone(),
            }
        })?;

        // The index lists no order for the top: the spaces' age gives it.
        let mut top: Vec<(&String, &View)> = index
            .views
            .iter()
            .filter(|(_, view)| view.parent_id == index.workspace_id)
            .collect();
        top.sort_by_key(|(id, view)| (view.created_at, view.name.as_str(), id.as_str()));

        let mut tree = ImportedTree::default();
        let mut seen = HashSet::new();
        let mut pending: Vec<(&str, Option<usize>)> = top
            .iter()
            .rev()
            .map(|(id, _)| (id.as_str(), None))
            .collect();
        while let Some((id, parent)) = pending.pop() {
            // A page in the bin is still listed by its parent, not described.
            let Some(view) = index.views.get(id) else {
                continue;
            };
            if !seen.insert(id) {
                continue;
            }
            let settings = view.settings();
            // The page of a database row, and a database shown inside a
            // page, aren't pages of their own.
            if !settings["row_document"].is_null() || settings["embedded"] == true {
                continue;
            }
            match view.layout {
                PAGE_LAYOUT => {}
                CHAT_LAYOUT => {
                    self.chats_left_out += 1;
                    continue;
                }
                _ => {
                    self.databases_left_out += 1;
                    continue;
                }
            }
            self.has_favourites |= settings["is_pinned"] == true;
            let place = tree.documents.len();
            tree.documents.push(ImportedDocument {
                id: DocumentId::new(),
                source_id: id.to_string(),
                kind: ImportedKind::Page,
                title: view.name.replace(['\n', '\r'], " "),
                children: Vec::new(),
                content_path: format!(
                    "{}collab_jsons/documents/{}.json",
                    self.root, view.collab_object_id
                ),
            });
            self.looks.insert(place, look_of(view, &settings));
            match parent {
                Some(parent) => tree.documents[parent].children.push(place),
                None => tree.top_level.push(place),
            }
            pending.extend(
                view.children
                    .iter()
                    .rev()
                    .map(|child| (child.as_str(), Some(place))),
            );
        }
        if tree.documents.is_empty() {
            return Err(ImportError::NothingToImport);
        }
        Ok(tree)
    }

    fn read_database(
        &mut self,
        _export: &mut ExportFiles,
        _tree: &ImportedTree,
        _database: usize,
    ) -> ImportedDatabase {
        // The tree holds no database yet.
        ImportedDatabase {
            title_name: "Name".to_string(),
            properties: Vec::new(),
            rows: Vec::new(),
            sorts: Vec::new(),
            column_widths: Vec::new(),
            board_column: None,
            notes: Vec::new(),
        }
    }

    fn read_page(
        &mut self,
        export: &mut ExportFiles,
        tree: &ImportedTree,
        document: usize,
    ) -> Result<ImportedPage, ImportError> {
        let imported = &tree.documents[document];
        let content = export.read(&imported.content_path)?;
        let mut reading = blocks::PageReading::new(export, &self.root, tree);
        reading
            .read(&content)
            .ok_or_else(|| ImportError::UnreadableFile {
                path: imported.content_path.clone(),
            })?;
        let (blocks, mut notes) = reading.finish();
        let look = self.looks.remove(&document).unwrap_or_default();
        if look.colour_cover {
            notes.push("a colour cover was left out".to_string());
        }
        let cover = look.cover.and_then(|address| {
            let file = local_file(export, &self.root, &address);
            if file.is_none() {
                notes.push("a cover that isn't an image of the backup was left out".to_string());
            }
            file
        });
        Ok(ImportedPage {
            title: imported.title.clone(),
            icon: look.icon,
            cover,
            blocks,
            notes,
        })
    }

    fn closing_notes(&self, _tree: &ImportedTree) -> Vec<String> {
        let mut notes = vec!["a backup doesn't hold the pages in the bin".to_string()];
        if self.databases_left_out > 0 {
            notes.push(format!(
                "databases aren't imported yet: {}",
                self.databases_left_out
            ));
        }
        if self.chats_left_out > 0 {
            notes.push(format!("chats weren't imported: {}", self.chats_left_out));
        }
        if self.has_favourites {
            notes.push("favourites weren't kept".to_string());
        }
        notes
    }
}

/// The icon and cover the index gives a view.
fn look_of(view: &View, settings: &Value) -> PageLook {
    // A symbol is named `<group>/<name>`, or described by a JSON text.
    let symbol = |written: &str| {
        let name = serde_json::from_str::<Value>(written)
            .ok()
            .and_then(|symbol| symbol["iconName"].as_str().map(str::to_string))
            .unwrap_or_else(|| written.rsplit('/').next().unwrap_or(written).to_string());
        ImportedIcon::Symbol(name)
    };
    let icon = match &view.icon {
        Some(icon) if !icon.value.is_empty() => Some(match icon.ty {
            0 => ImportedIcon::Emoji(icon.value.clone()),
            _ => symbol(&icon.value),
        }),
        _ => settings["space_icon"]
            .as_str()
            .filter(|name| !name.is_empty())
            .map(symbol),
    };
    let kind = settings["cover"]["type"].as_str().unwrap_or_default();
    let colour_cover = matches!(kind, "color" | "gradient");
    let cover = settings["cover"]["value"]
        .as_str()
        .filter(|value| !value.is_empty() && !colour_cover && kind != "none")
        .map(str::to_string);
    PageLook {
        icon,
        cover,
        colour_cover,
    }
}

/// The path in the export of a file added to a page, whose address is
/// `<page id>/<file name>`; `None` for a web address or a missing file.
fn local_file(export: &ExportFiles, root: &str, address: &str) -> Option<String> {
    if address.contains("://") {
        return None;
    }
    let name = address.rsplit('/').next()?;
    let path = format!("{root}local_files/{name}");
    export.contains(&path).then_some(path)
}
