//! The reader of an object bundle: a `.zip` holding one JSON file per
//! object, listed by `index.json` ([`ImportReader`] for it).
//!
//! - `index.json` gives the format's version and the files the objects use
//!   (`manifest.files`);
//! - every other `.json` file is an object: a page (whatever its type), or a
//!   type, a template, a member or a file's description.
//!
//! Objects have no tree. Pages, notes, collections and queries come as pages
//! at the top level; the objects of any other type are the rows of a database
//! named after it.
//!
//! A list of objects shown in a page becomes a view block of its database,
//! with the block's own views. A list that holds a collection becomes the
//! mentions of its objects, and a query becomes the view of the type it asks
//! for.
//!
//! `blocks` reads the blocks of a page, `markup` their text, `database` the
//! types and properties and `views` their views.
//!
//! The export must be filled with
//! [`ExportFiles::keeping_inner_archives`], so that archives among the
//! files stay attachments.

mod blocks;
mod database;
mod markup;
mod views;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{Map, Value};

use self::blocks::PageReading;
use self::database::{Dictionary, Surroundings};
use self::markup::text_of;
use super::{
    ExportFiles, ImportError, ImportReader, ImportedCover, ImportedDatabase, ImportedDocument,
    ImportedIcon, ImportedKind, ImportedPage, ImportedTree,
};
use crate::ids::DocumentId;

/// The file describing the bundle, at its root.
const INDEX_FILE: &str = "index.json";
/// The version of the format this reader knows.
const FORMAT_VERSION: &str = "2.0";
/// How many characters of its text title a page that has none.
const TITLE_LENGTH: usize = 60;

/// Reads an object bundle.
#[derive(Default)]
pub(crate) struct ObjectBundleReader {
    /// The path in the export of each file's content, by the file's id.
    files: HashMap<String, String>,
    dictionary: Dictionary,
    /// The name of every object, by id.
    names: HashMap<String, String>,
    /// The databases, by their place in the tree.
    databases: HashMap<usize, Type>,
    /// The databases read, by their place in the tree: the pages showing
    /// them need their columns.
    read: HashMap<usize, ImportedDatabase>,
    /// What each collection and query lists, by its id.
    lists: HashMap<String, List>,
    archived_left_out: usize,
    templates_left_out: usize,
    /// Whether a page that isn't a row has properties.
    has_page_properties: bool,
}

/// A type of object, read as a database.
#[derive(Default)]
struct Type {
    name: String,
    /// The path of its description in the export, empty without one.
    path: String,
    /// The properties it lists.
    definitions: Vec<Value>,
    /// Its objects, by their place in the tree.
    rows: Vec<usize>,
}

/// What a collection or a query shows.
enum List {
    /// These objects, in order.
    Collection(Vec<String>),
    /// The objects of one type, given by its id.
    Query(String),
}

impl List {
    fn of(object: &Value) -> Option<List> {
        if let Some(items) = object["collection_items"].as_array() {
            let items = items.iter().map(|item| text_of(item).to_string());
            return Some(List::Collection(items.collect()));
        }
        match object["query_source"]["types"].as_array()?.as_slice() {
            [one] if object["query_source"]["properties"].is_null() => {
                Some(List::Query(text_of(one).to_string()))
            }
            _ => None,
        }
    }
}

/// The types whose objects stay pages: their key and name.
const PAGE_TYPES: [(&str, &str); 4] = [
    ("page", "Page"),
    ("note", "Note"),
    ("collection", "Collection"),
    ("set", "Query"),
];

impl ImportReader for ObjectBundleReader {
    fn read_tree(&mut self, export: &mut ExportFiles) -> Result<ImportedTree, ImportError> {
        let (root, index) = find_index(export)?;
        if index["formatVersion"] != FORMAT_VERSION {
            return Err(ImportError::UnsupportedVersion {
                version: text_of(&index["formatVersion"]).to_string(),
            });
        }
        let manifest = &index["manifest"];
        for (id, path) in manifest["files"].as_object().into_iter().flatten() {
            let path = format!("{root}{}", text_of(path));
            if export.contains(&path) {
                self.files.insert(id.clone(), path);
            }
        }
        // Not objects, whatever their name: attachments can be JSON too.
        let mut others: HashSet<String> = self.files.values().cloned().collect();
        others.insert(format!("{root}{INDEX_FILE}"));
        let dictionary = manifest["properties"].as_str().unwrap_or("properties.json");
        let dictionary = format!("{root}{dictionary}");
        if export.contains(&dictionary)
            && let Ok(written) = serde_json::from_slice::<Value>(&export.read(&dictionary)?)
        {
            self.dictionary = Dictionary::new(&written);
        }
        others.insert(dictionary);

        let paths: Vec<String> = export
            .paths()
            .iter()
            .filter(|path| path.starts_with(&root) && path.ends_with(".json"))
            .filter(|path| !others.contains(*path))
            .cloned()
            .collect();

        // Each page with what orders it: its date of creation and title.
        let mut pages = Vec::new();
        // The descriptions of the types, by key.
        let mut types: HashMap<String, Type> = HashMap::new();
        let mut seen = HashSet::new();
        for path in paths {
            let Ok(object) = serde_json::from_slice::<Value>(&export.read(&path)?) else {
                continue;
            };
            let id = text_of(&object["id"]);
            let name = text_of(&object["properties"]["Name"]);
            if !name.is_empty() {
                self.names.insert(id.to_string(), name.to_string());
            }
            if object["kind"] == "object_type" {
                let definitions = &object["type_settings"]["property_definitions"];
                let described = Type {
                    name: name.to_string(),
                    path: path.clone(),
                    definitions: definitions.as_array().cloned().unwrap_or_default(),
                    rows: Vec::new(),
                };
                types.insert(text_of(&object["internal_key"]).to_string(), described);
            }
            // An object without a `kind` is a page.
            if !matches!(text_of(&object["kind"]), "" | "page" | "profile_page") {
                if object["kind"] == "template" {
                    self.templates_left_out += 1;
                }
                continue;
            }
            if id.is_empty() || !seen.insert(id.to_string()) {
                continue;
            }
            let properties = &object["properties"];
            if properties["Archived"] == true {
                self.archived_left_out += 1;
                continue;
            }
            let kind = text_of(&object["type"]).to_string();
            let key = match text_of(&object["type_internal_key"]) {
                "" => kind.clone(),
                key => key.to_string(),
            };
            let stays_page = kind.is_empty()
                || PAGE_TYPES
                    .iter()
                    .any(|&(page_key, page_name)| key == page_key || kind == page_name);
            if stays_page {
                self.has_page_properties |=
                    properties
                        .as_object()
                        .into_iter()
                        .flatten()
                        .any(|(name, value)| {
                            !self.dictionary.is_system(name) && !database::is_empty(value)
                        });
            }
            if let Some(list) = List::of(&object) {
                self.lists.insert(id.to_string(), list);
            }
            let row_of = (!stays_page).then_some((key, kind));
            let created = text_of(&properties["Creation date"]).to_string();
            let title = title_of(&object);
            pages.push((created, title, id.to_string(), path, row_of));
        }
        if pages.is_empty() {
            return Err(ImportError::NothingToImport);
        }
        pages.sort();

        let mut tree = ImportedTree::default();
        // The databases, by type key.
        let mut used: BTreeMap<String, Type> = BTreeMap::new();
        for (_, title, source_id, content_path, row_of) in pages {
            let place = tree.documents.len();
            match row_of {
                None => tree.top_level.push(place),
                Some((key, name)) => used
                    .entry(key.clone())
                    .or_insert_with(|| {
                        types.remove(&key).unwrap_or(Type {
                            name,
                            ..Type::default()
                        })
                    })
                    .rows
                    .push(place),
            }
            tree.documents.push(ImportedDocument {
                id: DocumentId::new(),
                source_id,
                kind: ImportedKind::Page,
                title,
                children: Vec::new(),
                content_path,
            });
        }
        let mut used: Vec<(String, Type)> = used.into_iter().collect();
        used.sort_by(|(_, one), (_, other)| one.name.cmp(&other.name));
        for (key, described) in used {
            let place = tree.documents.len();
            tree.top_level.push(place);
            tree.documents.push(ImportedDocument {
                id: DocumentId::new(),
                source_id: format!("type-{key}"),
                kind: ImportedKind::Database,
                title: described.name.clone(),
                children: described.rows.clone(),
                content_path: described.path.clone(),
            });
            self.databases.insert(place, described);
        }
        Ok(tree)
    }

    fn read_database(
        &mut self,
        export: &mut ExportFiles,
        tree: &ImportedTree,
        database: usize,
    ) -> ImportedDatabase {
        let described = &self.databases[&database];
        let rows: Vec<(usize, Map<String, Value>)> = described
            .rows
            .iter()
            .map(|&row| {
                // An object that can't be read is reported with its page.
                let properties = export
                    .read(&tree.documents[row].content_path)
                    .ok()
                    .and_then(|content| serde_json::from_slice::<Value>(&content).ok())
                    .and_then(|object| object["properties"].as_object().cloned())
                    .unwrap_or_default();
                (row, properties)
            })
            .collect();
        // The views of the type's own listing.
        let listing = export
            .read(&described.path)
            .ok()
            .and_then(|content| serde_json::from_slice::<Value>(&content).ok());
        let blocks = listing.as_ref().and_then(|l| l["blocks"].as_array());
        let block = blocks
            .into_iter()
            .flatten()
            .find(|block| block["type"] == "dataview");
        let listed: HashSet<&str> = block
            .and_then(|block| block["views"].as_array())
            .into_iter()
            .flatten()
            .filter_map(|view| view["columns"].as_array())
            .flatten()
            .filter(|column| column["hidden"] != true)
            .map(|column| text_of(&column["property"]))
            .collect();
        let around = Surroundings {
            export,
            dictionary: &self.dictionary,
            names: &self.names,
            files: &self.files,
        };
        let mut read = database::read(&described.definitions, &listed, &rows, &around);
        if let Some(block) = block {
            let mut notes = std::mem::take(&mut read.notes);
            read.views = views::read(&block["views"], &read, &mut notes);
            read.notes = notes;
        }
        self.read.insert(database, read.clone());
        read
    }

    fn read_page(
        &mut self,
        export: &mut ExportFiles,
        tree: &ImportedTree,
        document: usize,
    ) -> Result<ImportedPage, ImportError> {
        let imported = &tree.documents[document];
        let content = export.read(&imported.content_path)?;
        let object: Value =
            serde_json::from_slice(&content).map_err(|_| ImportError::UnreadableFile {
                path: imported.content_path.clone(),
            })?;
        // A database has no blocks: its listing was read with it.
        let blocks = match imported.kind {
            ImportedKind::Database => &[][..],
            _ => object["blocks"].as_array().map_or(&[][..], Vec::as_slice),
        };
        let mut reading = PageReading {
            databases: &self.read,
            lists: &self.lists,
            page: &object,
            export,
            tree,
            files: &self.files,
            blocks: Vec::new(),
            notes: Vec::new(),
        };
        reading.read(blocks);
        // A collection or a query without a list block still shows what it
        // holds.
        let lists_something = blocks.iter().any(|block| block["type"] == "dataview");
        let holds =
            object.get("collection_items").is_some() || object.get("query_source").is_some();
        if holds && !lists_something && imported.kind == ImportedKind::Page {
            reading.read_list(&Value::Null, 0);
        }

        let icon = match text_of(&object["icon"]["format"]) {
            "emoji" => Some(ImportedIcon::Emoji(
                text_of(&object["icon"]["emoji"]).to_string(),
            )),
            "icon" => Some(ImportedIcon::Symbol(
                text_of(&object["icon"]["name"]).to_string(),
            )),
            "" => None,
            _ => {
                reading.note_page("an icon made of an image or a colour was left out");
                None
            }
        };
        let cover = self
            .files
            .get(text_of(&object["cover"]["file"]))
            .filter(|path| reading.export.contains(path))
            .cloned()
            .map(ImportedCover::centered);
        if cover.is_none() && !object["cover"].is_null() {
            reading.note_page("a cover that isn't an image of the export was left out");
        }
        Ok(ImportedPage {
            title: imported.title.clone(),
            icon,
            cover,
            blocks: reading.blocks,
            notes: reading.notes,
        })
    }

    fn closing_notes(&self, _tree: &ImportedTree) -> Vec<String> {
        let mut notes = Vec::new();
        if self.has_page_properties {
            notes.push("properties of pages and notes weren't imported".into());
        }
        if self.templates_left_out > 0 {
            notes.push(format!(
                "templates weren't imported: {}",
                self.templates_left_out
            ));
        }
        if self.archived_left_out > 0 {
            notes.push(format!(
                "objects in the bin weren't imported: {}",
                self.archived_left_out
            ));
        }
        notes
    }
}

/// The folder of the export holding the bundle (with its `/`, usually
/// empty) and its index.
fn find_index(export: &mut ExportFiles) -> Result<(String, Value), ImportError> {
    let candidates: Vec<String> = export
        .paths()
        .iter()
        .filter(|path| !path.starts_with("__MACOSX/"))
        .filter(|path| *path == INDEX_FILE || path.ends_with(&format!("/{INDEX_FILE}")))
        .cloned()
        .collect();
    for path in candidates {
        let Ok(index) = serde_json::from_slice::<Value>(&export.read(&path)?) else {
            continue;
        };
        if index["formatVersion"].is_string() {
            let root = path[..path.len() - INDEX_FILE.len()].to_string();
            return Ok((root, index));
        }
    }
    Err(ImportError::NothingToImport)
}

/// An object's name, or the start of its text when it has none.
fn title_of(object: &Value) -> String {
    let name = text_of(&object["properties"]["Name"]).trim();
    if !name.is_empty() {
        return name.replace(['\n', '\r'], " ");
    }
    let tree = ImportedTree::default();
    object["blocks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| block["type"] != "code" && block["type"] != "embed")
        .map(|block| markup::parse(text_of(&block["text"]), &tree).text)
        .find(|text| !text.trim().is_empty())
        .map(|text| {
            let line = text.trim().lines().next().unwrap_or_default();
            line.chars().take(TITLE_LENGTH).collect()
        })
        .unwrap_or_default()
}
