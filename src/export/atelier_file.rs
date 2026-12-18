//! Writing an Atelier file (ADR 0091 in the docs repository): documents
//! as Atelier saves them, in a `.zip` named `….atelier`, to bring them
//! into another workspace (or the same one) exactly as they are. What the
//! file holds is described in `storage/atelier_file.rs`.
//!
//! The documents keep the ids of the workspace they come from: the import
//! gives them new ones (`workspace/atelier_import.rs`).

use std::collections::HashSet;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::ids::{AssetId, DocumentId};
use crate::page::PageCover;
use crate::storage::{
    FORMAT_NAME, FormatVersions, MANIFEST_PATH, Manifest, ManifestAsset, ManifestDocument,
    ManifestKind, asset_path, document_path, encode_page, encode_property_values, encode_strokes,
    encode_whiteboard,
};
use crate::workspace::{DocumentKind, ImageKind, Workspace};

use super::plan::PlannedDocument;
use super::{ExportError, io_error};

/// An Atelier file being written, entry after entry, into a hidden file
/// next to its destination.
pub(super) struct AtelierFileWriter {
    zip: ZipWriter<File>,
    /// The hidden file being written.
    path: PathBuf,
    manifest: Manifest,
    /// The assets already written.
    written_assets: HashSet<AssetId>,
}

impl std::fmt::Debug for AtelierFileWriter {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AtelierFileWriter")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl AtelierFileWriter {
    /// Starts writing into `path` (created, or emptied), for the documents
    /// `roots`.
    pub(super) fn new(path: &Path, roots: Vec<DocumentId>) -> Result<Self, ExportError> {
        let file = File::create(path).map_err(|error| io_error(path, &error))?;
        Ok(Self {
            zip: ZipWriter::new(file),
            path: path.to_path_buf(),
            manifest: Manifest {
                format: FORMAT_NAME.to_string(),
                written_by: env!("CARGO_PKG_VERSION").to_string(),
                versions: FormatVersions::CURRENT,
                roots,
                documents: Vec::new(),
                assets: Vec::new(),
            },
            written_assets: HashSet::new(),
        })
    }

    /// Writes one document, as saved, with the images and files it uses.
    /// Returns how many assets it wrote, and how many it uses that the
    /// workspace couldn't read. A document that can't be read is left out.
    pub(super) fn add_document(
        &mut self,
        workspace: &mut Workspace,
        document: &PlannedDocument,
    ) -> Result<(usize, usize), ExportError> {
        let id = document.id;
        let parent = workspace.info(id).and_then(|info| info.parent);
        let (kind, assets) = match document.kind {
            DocumentKind::Page | DocumentKind::Database => {
                let Some(page) = workspace.open_page(id).cloned() else {
                    return Ok((0, 0));
                };
                self.write(&document_path(id, "page"), &encode_page(&page), true)?;
                self.write(
                    &document_path(id, "values"),
                    &encode_property_values(&page.properties),
                    true,
                )?;
                let mut assets = page.block_assets();
                if let Some(PageCover::Image { image, .. }) = page.cover {
                    assets.push(image);
                }
                let kind = if page.database.is_some() {
                    ManifestKind::Database
                } else {
                    ManifestKind::Page
                };
                (kind, assets)
            }
            DocumentKind::Whiteboard => {
                let Some(board) = workspace.open_whiteboard(id).cloned() else {
                    return Ok((0, 0));
                };
                self.write(
                    &document_path(id, "board"),
                    &encode_whiteboard(&board),
                    true,
                )?;
                let strokes: Vec<Arc<_>> = board.strokes.iter().cloned().collect();
                self.write(
                    &document_path(id, "strokes"),
                    &encode_strokes(&strokes),
                    true,
                )?;
                (ManifestKind::Whiteboard, board.assets())
            }
        };
        self.manifest.documents.push(ManifestDocument {
            id,
            kind,
            title: document.title.clone(),
            parent,
        });
        let (mut written, mut missing) = (0, 0);
        for asset in assets {
            if !self.written_assets.insert(asset) {
                continue;
            }
            let Some(bytes) = workspace.asset(asset) else {
                missing += 1;
                continue;
            };
            let image = ImageKind::of(&bytes).is_some();
            // Images and most files are compressed already.
            self.write(&asset_path(asset), &bytes, false)?;
            self.manifest.assets.push(ManifestAsset {
                id: asset,
                image,
                bytes: bytes.len(),
            });
            written += 1;
        }
        Ok((written, missing))
    }

    /// Writes the manifest and closes the file. Returns its path.
    pub(super) fn finish(mut self) -> Result<PathBuf, ExportError> {
        let manifest = serde_json::to_vec_pretty(&self.manifest)
            .map_err(|error| ExportError::Io(error.to_string()))?;
        self.write(MANIFEST_PATH, &manifest, true)?;
        self.zip
            .finish()
            .map_err(|error| ExportError::Io(format!("{}: {error}", self.path.display())))?;
        Ok(self.path)
    }

    /// Adds one entry, compressed or stored as it is.
    fn write(&mut self, path: &str, bytes: &[u8], compressed: bool) -> Result<(), ExportError> {
        let method = if compressed {
            CompressionMethod::Deflated
        } else {
            CompressionMethod::Stored
        };
        let failed = |error: &dyn std::fmt::Display| {
            ExportError::Io(format!("{}: {error}", self.path.display()))
        };
        self.zip
            .start_file(
                path,
                SimpleFileOptions::default().compression_method(method),
            )
            .map_err(|error| failed(&error))?;
        self.zip.write_all(bytes).map_err(|error| failed(&error))
    }
}
