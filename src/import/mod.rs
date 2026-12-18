//! Importing pages and databases exported by other apps (ADR 0024).
//!
//! An import runs in two halves:
//!
//! 1. a **reader**, one per app (an `ImportReader`), turns that app's
//!    export into an [`ImportedTree`] (the documents found, their kinds,
//!    titles and places), then gives the content of each;
//! 2. one **writer**, shared by every reader, creates the documents in the
//!    workspace (later steps of ADR 0024).
//!
//! Rules that hold for every app (a database met twice is created once,
//! every conversion is reported) therefore live in one place.
//!
//! - `archive`: [`ExportFiles`], the files of one or several `.zip`
//!   exports, read on demand;
//! - `database_content`: [`read_database_content`], the properties and
//!   rows of one exported database, and what it keeps of its view;
//! - `html_export`: the `ImportReader` of HTML exports;
//! - `icons`: [`closest_symbol`], another app's symbols matched to
//!   Atelier's;
//! - `markdown_folder`: the `ImportReader` of a folder of Markdown notes
//!   linked to each other;
//! - `object_bundle`: the `ImportReader` of a bundle of objects (a `.zip`
//!   of JSON files listed by `index.json`);
//! - `page_content`: [`read_page_content`], the content of one exported
//!   page: its blocks ([`ImportedBlock`]) and notes for the report;
//! - `page_export`: [`read_page_export`], the reader for HTML exports of a
//!   few pages or of a whole workspace (`Title <id>.html` files, each with
//!   a folder of its sub-pages);
//! - `reader`: `ImportReader`, what every reader provides to the writer;
//! - `workspace_backup`: the `ImportReader` of a workspace backup (a `.zip`
//!   of JSON files).

mod archive;
mod database_content;
mod html_export;
mod icons;
mod markdown_folder;
mod note;
mod object_bundle;
mod page_content;
mod page_export;
mod reader;
mod web_blocks;
mod workspace_backup;

pub use archive::ExportFiles;
pub use database_content::{
    ImportedColumn, ImportedDatabase, ImportedLayout, ImportedProperty, ImportedRow, ImportedView,
    read_database_content,
};
pub(crate) use html_export::HtmlExportReader;
pub use icons::{IMPORT_SYMBOLS, closest_symbol};
pub(crate) use markdown_folder::MarkdownFolderReader;
pub use note::ImportedNote;
pub(crate) use note::add_imported_note;
pub(crate) use object_bundle::ObjectBundleReader;
pub(crate) use page_content::COMMENTS_NOTE;
pub use page_content::{
    ImportedBlock, ImportedCover, ImportedIcon, ImportedPage, read_page_content,
};
pub use page_export::read_page_export;
pub(crate) use reader::{ImportReader, ImportedWhiteboard};
pub(crate) use workspace_backup::WorkspaceBackupReader;

use std::fmt;

use crate::ids::DocumentId;

/// What a document of an export is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportedKind {
    /// A page: blocks and sub-pages.
    Page,
    /// A database: properties and rows (its children).
    Database,
    /// A whiteboard: cards, one per child.
    Whiteboard,
}

/// One document found in an export.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportedDocument {
    /// The id it will have in the workspace, chosen when the export is
    /// read: links between imported pages (sub-pages, mentions) point to it
    /// before the documents exist.
    pub id: DocumentId,
    /// The id the exporting app gave it. Used only during the import (to
    /// find a document met twice, or a link to it); never kept in the
    /// workspace.
    pub source_id: String,
    /// A page or a database.
    pub kind: ImportedKind,
    /// Its title, as the export names it.
    pub title: String,
    /// Its sub-pages, or its rows for a database, as indexes in
    /// [`ImportedTree::documents`], in the order of the export's files
    /// (the page's content gives their real order).
    pub children: Vec<usize>,
    /// The path of its content in the export (an HTML file); empty for a
    /// database exported without its page. Its files (images, PDFs…) are
    /// the ones its content links to.
    pub content_path: String,
}

/// The documents of an export and how they nest: what a reader gives the
/// writer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportedTree {
    /// Every document, each once, whatever the number of archives it
    /// appeared in.
    pub documents: Vec<ImportedDocument>,
    /// The documents at the top of the export, as indexes in
    /// [`ImportedTree::documents`], in the order they were found.
    pub top_level: Vec<usize>,
}

impl ImportedTree {
    /// The document with this source id, if the export holds it.
    pub fn find(&self, source_id: &str) -> Option<&ImportedDocument> {
        self.documents
            .iter()
            .find(|document| document.source_id == source_id)
    }

    /// The title of the document that becomes `id`, for a mention written
    /// as text.
    pub(crate) fn title_of(&self, id: DocumentId) -> Option<String> {
        self.documents
            .iter()
            .find(|document| document.id == id)
            .map(|document| document.title.clone())
    }
}

/// Why an import can't go on. Shown to the user: each reads as a sentence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportError {
    /// This file isn't a `.zip` archive, or is too damaged to be read.
    NotAnArchive {
        /// The file's name.
        file_name: String,
    },
    /// A file inside an archive can't be read.
    UnreadableFile {
        /// Its path in the export.
        path: String,
    },
    /// The export is written in a version of its format this reader doesn't
    /// know.
    UnsupportedVersion {
        /// The version it states.
        version: String,
    },
    /// The export holds no page this reader understands.
    NothingToImport,
    /// An Atelier file written by an older version, whose saved formats
    /// this version can't read (ADR 0091).
    OlderAtelierFile {
        /// The version of Atelier that wrote it.
        written_by: String,
    },
    /// An Atelier file written by a newer version of Atelier.
    NewerAtelierFile {
        /// The version of Atelier that wrote it.
        written_by: String,
    },
    /// The workspace is read-only ([`Workspace::is_read_only`]): nothing
    /// can be imported into it.
    ///
    /// [`Workspace::is_read_only`]: crate::Workspace::is_read_only
    ReadOnly,
}

impl fmt::Display for ImportError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ImportError::NotAnArchive { file_name } => {
                write!(
                    formatter,
                    "“{file_name}” isn't a .zip archive, or it is damaged"
                )
            }
            ImportError::UnreadableFile { path } => {
                write!(formatter, "“{path}” can't be read in the export")
            }
            ImportError::UnsupportedVersion { version } => {
                write!(
                    formatter,
                    "version “{version}” of this export's format can't be read"
                )
            }
            ImportError::NothingToImport => {
                write!(formatter, "the export holds no page to import")
            }
            ImportError::OlderAtelierFile { written_by } => write!(
                formatter,
                "this file was made by Atelier {written_by}, whose documents this version can't read: export it again with this version"
            ),
            ImportError::NewerAtelierFile { written_by } => write!(
                formatter,
                "this file was made by a newer Atelier ({written_by}): update Atelier to import it"
            ),
            ImportError::ReadOnly => {
                write!(
                    formatter,
                    "the workspace is read-only: nothing can be imported"
                )
            }
        }
    }
}

impl std::error::Error for ImportError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_read_as_sentences() {
        let messages = [
            ImportError::NotAnArchive {
                file_name: "notes.pdf".into(),
            },
            ImportError::UnreadableFile {
                path: "Notes/a.png".into(),
            },
            ImportError::NothingToImport,
        ]
        .map(|error| error.to_string());
        assert_eq!(
            messages,
            [
                "“notes.pdf” isn't a .zip archive, or it is damaged",
                "“Notes/a.png” can't be read in the export",
                "the export holds no page to import",
            ]
        );
    }
}
