//! Resolving what a link names: a note or an attachment, by path, then by
//! name, then by alias.

use std::collections::HashMap;

use super::super::ExportFiles;
use super::{frontmatter, page_extension};
use crate::ids::DocumentId;

/// What a link leads to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Target {
    /// An imported page.
    Page(DocumentId),
    /// An attachment: its path in the export, and its path in the folder.
    File { export_path: String, path: String },
}

/// The files of a folder, as links name them. Names and paths are compared
/// without case.
#[derive(Default)]
pub(super) struct FolderIndex {
    /// The folder wrapping everything in the export, with its `/`.
    root: String,
    /// Every file, by its path in the folder (lowercase): that path as
    /// written.
    paths: HashMap<String, String>,
    /// Every file's path (lowercase), by its name (lowercase).
    names: HashMap<String, Vec<String>>,
    /// The page of each path (lowercase) that became one.
    pages: HashMap<String, DocumentId>,
    /// The other names notes give themselves (lowercase).
    aliases: HashMap<String, DocumentId>,
}

impl FolderIndex {
    /// The index of `files`, paths relative to `root`.
    pub fn new(root: &str, files: &[&str]) -> Self {
        let mut index = Self {
            root: root.to_string(),
            ..Self::default()
        };
        for &path in files {
            let lower = path.to_lowercase();
            let name = lower.rsplit('/').next().unwrap_or_default().to_string();
            index.names.entry(name).or_default().push(lower.clone());
            index.paths.insert(lower, path.to_string());
        }
        // The same choice between two files of one name on every run.
        for found in index.names.values_mut() {
            found.sort_by_key(|path| (path.len(), path.clone()));
        }
        index
    }

    /// Records that the file at `path` became the page `id`.
    pub fn add_page(&mut self, path: &str, id: DocumentId) {
        self.pages.insert(path.to_lowercase(), id);
    }

    /// The title of the page `id`: its file's name, for a mention written
    /// as text.
    pub fn title_of(&self, id: DocumentId) -> Option<String> {
        let (path, _) = self.pages.iter().find(|&(_, &page)| page == id)?;
        let written = self.paths.get(path).unwrap_or(path);
        let name = written.rsplit('/').next().unwrap_or(written);
        Some(match name.rsplit_once('.') {
            Some((stem, _)) => stem.to_string(),
            None => name.to_string(),
        })
    }

    /// A path of the export as a path in the folder.
    pub fn relative<'path>(&self, export_path: &'path str) -> &'path str {
        export_path.strip_prefix(&self.root).unwrap_or(export_path)
    }

    /// A path of the folder as a path in the export.
    pub fn export_path(&self, path: &str) -> String {
        format!("{}{path}", self.root)
    }

    /// The paths of the files that are attachments, not pages.
    pub fn attachments(&self) -> impl Iterator<Item = &String> {
        self.paths
            .values()
            .filter(|path| page_extension(path).is_none())
    }

    /// Reads every note's aliases. A note that can't be read has none.
    pub fn read_aliases(&mut self, export: &mut ExportFiles) {
        let mut notes: Vec<(String, DocumentId)> = self
            .pages
            .iter()
            .filter(|(path, _)| path.ends_with(".md"))
            .map(|(path, &id)| (path.clone(), id))
            .collect();
        notes.sort_by(|first, second| first.0.cmp(&second.0));
        for (path, id) in notes {
            let export_path = format!("{}{}", self.root, self.paths[&path]);
            let Ok(bytes) = export.read(&export_path) else {
                continue;
            };
            let text = String::from_utf8_lossy(&bytes);
            for alias in frontmatter::split(&text).0.aliases() {
                self.aliases.entry(alias.to_lowercase()).or_insert(id);
            }
        }
    }

    /// What `written` names, from the note at `from`: a path from the top
    /// or from the note's folder, else the closest file of that name, else
    /// an alias. `.md` may be left out.
    pub fn resolve(&self, written: &str, from: &str) -> Option<Target> {
        let wanted = written.trim().trim_start_matches('/').to_lowercase();
        if wanted.is_empty() {
            return None;
        }
        let folder = from.rsplit_once('/').map_or("", |(folder, _)| folder);
        let found = [wanted.clone(), format!("{wanted}.md")]
            .iter()
            .find_map(|candidate| self.find(candidate, &folder.to_lowercase()));
        match found {
            Some(path) => match self.pages.get(&path) {
                Some(&id) => Some(Target::Page(id)),
                None => {
                    let path = self.paths[&path].clone();
                    Some(Target::File {
                        export_path: format!("{}{path}", self.root),
                        path,
                    })
                }
            },
            None => self.aliases.get(&wanted).copied().map(Target::Page),
        }
    }

    /// The path (lowercase) of the file `candidate` names, from `folder`.
    fn find(&self, candidate: &str, folder: &str) -> Option<String> {
        let relative = normalized(&format!("{folder}/{candidate}"));
        if candidate.starts_with("./") || candidate.starts_with("../") {
            return self.paths.contains_key(&relative).then_some(relative);
        }
        if candidate.contains('/') {
            if self.paths.contains_key(candidate) {
                return Some(candidate.to_string());
            }
            if self.paths.contains_key(&relative) {
                return Some(relative);
            }
        }
        let name = candidate.rsplit('/').next()?;
        let ending = format!("/{candidate}");
        let matching: Vec<&String> = self
            .names
            .get(name)?
            .iter()
            .filter(|path| *path == candidate || path.ends_with(&ending))
            .collect();
        matching
            .iter()
            .find(|path| path.rsplit_once('/').map_or("", |(above, _)| above) == folder)
            .or_else(|| matching.first())
            .map(|path| (*path).clone())
    }
}

/// A path without its `.` and `..` parts.
fn normalized(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    parts.join("/")
}
