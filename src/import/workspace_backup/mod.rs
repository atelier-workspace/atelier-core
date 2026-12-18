//! The reader of a workspace backup: a `.zip` holding the documents of a
//! workspace as JSON ([`ImportReader`] for it).
//!
//! - `relation_map.json` gives the documents (called *views* there) and how
//!   they nest;
//! - `collab_jsons/documents/<id>.json` holds a page's blocks;
//! - `collab_jsons/databases/` holds the databases and the pages of their
//!   rows;
//! - `local_files/` holds the files added to pages.
//!
//! A space becomes a top-level page. A database, met once per view, is
//! imported once.
//!
//! `blocks` reads the blocks of a page, `text` their text and `database`
//! the databases.

mod blocks;
mod database;
mod text;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use serde_json::Value;

use self::database::{DatabaseFile, Surroundings};
use super::{
    ExportFiles, ImportError, ImportReader, ImportedBlock, ImportedCover, ImportedDatabase,
    ImportedDocument, ImportedIcon, ImportedKind, ImportedPage, ImportedTree,
};
use crate::block::{Block, BlockKind};
use crate::ids::DocumentId;
use crate::import::add_imported_note;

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

/// A database of the backup, kept until the writer asks for it.
struct Database {
    file: DatabaseFile,
    /// Its views as the index lists them, the first shown first.
    views: Vec<String>,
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
    /// The databases, by their place in the tree.
    databases: HashMap<usize, Database>,
    /// Each database's document, by the database's id.
    database_documents: HashMap<String, DocumentId>,
    /// The title of every row, by the row's id.
    row_titles: HashMap<String, String>,
    /// The database holding each row's document.
    row_databases: HashMap<usize, usize>,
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

        let representatives = representatives(&index);
        let row_pages = row_pages(&index, export, &self.root);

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
            // The page of a database row is read with its database.
            if !settings["row_document"].is_null() {
                continue;
            }
            let database_id = match view.layout {
                PAGE_LAYOUT => None,
                CHAT_LAYOUT => {
                    self.chats_left_out += 1;
                    continue;
                }
                // The other views of a database are the database itself.
                _ => match settings["database_id"].as_str() {
                    Some(database) if representatives.get(database) == Some(&id) => {
                        Some(database.to_string())
                    }
                    _ => continue,
                },
            };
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
            if let Some(database_id) = database_id {
                tree.documents[place].content_path.clear();
                self.add_database(
                    export,
                    &index,
                    id,
                    &database_id,
                    place,
                    &row_pages,
                    &mut tree,
                );
                continue;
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
        export: &mut ExportFiles,
        tree: &ImportedTree,
        database: usize,
    ) -> ImportedDatabase {
        let rows: HashMap<&str, usize> = tree.documents[database]
            .children
            .iter()
            .map(|&row| (tree.documents[row].source_id.as_str(), row))
            .collect();
        let Some(kept) = self.databases.get(&database) else {
            return ImportedDatabase {
                title_name: "Name".to_string(),
                properties: Vec::new(),
                rows: Vec::new(),
                views: Vec::new(),
                notes: vec!["its content isn't in the backup".to_string()],
            };
        };
        let around = Surroundings {
            export,
            root: &self.root,
            row_titles: &self.row_titles,
            views: &kept.views,
        };
        database::read(&kept.file, &rows, &around)
    }

    fn read_page(
        &mut self,
        export: &mut ExportFiles,
        tree: &ImportedTree,
        document: usize,
    ) -> Result<ImportedPage, ImportError> {
        let imported = &tree.documents[document];
        let unreadable = || ImportError::UnreadableFile {
            path: imported.content_path.clone(),
        };
        // A database, and a row nothing was written in, have no file.
        let content = match imported.content_path.as_str() {
            "" => None,
            path => Some(export.read(path)?),
        };
        let mut reading =
            blocks::PageReading::new(export, &self.root, tree, &self.database_documents);
        if let Some(content) = content {
            reading.read(&content).ok_or_else(unreadable)?;
        }
        let (mut blocks, mut notes) = reading.finish();
        if let Some(database) = self.row_databases.get(&document) {
            let lists = self.databases[database]
                .file
                .checklists(&imported.source_id);
            blocks.splice(0..0, to_dos(lists));
        }
        let look = self.looks.remove(&document).unwrap_or_default();
        if look.colour_cover {
            add_imported_note(&mut notes, "a colour cover was left out", None);
        }
        let cover = look.cover.and_then(|address| {
            // Kept on the web: the app fetches it after the import.
            let file = local_file(export, &self.root, &address)
                .or_else(|| crate::page::check_image_address(&address).ok());
            if file.is_none() {
                add_imported_note(
                    &mut notes,
                    "a cover that isn't an image of the backup was left out",
                    None,
                );
            }
            file.map(ImportedCover::centered)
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
        if self.chats_left_out > 0 {
            notes.push(format!("chats weren't imported: {}", self.chats_left_out));
        }
        if self.has_favourites {
            notes.push("favourites weren't kept".to_string());
        }
        notes
    }
}

impl WorkspaceBackupReader {
    /// Reads the database shown by the view `id`, and adds its rows to the
    /// tree under the document at `place`.
    #[allow(clippy::too_many_arguments)]
    fn add_database(
        &mut self,
        export: &mut ExportFiles,
        index: &Index,
        id: &str,
        database_id: &str,
        place: usize,
        row_pages: &HashMap<String, (String, Option<String>)>,
        tree: &mut ImportedTree,
    ) {
        tree.documents[place].kind = ImportedKind::Database;
        self.database_documents
            .insert(database_id.to_string(), tree.documents[place].id);
        let views = views_of(index, id, database_id);
        let found = index
            .views
            .iter()
            .filter(|(_, view)| view.settings()["database_id"] == database_id)
            .map(|(view, _)| view)
            .chain(&views)
            .find_map(|view| {
                let path = format!("{}collab_jsons/databases/{view}.json", self.root);
                let file: DatabaseFile = serde_json::from_slice(&export.read(&path).ok()?).ok()?;
                (file.database_id == database_id).then_some(file)
            });
        let Some(mut file) = found else {
            return;
        };
        file.order_rows(&views);
        for row in &file.rows {
            let title = file.title_of(row);
            self.row_titles.insert(row.id.clone(), title.clone());
            let page = row_pages.get(&row.id);
            let child = tree.documents.len();
            tree.documents.push(ImportedDocument {
                id: DocumentId::new(),
                source_id: row.id.clone(),
                kind: ImportedKind::Page,
                title,
                children: Vec::new(),
                content_path: page.and_then(|page| page.1.clone()).unwrap_or_default(),
            });
            tree.documents[place].children.push(child);
            self.row_databases.insert(child, place);
            let meta = file.row_metas.get(&row.id).unwrap_or(&Value::Null);
            self.looks.insert(child, row_look(meta));
        }
        self.databases.insert(place, Database { file, views });
    }
}

/// The views of the database shown by `id`: a container's are its children,
/// in order; then come its other views, oldest first. The views made to show
/// it inside a page are left out.
fn views_of(index: &Index, id: &str, database_id: &str) -> Vec<String> {
    let belongs = |view: &View, settings: &Value| {
        view.layout != PAGE_LAYOUT
            && settings["database_id"] == database_id
            && settings["is_database_container"] != true
    };
    let mut views: Vec<String> = index.views[id]
        .children
        .iter()
        .filter(|child| {
            index
                .views
                .get(*child)
                .is_some_and(|view| belongs(view, &view.settings()))
        })
        .cloned()
        .collect();
    let mut others: Vec<(i64, &String)> = index
        .views
        .iter()
        .filter(|(other, view)| {
            let settings = view.settings();
            belongs(view, &settings) && settings["embedded"] != true && !views.contains(other)
        })
        .map(|(other, view)| (view.created_at, other))
        .collect();
    others.sort_unstable();
    views.extend(others.into_iter().map(|(_, other)| other.clone()));
    if views.is_empty() {
        views.push(id.to_string());
    }
    views
}

/// Which view stands for each database: its container, else a view of its
/// own, else a view shown inside a page.
fn representatives(index: &Index) -> HashMap<String, &str> {
    let mut chosen: HashMap<String, ((u8, i64), &str)> = HashMap::new();
    for (id, view) in &index.views {
        if view.layout == PAGE_LAYOUT || view.layout == CHAT_LAYOUT {
            continue;
        }
        let settings = view.settings();
        let Some(database) = settings["database_id"].as_str() else {
            continue;
        };
        let rank = if settings["is_database_container"] == true {
            0
        } else if settings["embedded"] == true {
            2
        } else {
            1
        };
        let found = ((rank, view.created_at), id.as_str());
        chosen
            .entry(database.to_string())
            .and_modify(|kept| *kept = (*kept).min(found))
            .or_insert(found);
    }
    chosen
        .into_iter()
        .map(|(database, (_, id))| (database, id))
        .collect()
}

/// The page of each row that has one: its id, and its file when the backup
/// holds it.
fn row_pages(
    index: &Index,
    export: &ExportFiles,
    root: &str,
) -> HashMap<String, (String, Option<String>)> {
    let folder = format!("{root}collab_jsons/databases/");
    index
        .views
        .iter()
        .filter_map(|(id, view)| {
            let row = view.settings()["row_document"]["source"]["row_id"]
                .as_str()?
                .to_string();
            let end = format!("/row_documents/{}.json", view.collab_object_id);
            let path = export
                .paths()
                .iter()
                .find(|path| path.starts_with(&folder) && path.ends_with(&end))
                .cloned();
            Some((row, (id.clone(), path)))
        })
        .collect()
}

/// The icon and cover of a row, as its database describes them.
fn row_look(meta: &Value) -> PageLook {
    let icon = meta["icon_url"]
        .as_str()
        .filter(|icon| !icon.is_empty() && !icon.contains('/'))
        .map(|icon| ImportedIcon::Emoji(icon.to_string()));
    let cover = meta["cover"]["data"]
        .as_str()
        .or_else(|| meta["cover"]["url"].as_str())
        .map(str::to_string);
    PageLook {
        icon,
        cover,
        colour_cover: false,
    }
}

/// The blocks of a row's checklists: each list's name, then its to-dos.
fn to_dos(lists: Vec<(String, Vec<(String, bool)>)>) -> Vec<ImportedBlock> {
    let mut blocks = Vec::new();
    for (name, items) in lists {
        blocks.push(ImportedBlock::Ready(Block::new(BlockKind::Paragraph, name)));
        for (item, checked) in items {
            let item = item.replace(['\n', '\r'], " ");
            blocks.push(ImportedBlock::Ready(Block::new(
                BlockKind::Todo { checked },
                item,
            )));
        }
    }
    blocks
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
