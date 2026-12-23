//! The Atelier file's own description (ADR 0091 in the docs repository):
//! its manifest and where each document and asset sits in it. Written by
//! the export (`export/atelier_file.rs`), read by the import
//! (`workspace/atelier_import.rs`).
//!
//! ```text
//! manifest.json            what the file holds ([`Manifest`])
//! documents/<id>.page      a page or a database (page format)
//! documents/<id>.values    a page's property values
//! documents/<id>.board     a whiteboard (whiteboard format)
//! documents/<id>.strokes   its strokes
//! assets/<id>              images and files, as they are
//! ```

use serde::{Deserialize, Serialize};

use crate::ids::{AssetId, DocumentId};

use super::{
    PAGE_FORMAT_VERSION, PROPERTY_VALUES_FORMAT_VERSION, STROKES_FORMAT_VERSION,
    WHITEBOARD_FORMAT_VERSION,
};

/// The name of the manifest, at the root of the file.
pub(crate) const MANIFEST_PATH: &str = "manifest.json";

/// What `manifest.json` says the file is.
pub(crate) const FORMAT_NAME: &str = "atelier-documents";

/// The extension of an Atelier file.
pub const ATELIER_FILE_EXTENSION: &str = "atelier";

/// What an Atelier file holds, readable without Atelier.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Manifest {
    /// Always [`FORMAT_NAME`].
    pub(crate) format: String,
    /// The version of Atelier that wrote it, for the messages.
    pub(crate) written_by: String,
    /// The versions of the saved formats its documents are in.
    pub(crate) versions: FormatVersions,
    /// The documents asked for, at the top of the file's tree.
    pub(crate) roots: Vec<DocumentId>,
    /// Every document, parents before their children.
    pub(crate) documents: Vec<ManifestDocument>,
    /// Every image and file the documents use.
    pub(crate) assets: Vec<ManifestAsset>,
}

/// The versions of the saved formats.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FormatVersions {
    pub(crate) page: u16,
    pub(crate) whiteboard: u16,
    pub(crate) property_values: u16,
    pub(crate) strokes: u16,
}

impl FormatVersions {
    /// The versions this build of Atelier writes.
    pub(crate) const CURRENT: Self = Self {
        page: PAGE_FORMAT_VERSION,
        whiteboard: WHITEBOARD_FORMAT_VERSION,
        property_values: PROPERTY_VALUES_FORMAT_VERSION,
        strokes: STROKES_FORMAT_VERSION,
    };

    /// The oldest versions this build reads: those of Atelier 0.1.0.
    /// **Never raised**: every Atelier file made since 0.1.0 can be
    /// imported (ADR 0108). A format that changes keeps its older decoders.
    pub(crate) const OLDEST_READ: Self = Self {
        page: 18,
        whiteboard: 3,
        property_values: 3,
        strokes: 1,
    };
}

/// One document of the file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ManifestDocument {
    pub(crate) id: DocumentId,
    pub(crate) kind: ManifestKind,
    /// Its title, for a person reading the manifest.
    pub(crate) title: String,
    /// Its parent in the workspace it came from, which may not be in the
    /// file.
    pub(crate) parent: Option<DocumentId>,
}

/// The kind of a document of the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ManifestKind {
    Page,
    Database,
    Whiteboard,
}

/// One image or file of the file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ManifestAsset {
    pub(crate) id: AssetId,
    /// An image Atelier shows, or any other file.
    pub(crate) image: bool,
    /// Its size, for a person reading the manifest.
    pub(crate) bytes: usize,
}

/// The path of a document's file of `extension` in the file.
pub(crate) fn document_path(document: DocumentId, extension: &str) -> String {
    format!("documents/{}.{extension}", document.0)
}

/// The path of an asset in the file.
pub(crate) fn asset_path(asset: AssetId) -> String {
    format!("assets/{}", asset.0)
}
