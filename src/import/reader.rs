//! What every import reader provides: the contract between one export format
//! and the shared writer (`workspace::importing`).

use super::{ExportFiles, ImportError, ImportedDatabase, ImportedPage, ImportedTree};
use crate::whiteboard::CanvasPoint;

/// A whiteboard of an export, read: its cards are its children in the tree.
#[derive(Debug, Default)]
pub(crate) struct ImportedWhiteboard {
    /// Each card's document (an index in the tree) and its place, back to
    /// front.
    pub cards: Vec<(usize, CanvasPoint)>,
    /// What was converted or left out.
    pub notes: Vec<String>,
}

/// Reads one export format (ADR 0024). The writer asks it for the documents
/// first, then for every database, then for the content of each page and
/// database. It only reads: the writer alone changes the workspace.
///
/// A reader may keep what it learnt from one call for the next ones (an
/// index of names to resolve links, for example), hence `&mut self`.
pub(crate) trait ImportReader {
    /// The documents of the export and how they nest. Refused when the
    /// export holds nothing this reader understands.
    fn read_tree(&mut self, export: &mut ExportFiles) -> Result<ImportedTree, ImportError>;

    /// The properties and rows of `tree.documents[database]`.
    fn read_database(
        &mut self,
        export: &mut ExportFiles,
        tree: &ImportedTree,
        database: usize,
    ) -> ImportedDatabase;

    /// The title, icon, cover and blocks of `tree.documents[document]`, a
    /// page or a database.
    fn read_page(
        &mut self,
        export: &mut ExportFiles,
        tree: &ImportedTree,
        document: usize,
    ) -> Result<ImportedPage, ImportError>;

    /// Where the cards of the whiteboard `tree.documents[whiteboard]` go.
    /// A format without whiteboards leaves this out.
    fn read_whiteboard(&mut self, _tree: &ImportedTree, _whiteboard: usize) -> ImportedWhiteboard {
        ImportedWhiteboard::default()
    }

    /// What the report says about the whole import because of this format's
    /// limits, as sentences to show. None by default.
    fn closing_notes(&self, _tree: &ImportedTree) -> Vec<String> {
        Vec::new()
    }
}
