//! The reader of HTML exports ([`ImportReader`] for them): it gathers
//! `page_export`, `page_content` and `database_content`.

use super::{
    ExportFiles, ImportError, ImportReader, ImportedDatabase, ImportedKind, ImportedPage,
    ImportedTree, read_database_content, read_page_content, read_page_export,
};

/// Reads `Title <id>.html` exports, of a few pages or a whole workspace.
pub(crate) struct HtmlExportReader;

impl ImportReader for HtmlExportReader {
    fn read_tree(&mut self, export: &mut ExportFiles) -> Result<ImportedTree, ImportError> {
        read_page_export(export)
    }

    fn read_database(
        &mut self,
        export: &mut ExportFiles,
        tree: &ImportedTree,
        database: usize,
    ) -> ImportedDatabase {
        read_database_content(export, tree, database)
    }

    fn read_page(
        &mut self,
        export: &mut ExportFiles,
        tree: &ImportedTree,
        document: usize,
    ) -> Result<ImportedPage, ImportError> {
        read_page_content(export, tree, document)
    }

    fn closing_notes(&self, tree: &ImportedTree) -> Vec<String> {
        let has_databases = tree
            .documents
            .iter()
            .any(|document| document.kind == ImportedKind::Database);
        if !has_databases {
            return Vec::new();
        }
        vec![
            "the export doesn't describe databases' views or hidden columns: each database got one table view showing every property".to_string(),
        ]
    }
}
