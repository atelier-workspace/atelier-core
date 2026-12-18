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
//! The export is read through an `ImportReader`, one per format: nothing
//! here depends on a format.
//!
//! Databases are read first: their rows are the
//! pages they list (not their templates), and the pages that show them copy
//! their views. A database gets its properties and rows; each row page gets
//! its values, and the files of its file properties at its top. Its table
//! view gets the sorts and column widths the export gives.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use super::DocumentKind;
use super::atelier_import::AtelierFileImport;
use super::import_report::{excerpt, report_page};
use super::{ImageKind, Workspace};
use crate::block::{Block, BlockKind, INLINE_OBJECT_CHARACTER, TextMark, TextStyle};
use crate::database::{Database, Filter, View, ViewLayout};
use crate::dates::CalendarDate;
use crate::ids::{BlockId, DocumentId, PropertyId};
use crate::import::{
    COMMENTS_NOTE, ExportFiles, HtmlExportReader, ImportError, ImportReader, ImportedBlock,
    ImportedColumn, ImportedCover, ImportedDatabase, ImportedIcon, ImportedKind, ImportedLayout,
    ImportedPage, ImportedTree, ImportedView, MarkdownFolderReader, ObjectBundleReader,
    WorkspaceBackupReader, closest_symbol,
};
use crate::page::check_image_address;
use crate::page::{Page, PageCover, PageIcon};
use crate::whiteboard::{CARD_SPACING, CanvasPoint, Whiteboard};

/// What an import did: the documents it created, and every conversion it
/// made, page by page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportReport {
    /// The documents created, in the order they were placed.
    pub created: Vec<DocumentId>,
    /// The pages with something to report, in the import's order.
    pub pages: Vec<ImportedPageNotes>,
    /// What concerns the whole import, not one page.
    pub notes: Vec<String>,
    /// The page the import wrote about its conversions (ADR 0062), not
    /// counted in [`ImportReport::created`]; `None` when there was nothing
    /// to report.
    pub report_page: Option<DocumentId>,
    /// Documents whose cover the other app kept on the web. The core never
    /// goes to the web, so the app fetches them once the import is done, as
    /// for a cover chosen by its link (ADR 0080).
    pub web_covers: Vec<WebCover>,
}

/// A cover an import left on the web, for the app to fetch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebCover {
    /// The imported document it covers.
    pub document: DocumentId,
    /// The image's `https` address, checked by
    /// [`check_image_address`](crate::page::check_image_address).
    pub address: String,
    /// Which part of the image's height shows, as in
    /// [`PageCover::Image`]: the framing the other app kept.
    pub vertical_position: u8,
}

/// The conversions made on one imported page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportedPageNotes {
    /// The page, in the workspace.
    pub page: DocumentId,
    /// Its title.
    pub title: String,
    /// What was converted or left out, each sentence once.
    pub notes: Vec<ReportedNote>,
}

/// One conversion made on an imported page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReportedNote {
    /// What was converted or left out, as a sentence to show.
    pub message: String,
    /// The blocks of the page concerned; none for what concerns the page
    /// as a whole.
    pub blocks: Vec<BlockId>,
}

/// A note equals its sentence, wherever it happened.
impl PartialEq<&str> for ReportedNote {
    fn eq(&self, message: &&str) -> bool {
        self.message == *message
    }
}

/// Where an import puts the top of its export.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportDestination {
    /// After the top-level documents (a whole workspace).
    TopLevel,
    /// Under this page, after its sub-pages (a page and its sub-pages), or
    /// on this whiteboard, as cards under the ones it has.
    Under(DocumentId),
}

/// How many cards an import puts side by side on a whiteboard.
const CARDS_PER_ROW: usize = 4;
/// The height, in canvas units, of a row of imported cards.
const CARD_ROW_SPACING: f32 = 120.0;

/// How far an import has gone: `done` of `total` pieces of work (a
/// database read, a document built).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImportProgress {
    /// The pieces done.
    pub done: usize,
    /// Every piece, done or not.
    pub total: usize,
}

/// An import in progress, done a little at a time so the app stays
/// responsive: [`ImportJob::work`] for a few milliseconds at a time, then
/// [`ImportJob::finish`] adds everything to the workspace at once.
///
/// Nothing reaches the workspace's tree before `finish`: dropping the job
/// cancels the import. Only its files are written as it goes (so they
/// never all sit in memory); nothing uses them until `finish`, and the
/// tidying when the app quits deletes them (ADR 0022).
///
/// ```
/// use std::time::{Duration, Instant};
/// use atelier_core::{ExportFiles, ImportDestination, ImportError, ImportJob, Workspace};
///
/// // An export without pages is refused at once.
/// assert!(matches!(
///     ImportJob::new(ExportFiles::new(), ImportDestination::TopLevel),
///     Err(ImportError::NothingToImport)
/// ));
/// ```
pub struct ImportJob {
    export: ExportFiles,
    destination: ImportDestination,
    progress: ImportProgress,
    work: ImportWork,
}

/// What an import does with its export.
enum ImportWork {
    /// Another app's export, converted into Atelier's documents.
    Converting(Box<Conversion>),
    /// An Atelier file, copied with new ids (ADR 0091).
    Copying(Box<AtelierFileImport>),
}

/// The conversion of another app's export.
struct Conversion {
    writer: ImportWriter,
    /// The databases still to read, then the documents still to build.
    to_read: Vec<usize>,
    to_build: Vec<usize>,
}

impl ImportJob {
    /// Reads the documents of an HTML export and gets ready to import them
    /// at `destination`. Refused when the export holds nothing to import.
    pub fn new(export: ExportFiles, destination: ImportDestination) -> Result<Self, ImportError> {
        Self::with_reader(export, Box::new(HtmlExportReader), destination)
    }

    /// Reads a folder of Markdown notes linked to each other (or a `.zip`
    /// of one) and gets ready to import it at `destination`. Fill `export`
    /// from [`ExportFiles::keeping_inner_archives`], so that archives among
    /// the notes stay attachments. Refused when it holds no note.
    pub fn markdown_folder(
        export: ExportFiles,
        destination: ImportDestination,
    ) -> Result<Self, ImportError> {
        Self::with_reader(export, Box::<MarkdownFolderReader>::default(), destination)
    }

    /// Reads a workspace backup, a `.zip` listing its documents in
    /// `relation_map.json`, and gets ready to import it at `destination`.
    /// Refused when it holds no page.
    pub fn workspace_backup(
        export: ExportFiles,
        destination: ImportDestination,
    ) -> Result<Self, ImportError> {
        Self::with_reader(export, Box::<WorkspaceBackupReader>::default(), destination)
    }

    /// Reads an object bundle, a `.zip` of JSON objects listed by
    /// `index.json`, and gets ready to import it at `destination`. Fill
    /// `export` from [`ExportFiles::keeping_inner_archives`]. Refused when it
    /// holds no page or states a version of the format it doesn't know.
    pub fn object_bundle(
        export: ExportFiles,
        destination: ImportDestination,
    ) -> Result<Self, ImportError> {
        Self::with_reader(export, Box::<ObjectBundleReader>::default(), destination)
    }

    /// Reads an Atelier file (`.atelier`, ADR 0091) and gets ready to
    /// import its documents, as they are but with new ids, at
    /// `destination`. Fill `export` from [`ExportFiles::new`]. Refused when
    /// it isn't an Atelier file, holds no document, or was written by
    /// another version whose saved formats differ
    /// ([`ImportError::OlderAtelierFile`], [`ImportError::NewerAtelierFile`]).
    pub fn atelier_file(
        mut export: ExportFiles,
        destination: ImportDestination,
    ) -> Result<Self, ImportError> {
        if !AtelierFileImport::is_atelier_file(&mut export) {
            return Err(ImportError::NothingToImport);
        }
        let copying = AtelierFileImport::new(&mut export)?;
        Ok(Self {
            export,
            destination,
            progress: ImportProgress {
                done: 0,
                total: copying.total_work(),
            },
            work: ImportWork::Copying(Box::new(copying)),
        })
    }

    /// The same, for the format `reader` reads.
    fn with_reader(
        mut export: ExportFiles,
        mut reader: Box<dyn ImportReader>,
        destination: ImportDestination,
    ) -> Result<Self, ImportError> {
        let tree = reader.read_tree(&mut export)?;
        let to_read: Vec<usize> = (0..tree.documents.len())
            .rev()
            .filter(|&index| tree.documents[index].kind == ImportedKind::Database)
            .collect();
        // Until the databases are read, their rows (and templates) aren't
        // known: the total counts every document, refined once they are.
        let total = to_read.len() + tree.documents.len();
        Ok(Self {
            export,
            destination,
            progress: ImportProgress { done: 0, total },
            work: ImportWork::Converting(Box::new(Conversion {
                writer: ImportWriter::new(reader, tree),
                to_read,
                to_build: Vec::new(),
            })),
        })
    }

    /// How far the import has gone.
    pub fn progress(&self) -> ImportProgress {
        self.progress
    }

    /// Works until `deadline` (or the end), and returns whether everything
    /// is built: [`ImportJob::finish`] can then be called.
    ///
    /// A read-only workspace takes nothing: the job is done at once.
    pub fn work(&mut self, workspace: &mut Workspace, deadline: Instant) -> bool {
        if workspace.is_read_only() {
            return true;
        }
        loop {
            let worked = match &mut self.work {
                ImportWork::Converting(conversion) => {
                    conversion.work_once(workspace, &mut self.export, &mut self.progress)
                }
                ImportWork::Copying(copying) => copying.work_once(workspace, &mut self.export),
            };
            if !worked {
                return true;
            }
            self.progress.done += 1;
            if Instant::now() >= deadline {
                return self.is_built();
            }
        }
    }

    fn is_built(&self) -> bool {
        match &self.work {
            ImportWork::Converting(conversion) => conversion.is_built(),
            ImportWork::Copying(copying) => copying.is_done(),
        }
    }

    /// Whether the import needs `page` to stay where it is: the page it
    /// goes under, or one of that page's ancestors. The apps refuse to
    /// move or delete such a page until the import ends.
    pub fn protects(&self, workspace: &Workspace, page: DocumentId) -> bool {
        match self.destination {
            ImportDestination::TopLevel => false,
            ImportDestination::Under(destination) => {
                page == destination || workspace.ancestors(destination).contains(&page)
            }
        }
    }

    /// Adds everything built to the workspace at once (finishing the work
    /// first if [`ImportJob::work`] didn't), and returns the report. Like
    /// every change, it joins the open undo step: one undo step brings the
    /// workspace back to before the import.
    ///
    /// A read-only workspace takes nothing: the report says so, with
    /// nothing created.
    pub fn finish(mut self, workspace: &mut Workspace) -> ImportReport {
        if workspace.is_read_only() {
            return ImportReport {
                created: Vec::new(),
                pages: Vec::new(),
                notes: vec!["the workspace is read-only: nothing was imported".to_string()],
                report_page: None,
                web_covers: Vec::new(),
            };
        }
        while !self.work(
            workspace,
            Instant::now() + std::time::Duration::from_secs(3600),
        ) {}
        let mut notes = Vec::new();
        let destination = match self.destination {
            ImportDestination::Under(chosen)
                if workspace.info(chosen).is_some_and(|info| {
                    matches!(info.kind, DocumentKind::Page | DocumentKind::Whiteboard)
                }) && !workspace.is_in_trash(chosen) =>
            {
                Some(chosen)
            }
            ImportDestination::Under(_) => {
                notes.push(
                    "the page chosen to receive the import is gone: the import went to the top level".to_string(),
                );
                None
            }
            ImportDestination::TopLevel => None,
        };
        match self.work {
            ImportWork::Converting(conversion) => {
                let mut writer = conversion.writer;
                writer.report.notes.extend(notes);
                writer.add_to(workspace, destination)
            }
            ImportWork::Copying(copying) => copying.add_to(workspace, destination, notes),
        }
    }
}

impl Conversion {
    /// Does one piece of work: reads a database, plans, or builds a
    /// document. Returns `false` once there is none left.
    fn work_once(
        &mut self,
        workspace: &mut Workspace,
        export: &mut ExportFiles,
        progress: &mut ImportProgress,
    ) -> bool {
        if let Some(database) = self.to_read.pop() {
            self.writer.read_database(export, database);
        } else if !self.writer.planned {
            self.plan_building(progress);
            // Planning is not a piece of work of its own.
            return self.work_once(workspace, export, progress);
        } else if let Some(index) = self.to_build.pop() {
            match self.writer.tree.documents[index].kind {
                ImportedKind::Database => {
                    self.writer.build_database(workspace, export, index);
                }
                ImportedKind::Page => {
                    self.writer.build_page(workspace, export, index);
                }
                ImportedKind::Whiteboard => self.writer.build_whiteboard(index),
            }
        } else {
            return false;
        }
        true
    }

    /// Once the databases are read: what to build, databases first (the
    /// pages showing them copy their views), then the pages, each in the
    /// export's order.
    fn plan_building(&mut self, progress: &mut ImportProgress) {
        self.writer.plan();
        let tree = &self.writer.tree;
        let (databases, pages): (Vec<usize>, Vec<usize>) = self
            .writer
            .order
            .iter()
            .partition(|&&index| tree.documents[index].kind == ImportedKind::Database);
        // Taken from the end.
        self.to_build = pages
            .into_iter()
            .rev()
            .chain(databases.into_iter().rev())
            .collect();
        progress.total = progress.done + self.to_build.len();
    }

    fn is_built(&self) -> bool {
        self.to_read.is_empty() && self.writer.planned && self.to_build.is_empty()
    }
}

impl Workspace {
    /// Imports a whole export at once at the top level (see
    /// [`ImportJob`], which the apps use to show progress). Refused,
    /// changing nothing, when the export holds nothing to import.
    pub fn import_export(&mut self, export: ExportFiles) -> Result<ImportReport, ImportError> {
        if self.is_read_only() {
            return Err(ImportError::ReadOnly);
        }
        Ok(ImportJob::new(export, ImportDestination::TopLevel)?.finish(self))
    }
}

/// The import being built.
struct ImportWriter {
    /// What reads the export's format.
    reader: Box<dyn ImportReader>,
    tree: ImportedTree,
    /// Whether `order` and `parent_of` are computed (after the databases
    /// are read).
    planned: bool,
    /// The documents imported, parents before children.
    order: Vec<usize>,
    /// The whiteboards built, by index in the tree.
    whiteboards: HashMap<usize, Whiteboard>,
    /// The databases read, by index in the tree.
    databases: HashMap<usize, ImportedDatabase>,
    /// The properties each built database gave its imported properties, in
    /// the same order (`None` when one was refused).
    property_ids: HashMap<usize, Vec<Option<PropertyId>>>,
    /// Each database before its views were set up, with its title property:
    /// a view block with its own views starts from it.
    unviewed: HashMap<usize, (Database, PropertyId)>,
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

impl ImportWriter {
    fn new(reader: Box<dyn ImportReader>, tree: ImportedTree) -> Self {
        Self {
            reader,
            tree,
            planned: false,
            order: Vec::new(),
            databases: HashMap::new(),
            whiteboards: HashMap::new(),
            property_ids: HashMap::new(),
            unviewed: HashMap::new(),
            parent_of: HashMap::new(),
            built: HashMap::new(),
            moved_to_top_level: HashSet::new(),
            report: ImportReport::default(),
        }
    }

    fn read_database(&mut self, export: &mut ExportFiles, index: usize) {
        let database = self.reader.read_database(export, &self.tree, index);
        self.databases.insert(index, database);
    }

    /// Computes the documents to import and their parents, once the
    /// databases are read (a database's children are its rows, not its
    /// templates).
    fn plan(&mut self) {
        let tree = &self.tree;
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
            match self.databases.get(&index) {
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
        self.order = order;
        self.parent_of = parent_of;
        self.planned = true;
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
        let content = self.reader.read_page(export, &self.tree, index);
        let mut notes = Vec::new();
        let title = content
            .as_ref()
            .map_or_else(|_| document.title.clone(), |content| content.title.clone());
        let mut database = Page::new_database(title.clone());
        database.id = document.id;
        if let Ok(content) = &content {
            database.icon = page_icon(content, &mut notes);
            database.cover = page_cover(workspace, export, content, &mut notes);
            if let Some(cover) = web_cover(database.id, content) {
                self.report.web_covers.push(cover);
            }
            // Its other notes are about blocks, which a database has none of.
            if content
                .notes
                .iter()
                .any(|kept| kept.message == COMMENTS_NOTE)
            {
                note(&mut notes, COMMENTS_NOTE);
            }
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
                .collect::<Vec<_>>();
            for row in &imported.rows {
                source.add_row(self.id_of(row.document));
            }
            self.unviewed.insert(index, (built.clone(), title_property));
            set_up_views(built, title_property, &ids, &imported.views, &mut notes);
            self.property_ids.insert(index, ids);
        }
        self.built.insert(index, database);
        self.keep_notes(index, title, on_the_page(notes));
    }

    fn build_page(&mut self, workspace: &mut Workspace, export: &mut ExportFiles, index: usize) {
        let document = &self.tree.documents[index];
        let mut notes = Vec::new();
        let content = self.reader.read_page(export, &self.tree, index);
        let content = content.unwrap_or_else(|error| {
            add_reported_note(
                &mut notes,
                &format!("its content couldn't be read: {error}"),
                None,
            );
            ImportedPage {
                title: document.title.clone(),
                icon: None,
                cover: None,
                blocks: Vec::new(),
                notes: Vec::new(),
            }
        });
        // What the writer converts, to tie to the block it made.
        let mut converted: Vec<ReportedNote> = Vec::new();
        // For each position of the content, the last block made so far.
        let mut anchors: Vec<Option<BlockId>> = Vec::new();
        let children: Vec<usize> = document
            .children
            .iter()
            .copied()
            .filter(|child| self.parent_of.get(child) == Some(&Some(index)))
            .collect();
        let mut linked_children: HashSet<usize> = HashSet::new();
        let mut blocks = vec![Block::new(BlockKind::Title, content.title.clone())];
        for imported in &content.blocks {
            let mut raised: Vec<String> = Vec::new();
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
                                    &mut raised,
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
                    if let Some(block) = file_block(
                        workspace,
                        export,
                        path,
                        name,
                        *is_image,
                        *depth,
                        &mut raised,
                    ) {
                        blocks.push(block);
                    }
                }
                ImportedBlock::DatabaseView {
                    database,
                    depth,
                    views,
                } => {
                    let shown = self
                        .index_with_id(*database)
                        .filter(|&index| self.tree.documents[index].kind == ImportedKind::Database);
                    if let Some(database_index) = shown {
                        let mut view_block = Block::new(
                            BlockKind::DatabaseView {
                                database: *database,
                            },
                            "",
                        )
                        .at_depth(*depth);
                        view_block.views = self.block_views(database_index, views, &mut raised);
                        blocks.push(view_block);
                        // A database of this page shown in it lives at the top
                        // level, like one made in a page (ADR 0023).
                        if children.contains(&database_index)
                            && !linked_children.contains(&database_index)
                        {
                            linked_children.insert(database_index);
                            self.moved_to_top_level.insert(database_index);
                        }
                    } else {
                        note(
                            &mut raised,
                            "a database shown in the page isn't in the export",
                        );
                    }
                }
            }
            let anchor = last_content_block(&blocks);
            for message in raised {
                add_reported_note(&mut converted, &message, anchor);
            }
            anchors.push(anchor);
        }
        // The reader's notes, from places in the content to blocks.
        for read in &content.notes {
            add_reported_note(&mut notes, &read.message, None);
            for &position in &read.positions {
                let anchor = anchors.get(position).or(anchors.last()).copied().flatten();
                add_reported_note(&mut notes, &read.message, anchor);
            }
        }
        for reported in converted {
            add_reported_note(&mut notes, &reported.message, None);
            for block in reported.blocks {
                add_reported_note(&mut notes, &reported.message, Some(block));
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
                let mut raised = Vec::new();
                let block = file_block(workspace, export, path, name, is_image, 0, &mut raised);
                let anchor = block.as_ref().map(|block| block.id);
                for message in raised {
                    add_reported_note(&mut notes, &message, anchor);
                }
                file_blocks.extend(block);
            }
            blocks.splice(1..1, file_blocks);
        }
        let mut page = Page::from_blocks(blocks);
        page.id = document.id;
        let mut on_page = Vec::new();
        page.icon = page_icon(&content, &mut on_page);
        page.cover = page_cover(workspace, export, &content, &mut on_page);
        if let Some(cover) = web_cover(page.id, &content) {
            self.report.web_covers.push(cover);
        }
        if let Some((database_index, row)) = row {
            self.set_values(database_index, &row.values, &mut page, &mut on_page);
        }
        page.normalize_depths();
        if page.validate().is_err() {
            for block in &mut page.blocks {
                block.depth = 0;
            }
            note(&mut on_page, "nested blocks were put at the top level");
        }
        for message in on_page {
            add_reported_note(&mut notes, &message, None);
        }
        self.built.insert(index, page);
        self.keep_notes(index, content.title, notes);
    }

    /// The views of a view block showing a database: its own, or else the
    /// database's.
    fn block_views(
        &self,
        database_index: usize,
        views: &[ImportedView],
        notes: &mut Vec<String>,
    ) -> Vec<View> {
        let built = self.built[&database_index].database.as_ref();
        let own = self
            .unviewed
            .get(&database_index)
            .filter(|_| !views.is_empty())
            .map(|(unviewed, title)| {
                let mut database = unviewed.clone();
                let ids = &self.property_ids[&database_index];
                set_up_views(&mut database, *title, ids, views, notes);
                database
            });
        own.as_ref()
            .or(built)
            .map(|database| {
                database
                    .views()
                    .iter()
                    .map(View::copy_with_new_id)
                    .collect()
            })
            .unwrap_or_default()
    }

    fn build_whiteboard(&mut self, index: usize) {
        let read = self.reader.read_whiteboard(&self.tree, index);
        let document = &self.tree.documents[index];
        let mut board = Whiteboard::new(document.title.clone());
        board.id = document.id;
        for (card, position) in read.cards {
            if self.parent_of.get(&card) == Some(&Some(index)) && position.is_finite() {
                board.place_document_card(self.id_of(card), position);
            }
        }
        let title = board.title.clone();
        self.whiteboards.insert(index, board);
        self.keep_notes(index, title, on_the_page(read.notes));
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

    fn keep_notes(&mut self, index: usize, title: String, notes: Vec<ReportedNote>) {
        if !notes.is_empty() {
            self.report.pages.push(ImportedPageNotes {
                page: self.id_of(index),
                title,
                notes,
            });
        }
    }

    /// Adds every built document to the workspace, parents' places first.
    /// The top of the export goes under `destination` (after its
    /// sub-pages), or at the top level.
    fn add_to(
        mut self,
        workspace: &mut Workspace,
        destination: Option<DocumentId>,
    ) -> ImportReport {
        workspace.remember_root_documents_before_change();
        let mut under_destination = Vec::new();
        for &index in &self.order {
            if let Some(mut board) = self.whiteboards.remove(&index) {
                let parent = self.parent_of[&index];
                board.parent = match parent {
                    Some(parent) => Some(self.tree.documents[parent].id),
                    None => destination,
                };
                let board_id = board.id;
                workspace.remember_before_change(board_id);
                if board.parent.is_none() {
                    workspace.root_documents.push(board_id);
                    workspace.root_order_changed = true;
                } else if parent.is_none() {
                    under_destination.push(board_id);
                }
                workspace.add_loaded_whiteboard(board);
                self.report.created.push(board_id);
                continue;
            }
            let Some(mut page) = self.built.remove(&index) else {
                continue;
            };
            let parent = self.parent_of[&index];
            let moved = self.moved_to_top_level.contains(&index);
            if moved && let Some(database) = &mut page.database {
                database.mark_made_in_a_page();
            }
            page.parent = match parent {
                _ if moved => None,
                Some(parent) => Some(self.tree.documents[parent].id),
                None => destination,
            };
            let page_id = page.id;
            workspace.remember_before_change(page_id);
            if page.parent.is_none() {
                workspace.root_documents.push(page_id);
                workspace.root_order_changed = true;
            } else if parent.is_none() && !moved {
                under_destination.push(page_id);
            }
            workspace.add_loaded_page(page);
            self.report.created.push(page_id);
        }
        if let Some(destination) = destination {
            place_under_destination(workspace, destination, &under_destination);
        }
        self.report
            .notes
            .extend(self.reader.closing_notes(&self.tree));
        self.report.pages.sort_by_key(|notes| {
            self.report
                .created
                .iter()
                .position(|&created| created == notes.page)
        });
        self.add_report_page(workspace, destination);
        self.report
    }

    /// Writes the report as a page of the workspace (see
    /// [`add_report_page`]).
    fn add_report_page(&mut self, workspace: &mut Workspace, destination: Option<DocumentId>) {
        add_report_page(workspace, &mut self.report, destination);
    }
}

/// Lists `imported`, the documents placed under `destination`, there: as
/// cards on a whiteboard, as page blocks in a page.
pub(super) fn place_under_destination(
    workspace: &mut Workspace,
    destination: DocumentId,
    imported: &[DocumentId],
) {
    if imported.is_empty() {
        return;
    }
    let on_board = workspace.edit_whiteboard(destination, |board| {
        place_cards(board, imported);
    });
    if on_board.is_none() {
        workspace.edit_page(destination, |page| {
            for document in imported {
                page.append_page_block(*document);
            }
        });
    }
}

/// Writes the report as a page of the workspace, next to what was
/// imported: last under `destination`, or last at the top level. Nothing
/// when there is nothing to report.
pub(super) fn add_report_page(
    workspace: &mut Workspace,
    report: &mut ImportReport,
    destination: Option<DocumentId>,
) {
    let excerpt = |page, block| excerpt_of(workspace, page, block);
    let Some(mut page) = report_page(report, CalendarDate::today(), excerpt) else {
        return;
    };
    page.parent = destination;
    let page_id = page.id;
    workspace.remember_before_change(page_id);
    if destination.is_none() {
        workspace.root_documents.push(page_id);
        workspace.root_order_changed = true;
    }
    workspace.add_loaded_page(page);
    if let Some(destination) = destination {
        workspace.edit_page(destination, |parent| parent.append_page_block(page_id));
    }
    report.report_page = Some(page_id);
}

/// A few words of `block`, for the report to show.
fn excerpt_of(workspace: &Workspace, page: DocumentId, block: BlockId) -> Option<String> {
    let block = workspace
        .page(page)?
        .blocks
        .iter()
        .find(|kept| kept.id == block)?;
    Some(excerpt(block))
}

/// Puts a card for each of `documents` on the board, in rows under the cards
/// it already has.
pub(super) fn place_cards(board: &mut Whiteboard, documents: &[DocumentId]) {
    let positions = board.elements.iter().map(|element| element.frame.origin);
    let start = positions
        .reduce(|corner, position| {
            CanvasPoint::new(corner.x.min(position.x), corner.y.max(position.y))
        })
        .map_or_else(CanvasPoint::default, |corner| {
            CanvasPoint::new(corner.x, corner.y + CARD_ROW_SPACING)
        });
    for (place, &document) in documents.iter().enumerate() {
        let column = (place % CARDS_PER_ROW) as f32;
        let row = (place / CARDS_PER_ROW) as f32;
        let position = CanvasPoint::new(
            start.x + column * CARD_SPACING,
            start.y + row * CARD_ROW_SPACING,
        );
        board.place_document_card(document, position);
    }
}

/// Gives a new database the views read from the export, the first one in
/// place of its table. `ids` are the properties added for the imported ones.
fn set_up_views(
    database: &mut Database,
    title: PropertyId,
    ids: &[Option<PropertyId>],
    imported: &[ImportedView],
    notes: &mut Vec<String>,
) {
    let Some(first) = database.views().first().map(|view| view.id) else {
        return;
    };
    let id_of = |index: usize| ids.get(index).copied().flatten();
    let property_of = |column: ImportedColumn| match column {
        ImportedColumn::Title => Some(title),
        ImportedColumn::Property(index) => id_of(index),
    };
    for (place, view) in imported.iter().enumerate() {
        let layout = match view.layout {
            ImportedLayout::Table => ViewLayout::Table,
            ImportedLayout::Gallery => ViewLayout::Gallery,
            ImportedLayout::Board { group_by } => ViewLayout::Board {
                group_by: group_by.and_then(id_of),
            },
        };
        let mut views = database.views_mut();
        let view_id = if place == 0 {
            // A property a board can't be grouped by leaves it its usual one.
            if views.set_view_layout(first, layout).is_err() {
                let _ = views.set_view_layout(first, ViewLayout::Board { group_by: None });
            }
            first
        } else {
            views.add_view(layout.label(), layout)
        };
        // The calls below only fail for an unknown view or property, the
        // title where it can't be, or a width that isn't a number.
        if let Some(name) = &view.name {
            let _ = views.rename_view(view_id, name.clone());
        }
        for &(column, direction) in &view.sorts {
            if let Some(property) = property_of(column) {
                let _ = views.set_sort(view_id, property, direction);
            }
        }
        for (column, condition) in &view.filters {
            let added = property_of(*column).map(|property| {
                views.add_filter(
                    view_id,
                    Filter {
                        property,
                        condition: condition.clone(),
                    },
                )
            });
            if !matches!(added, Some(Ok(_))) {
                note(notes, "a filter that doesn't fit its property was left out");
            }
        }
        for &(column, width) in &view.column_widths {
            if let Some(property) = property_of(column) {
                let _ = views.set_column_width(view_id, property, width);
            }
        }
        for property in view.order.iter().copied().filter_map(id_of) {
            let _ = views.move_property(view_id, property, None);
        }
        for property in view.hidden.iter().copied().filter_map(id_of) {
            let _ = views.set_property_hidden(view_id, property, true);
        }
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

/// The page's icon: an emoji is kept; the other app's symbols become the
/// closest Atelier symbol, or are left out (ADR 0024, step 4).
fn page_icon(content: &ImportedPage, notes: &mut Vec<String>) -> Option<PageIcon> {
    match &content.icon {
        Some(ImportedIcon::Emoji(emoji)) => Some(PageIcon::emoji(emoji.clone())),
        Some(ImportedIcon::Symbol(name)) => match closest_symbol(name) {
            Some(symbol) => {
                note(notes, "its icon became the closest Atelier symbol");
                Some(PageIcon::symbol(symbol))
            }
            None => {
                note(
                    notes,
                    "its icon was left out: Atelier has no symbol close to it",
                );
                None
            }
        },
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
    let cover = content.cover.as_ref()?;
    // A cover on the web is fetched by the app afterwards (`web_cover`).
    if is_on_the_web(cover) {
        return None;
    }
    if !export.contains(&cover.source) {
        note(notes, "its cover isn't in the export");
        return None;
    }
    let image = export
        .read(&cover.source)
        .ok()
        .and_then(|bytes| workspace.save_image_now(bytes).ok());
    if image.is_none() {
        note(notes, "its cover couldn't be added");
    }
    image.map(|image| PageCover::Image {
        image,
        vertical_position: cover.vertical_position,
    })
}

/// The page's cover when the other app kept it on the web (readers give
/// an `https` address instead of a path of the export), for `document`.
fn web_cover(document: DocumentId, content: &ImportedPage) -> Option<WebCover> {
    let cover = content.cover.as_ref()?;
    if !is_on_the_web(cover) {
        return None;
    }
    let address = check_image_address(&cover.source).ok()?;
    Some(WebCover {
        document,
        address,
        vertical_position: cover.vertical_position,
    })
}

/// Whether the reader gave the cover's web address rather than a path of
/// the export.
fn is_on_the_web(cover: &ImportedCover) -> bool {
    cover.source.starts_with("https://")
}

/// Whether a file's name says it is an image Atelier shows.
fn has_image_extension(name: &str) -> bool {
    let extension = name.rsplit_once('.').map_or("", |(_, extension)| extension);
    ["png", "jpg", "jpeg", "gif", "webp"]
        .iter()
        .any(|image| extension.eq_ignore_ascii_case(image))
}

/// Notes about a document as a whole.
fn on_the_page(messages: Vec<String>) -> Vec<ReportedNote> {
    let mut notes = Vec::new();
    for message in messages {
        add_reported_note(&mut notes, &message, None);
    }
    notes
}

/// Adds `message` once to a page's notes, and `block` to its places.
fn add_reported_note(notes: &mut Vec<ReportedNote>, message: &str, block: Option<BlockId>) {
    let index = notes
        .iter()
        .position(|note| note.message == message)
        .unwrap_or_else(|| {
            notes.push(ReportedNote {
                message: message.to_string(),
                blocks: Vec::new(),
            });
            notes.len() - 1
        });
    let blocks = &mut notes[index].blocks;
    if let Some(block) = block
        && !blocks.contains(&block)
    {
        blocks.push(block);
    }
}

/// The last block made from a page's content, its title aside.
fn last_content_block(blocks: &[Block]) -> Option<BlockId> {
    blocks
        .last()
        .filter(|block| block.kind != BlockKind::Title)
        .map(|block| block.id)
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
    use crate::database::{MAX_COLUMN_WIDTH, MIN_COLUMN_WIDTH, Sort, SortDirection};
    use crate::import::ImportedDocument;
    use crate::page::COVER_POSITION_MAX;
    use crate::test_support::zip_of;

    const NOTES: &str = "0123456789abcdef0123456789abcdef";
    const BOOKS: &str = "22222222222222222222222222222222";
    const DUNE: &str = "33333333333333333333333333333333";

    /// A made-up format: one page, whatever the export holds.
    struct OnePageReader;

    impl ImportReader for OnePageReader {
        fn read_tree(&mut self, _export: &mut ExportFiles) -> Result<ImportedTree, ImportError> {
            Ok(ImportedTree {
                documents: vec![ImportedDocument {
                    id: DocumentId::new(),
                    source_id: "only".into(),
                    kind: ImportedKind::Page,
                    title: "Only".into(),
                    children: Vec::new(),
                    content_path: String::new(),
                }],
                top_level: vec![0],
            })
        }

        fn read_database(
            &mut self,
            _export: &mut ExportFiles,
            _tree: &ImportedTree,
            _database: usize,
        ) -> ImportedDatabase {
            unreachable!("this format has no database")
        }

        fn read_page(
            &mut self,
            _export: &mut ExportFiles,
            tree: &ImportedTree,
            document: usize,
        ) -> Result<ImportedPage, ImportError> {
            Ok(ImportedPage {
                title: tree.documents[document].title.clone(),
                icon: None,
                cover: None,
                blocks: vec![ImportedBlock::Ready(Block::new(
                    BlockKind::Paragraph,
                    "Hello",
                ))],
                notes: Vec::new(),
            })
        }
    }

    #[test]
    fn the_writer_imports_what_any_reader_gives_it() {
        let mut workspace = Workspace::new();
        let report = ImportJob::with_reader(
            ExportFiles::new(),
            Box::new(OnePageReader),
            ImportDestination::TopLevel,
        )
        .unwrap()
        .finish(&mut workspace);
        assert_eq!(workspace.validate(), Ok(()));
        assert_eq!(report.notes, Vec::<String>::new());
        let page = workspace.page(report.created[0]).unwrap();
        assert_eq!(page.blocks[1].text, "Hello");
    }

    /// A page whose link to a page placed elsewhere is reported, imported
    /// at `destination`.
    fn import_with_a_conversion(
        workspace: &mut Workspace,
        destination: ImportDestination,
    ) -> ImportReport {
        let notes = format!("Notes {NOTES}.html");
        let html = format!(
            r#"<article><h1 class="page-title">Notes</h1><div class="page-body"><figure class="link-to-page"><a data-notion-page-id="{DUNE}">Other</a></figure></div></article>"#
        );
        let other = format!("Other {DUNE}.html");
        let mut export = ExportFiles::new();
        export
            .add_zip_bytes(
                zip_of(&[(notes.as_str(), html.as_bytes()), (other.as_str(), b"")]),
                "export.zip",
            )
            .unwrap();
        ImportJob::new(export, destination)
            .unwrap()
            .finish(workspace)
    }

    #[test]
    fn a_cover_kept_on_the_web_is_left_for_the_app_to_fetch() {
        let mut workspace = Workspace::new();
        let notes = format!("Notes {NOTES}.html");
        let html = r#"<article><header><img class="page-cover-image" src="https://images.example.com/sky.jpg"/><h1 class="page-title">Notes</h1></header><div class="page-body"></div></article>"#;
        let mut export = ExportFiles::new();
        export
            .add_zip_bytes(zip_of(&[(notes.as_str(), html.as_bytes())]), "export.zip")
            .unwrap();
        let report = ImportJob::new(export, ImportDestination::TopLevel)
            .unwrap()
            .finish(&mut workspace);
        let page = report.created[0];
        assert_eq!(
            report.web_covers,
            [WebCover {
                document: page,
                address: "https://images.example.com/sky.jpg".to_string(),
                vertical_position: COVER_POSITION_MAX / 2,
            }]
        );
        assert_eq!(workspace.page(page).unwrap().cover, None, "fetched later");
        assert_eq!(workspace.validate(), Ok(()));
    }

    /// Imports one page whose header is `header` (its cover), with the
    /// export's other `files`.
    fn import_page_with_header(
        workspace: &mut Workspace,
        header: &str,
        files: &[(&str, &[u8])],
    ) -> ImportReport {
        let notes = format!("Notes {NOTES}.html");
        let html = format!(
            r#"<article><header>{header}<h1 class="page-title">Notes</h1></header><div class="page-body"></div></article>"#
        );
        let mut entries = vec![(notes.as_str(), html.as_bytes())];
        entries.extend_from_slice(files);
        let mut export = ExportFiles::new();
        export
            .add_zip_bytes(zip_of(&entries), "export.zip")
            .unwrap();
        ImportJob::new(export, ImportDestination::TopLevel)
            .unwrap()
            .finish(workspace)
    }

    #[test]
    fn a_cover_of_the_export_keeps_the_part_of_the_image_it_showed() {
        let mut workspace = Workspace::new();
        let report = import_page_with_header(
            &mut workspace,
            r#"<img class="page-cover-image" src="Notes/sky.png" style="object-position:center 22.18%"/>"#,
            &[("Notes/sky.png", b"\x89PNG\r\n\x1a\n sky pixels")],
        );
        let cover = workspace.page(report.created[0]).unwrap().cover.unwrap();
        assert_eq!(cover.vertical_position(), Some(22));
    }

    #[test]
    fn a_cover_on_the_web_keeps_the_part_of_the_image_it_showed() {
        let mut workspace = Workspace::new();
        let report = import_page_with_header(
            &mut workspace,
            r#"<img class="page-cover-image" src="https://images.example.com/sky.jpg" style="object-position:center 75%"/>"#,
            &[],
        );
        assert_eq!(report.web_covers[0].vertical_position, 75);
    }

    #[test]
    fn a_cover_missing_from_the_export_is_reported() {
        let mut workspace = Workspace::new();
        let report = import_page_with_header(
            &mut workspace,
            r#"<img class="page-cover-image" src="Notes/forgotten.jpg"/>"#,
            &[],
        );
        assert_eq!(workspace.page(report.created[0]).unwrap().cover, None);
        let messages: Vec<&str> = report.pages[0]
            .notes
            .iter()
            .map(|note| note.message.as_str())
            .collect();
        assert_eq!(messages, ["its cover isn't in the export"]);
    }

    #[test]
    fn the_report_of_an_import_under_a_page_goes_last_under_it() {
        let mut workspace = Workspace::new();
        let destination = workspace.create_page("Home");
        let report =
            import_with_a_conversion(&mut workspace, ImportDestination::Under(destination));
        assert_eq!(workspace.validate(), Ok(()));
        let report_page = report.report_page.unwrap();
        assert!(!report.created.contains(&report_page));
        assert_eq!(
            workspace.info(destination).unwrap().children.last(),
            Some(&report_page)
        );
        let last = workspace.page(destination).unwrap().blocks.last().unwrap();
        assert_eq!(last.kind, BlockKind::Page { page: report_page });
    }

    #[test]
    fn one_undo_takes_the_report_back_with_the_import() {
        let mut workspace = Workspace::new();
        let caret = crate::PageCaret {
            page: DocumentId::new(),
            caret: crate::Caret::new(0, 0),
        };
        workspace.start_undo_step(caret, crate::EditKind::Other);
        let report = import_with_a_conversion(&mut workspace, ImportDestination::TopLevel);
        assert!(report.report_page.is_some());
        workspace.undo(caret);
        assert!(workspace.root_documents().is_empty());
    }

    #[test]
    fn an_import_step_belongs_to_the_import_and_one_undo_takes_it_back() {
        let mut workspace = Workspace::new();
        let caret = crate::PageCaret {
            page: DocumentId::new(),
            caret: crate::Caret::new(0, 0),
        };
        workspace.start_undo_step_as(crate::Actor::Import, caret, crate::EditKind::Other);
        import_with_a_conversion(&mut workspace, ImportDestination::TopLevel);

        assert_eq!(workspace.undo_actor(), Some(&crate::Actor::Import));
        workspace.undo(caret);
        assert!(workspace.root_documents().is_empty());
    }

    #[test]
    fn an_import_under_a_whiteboard_adds_its_documents_as_cards() {
        let mut workspace = Workspace::new();
        let board = workspace.create_whiteboard("Ideas");
        let job = ImportJob::with_reader(
            ExportFiles::new(),
            Box::new(OnePageReader),
            ImportDestination::Under(board),
        )
        .unwrap();
        let report = job.finish(&mut workspace);

        let page = report.created[0];
        assert_eq!(workspace.info(board).unwrap().children, [page]);
        assert!(workspace.whiteboard(board).unwrap().card_of(page).is_some());
        assert!(!workspace.root_documents().contains(&page));
        assert!(report.notes.is_empty());
        assert_eq!(workspace.validate(), Ok(()));
    }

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
        let report = workspace.import_export(export).unwrap();
        assert_eq!(workspace.validate(), Ok(()));
        let [notes_id, books_id] = [report.created[0], report.created[1]];
        let report_page = report.report_page.unwrap();
        assert_eq!(
            workspace.root_documents(),
            [notes_id, books_id, report_page]
        );
        assert!(workspace.info(books_id).unwrap().made_in_a_page);
        // The sidebar shows it through the page only.
        assert_eq!(workspace.top_level_in_sidebar(), [notes_id, report_page]);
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
        let report = workspace.import_export(export).unwrap();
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
        let report = workspace.import_export(export).unwrap();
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

    /// A row page holding these properties, in this order.
    fn row_page(title: &str, properties: &[(&str, &str, &str)]) -> String {
        let lines: String = properties
            .iter()
            .map(|(kind, name, value)| {
                format!(
                    r#"<tr class="property-row property-row-{kind}"><th>{name}</th><td>{value}</td></tr>"#
                )
            })
            .collect();
        format!(
            r#"<article><h1 class="page-title">{title}</h1><table class="properties"><tbody>{lines}</tbody></table><div class="page-body"></div></article>"#
        )
    }

    /// Imports the database "Books": its page (`description` and `body`),
    /// its CSV and the page of its row "Dune".
    fn import_books(
        description: &str,
        body: &str,
        csv: &str,
        row: &[(&str, &str, &str)],
    ) -> (Workspace, ImportReport, DocumentId) {
        let books = format!("Books {BOOKS}.html");
        let table = format!("Books {BOOKS}_all.csv");
        let dune = format!("Books/Dune {DUNE}.html");
        let books_html = format!(
            r#"<article><header><h1 class="page-title">Books</h1><p class="page-description">{description}</p></header><div class="page-body">{body}</div></article>"#
        );
        let dune_html = row_page("Dune", row);
        let mut export = ExportFiles::new();
        export
            .add_zip_bytes(
                zip_of(&[
                    (books.as_str(), books_html.as_bytes()),
                    (table.as_str(), csv.as_bytes()),
                    (dune.as_str(), dune_html.as_bytes()),
                ]),
                "export.zip",
            )
            .unwrap();
        let mut workspace = Workspace::new();
        let report = workspace.import_export(export).unwrap();
        assert_eq!(workspace.validate(), Ok(()));
        let books_id = report.created[0];
        (workspace, report, books_id)
    }

    fn property_named(workspace: &mut Workspace, database: DocumentId, name: &str) -> PropertyId {
        let database = workspace.open_database(database).unwrap();
        database
            .source()
            .properties()
            .iter()
            .find(|property| property.name == name)
            .unwrap()
            .id
    }

    fn property_names(workspace: &mut Workspace, database: DocumentId) -> Vec<String> {
        let database = workspace.open_database(database).unwrap();
        database
            .source()
            .properties()
            .iter()
            .map(|property| property.name.clone())
            .collect()
    }

    fn page_notes(report: &ImportReport, page: DocumentId) -> Vec<String> {
        report
            .pages
            .iter()
            .filter(|notes| notes.page == page)
            .flat_map(|notes| notes.notes.iter().map(|note| note.message.clone()))
            .collect()
    }

    #[test]
    fn listed_sorts_are_applied_to_the_view_and_listed_filters_reported() {
        let body = "<b>Metadata: Filters &amp; Sorts</b><table><tbody>\
            <tr><th>Property name</th><th>Type</th><th>Condition</th></tr>\
            <tr><td>Genre</td><td>Filter</td><td></td></tr>\
            <tr><td>Pages</td><td>Sort</td><td>Descending</td></tr>\
            <tr><td>Name</td><td>Sort</td><td>Ascending</td></tr>\
            <tr><td>Gone</td><td>Sort</td><td>Ascending</td></tr>\
            </tbody></table>";
        let (mut workspace, report, books) = import_books(
            "",
            body,
            "Name,Genre,Pages\nDune,SF,412\n",
            &[("select", "Genre", ""), ("number", "Pages", "412")],
        );
        let pages = property_named(&mut workspace, books, "Pages");
        let title = property_named(&mut workspace, books, "Name");
        let database = workspace.open_database(books).unwrap();
        assert_eq!(
            database.views()[0].sorts,
            [
                Sort {
                    property: pages,
                    direction: SortDirection::Descending
                },
                Sort {
                    property: title,
                    direction: SortDirection::Ascending
                },
            ]
        );
        assert!(database.views()[0].filters.is_empty());
        let notes = page_notes(&report, books);
        assert!(notes.contains(
            &"the filter on “Genre” was left out: the export doesn't give its value".to_string()
        ));
        assert!(notes.contains(&"a sort on a property left out was dropped".to_string()));
    }

    #[test]
    fn columns_listed_by_a_csv_take_the_order_of_the_rows_pages() {
        let (mut workspace, _, books) = import_books(
            "",
            "",
            "Name,Author,Genre,Pages,Unseen\nDune,Herbert,SF,412,\n",
            &[
                ("number", "Pages", "412"),
                ("text", "Author", "Herbert"),
                ("select", "Genre", ""),
            ],
        );
        assert_eq!(
            property_names(&mut workspace, books),
            ["Name", "Pages", "Author", "Genre", "Unseen"]
        );
    }

    #[test]
    fn a_database_tables_column_order_is_kept() {
        let body = r#"<table class="collection-content"><thead><tr><th>Name</th><th>Author</th><th>Pages</th></tr></thead></table>"#;
        let (mut workspace, _, books) = import_books(
            "",
            body,
            "",
            &[("number", "Pages", "412"), ("text", "Author", "Herbert")],
        );
        assert_eq!(
            property_names(&mut workspace, books),
            ["Name", "Author", "Pages"]
        );
    }

    #[test]
    fn a_database_description_is_reported_as_left_out() {
        let (_, report, books) = import_books("What I read.", "", "Name\nDune\n", &[]);
        let note = "its description was left out: databases don't have one".to_string();
        assert!(page_notes(&report, books).contains(&note));
        let (_, report, books) = import_books("", "", "Name\nDune\n", &[]);
        assert!(!page_notes(&report, books).contains(&note));
    }

    #[test]
    fn column_widths_in_proportions_become_pixels_around_the_default() {
        // "Pages" and "Author" have the most frequent width: the default.
        let body = r#"<table class="collection-content"><colgroup>
            <col style="width:35%"/><col style="width:10%"/><col style="width:10%"/>
            <col style="width:15%"/><col style="width:1%"/><col style="width:60%"/>
            </colgroup><thead><tr><th>Name</th><th>Pages</th><th>Author</th><th>Genre</th>
            <th>Tiny</th><th>Huge</th></tr></thead></table>"#;
        let (mut workspace, report, books) = import_books("", body, "", &[]);
        let names = ["Name", "Pages", "Author", "Genre", "Tiny", "Huge"];
        let ids = names.map(|name| property_named(&mut workspace, books, name));
        let view = workspace.open_database(books).unwrap().views()[0].clone();
        assert_eq!(
            ids.map(|property| view.column_width(property)),
            [
                Some(700.),
                None,
                None,
                Some(300.),
                Some(MIN_COLUMN_WIDTH),
                Some(MAX_COLUMN_WIDTH),
            ]
        );
        assert!(
            page_notes(&report, books).contains(&"its column widths are approximate".to_string())
        );
    }

    #[test]
    fn the_report_says_the_export_has_no_views_nor_hidden_columns() {
        let (_, report, _) = import_books("", "", "Name\nDune\n", &[]);
        assert_eq!(
            report.notes,
            [
                "the export doesn't describe databases' views or hidden columns: each database got one table view showing every property"
            ]
        );
    }

    #[test]
    fn a_database_without_its_page_takes_order_and_widths_from_a_page_showing_it() {
        let notes = format!("Notes {NOTES}.html");
        let table = format!("Notes/Books {BOOKS}.csv");
        let dune = format!("Notes/Books/Dune {DUNE}.html");
        let notes_html = format!(
            r#"<article><h1 class="page-title">Notes</h1><div class="page-body"><div class="collection-content"><table class="collection-content"><colgroup><col style="width:30%"/><col style="width:10%"/><col style="width:10%"/><col style="width:15%"/></colgroup><thead><tr><th>Name</th><th>Pages</th><th>Author</th><th>Genre</th></tr></thead><tbody><tr><td><a data-notion-page-id="{DUNE}">Dune</a></td></tr></tbody></table></div></div></article>"#
        );
        let dune_html = row_page(
            "Dune",
            &[("text", "Genre", "SF"), ("text", "Author", "Herbert")],
        );
        let mut export = ExportFiles::new();
        export
            .add_zip_bytes(
                zip_of(&[
                    (notes.as_str(), notes_html.as_bytes()),
                    (
                        table.as_str(),
                        b"Name,Author,Genre,Hidden,Pages\nDune,,,,\n",
                    ),
                    (dune.as_str(), dune_html.as_bytes()),
                ]),
                "export.zip",
            )
            .unwrap();
        let mut workspace = Workspace::new();
        let report = workspace.import_export(export).unwrap();
        assert_eq!(workspace.validate(), Ok(()));
        let books = report
            .created
            .iter()
            .copied()
            .find(|&document| workspace.info(document).unwrap().title == "Books")
            .unwrap();
        assert_eq!(
            property_names(&mut workspace, books),
            ["Name", "Pages", "Author", "Genre", "Hidden"]
        );
        let name = property_named(&mut workspace, books, "Name");
        let genre = property_named(&mut workspace, books, "Genre");
        let view = workspace.open_database(books).unwrap().views()[0].clone();
        assert_eq!(view.column_width(name), Some(600.));
        assert_eq!(view.column_width(genre), Some(300.));
    }

    #[test]
    fn comments_on_a_database_page_are_reported() {
        let (_, report, books) = import_books(
            "",
            "<details><summary>Inline comments</summary></details>",
            "Name\nDune\n",
            &[],
        );
        assert!(page_notes(&report, books).contains(&"comments were not imported".to_string()));
    }
}
