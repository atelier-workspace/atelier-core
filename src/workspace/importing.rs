//! Writing an import into the workspace (ADR 0024, steps 2b and 3): the shared
//! writer that turns an [`ImportedTree`] into pages and databases.
//!
//! Every document of the import is built in memory first (pages with
//! their blocks, databases with their title), then they are added
//! together, so the workspace never holds half an import. Pages are light
//! (a few kilobytes each); their files are not, so each file is written to
//! the disk as soon as it is read, and never kept in memory. If the import
//! stops before its pages are added, the tidying when the app quits
//! deletes these files, which nothing uses (ADR 0022). Their places
//! follow the export: top-level documents go last at the top level, the
//! others under their parent page. A database shown inside a page (a view
//! block) moves to the top level, marked as made in a page, as one made in
//! Atelier would be (ADR 0023).
//!
//! Databases are read first ([`read_database_content`]): their rows are the
//! pages they list (not their templates), and the pages that show them copy
//! their views. A database gets its properties and rows; each row page gets
//! its values, and the files of its file properties at its top.

use std::collections::{HashMap, HashSet};

use super::{ImageKind, Workspace};
use crate::block::{Block, BlockKind, INLINE_OBJECT_CHARACTER, TextMark, TextStyle};
use crate::database::View;
use crate::ids::{DocumentId, PropertyId};
use crate::import::{
    ExportFiles, ImportError, ImportedBlock, ImportedDatabase, ImportedIcon, ImportedKind,
    ImportedPage, ImportedTree, read_database_content, read_page_content, read_page_export,
};
use crate::page::{Page, PageCover, PageIcon};

/// What an import did: the documents it created, and every conversion it
/// made, page by page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportReport {
    /// The documents created, in the order they were placed.
    pub created: Vec<DocumentId>,
    /// The pages with something to report, in the import's order.
    pub pages: Vec<ImportedPageNotes>,
}

/// The conversions made on one imported page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportedPageNotes {
    /// The page, in the workspace.
    pub page: DocumentId,
    /// Its title.
    pub title: String,
    /// What was converted or left out, each once, as sentences to show.
    pub notes: Vec<String>,
}

impl Workspace {
    /// Imports an export: reads its documents ([`read_page_export`]) and
    /// adds them to the workspace, after the top-level documents. Returns
    /// what was created and converted. Like every change, it joins the
    /// open undo step.
    ///
    /// Refused, changing nothing, when the export holds nothing to import.
    pub fn import_export(&mut self, export: &mut ExportFiles) -> Result<ImportReport, ImportError> {
        let tree = read_page_export(export)?;
        Ok(self.import_tree(export, &tree))
    }

    /// Adds the documents of `tree` to the workspace (see
    /// [`Workspace::import_export`]).
    pub fn import_tree(&mut self, export: &mut ExportFiles, tree: &ImportedTree) -> ImportReport {
        let databases: HashMap<usize, ImportedDatabase> = (0..tree.documents.len())
            .filter(|&index| tree.documents[index].kind == ImportedKind::Database)
            .map(|index| (index, read_database_content(export, tree, index)))
            .collect();
        let mut writer = ImportWriter::new(tree, databases);
        // Databases first: the pages showing them copy their views.
        for &index in &writer.order.clone() {
            if tree.documents[index].kind == ImportedKind::Database {
                writer.build_database(self, export, index);
            }
        }
        for &index in &writer.order.clone() {
            if tree.documents[index].kind == ImportedKind::Page {
                writer.build_page(self, export, index);
            }
        }
        writer.add_to(self)
    }
}

/// The import being built.
struct ImportWriter<'tree> {
    tree: &'tree ImportedTree,
    /// The documents imported, parents before children.
    order: Vec<usize>,
    /// The databases read, by index in the tree.
    databases: HashMap<usize, ImportedDatabase>,
    /// The properties each built database gave its imported properties, in
    /// the same order (`None` when one was refused).
    property_ids: HashMap<usize, Vec<Option<PropertyId>>>,
    /// The parent of each imported document (an index in the tree), `None`
    /// at the top level.
    parent_of: HashMap<usize, Option<usize>>,
    /// The documents built, by index in the tree.
    built: HashMap<usize, Page>,
    /// Databases shown by a view block of their parent page: they move to
    /// the top level.
    moved_to_top_level: HashSet<usize>,
    report: ImportReport,
}

impl<'tree> ImportWriter<'tree> {
    fn new(tree: &'tree ImportedTree, databases: HashMap<usize, ImportedDatabase>) -> Self {
        let mut order = Vec::new();
        let mut parent_of = HashMap::new();
        let mut pending: Vec<(usize, Option<usize>)> = tree
            .top_level
            .iter()
            .rev()
            .map(|&index| (index, None))
            .collect();
        while let Some((index, parent)) = pending.pop() {
            if parent_of.contains_key(&index) {
                continue;
            }
            order.push(index);
            parent_of.insert(index, parent);
            let document = &tree.documents[index];
            match databases.get(&index) {
                // A database's children are its rows: not its templates.
                Some(database) => pending.extend(
                    database
                        .rows
                        .iter()
                        .rev()
                        .map(|row| (row.document, Some(index))),
                ),
                None => pending.extend(
                    document
                        .children
                        .iter()
                        .rev()
                        .map(|&child| (child, Some(index))),
                ),
            }
        }
        Self {
            tree,
            order,
            databases,
            property_ids: HashMap::new(),
            parent_of,
            built: HashMap::new(),
            moved_to_top_level: HashSet::new(),
            report: ImportReport::default(),
        }
    }

    fn id_of(&self, index: usize) -> DocumentId {
        self.tree.documents[index].id
    }

    fn index_with_id(&self, id: DocumentId) -> Option<usize> {
        self.tree
            .documents
            .iter()
            .position(|document| document.id == id)
            .filter(|index| self.parent_of.contains_key(index))
    }

    fn build_database(
        &mut self,
        workspace: &mut Workspace,
        export: &mut ExportFiles,
        index: usize,
    ) {
        let document = &self.tree.documents[index];
        let content = read_page_content(export, self.tree, index);
        let mut notes = Vec::new();
        let title = content
            .as_ref()
            .map_or_else(|_| document.title.clone(), |content| content.title.clone());
        let mut database = Page::new_database(title.clone());
        database.id = document.id;
        if let Ok(content) = &content {
            database.icon = page_icon(content, &mut notes);
            database.cover = page_cover(workspace, export, content, &mut notes);
        }
        if let (Some(imported), Some(built)) = (self.databases.get(&index), &mut database.database)
        {
            notes.extend(imported.notes.iter().cloned());
            let source = built.source_mut();
            let title_property = source.title_property().id;
            // Renaming a property only fails for an unknown one.
            let _ = source.rename_property(
                title_property,
                imported.title_name.clone(),
                std::iter::empty(),
            );
            let ids = imported
                .properties
                .iter()
                .map(|property| {
                    let added = source.add_property(property.name.clone(), property.kind.clone());
                    if added.is_err() {
                        note(&mut notes, "a property couldn't be added");
                    }
                    added.ok()
                })
                .collect();
            self.property_ids.insert(index, ids);
            for row in &imported.rows {
                source.add_row(self.id_of(row.document));
            }
        }
        self.built.insert(index, database);
        self.keep_notes(index, title, notes);
    }

    fn build_page(&mut self, workspace: &mut Workspace, export: &mut ExportFiles, index: usize) {
        let document = &self.tree.documents[index];
        let mut notes = Vec::new();
        let content = read_page_content(export, self.tree, index).unwrap_or_else(|error| {
            notes.push(format!("its content couldn't be read: {error}"));
            ImportedPage {
                title: document.title.clone(),
                icon: None,
                cover: None,
                blocks: Vec::new(),
                notes: Vec::new(),
            }
        });
        notes.extend(content.notes.iter().cloned());
        let children: Vec<usize> = document
            .children
            .iter()
            .copied()
            .filter(|child| self.parent_of.get(child) == Some(&Some(index)))
            .collect();
        let mut linked_children: HashSet<usize> = HashSet::new();
        let mut blocks = vec![Block::new(BlockKind::Title, content.title.clone())];
        for imported in &content.blocks {
            match imported {
                ImportedBlock::Ready(block) => match block.kind {
                    BlockKind::Page { page } => {
                        let child = self.index_with_id(page).filter(|child| {
                            children.contains(child) && !linked_children.contains(child)
                        });
                        match child {
                            Some(child) => {
                                linked_children.insert(child);
                                blocks.push(block.clone());
                            }
                            None => {
                                // A page placed elsewhere: a mention of it.
                                blocks.push(mention_block(page, block.depth));
                                note(
                                    &mut notes,
                                    "a link to a page placed elsewhere became a mention",
                                );
                            }
                        }
                    }
                    _ => blocks.push(block.clone()),
                },
                ImportedBlock::File {
                    path,
                    name,
                    is_image,
                    depth,
                } => {
                    if let Some(block) =
                        file_block(workspace, export, path, name, *is_image, *depth, &mut notes)
                    {
                        blocks.push(block);
                    }
                }
                ImportedBlock::DatabaseView { database, depth } => {
                    let shown = self
                        .index_with_id(*database)
                        .filter(|&index| self.tree.documents[index].kind == ImportedKind::Database);
                    let Some(database_index) = shown else {
                        note(
                            &mut notes,
                            "a database shown in the page isn't in the export",
                        );
                        continue;
                    };
                    let mut view_block = Block::new(
                        BlockKind::DatabaseView {
                            database: *database,
                        },
                        "",
                    )
                    .at_depth(*depth);
                    view_block.views = self.built[&database_index]
                        .database
                        .as_ref()
                        .map(|built| built.views().iter().map(View::copy_with_new_id).collect())
                        .unwrap_or_default();
                    blocks.push(view_block);
                    // A database of this page shown in it lives at the top
                    // level, like one made in a page (ADR 0023).
                    if children.contains(&database_index)
                        && !linked_children.contains(&database_index)
                    {
                        linked_children.insert(database_index);
                        self.moved_to_top_level.insert(database_index);
                    }
                }
            }
        }
        // Sub-pages the content doesn't link: at the end, as page blocks.
        for &child in &children {
            if !linked_children.contains(&child) {
                blocks.push(Block::new(
                    BlockKind::Page {
                        page: self.id_of(child),
                    },
                    "",
                ));
            }
        }
        let parent = self.parent_of.get(&index).copied().flatten();
        let row = parent.and_then(|database| {
            self.databases
                .get(&database)?
                .rows
                .iter()
                .find(|row| row.document == index)
                .map(|row| (database, row.clone()))
        });
        // A row's files (from its file properties) go first, after the
        // title.
        if let Some((_, row)) = &row {
            let mut file_blocks = Vec::new();
            for path in &row.files {
                let name = path
                    .rsplit_once('/')
                    .map_or(path.as_str(), |(_, name)| name);
                let is_image = has_image_extension(name);
                if let Some(block) =
                    file_block(workspace, export, path, name, is_image, 0, &mut notes)
                {
                    file_blocks.push(block);
                }
            }
            blocks.splice(1..1, file_blocks);
        }
        let mut page = Page::from_blocks(blocks);
        page.id = document.id;
        page.icon = page_icon(&content, &mut notes);
        page.cover = page_cover(workspace, export, &content, &mut notes);
        if let Some((database_index, row)) = row {
            self.set_values(database_index, &row.values, &mut page, &mut notes);
        }
        page.normalize_depths();
        if page.validate().is_err() {
            for block in &mut page.blocks {
                block.depth = 0;
            }
            note(&mut notes, "nested blocks were put at the top level");
        }
        self.built.insert(index, page);
        self.keep_notes(index, content.title, notes);
    }

    /// Gives a row page its values in its database's properties.
    fn set_values(
        &self,
        database_index: usize,
        values: &[(usize, crate::database::PropertyValue)],
        page: &mut Page,
        notes: &mut Vec<String>,
    ) {
        let Some(source) = self
            .built
            .get(&database_index)
            .and_then(|database| database.database.as_ref())
            .map(|database| database.source())
        else {
            return;
        };
        let ids = &self.property_ids[&database_index];
        for (property, value) in values {
            let Some(Some(property_id)) = ids.get(*property) else {
                continue;
            };
            if source
                .set_value(&mut page.properties, *property_id, value.clone())
                .is_err()
            {
                note(notes, "a value that doesn't fit its property was left out");
            }
        }
    }

    fn keep_notes(&mut self, index: usize, title: String, notes: Vec<String>) {
        if !notes.is_empty() {
            self.report.pages.push(ImportedPageNotes {
                page: self.id_of(index),
                title,
                notes,
            });
        }
    }

    /// Adds every built document to the workspace, parents' places first.
    fn add_to(mut self, workspace: &mut Workspace) -> ImportReport {
        workspace.remember_root_documents_before_change();
        for &index in &self.order {
            let Some(mut page) = self.built.remove(&index) else {
                continue;
            };
            let parent = self.parent_of[&index];
            let at_top_level = parent.is_none() || self.moved_to_top_level.contains(&index);
            if self.moved_to_top_level.contains(&index)
                && let Some(database) = &mut page.database
            {
                database.mark_made_in_a_page();
            }
            page.parent = if at_top_level {
                None
            } else {
                parent.map(|parent| self.tree.documents[parent].id)
            };
            let page_id = page.id;
            workspace.remember_before_change(page_id);
            if at_top_level {
                workspace.root_documents.push(page_id);
                workspace.root_order_changed = true;
            }
            workspace.add_loaded_page(page);
            self.report.created.push(page_id);
        }
        self.report.pages.sort_by_key(|notes| {
            self.report
                .created
                .iter()
                .position(|&created| created == notes.page)
        });
        self.report
    }
}

/// A paragraph holding a mention of `page`.
fn mention_block(page: DocumentId, depth: usize) -> Block {
    let mut block =
        Block::new(BlockKind::Paragraph, INLINE_OBJECT_CHARACTER.to_string()).at_depth(depth);
    block.marks = vec![TextMark::new(
        0..INLINE_OBJECT_CHARACTER.len_utf8(),
        TextStyle::Mention { page },
    )];
    block
}

/// An image or file block holding the export's file at `path`, added to
/// the workspace; `None`, with a note, when it can't be read or added.
fn file_block(
    workspace: &mut Workspace,
    export: &mut ExportFiles,
    path: &str,
    name: &str,
    is_image: bool,
    depth: usize,
    notes: &mut Vec<String>,
) -> Option<Block> {
    let Ok(bytes) = export.read(path) else {
        note(notes, &format!("“{name}” couldn't be read in the export"));
        return None;
    };
    let size = bytes.len() as u64;
    // Written to the disk at once: an import's files never sit in memory
    // all together.
    if is_image && ImageKind::of(&bytes).is_some() {
        match workspace.save_image_now(bytes) {
            Ok(image) => return Some(Block::new(BlockKind::Image { image }, "").at_depth(depth)),
            Err(error) => {
                note(notes, &format!("“{name}” was left out: {error}"));
                return None;
            }
        }
    }
    match workspace.save_file_now(bytes) {
        Ok(file) => {
            if is_image {
                note(notes, "an image Atelier can't show became a file");
            }
            Some(Block::new(BlockKind::File { file, size }, name).at_depth(depth))
        }
        Err(error) => {
            note(notes, &format!("“{name}” was left out: {error}"));
            None
        }
    }
}

/// The page's icon: an emoji is kept; the other app's symbols wait for
/// their Atelier match (ADR 0024, step 4).
fn page_icon(content: &ImportedPage, notes: &mut Vec<String>) -> Option<PageIcon> {
    match &content.icon {
        Some(ImportedIcon::Emoji(emoji)) => Some(PageIcon::emoji(emoji.clone())),
        Some(ImportedIcon::Symbol(_)) => {
            note(
                notes,
                "its icon was left out: Atelier has no such symbol yet",
            );
            None
        }
        None => None,
    }
}

/// The page's cover image, added to the workspace.
fn page_cover(
    workspace: &mut Workspace,
    export: &mut ExportFiles,
    content: &ImportedPage,
    notes: &mut Vec<String>,
) -> Option<PageCover> {
    let path = content.cover.as_ref()?;
    let image = export
        .read(path)
        .ok()
        .and_then(|bytes| workspace.save_image_now(bytes).ok());
    if image.is_none() {
        note(notes, "its cover couldn't be added");
    }
    image.map(PageCover::centered)
}

/// Whether a file's name says it is an image Atelier shows.
fn has_image_extension(name: &str) -> bool {
    let extension = name.rsplit_once('.').map_or("", |(_, extension)| extension);
    ["png", "jpg", "jpeg", "gif", "webp"]
        .iter()
        .any(|image| extension.eq_ignore_ascii_case(image))
}

/// Adds a note, once.
fn note(notes: &mut Vec<String>, note: &str) {
    if !notes.iter().any(|kept| kept == note) {
        notes.push(note.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::zip_of;

    const NOTES: &str = "0123456789abcdef0123456789abcdef";
    const BOOKS: &str = "22222222222222222222222222222222";
    const DUNE: &str = "33333333333333333333333333333333";

    #[test]
    fn a_database_shown_in_its_page_moves_to_the_top_level_as_made_in_a_page() {
        let notes = format!("Notes {NOTES}.html");
        let books = format!("Notes/Books {BOOKS}.csv");
        let dune = format!("Notes/Books/Dune {DUNE}.html");
        let html = format!(
            r#"<article><h1 class="page-title">Notes</h1><div class="page-body"><div class="collection-content"><a href="Notes/Books%20{BOOKS}.csv">Books</a></div></div></article>"#
        );
        let mut export = ExportFiles::new();
        export
            .add_zip_bytes(
                zip_of(&[
                    (notes.as_str(), html.as_bytes()),
                    (books.as_str(), b""),
                    (dune.as_str(), b""),
                ]),
                "export.zip",
            )
            .unwrap();
        let mut workspace = Workspace::new();
        let report = workspace.import_export(&mut export).unwrap();
        assert_eq!(workspace.validate(), Ok(()));
        let [notes_id, books_id] = [report.created[0], report.created[1]];
        assert_eq!(workspace.root_documents(), [notes_id, books_id]);
        assert!(workspace.info(books_id).unwrap().made_in_a_page);
        // The sidebar shows it through the page only.
        assert_eq!(workspace.top_level_in_sidebar(), [notes_id]);
        let page = workspace.page(notes_id).unwrap();
        assert_eq!(
            page.blocks[1].kind,
            BlockKind::DatabaseView { database: books_id }
        );
        assert!(workspace.info(notes_id).unwrap().children.is_empty());
    }

    #[test]
    fn imported_files_are_written_at_once_not_kept_in_memory() {
        const PNG: &[u8] = b"\x89PNG\r\n\x1a\n rest of the image";
        let notes = format!("Notes {NOTES}.html");
        let html = r#"<article><h1 class="page-title">Notes</h1><div class="page-body"><figure class="image"><a href="Notes/photo.png"><img src="Notes/photo.png"/></a></figure><figure><div class="source"><a href="Notes/list.txt">list.txt</a></div></figure></div></article>"#;
        let mut export = ExportFiles::new();
        export
            .add_zip_bytes(
                zip_of(&[
                    (notes.as_str(), html.as_bytes()),
                    ("Notes/photo.png", PNG),
                    ("Notes/list.txt", b"eggs"),
                ]),
                "export.zip",
            )
            .unwrap();
        let mut workspace = Workspace::new();
        let report = workspace.import_export(&mut export).unwrap();
        assert!(
            workspace.loaded_assets.is_empty(),
            "nothing waits in memory"
        );
        let page = workspace.page(report.created[0]).unwrap().clone();
        let BlockKind::Image { image } = page.blocks[1].kind else {
            panic!("an image block");
        };
        let BlockKind::File { file, size } = page.blocks[2].kind else {
            panic!("a file block");
        };
        assert_eq!(size, 4);
        assert_eq!(page.blocks[2].text, "list.txt");
        assert_eq!(workspace.asset(image).as_deref(), Some(PNG));
        assert_eq!(workspace.asset(file).as_deref(), Some(&b"eggs"[..]));
    }

    #[test]
    fn a_link_to_a_page_placed_elsewhere_becomes_a_mention() {
        let notes = format!("Notes {NOTES}.html");
        let other = format!("Other {DUNE}.html");
        let html = format!(
            r#"<article><h1 class="page-title">Notes</h1><div class="page-body"><figure class="link-to-page"><a data-notion-page-id="{DUNE}">Other</a></figure></div></article>"#
        );
        let mut export = ExportFiles::new();
        export
            .add_zip_bytes(
                zip_of(&[(notes.as_str(), html.as_bytes()), (other.as_str(), b"")]),
                "export.zip",
            )
            .unwrap();
        let mut workspace = Workspace::new();
        let report = workspace.import_export(&mut export).unwrap();
        assert_eq!(workspace.validate(), Ok(()));
        let notes_id = report.created[0];
        let block = &workspace.page(notes_id).unwrap().blocks[1];
        assert_eq!(
            block.marks[0].style,
            TextStyle::Mention {
                page: report.created[1]
            }
        );
        assert_eq!(
            report.pages[0].notes,
            ["a link to a page placed elsewhere became a mention"]
        );
    }
}
