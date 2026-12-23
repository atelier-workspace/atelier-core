//! Importing an Atelier file (ADR 0091 in the docs repository): documents
//! exported by Atelier, exactly as it saves them.
//!
//! Unlike the other imports, nothing is converted. The work, a little at
//! a time, copies the images and files and reads the documents; at the
//! end ([`AtelierFileImport::add_to`]) every document gets a new id, and
//! every place naming a document or an asset of the file is rewritten:
//!
//! - a document of the file: its new id;
//! - a document outside the file that this workspace holds (a file
//!   imported back where it came from): kept;
//! - any other: a mention, a whiteboard preview or a link card goes, as
//!   for a document deleted for good; a sub-page block, a row or a card of
//!   a document left out of the file goes too (it was in the Bin).
//!
//! Block, element, scene, property, view and option ids stay: they only
//! mean something inside their own document, and the documents' ids that
//! go with them change.

use std::collections::HashMap;

use crate::block::{BlockKind, TextStyle};
use crate::ids::{AssetId, DocumentId};
use crate::import::{ExportFiles, ImportError};
use crate::page::{Page, PageCover};
use crate::storage::{
    FORMAT_NAME, FormatVersions, MANIFEST_PATH, Manifest, ManifestKind, asset_path, decode_page,
    decode_property_values, decode_strokes, decode_whiteboard, document_path,
};
use crate::whiteboard::{ElementKind, Strokes, Whiteboard};

use super::importing::{ImportReport, add_report_page, place_under_destination};
use super::{ImageKind, Workspace};

/// An Atelier file being imported.
pub(super) struct AtelierFileImport {
    manifest: Manifest,
    /// The assets still to copy, then the documents still to read (indices
    /// in the manifest), taken from the end.
    assets_to_copy: Vec<usize>,
    documents_to_read: Vec<usize>,
    /// The new id of each asset copied.
    new_assets: HashMap<AssetId, AssetId>,
    /// The documents read, with the ids of the file, in the file's order.
    read: Vec<ReadDocument>,
    /// The documents that couldn't be read, and the assets that couldn't
    /// be copied.
    unreadable_documents: usize,
    unreadable_assets: usize,
}

/// A document of the file, read.
enum ReadDocument {
    Page(Page),
    Whiteboard(Whiteboard),
}

impl ReadDocument {
    fn id(&self) -> DocumentId {
        match self {
            ReadDocument::Page(page) => page.id,
            ReadDocument::Whiteboard(board) => board.id,
        }
    }
}

impl AtelierFileImport {
    /// Whether `export` is an Atelier file: it has a manifest saying so.
    pub(super) fn is_atelier_file(export: &mut ExportFiles) -> bool {
        export.contains(MANIFEST_PATH)
            && export
                .read(MANIFEST_PATH)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                .is_some_and(|manifest| manifest["format"] == FORMAT_NAME)
    }

    /// Reads the manifest of the Atelier file `export`. Refused when it
    /// can't be read, when its formats aren't this version's, or when it
    /// holds no document.
    pub(super) fn new(export: &mut ExportFiles) -> Result<Self, ImportError> {
        let unreadable = || ImportError::UnreadableFile {
            path: MANIFEST_PATH.to_string(),
        };
        let bytes = export.read(MANIFEST_PATH).map_err(|_| unreadable())?;
        let manifest: Manifest = serde_json::from_slice(&bytes).map_err(|_| unreadable())?;
        check_versions(&manifest)?;
        if manifest.documents.is_empty() {
            return Err(ImportError::NothingToImport);
        }
        Ok(Self {
            assets_to_copy: (0..manifest.assets.len()).rev().collect(),
            documents_to_read: (0..manifest.documents.len()).rev().collect(),
            manifest,
            new_assets: HashMap::new(),
            read: Vec::new(),
            unreadable_documents: 0,
            unreadable_assets: 0,
        })
    }

    /// The pieces of work: each asset to copy, each document to read.
    pub(super) fn total_work(&self) -> usize {
        self.manifest.assets.len() + self.manifest.documents.len()
    }

    /// Does one piece of work. Returns `false` once there is none left.
    pub(super) fn work_once(
        &mut self,
        workspace: &mut Workspace,
        export: &mut ExportFiles,
    ) -> bool {
        if let Some(index) = self.assets_to_copy.pop() {
            self.copy_asset(workspace, export, index);
            true
        } else if let Some(index) = self.documents_to_read.pop() {
            self.read_document(export, index);
            true
        } else {
            false
        }
    }

    /// Whether everything is copied and read.
    pub(super) fn is_done(&self) -> bool {
        self.assets_to_copy.is_empty() && self.documents_to_read.is_empty()
    }

    /// Saves an image or file of the file as a new asset of the workspace.
    fn copy_asset(&mut self, workspace: &mut Workspace, export: &mut ExportFiles, index: usize) {
        let asset = &self.manifest.assets[index];
        let copied = export.read(&asset_path(asset.id)).ok().and_then(|bytes| {
            if ImageKind::of(&bytes).is_some() {
                workspace.save_image_now(bytes).ok()
            } else {
                workspace.save_file_now(bytes).ok()
            }
        });
        match copied {
            Some(new_id) => {
                self.new_assets.insert(asset.id, new_id);
            }
            None => self.unreadable_assets += 1,
        }
    }

    /// Reads one document of the file, with the ids of the file.
    fn read_document(&mut self, export: &mut ExportFiles, index: usize) {
        let document = &self.manifest.documents[index];
        let id = document.id;
        let read = match document.kind {
            ManifestKind::Page | ManifestKind::Database => {
                read_page(export, id).map(ReadDocument::Page)
            }
            ManifestKind::Whiteboard => read_whiteboard(export, id).map(ReadDocument::Whiteboard),
        };
        match read {
            Some(read) if read.id() == id => self.read.push(read),
            _ => self.unreadable_documents += 1,
        }
    }

    /// Adds every document read to the workspace with new ids, at
    /// `destination` (the top level when `None`), and returns the report.
    /// `notes` are what the import already has to say.
    pub(super) fn add_to(
        self,
        workspace: &mut Workspace,
        destination: Option<DocumentId>,
        notes: Vec<String>,
    ) -> ImportReport {
        let mut report = ImportReport {
            created: Vec::new(),
            pages: Vec::new(),
            notes,
            report_page: None,
            web_covers: Vec::new(),
        };
        let new_documents: HashMap<DocumentId, DocumentId> = self
            .read
            .iter()
            .map(|document| (document.id(), DocumentId::new()))
            .collect();
        let rewrite = IdRewrite {
            new_documents: &new_documents,
            new_assets: &self.new_assets,
            workspace,
        };
        let parents: HashMap<DocumentId, Option<DocumentId>> = self
            .manifest
            .documents
            .iter()
            .map(|document| (document.id, document.parent))
            .collect();
        let mut removed_links = 0;
        let mut rewritten = Vec::new();
        for document in self.read {
            let old_id = document.id();
            let old_parent = parents.get(&old_id).copied().flatten();
            let rewritten_document = match document {
                ReadDocument::Page(mut page) => {
                    removed_links += rewrite.page(&mut page);
                    ReadDocument::Page(page)
                }
                ReadDocument::Whiteboard(mut board) => {
                    removed_links += rewrite.whiteboard(&mut board);
                    ReadDocument::Whiteboard(board)
                }
            };
            rewritten.push((rewritten_document, old_parent));
        }

        workspace.remember_root_documents_before_change();
        let mut under_destination = Vec::new();
        for (document, old_parent) in rewritten {
            let parent_in_file = old_parent.and_then(|parent| new_documents.get(&parent).copied());
            let made_in_a_page = matches!(
                &document,
                ReadDocument::Page(page) if page.database.as_ref().is_some_and(|database| database.is_made_in_a_page())
            );
            let parent = match parent_in_file {
                Some(parent) => Some(parent),
                // Listed through the pages showing it, at the top level.
                None if made_in_a_page => None,
                None => destination,
            };
            let id = document.id();
            workspace.remember_before_change(id);
            if parent.is_none() {
                workspace.root_documents.push(id);
                workspace.root_order_changed = true;
            } else if parent_in_file.is_none() {
                under_destination.push(id);
            }
            match document {
                ReadDocument::Page(mut page) => {
                    page.parent = parent;
                    page.trashed_at = None;
                    workspace.add_loaded_page(page);
                }
                ReadDocument::Whiteboard(mut board) => {
                    board.parent = parent;
                    board.trashed_at = None;
                    workspace.add_loaded_whiteboard(board);
                }
            }
            report.created.push(id);
        }
        if let Some(destination) = destination {
            place_under_destination(workspace, destination, &under_destination);
        }
        if self.unreadable_documents > 0 {
            report.notes.push(match self.unreadable_documents {
                1 => "1 document of the file couldn't be read and was left out".to_string(),
                count => {
                    format!("{count} documents of the file couldn't be read and were left out")
                }
            });
        }
        if self.unreadable_assets > 0 {
            report.notes.push(match self.unreadable_assets {
                1 => "1 image or file of the file couldn't be read".to_string(),
                count => format!("{count} images or files of the file couldn't be read"),
            });
        }
        if removed_links > 0 {
            report.notes.push(match removed_links {
                1 => "1 link to a document that isn't in this workspace was removed".to_string(),
                count => {
                    format!("{count} links to documents that aren't in this workspace were removed")
                }
            });
        }
        add_report_page(workspace, &mut report, destination);
        report
    }
}

/// Refuses a file one of whose saved formats this version can't read: older
/// than Atelier 0.1.0's ([`FormatVersions::OLDEST_READ`]), or newer than
/// this version's.
fn check_versions(manifest: &Manifest) -> Result<(), ImportError> {
    if manifest.format != FORMAT_NAME {
        return Err(ImportError::UnsupportedVersion {
            version: manifest.format.clone(),
        });
    }
    let in_order = |versions: FormatVersions| {
        [
            versions.page,
            versions.whiteboard,
            versions.property_values,
            versions.strokes,
        ]
    };
    let in_file = in_order(manifest.versions);
    let is_past = |limits: FormatVersions, past: fn(&u16, &u16) -> bool| {
        in_file
            .iter()
            .zip(&in_order(limits))
            .any(|(version, limit)| past(version, limit))
    };
    let written_by = manifest.written_by.clone();
    if is_past(FormatVersions::CURRENT, u16::gt) {
        Err(ImportError::NewerAtelierFile { written_by })
    } else if is_past(FormatVersions::OLDEST_READ, u16::lt) {
        Err(ImportError::OlderAtelierFile { written_by })
    } else {
        Ok(())
    }
}

/// A page or database of the file, with its property values.
fn read_page(export: &mut ExportFiles, id: DocumentId) -> Option<Page> {
    let bytes = export.read(&document_path(id, "page")).ok()?;
    let mut page = decode_page(&bytes).ok()?;
    let values = export.read(&document_path(id, "values")).ok()?;
    page.properties = decode_property_values(&values).ok()?;
    page.validate().ok()?;
    Some(page)
}

/// A whiteboard of the file, with its strokes.
fn read_whiteboard(export: &mut ExportFiles, id: DocumentId) -> Option<Whiteboard> {
    let strokes = export.read(&document_path(id, "strokes")).ok()?;
    let strokes = Strokes::from_strokes(decode_strokes(&strokes).ok()?);
    let bytes = export.read(&document_path(id, "board")).ok()?;
    decode_whiteboard(&bytes, strokes).ok()
}

/// How the ids of the file become the workspace's.
struct IdRewrite<'import> {
    new_documents: &'import HashMap<DocumentId, DocumentId>,
    new_assets: &'import HashMap<AssetId, AssetId>,
    workspace: &'import Workspace,
}

/// What a link to a document becomes.
enum LinkTarget {
    /// A document of the file: its new id.
    InFile(DocumentId),
    /// A document of this workspace, outside the file: kept.
    Kept,
    /// Neither: the link goes.
    Gone,
}

impl IdRewrite<'_> {
    fn target(&self, document: DocumentId) -> LinkTarget {
        match self.new_documents.get(&document) {
            Some(&new_id) => LinkTarget::InFile(new_id),
            None if self.workspace.info(document).is_some() => LinkTarget::Kept,
            None => LinkTarget::Gone,
        }
    }

    fn asset(&self, asset: &mut AssetId) {
        if let Some(&new_id) = self.new_assets.get(asset) {
            *asset = new_id;
        }
    }

    /// Rewrites a page of the file. Returns how many links it lost.
    fn page(&self, page: &mut Page) -> usize {
        page.id = self.new_documents[&page.id];
        // First, with the ids of the file: what goes.
        let gone: Vec<DocumentId> = page
            .mentioned_pages()
            .into_iter()
            .filter(|&document| matches!(self.target(document), LinkTarget::Gone))
            .collect();
        page.remove_mentions_of(&gone);
        let left_out_sub_pages: Vec<DocumentId> = page
            .blocks
            .iter()
            .filter_map(|block| match block.kind {
                BlockKind::Page { page } if !self.new_documents.contains_key(&page) => Some(page),
                _ => None,
            })
            .collect();
        for sub_page in &left_out_sub_pages {
            page.remove_page_block(*sub_page);
        }
        // Then the new ids.
        for block in &mut page.blocks {
            match &mut block.kind {
                BlockKind::Page { page } => self.document(page),
                BlockKind::DatabaseView { database, .. } => self.document(database),
                BlockKind::WhiteboardEmbed { whiteboard, .. } => self.document(whiteboard),
                BlockKind::Image { image } => self.asset(image),
                BlockKind::File { file, .. } => self.asset(file),
                BlockKind::LinkedImage { preview, full } => {
                    for copy in [preview, full].into_iter().flatten() {
                        self.asset(copy);
                    }
                }
                _ => {}
            }
            for mark in &mut block.marks {
                match &mut mark.style {
                    TextStyle::Mention { page } => self.document(page),
                    TextStyle::Scene { whiteboard, .. } => self.document(whiteboard),
                    _ => {}
                }
            }
        }
        if let Some(PageCover::Image { image, .. }) = &mut page.cover {
            self.asset(image);
        }
        if let Some(database) = &mut page.database {
            // A row left out of the file was in the Bin.
            database
                .source_mut()
                .rewrite_rows(|row| self.new_documents.get(&row).copied());
        }
        gone.len()
    }

    /// Rewrites a whiteboard of the file. Returns how many links it lost.
    fn whiteboard(&self, board: &mut Whiteboard) -> usize {
        board.id = self.new_documents[&board.id];
        let gone: Vec<DocumentId> = board
            .linked_documents()
            .into_iter()
            .filter(|&document| matches!(self.target(document), LinkTarget::Gone))
            .collect();
        board.remove_links_to(&gone);
        let left_out_cards: Vec<DocumentId> = board
            .elements
            .iter()
            .filter_map(|element| element.document())
            .filter(|document| !self.new_documents.contains_key(document))
            .collect();
        board.remove_document_cards(&left_out_cards);
        for element in &mut board.elements {
            match &mut element.kind {
                ElementKind::Document(card) | ElementKind::Link(card) => {
                    self.document(&mut card.document);
                }
                ElementKind::Image { image } => self.asset(image),
                ElementKind::File { file, .. } => self.asset(file),
                _ => {}
            }
        }
        gone.len()
    }

    /// A link to a document: its new id when it is in the file.
    fn document(&self, document: &mut DocumentId) {
        if let LinkTarget::InFile(new_id) = self.target(*document) {
            *document = new_id;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest_with(versions: FormatVersions) -> Manifest {
        Manifest {
            format: FORMAT_NAME.to_string(),
            written_by: "0.0.9".to_string(),
            versions,
            roots: Vec::new(),
            documents: Vec::new(),
            assets: Vec::new(),
        }
    }

    #[test]
    fn a_file_in_this_version_s_formats_is_read() {
        assert_eq!(
            check_versions(&manifest_with(FormatVersions::CURRENT)),
            Ok(())
        );
    }

    #[test]
    fn a_file_in_the_formats_of_0_1_0_is_read() {
        assert_eq!(
            check_versions(&manifest_with(FormatVersions::OLDEST_READ)),
            Ok(())
        );
    }

    #[test]
    fn a_file_older_than_0_1_0_is_refused_naming_its_version() {
        let older = FormatVersions {
            page: FormatVersions::OLDEST_READ.page - 1,
            ..FormatVersions::CURRENT
        };
        assert_eq!(
            check_versions(&manifest_with(older)),
            Err(ImportError::OlderAtelierFile {
                written_by: "0.0.9".to_string()
            })
        );
    }

    #[test]
    fn a_file_in_a_newer_format_is_refused() {
        let newer = FormatVersions {
            page: FormatVersions::CURRENT.page - 1,
            strokes: FormatVersions::CURRENT.strokes + 1,
            ..FormatVersions::CURRENT
        };
        assert!(matches!(
            check_versions(&manifest_with(newer)),
            Err(ImportError::NewerAtelierFile { .. })
        ));
    }

    #[test]
    fn a_file_of_another_format_is_refused() {
        let mut manifest = manifest_with(FormatVersions::CURRENT);
        manifest.format = "something-else".to_string();
        assert!(matches!(
            check_versions(&manifest),
            Err(ImportError::UnsupportedVersion { .. })
        ));
    }
}
