//! Where each exported document goes, and the relative links between the
//! files.
//!
//! Every document gets a **stem**: its path from the export's root,
//! without extension, made of cleaned-up titles (`Trip to Kyoto/Temples`).
//! Its file is the stem plus the format's extension (`.md` or `.html`; a
//! database also gets a `.csv`), and the documents it holds go into the
//! folder named like the stem:
//!
//! ```text
//! Trip to Kyoto.md
//! Trip to Kyoto/Temples.md
//! Books.md   Books.csv   Books/Dune.md
//! attachments/photo 3f2a9c1e.jpg
//! ```
//!
//! Paths use `/` (they are links first); the export turns them into file
//! system paths when it writes.

use std::collections::{HashMap, HashSet};

use crate::ids::{AssetId, DocumentId};
use crate::page::PageIcon;
use crate::workspace::{DocumentKind, Workspace};

/// The folder holding the images and files of an export.
pub(super) const ATTACHMENTS_FOLDER: &str = "attachments";

/// Names a document can't take at the root: the attachments folder, and
/// the HTML export's index page and style sheet.
const RESERVED_ROOT_NAMES: [&str; 3] = [ATTACHMENTS_FOLDER, "index", "style"];

/// The longest file name a title gives, in characters: long enough to
/// read, short enough for every file system once the folders add up.
const MAX_NAME_CHARACTERS: usize = 80;

/// One document of the export.
#[derive(Clone, Debug)]
pub(super) struct PlannedDocument {
    pub(super) id: DocumentId,
    /// Its title, as typed (may be empty).
    pub(super) title: String,
    /// Its icon.
    pub(super) icon: Option<PageIcon>,
    /// A page, a database or a whiteboard: the HTML index says which.
    pub(super) kind: DocumentKind,
    /// How deep in the export's tree (0: one of the documents asked for).
    pub(super) depth: usize,
    /// Its path without extension, from the export's root.
    pub(super) stem: String,
}

/// Every document of an export and its path, parents before children, and
/// the attachments' paths as they are given out.
#[derive(Debug)]
pub(super) struct ExportPlan {
    pub(super) documents: Vec<PlannedDocument>,
    position_of: HashMap<DocumentId, usize>,
    /// The lowercase names taken in each folder ("" for the root): file
    /// systems often ignore case, so `Notes` and `notes` would clash.
    taken_names: HashMap<String, HashSet<String>>,
    attachment_paths: HashMap<AssetId, String>,
}

impl ExportPlan {
    /// Plans the export of `roots` and everything they hold. Leaves out
    /// unknown documents, those in the Bin, and roots inside another root
    /// (they come with it). A database made in a page goes with the first
    /// page showing it, like a sub-page.
    pub(super) fn new(workspace: &Workspace, roots: &[DocumentId]) -> Self {
        let mut plan = Self {
            documents: Vec::new(),
            position_of: HashMap::new(),
            taken_names: HashMap::new(),
            attachment_paths: HashMap::new(),
        };
        for reserved in RESERVED_ROOT_NAMES {
            plan.taken_names
                .entry(String::new())
                .or_default()
                .insert(reserved.to_string());
        }
        let is_exportable = |document: DocumentId| {
            workspace.info(document).is_some() && !workspace.is_in_trash(document)
        };
        let root_set: HashSet<DocumentId> = roots.iter().copied().collect();
        // Depth first, so each document's children follow it.
        let mut pending: Vec<(DocumentId, usize, String)> = roots
            .iter()
            .rev()
            .copied()
            .filter(|&root| is_exportable(root))
            .filter(|&root| {
                !workspace
                    .ancestors(root)
                    .iter()
                    .any(|ancestor| root_set.contains(ancestor))
            })
            .map(|root| (root, 0, String::new()))
            .collect();
        while let Some((document, depth, folder)) = pending.pop() {
            if plan.position_of.contains_key(&document) {
                continue;
            }
            let Some(info) = workspace.info(document) else {
                continue;
            };
            let name = plan.take_name(&folder, &info.title);
            let stem = join(&folder, &name);
            plan.position_of.insert(document, plan.documents.len());
            plan.documents.push(PlannedDocument {
                id: document,
                title: info.title.clone(),
                icon: info.icon.clone(),
                kind: info.kind,
                depth,
                stem: stem.clone(),
            });
            let mut children: Vec<DocumentId> = info.children.clone();
            for view_block in &info.view_blocks {
                let made_here = workspace
                    .info(view_block.database)
                    .is_some_and(|database| database.made_in_a_page);
                if made_here && !children.contains(&view_block.database) {
                    children.push(view_block.database);
                }
            }
            for child in children.into_iter().rev() {
                if is_exportable(child) && !plan.position_of.contains_key(&child) {
                    pending.push((child, depth + 1, stem.clone()));
                }
            }
        }
        plan
    }

    /// The documents asked for (those at the top of the export's tree), in
    /// order.
    pub(super) fn root_ids(&self) -> Vec<DocumentId> {
        self.documents
            .iter()
            .filter(|document| document.depth == 0)
            .map(|document| document.id)
            .collect()
    }

    /// The planned document `document`, `None` if it isn't exported.
    pub(super) fn document(&self, document: DocumentId) -> Option<&PlannedDocument> {
        self.position_of
            .get(&document)
            .map(|&position| &self.documents[position])
    }

    /// Whether the attachment `asset` already has its path (and file).
    pub(super) fn has_attachment(&self, asset: AssetId) -> bool {
        self.attachment_paths.contains_key(&asset)
    }

    /// The path of the attachment `asset`, giving it one the first time:
    /// `attachments/<name>`, unique. `suggested_name` is a file's own name,
    /// or a name made up for an image.
    pub(super) fn attachment_path(&mut self, asset: AssetId, suggested_name: &str) -> String {
        if let Some(path) = self.attachment_paths.get(&asset) {
            return path.clone();
        }
        let (stem, extension) = match suggested_name.rsplit_once('.') {
            Some((stem, extension)) if !stem.is_empty() && !extension.is_empty() => {
                (stem, Some(clean_name(extension)))
            }
            _ => (suggested_name, None),
        };
        let taken = self
            .taken_names
            .entry(ATTACHMENTS_FOLDER.to_string())
            .or_default();
        let clean_stem = clean_name(stem);
        let full_name = |stem: &str| match &extension {
            Some(extension) => format!("{stem}.{extension}"),
            None => stem.to_string(),
        };
        let mut name = full_name(&clean_stem);
        let mut number = 2;
        while taken.contains(&name.to_lowercase()) {
            name = full_name(&format!("{clean_stem} {number}"));
            number += 1;
        }
        taken.insert(name.to_lowercase());
        let path = join(ATTACHMENTS_FOLDER, &name);
        self.attachment_paths.insert(asset, path.clone());
        path
    }

    /// A name for `title` in `folder`, not taken yet there, and takes it.
    fn take_name(&mut self, folder: &str, title: &str) -> String {
        let taken = self.taken_names.entry(folder.to_string()).or_default();
        let base = clean_name(title);
        let mut name = base.clone();
        let mut number = 2;
        while taken.contains(&name.to_lowercase()) {
            name = format!("{base} {number}");
            number += 1;
        }
        taken.insert(name.to_lowercase());
        name
    }
}

/// `folder/name`, or `name` at the root.
fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_string()
    } else {
        format!("{folder}/{name}")
    }
}

/// A title made into a file name that works on macOS and Linux (and opens
/// on Windows): no `/ \ : * ? " < > |` nor control characters (each
/// becomes a space), no spaces or dots at either end (a leading dot hides
/// the file), at most [`MAX_NAME_CHARACTERS`]; "Untitled" when nothing is
/// left.
pub(super) fn clean_name(title: &str) -> String {
    let replaced: String = title
        .chars()
        .map(|character| {
            if character.is_control() || "/\\:*?\"<>|".contains(character) {
                ' '
            } else {
                character
            }
        })
        .collect();
    let collapsed = replaced.split_whitespace().collect::<Vec<_>>().join(" ");
    let shortened: String = collapsed.chars().take(MAX_NAME_CHARACTERS).collect();
    let trimmed = shortened.trim_matches(|character: char| character == '.' || character == ' ');
    if trimmed.is_empty() {
        "Untitled".to_string()
    } else {
        trimmed.to_string()
    }
}

/// The link from the file at `from` to the file at `to` (both paths from
/// the export's root, with `/`): relative, with the characters links can't
/// hold percent-encoded (`Trip%20to%20Kyoto/Temples.md`). Letters of any
/// language stay as they are.
pub(super) fn relative_link(from: &str, to: &str) -> String {
    let from_folders: Vec<&str> = from.split('/').collect();
    let from_folders = &from_folders[..from_folders.len() - 1];
    let to_parts: Vec<&str> = to.split('/').collect();
    let shared = from_folders
        .iter()
        .zip(&to_parts)
        .take_while(|(from_part, to_part)| from_part == to_part)
        .count()
        // The file's own name is never a shared folder.
        .min(to_parts.len() - 1);
    let mut parts: Vec<String> = vec!["..".to_string(); from_folders.len() - shared];
    parts.extend(to_parts[shared..].iter().map(|part| encode_link_part(part)));
    parts.join("/")
}

/// One part of a link's path, with what would end or break the link
/// percent-encoded: spaces, `%`, `#`, `?`, brackets, quotes, `<`, `>`,
/// `&` and control characters.
fn encode_link_part(part: &str) -> String {
    let mut encoded = String::with_capacity(part.len());
    for character in part.chars() {
        if character.is_control() || " %#?()[]<>\"'&|\\^`{}".contains(character) {
            let mut bytes = [0; 4];
            for byte in character.encode_utf8(&mut bytes).bytes() {
                encoded.push_str(&format!("%{byte:02X}"));
            }
        } else {
            encoded.push(character);
        }
    }
    encoded
}

/// A link made by [`relative_link`], back to the path it points to, seen
/// from the folder of `from`: what a reader (or a test) follows.
#[cfg(test)]
pub(super) fn follow_link(from: &str, link: &str) -> String {
    let mut parts: Vec<String> = from.split('/').map(str::to_string).collect();
    parts.pop();
    for part in link.split('/') {
        if part == ".." {
            parts.pop();
        } else {
            parts.push(decode_link_part(part));
        }
    }
    parts.join("/")
}

/// Undoes [`encode_link_part`].
#[cfg(test)]
fn decode_link_part(part: &str) -> String {
    let bytes = part.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && let Some(byte) = part
                .get(index + 1..index + 3)
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            decoded.push(byte);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).expect("links encode whole characters")
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn titles_become_names_files_can_have() {
        assert_eq!(clean_name("Trip to Kyoto"), "Trip to Kyoto");
        assert_eq!(clean_name("a/b: c?"), "a b c");
        assert_eq!(clean_name("  .hidden.  "), "hidden");
        assert_eq!(clean_name(""), "Untitled");
        assert_eq!(clean_name("///"), "Untitled");
        assert_eq!(clean_name("Été 🌞"), "Été 🌞");
        assert_eq!(
            clean_name(&"x".repeat(200)).chars().count(),
            MAX_NAME_CHARACTERS
        );
    }

    #[test]
    fn links_are_relative() {
        assert_eq!(
            relative_link("Trip.md", "Trip/Temples.md"),
            "Trip/Temples.md"
        );
        assert_eq!(relative_link("Trip/Temples.md", "Trip.md"), "../Trip.md");
        assert_eq!(
            relative_link("Trip/Temples.md", "attachments/photo.jpg"),
            "../attachments/photo.jpg"
        );
        assert_eq!(relative_link("Trip/A.md", "Trip/B.md"), "B.md");
        assert_eq!(
            relative_link("Notes.md", "Trip to Kyoto.md"),
            "Trip%20to%20Kyoto.md"
        );
        assert_eq!(relative_link("A/B/C.md", "A.md"), "../../A.md");
        assert_eq!(relative_link("A.md", "A.md"), "A.md");
    }

    #[test]
    fn same_names_in_a_folder_are_numbered_ignoring_case() {
        let mut plan = ExportPlan::new(&Workspace::new(), &[]);
        assert_eq!(plan.take_name("", "Notes"), "Notes");
        assert_eq!(plan.take_name("", "notes"), "notes 2");
        assert_eq!(plan.take_name("", "Notes"), "Notes 3");
        assert_eq!(plan.take_name("Trip", "Notes"), "Notes");
        assert_eq!(plan.take_name("", "Attachments"), "Attachments 2");
        assert_eq!(plan.take_name("", "index"), "index 2");
    }

    #[test]
    fn attachments_keep_their_extension_and_get_one_path_each() {
        let mut plan = ExportPlan::new(&Workspace::new(), &[]);
        let first = AssetId::new();
        let second = AssetId::new();
        assert_eq!(
            plan.attachment_path(first, "report.pdf"),
            "attachments/report.pdf"
        );
        assert_eq!(
            plan.attachment_path(first, "report.pdf"),
            "attachments/report.pdf"
        );
        assert_eq!(
            plan.attachment_path(second, "Report.pdf"),
            "attachments/Report 2.pdf"
        );
        assert_eq!(
            plan.attachment_path(AssetId::new(), ".profile"),
            "attachments/profile"
        );
    }

    #[test]
    fn the_tree_goes_into_folders_and_the_bin_stays_out() {
        let mut workspace = Workspace::new();
        let trip = workspace.create_page("Trip");
        // Each goes below the block given (the first replaces the empty
        // paragraph of a new page).
        let temples = workspace.create_sub_page(trip, 1, "Temples").unwrap();
        let food = workspace.create_sub_page(trip, 1, "Food").unwrap();
        let binned = workspace.create_sub_page(trip, 2, "Binned").unwrap();
        workspace.delete_page(binned);
        let other = workspace.create_page("Other");
        let plan = ExportPlan::new(&workspace, &[temples, trip]);
        let stems: Vec<&str> = plan.documents.iter().map(|doc| doc.stem.as_str()).collect();
        assert_eq!(stems, ["Trip", "Trip/Temples", "Trip/Food"]);
        assert!(plan.document(other).is_none());
        assert_eq!(plan.document(food).unwrap().depth, 1);
    }

    proptest! {
        /// Whatever the titles, a link from any file to any other leads
        /// back to it.
        #[test]
        fn a_link_leads_to_its_file(
            from in prop::collection::vec("[a-zé][a-zé %#()?.]{0,5}", 1..4),
            to in prop::collection::vec("[a-zé][a-zé %#()?.]{0,5}", 1..4),
        ) {
            let from = from.join("/");
            let to = to.join("/");
            prop_assert_eq!(follow_link(&from, &relative_link(&from, &to)), to);
        }

        /// A cleaned name is never empty, has no separator, and doesn't
        /// start with a dot.
        #[test]
        fn a_cleaned_name_is_a_plain_file_name(title in any::<String>()) {
            let name = clean_name(&title);
            prop_assert!(!name.is_empty());
            prop_assert!(!name.contains('/') && !name.contains('\\'));
            prop_assert!(!name.starts_with('.') && !name.starts_with(' '));
            prop_assert!(!name.ends_with('.') && !name.ends_with(' '));
        }
    }
}
