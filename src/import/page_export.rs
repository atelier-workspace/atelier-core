//! The reader of HTML exports (ADR 0024), first step: the documents and how
//! they nest, from the export's paths alone. Their content is read in later
//! steps.
//!
//! In such an export, a page is a file `Title <id>.html`, where `<id>` is
//! 32 hexadecimal characters. Its sub-pages (or, for a database, its rows)
//! sit in a folder named `Title` next to it:
//!
//! ```text
//! Trip 0123….html
//! Trip/Kyoto 4567….html
//! Books 89ab….html            a database: a CSV of the same name
//! Books 89ab….csv             (or `_all.csv`) sits next to it
//! Books/Dune cdef….html       one of its rows
//! ```
//!
//! The same reader takes an export of a few pages and an export of a whole
//! workspace: the latter puts everything in one more folder, which no page
//! owns, so its pages are at the top. Files (images, PDFs…) are not found
//! by folder: a page export keeps them next to the page, a workspace export
//! in a shared `attachments/` folder, and the page's content links to them
//! in both cases (read in a later step).
//!
//! A database may come as a CSV without its HTML file: an export of a page
//! that only shows it carries its rows, not its own page.
//!
//! An id met twice (several archives exporting related pages) is one
//! document: the first time it is met gives its place, its title and its
//! content.

use std::collections::HashMap;

use super::{ExportFiles, ImportError, ImportedDocument, ImportedKind, ImportedTree};
use crate::ids::DocumentId;

/// How many hexadecimal characters a document id has in a file name.
const ID_LENGTH: usize = 32;

/// A file of the export that is a document: an HTML page, or a database's
/// CSV.
struct DocumentFile<'export> {
    /// The folder it is in, empty at the top of the export.
    folder: &'export str,
    /// The title, from the file name.
    title: &'export str,
    /// The id, from the file name.
    id: &'export str,
    /// Whether this is the CSV of a database (otherwise an HTML page).
    is_table: bool,
}

/// Reads the documents of an HTML page export and how they nest.
///
/// Refused with [`ImportError::NothingToImport`] when the export holds no
/// `Title <id>.html` page nor database.
pub fn read_page_export(export: &ExportFiles) -> Result<ImportedTree, ImportError> {
    let mut tree = ImportedTree::default();
    // Where each document is in `tree.documents`, by id.
    let mut index_of: HashMap<String, usize> = HashMap::new();
    // The folder of each document's sub-pages, or rows.
    let mut folder_of: Vec<String> = Vec::new();
    // The folder each document was found in.
    let mut found_in: Vec<String> = Vec::new();

    for path in export.paths() {
        let Some(file) = document_file(path) else {
            continue;
        };
        let index = match index_of.get(file.id) {
            Some(&index) => index,
            None => {
                tree.documents.push(ImportedDocument {
                    id: DocumentId::new(),
                    source_id: file.id.to_string(),
                    kind: ImportedKind::Page,
                    title: file.title.to_string(),
                    children: Vec::new(),
                    content_path: String::new(),
                });
                folder_of.push(join(file.folder, file.title));
                found_in.push(file.folder.to_string());
                index_of.insert(file.id.to_string(), tree.documents.len() - 1);
                tree.documents.len() - 1
            }
        };
        let document = &mut tree.documents[index];
        if file.is_table {
            document.kind = ImportedKind::Database;
        } else if document.content_path.is_empty() {
            document.content_path = path.clone();
        }
    }
    if tree.documents.is_empty() {
        return Err(ImportError::NothingToImport);
    }

    // The document owning each folder: the first one met.
    let mut owner_of_folder: HashMap<&str, usize> = HashMap::new();
    for (index, folder) in folder_of.iter().enumerate() {
        owner_of_folder.entry(folder.as_str()).or_insert(index);
    }
    for (index, folder) in found_in.iter().enumerate() {
        match owner_of_folder.get(folder.as_str()) {
            Some(&parent) if parent != index => tree.documents[parent].children.push(index),
            _ => tree.top_level.push(index),
        }
    }
    Ok(tree)
}

/// The document a path names, if it is one: `Folder/Title <id>.html`, or
/// a database's `Folder/Title <id>.csv` (the `_all.csv` of some exports
/// too).
fn document_file(path: &str) -> Option<DocumentFile<'_>> {
    let (folder, file_name) = path.rsplit_once('/').unwrap_or(("", path));
    let (stem, is_table) = if let Some(stem) = file_name.strip_suffix(".html") {
        (stem, false)
    } else if let Some(stem) = file_name.strip_suffix("_all.csv") {
        (stem, true)
    } else {
        (file_name.strip_suffix(".csv")?, true)
    };
    let (title, id) = stem.rsplit_once(' ').unwrap_or(("", stem));
    let is_id = id.len() == ID_LENGTH && id.bytes().all(|byte| byte.is_ascii_hexdigit());
    is_id.then_some(DocumentFile {
        folder,
        title,
        id,
        is_table,
    })
}

/// `folder/name`, or `name` at the top of the export.
fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_string()
    } else {
        format!("{folder}/{name}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::archive::tests::zip_of;

    const TRIP: &str = "0123456789abcdef0123456789abcdef";
    const KYOTO: &str = "11111111111111111111111111111111";
    const BOOKS: &str = "22222222222222222222222222222222";
    const DUNE: &str = "33333333333333333333333333333333";

    fn export_of(archives: &[&[(&str, &[u8])]]) -> ExportFiles {
        let mut export = ExportFiles::new();
        for (number, files) in archives.iter().enumerate() {
            export
                .add_zip_bytes(zip_of(files), &format!("{number}.zip"))
                .unwrap();
        }
        export
    }

    #[test]
    fn a_page_holds_the_sub_pages_of_its_folder() {
        let trip = format!("Trip {TRIP}.html");
        let kyoto = format!("Trip/Kyoto {KYOTO}.html");
        let export = export_of(&[&[
            (trip.as_str(), b""),
            ("Trip/photo.png", b""),
            (kyoto.as_str(), b""),
        ]]);
        let tree = read_page_export(&export).unwrap();
        assert_eq!(tree.top_level, [0]);
        let trip_document = &tree.documents[0];
        assert_eq!(
            (trip_document.title.as_str(), trip_document.kind),
            ("Trip", ImportedKind::Page)
        );
        assert_eq!(trip_document.content_path, trip);
        assert_eq!(trip_document.children, [1]);
        assert_eq!(tree.documents.len(), 2, "a file is not a document");
    }

    #[test]
    fn a_workspace_export_puts_its_pages_in_one_more_folder() {
        let trip = format!("Export-1/Trip {TRIP}.html");
        let kyoto = format!("Export-1/Trip/Kyoto {KYOTO}.html");
        let books = format!("Export-1/Books {BOOKS}_all.csv");
        let export = export_of(&[&[
            (trip.as_str(), b""),
            (kyoto.as_str(), b""),
            (books.as_str(), b""),
            ("Export-1/attachments/0001/photo.png", b""),
        ]]);
        let tree = read_page_export(&export).unwrap();
        let top_titles: Vec<&str> = tree
            .top_level
            .iter()
            .map(|&index| tree.documents[index].title.as_str())
            .collect();
        assert_eq!(top_titles, ["Trip", "Books"]);
        assert_eq!(tree.find(BOOKS).unwrap().kind, ImportedKind::Database);
        assert_eq!(tree.find(TRIP).unwrap().children.len(), 1);
    }

    #[test]
    fn a_csv_next_to_a_page_makes_it_a_database_with_its_rows() {
        let books = format!("Books {BOOKS}.html");
        let books_table = format!("Books {BOOKS}.csv");
        let dune = format!("Books/Dune {DUNE}.html");
        let export = export_of(&[&[
            (books.as_str(), b""),
            (books_table.as_str(), b""),
            (dune.as_str(), b""),
        ]]);
        let tree = read_page_export(&export).unwrap();
        let books_document = tree.find(BOOKS).unwrap();
        assert_eq!(books_document.kind, ImportedKind::Database);
        assert_eq!(books_document.content_path, books);
        assert_eq!(tree.documents[books_document.children[0]].title, "Dune");
    }

    #[test]
    fn a_database_without_its_page_still_holds_its_rows() {
        let books_table = format!("Books {BOOKS}.csv");
        let dune = format!("Books/Dune {DUNE}.html");
        let export = export_of(&[&[(books_table.as_str(), b""), (dune.as_str(), b"")]]);
        let tree = read_page_export(&export).unwrap();
        let books_document = tree.find(BOOKS).unwrap();
        assert_eq!(books_document.kind, ImportedKind::Database);
        assert!(books_document.content_path.is_empty());
        assert_eq!(books_document.children.len(), 1);
    }

    #[test]
    fn a_document_met_in_two_archives_is_one_document() {
        let books_table = format!("Books {BOOKS}.csv");
        let dune = format!("Books/Dune {DUNE}.html");
        let trip = format!("Trip {TRIP}.html");
        let export = export_of(&[
            &[(books_table.as_str(), b""), (dune.as_str(), b"")],
            &[
                (trip.as_str(), b""),
                (books_table.as_str(), b""),
                (dune.as_str(), b""),
            ],
        ]);
        let tree = read_page_export(&export).unwrap();
        assert_eq!(tree.documents.len(), 3);
        assert_eq!(tree.top_level.len(), 2);
    }

    #[test]
    fn files_without_an_id_are_not_documents() {
        assert!(document_file("Trip.html").is_none());
        assert!(document_file("Trip/photo.png").is_none());
        assert!(document_file("Trip 0123.html").is_none());
        let export = export_of(&[&[("readme.txt", b"")]]);
        assert_eq!(read_page_export(&export), Err(ImportError::NothingToImport));
    }
}
