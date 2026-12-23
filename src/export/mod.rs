//! Exporting documents to files other apps read (ADR 0032 in the docs
//! repository): Markdown (databases also as CSV) or static HTML, with the
//! images and files decrypted next to them.
//!
//! An export takes some documents (a page, a selection, or the whole
//! workspace) with everything they hold, leaves the Bin out, and writes a
//! folder:
//!
//! ```text
//! Trip to Kyoto.md            a page
//! Trip to Kyoto/Temples.md    its sub-pages, in the folder named like it
//! Books.md   Books.csv        a database: its first view as a table, and
//!                             every row and property for spreadsheets
//! Books.base                  (Markdown only) its views for Obsidian's Bases
//! Books/Dune.md               its rows, each a page
//! Ideas.md                    a whiteboard: links to its cards' documents
//! attachments/…               images and files, decrypted
//! ```
//!
//! (HTML adds `index.html`, listing every document, and `style.css`.)
//! Mentions, links to sub-pages and database view blocks become relative
//! links between these files, so the folder can be moved anywhere. A
//! mention of a document left out of the export stays as its `@title`.
//!
//! **An export is not encrypted**: the apps say so before it starts.
//!
//! [`ExportJob`] works a little at a time ([`ExportJob::work`]), so the
//! app stays responsive and shows the progress. It writes into a hidden
//! folder next to the destination, renamed only at the end
//! ([`ExportJob::finish`]): a folder with the destination's name is always
//! a whole export.

mod atelier_file;
mod base_file;
mod board_html;
mod board_svg;
mod html_files;
mod markdown_files;
mod plan;
mod values;

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::block::{Block, BlockKind};
use crate::database::{View, ViewLayout};
use crate::ids::{AssetId, DocumentId, SceneId};
use crate::page::{PageCover, PageIcon};
use crate::whiteboard::ElementKind;
use crate::workspace::{DocumentKind, ImageKind, Workspace};

use crate::storage::ATELIER_FILE_EXTENSION;
use atelier_file::AtelierFileWriter;
pub use board_svg::{BoardSvgText, board_svg};
use plan::{ExportPlan, PlannedDocument, relative_link};

/// The format of an export.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExportFormat {
    /// Markdown files (`.md`), readable in any text editor and in
    /// Obsidian; databases also as CSV.
    Markdown,
    /// Web pages (`.html`) with a shared style sheet, readable in any
    /// browser, offline.
    Html,
    /// One Atelier file (`.atelier`, ADR 0091): the documents exactly as
    /// Atelier saves them, for another workspace (or this one) to import.
    /// Its destination is the file, not a folder.
    Atelier,
}

impl ExportFormat {
    /// The extension of the documents' files.
    fn extension(self) -> &'static str {
        match self {
            ExportFormat::Markdown => "md",
            ExportFormat::Html => "html",
            ExportFormat::Atelier => ATELIER_FILE_EXTENSION,
        }
    }
}

/// What went wrong with an export.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportError {
    /// None of the documents asked for can be exported (unknown, or in
    /// the Bin).
    NothingToExport,
    /// The destination already holds something: an export never mixes
    /// with other files, nor replaces them.
    DestinationNotEmpty(PathBuf),
    /// The destination is inside the workspace's folder, where unencrypted
    /// files have nothing to do.
    InsideWorkspace,
    /// A file could not be written or a folder created (a full disk, no
    /// permission…): the file system's message.
    Io(String),
}

impl fmt::Display for ExportError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExportError::NothingToExport => write!(formatter, "there is nothing to export"),
            ExportError::DestinationNotEmpty(path) => {
                write!(
                    formatter,
                    "{} already exists and isn't empty",
                    path.display()
                )
            }
            ExportError::InsideWorkspace => write!(
                formatter,
                "an export can't go inside the workspace's own folder"
            ),
            ExportError::Io(message) => write!(formatter, "{message}"),
        }
    }
}

impl std::error::Error for ExportError {}

/// A file system error on `path`, as an [`ExportError`].
fn io_error(path: &Path, error: &std::io::Error) -> ExportError {
    ExportError::Io(format!("{}: {error}", path.display()))
}

/// How far an export is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExportProgress {
    /// The documents written.
    pub done: usize,
    /// All the documents to write.
    pub total: usize,
}

/// What an export wrote.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExportReport {
    /// The documents written (pages, databases, whiteboards, rows).
    pub documents: usize,
    /// The images and files written, decrypted.
    pub attachments: usize,
    /// The images and files some document uses but the workspace couldn't
    /// read: their links lead nowhere.
    pub missing_attachments: usize,
    /// Where the export is.
    pub folder: PathBuf,
}

/// An export in progress: see the module documentation.
///
/// ```
/// use std::time::Instant;
/// use atelier_core::{ExportFormat, ExportJob, Workspace};
///
/// let mut workspace = Workspace::new();
/// let trip = workspace.create_page("Trip");
/// let folder = tempfile::tempdir()?;
/// let destination = folder.path().join("Export");
/// let mut job = ExportJob::new(&workspace, &[trip], ExportFormat::Markdown, &destination)?;
/// while !job.work(&mut workspace, Instant::now())? {}
/// let report = job.finish()?;
/// assert_eq!(report.documents, 1);
/// assert!(destination.join("Trip.md").exists());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct ExportJob {
    format: ExportFormat,
    plan: ExportPlan,
    /// The next document to write, in the plan's order.
    next: usize,
    destination: PathBuf,
    /// Where the files are written until [`ExportJob::finish`] (for an
    /// Atelier file, the hidden file being written).
    working_folder: PathBuf,
    /// The Atelier file being written, for that format.
    atelier_file: Option<AtelierFileWriter>,
    report: ExportReport,
}

impl ExportJob {
    /// Prepares the export of `roots` and everything they hold, in
    /// `format`, into the folder `destination` (created; it may exist if it
    /// is empty). Writes nothing yet but an empty working folder. For
    /// [`ExportFormat::Atelier`], `destination` is the file to write, which
    /// must not exist yet.
    ///
    /// Fails with [`ExportError::NothingToExport`] if no root can be
    /// exported, [`ExportError::DestinationNotEmpty`] if the destination
    /// holds something, and [`ExportError::InsideWorkspace`] if it is in
    /// the workspace's folder.
    pub fn new(
        workspace: &Workspace,
        roots: &[DocumentId],
        format: ExportFormat,
        destination: &Path,
    ) -> Result<Self, ExportError> {
        let plan = ExportPlan::new(workspace, roots);
        if plan.documents.is_empty() {
            return Err(ExportError::NothingToExport);
        }
        let destination = absolute(destination)?;
        if let Ok(Some(source)) = workspace.backup_source()
            && let Some(workspace_folder) = source.database_path().parent()
            && destination.starts_with(absolute(workspace_folder)?)
        {
            return Err(ExportError::InsideWorkspace);
        }
        let working_folder = working_folder_for(&destination)?;
        if format == ExportFormat::Atelier {
            if destination.exists() {
                return Err(ExportError::DestinationNotEmpty(destination));
            }
            if let Some(folder) = destination.parent() {
                std::fs::create_dir_all(folder).map_err(|error| io_error(folder, &error))?;
            }
            let atelier_file = AtelierFileWriter::new(&working_folder, plan.root_ids())?;
            return Ok(Self {
                format,
                plan,
                next: 0,
                report: ExportReport {
                    folder: destination.clone(),
                    ..ExportReport::default()
                },
                destination,
                working_folder,
                atelier_file: Some(atelier_file),
            });
        }
        if destination.exists() {
            let mut entries =
                std::fs::read_dir(&destination).map_err(|error| io_error(&destination, &error))?;
            if entries.next().is_some() {
                return Err(ExportError::DestinationNotEmpty(destination));
            }
        }
        if working_folder.exists() {
            std::fs::remove_dir_all(&working_folder)
                .map_err(|error| io_error(&working_folder, &error))?;
        }
        std::fs::create_dir_all(&working_folder)
            .map_err(|error| io_error(&working_folder, &error))?;
        Ok(Self {
            format,
            plan,
            next: 0,
            report: ExportReport {
                folder: destination.clone(),
                ..ExportReport::default()
            },
            destination,
            working_folder,
            atelier_file: None,
        })
    }

    /// How far the export is.
    pub fn progress(&self) -> ExportProgress {
        ExportProgress {
            done: self.next,
            total: self.plan.documents.len(),
        }
    }

    /// Writes documents (with their images and files) until `deadline`, at
    /// least one per call. Returns `true` once every document is written:
    /// then call [`ExportJob::finish`].
    ///
    /// On an error, the files written so far stay in the working folder:
    /// [`ExportJob::cancel`] removes them.
    pub fn work(
        &mut self,
        workspace: &mut Workspace,
        deadline: Instant,
    ) -> Result<bool, ExportError> {
        while self.next < self.plan.documents.len() {
            let document = self.plan.documents[self.next].clone();
            self.write_document(workspace, &document)?;
            self.next += 1;
            self.report.documents += 1;
            if Instant::now() >= deadline {
                break;
            }
        }
        Ok(self.next == self.plan.documents.len())
    }

    /// Ends the export: writes what goes with all the documents (the HTML
    /// index and style sheet), then gives the folder its name. Call it once
    /// [`ExportJob::work`] returned `true`.
    pub fn finish(mut self) -> Result<ExportReport, ExportError> {
        if self.next < self.plan.documents.len() {
            return Err(ExportError::Io(
                "the export isn't finished: some documents aren't written".to_string(),
            ));
        }
        if let Some(atelier_file) = self.atelier_file.take() {
            let written = atelier_file.finish()?;
            std::fs::rename(&written, &self.destination)
                .map_err(|error| io_error(&self.destination, &error))?;
            return Ok(self.report);
        }
        if self.format == ExportFormat::Html {
            let index = html_files::index_page(&self.plan);
            self.write_text("index.html", &index)?;
            self.write_text("style.css", html_files::STYLE_SHEET)?;
        }
        if self.destination.exists() {
            std::fs::remove_dir(&self.destination)
                .map_err(|error| io_error(&self.destination, &error))?;
        }
        std::fs::rename(&self.working_folder, &self.destination)
            .map_err(|error| io_error(&self.destination, &error))?;
        Ok(self.report)
    }

    /// Stops the export and removes what it wrote.
    pub fn cancel(mut self) -> Result<(), ExportError> {
        if self.atelier_file.take().is_some() {
            if self.working_folder.exists() {
                std::fs::remove_file(&self.working_folder)
                    .map_err(|error| io_error(&self.working_folder, &error))?;
            }
            return Ok(());
        }
        if self.working_folder.exists() {
            std::fs::remove_dir_all(&self.working_folder)
                .map_err(|error| io_error(&self.working_folder, &error))?;
        }
        Ok(())
    }

    /// Writes one document's files and the attachments it uses.
    fn write_document(
        &mut self,
        workspace: &mut Workspace,
        document: &PlannedDocument,
    ) -> Result<(), ExportError> {
        if let Some(atelier_file) = &mut self.atelier_file {
            let (written, missing) = atelier_file.add_document(workspace, document)?;
            self.report.attachments += written;
            self.report.missing_attachments += missing;
            return Ok(());
        }
        let file = format!("{}.{}", document.stem, self.format.extension());
        let content = DocumentContent::read(workspace, document.id);
        let links = self.links_for(workspace, &file, &content)?;
        let text = match self.format {
            ExportFormat::Markdown => {
                markdown_files::document(workspace, &self.plan, &content, &links)
            }
            ExportFormat::Html => {
                html_files::document(workspace, &self.plan, &file, &content, &links)
            }
            ExportFormat::Atelier => unreachable!("an Atelier file has a writer of its own"),
        };
        self.write_text(&file, &text)?;
        if let DocumentContent::Database { .. } = &content
            && let Some(csv) = markdown_files::database_csv(workspace, &content)
        {
            self.write_text(&format!("{}.csv", document.stem), &csv)?;
        }
        if self.format == ExportFormat::Markdown
            && let Some(base) = base_file::database_base(&self.plan, &content)
        {
            self.write_text(&base_file::base_path(&document.stem), &base)?;
        }
        Ok(())
    }

    /// Works out every link `file` needs (documents and attachments),
    /// writing the attachments it is the first to use.
    fn links_for(
        &mut self,
        workspace: &mut Workspace,
        file: &str,
        content: &DocumentContent,
    ) -> Result<FileLinks, ExportError> {
        let mut links = FileLinks {
            file: file.to_string(),
            extension: self.format.extension(),
            documents: HashMap::new(),
            scenes: HashMap::new(),
            attachments: HashMap::new(),
        };
        let mut mentioned: Vec<DocumentId> = Vec::new();
        let mut attachments: Vec<(AssetId, Option<String>)> = Vec::new();
        if let Some(PageCover::Image { image, .. }) = content.cover() {
            attachments.push((*image, None));
        }
        for block in content.blocks() {
            for mark in &block.marks {
                if let Some(document) = mark.style.mentioned_page() {
                    mentioned.push(document);
                }
            }
            match block.kind {
                BlockKind::Page { page } => mentioned.push(page),
                BlockKind::DatabaseView { database } => mentioned.push(database),
                BlockKind::WhiteboardEmbed { whiteboard, .. } => mentioned.push(whiteboard),
                BlockKind::Image { image } => attachments.push((image, None)),
                // The copy that is kept, the full-size one first: the
                // export holds what the page shows (ADR 0080).
                BlockKind::LinkedImage { preview, full } => {
                    if let Some(copy) = full.or(preview) {
                        attachments.push((copy, None));
                    }
                }
                BlockKind::File { file, .. } => attachments.push((file, Some(block.text.clone()))),
                _ => {}
            }
        }
        if let DocumentContent::Whiteboard(whiteboard) = content {
            for element in &whiteboard.elements {
                match &element.kind {
                    ElementKind::Image { image } => attachments.push((*image, None)),
                    ElementKind::File { file, name, .. } => {
                        attachments.push((*file, Some(name.clone())));
                    }
                    _ => {}
                }
            }
        }
        // A web page draws the cards of its galleries with their rows'
        // covers: those of the rows of each database it shows in a
        // gallery.
        if self.format == ExportFormat::Html {
            let has_gallery =
                |views: &[View]| views.iter().any(|view| view.layout == ViewLayout::Gallery);
            let mut galleries: Vec<DocumentId> = content
                .blocks()
                .iter()
                .filter_map(|block| match block.kind {
                    BlockKind::DatabaseView { database } if has_gallery(&block.views) => {
                        Some(database)
                    }
                    _ => None,
                })
                .collect();
            if let DocumentContent::Database { id, database, .. } = content
                && has_gallery(database.views())
            {
                galleries.push(*id);
            }
            for database in galleries {
                let rows = workspace
                    .open_database(database)
                    .map(|database| database.source().rows().to_vec())
                    .unwrap_or_default();
                let covers = rows.iter().filter_map(|row| workspace.info(*row)?.cover);
                attachments.extend(covers.map(|cover| (cover, None)));
            }
        }
        mentioned.extend(content.linked_documents());
        for document in mentioned {
            let title = workspace
                .info(document)
                .map(|info| info.title.clone())
                .unwrap_or_default();
            let link = self.plan.document(document).map(|planned| {
                relative_link(
                    file,
                    &format!("{}.{}", planned.stem, self.format.extension()),
                )
            });
            if let Some(info) = workspace.info(document) {
                let names = info.scenes.iter();
                links
                    .scenes
                    .extend(names.map(|scene| (scene.id, scene.name.clone())));
            }
            links.documents.insert(document, (title, link));
        }
        for (asset, file_name) in attachments {
            let path = self.attach(workspace, asset, file_name.as_deref())?;
            links
                .attachments
                .insert(asset, path.map(|path| relative_link(file, &path)));
        }
        Ok(links)
    }

    /// Writes the attachment `asset` the first time it is used, and
    /// returns its path from the export's root; `None` if the workspace
    /// can't read it.
    fn attach(
        &mut self,
        workspace: &mut Workspace,
        asset: AssetId,
        file_name: Option<&str>,
    ) -> Result<Option<String>, ExportError> {
        let Some(bytes) = workspace.asset(asset) else {
            self.report.missing_attachments += 1;
            return Ok(None);
        };
        let made_up_name;
        let name = match file_name {
            Some(name) if !name.trim().is_empty() => name,
            _ => {
                // An id starts with the time it was made: images added
                // together would share its start, so the name takes its
                // random end.
                let id = asset.0.simple().to_string();
                let short_id = &id[id.len() - 8..];
                let extension = match ImageKind::of(&bytes) {
                    Some(ImageKind::Png) => "png",
                    Some(ImageKind::Jpeg) => "jpg",
                    Some(ImageKind::Gif) => "gif",
                    Some(ImageKind::Webp) => "webp",
                    None => "bin",
                };
                made_up_name = format!("image-{short_id}.{extension}");
                &made_up_name
            }
        };
        let is_new = !self.plan.has_attachment(asset);
        let path = self.plan.attachment_path(asset, name);
        if is_new {
            let file_path = self.file_path(&path);
            create_parent(&file_path)?;
            std::fs::write(&file_path, &bytes).map_err(|error| io_error(&file_path, &error))?;
            self.report.attachments += 1;
        }
        Ok(Some(path))
    }

    /// Writes a text file at `path` (from the export's root).
    fn write_text(&self, path: &str, text: &str) -> Result<(), ExportError> {
        let file_path = self.file_path(path);
        create_parent(&file_path)?;
        std::fs::write(&file_path, text).map_err(|error| io_error(&file_path, &error))
    }

    /// The file system path of `path` (from the export's root, with `/`).
    fn file_path(&self, path: &str) -> PathBuf {
        path.split('/')
            .fold(self.working_folder.clone(), |folder, part| {
                folder.join(part)
            })
    }

    /// Runs the whole export at once: for tests, and small exports.
    pub fn run(mut self, workspace: &mut Workspace) -> Result<ExportReport, ExportError> {
        loop {
            match self.work(workspace, Instant::now()) {
                Ok(true) => return self.finish(),
                Ok(false) => {}
                Err(error) => {
                    let _ = self.cancel();
                    return Err(error);
                }
            }
        }
    }
}

/// Creates the folder holding `file_path`.
fn create_parent(file_path: &Path) -> Result<(), ExportError> {
    if let Some(folder) = file_path.parent() {
        std::fs::create_dir_all(folder).map_err(|error| io_error(folder, &error))?;
    }
    Ok(())
}

/// `path` from the root of the file system, with `..` resolved where the
/// folders exist (so a link or `..` can't hide the workspace's folder).
fn absolute(path: &Path) -> Result<PathBuf, ExportError> {
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| io_error(path, &error))?
            .join(path)
    };
    // `.` and `..` first, by the names alone: a folder that doesn't exist
    // yet can't be resolved by the file system.
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other),
        }
    }
    let path = normalized;
    // The deepest existing folder, resolved (links, `/var` that is
    // `/private/var` on macOS); the rest as given.
    let mut existing = path.as_path();
    let mut rest = Vec::new();
    while !existing.exists() {
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_owned());
                existing = parent;
            }
            _ => break,
        }
    }
    let mut resolved = existing
        .canonicalize()
        .unwrap_or_else(|_| existing.to_path_buf());
    for name in rest.into_iter().rev() {
        resolved.push(name);
    }
    Ok(resolved)
}

/// The hidden folder an export is written to before it gets the
/// destination's name: `.<name>.exporting`, next to it.
fn working_folder_for(destination: &Path) -> Result<PathBuf, ExportError> {
    let name = destination
        .file_name()
        .ok_or_else(|| ExportError::Io(format!("{} has no name", destination.display())))?;
    let mut working_name = std::ffi::OsString::from(".");
    working_name.push(name);
    working_name.push(".exporting");
    Ok(destination.with_file_name(working_name))
}

/// A document's content, read from the workspace.
pub(super) enum DocumentContent {
    /// A page: its blocks, icon and cover; for a row of a database, that
    /// database too (for its properties).
    Page {
        page: crate::page::Page,
        database: Option<crate::database::Database>,
    },
    /// A database: its title, icon and rows' values are read from the
    /// workspace when written.
    Database {
        id: DocumentId,
        title: String,
        icon: Option<PageIcon>,
        database: crate::database::Database,
    },
    /// A whiteboard.
    Whiteboard(crate::whiteboard::Whiteboard),
    /// A document the workspace couldn't read: written with its title only.
    Unreadable { title: String },
}

impl DocumentContent {
    /// Reads `document` from the workspace (loading it if needed).
    fn read(workspace: &mut Workspace, document: DocumentId) -> Self {
        let title = workspace
            .info(document)
            .map(|info| info.title.clone())
            .unwrap_or_default();
        match workspace.info(document).map(|info| info.kind) {
            Some(DocumentKind::Whiteboard) => match workspace.open_whiteboard(document) {
                Some(whiteboard) => DocumentContent::Whiteboard(whiteboard.clone()),
                None => DocumentContent::Unreadable { title },
            },
            Some(DocumentKind::Database) => {
                let icon = workspace.info(document).and_then(|info| info.icon.clone());
                match workspace.open_database(document) {
                    Some(database) => DocumentContent::Database {
                        id: document,
                        title,
                        icon,
                        database: database.clone(),
                    },
                    None => DocumentContent::Unreadable { title },
                }
            }
            Some(DocumentKind::Page) => {
                let parent_database = workspace
                    .info(document)
                    .and_then(|info| info.parent)
                    .filter(|parent| {
                        workspace.info(*parent).map(|info| info.kind)
                            == Some(DocumentKind::Database)
                    });
                let database =
                    parent_database.and_then(|parent| workspace.open_database(parent).cloned());
                match workspace.open_page(document) {
                    Some(page) => DocumentContent::Page {
                        page: page.clone(),
                        database,
                    },
                    None => DocumentContent::Unreadable { title },
                }
            }
            None => DocumentContent::Unreadable { title },
        }
    }

    /// The blocks of a page; none for the other documents.
    fn blocks(&self) -> &[Block] {
        match self {
            DocumentContent::Page { page, .. } => &page.blocks,
            _ => &[],
        }
    }

    /// The cover of a page.
    fn cover(&self) -> Option<&PageCover> {
        match self {
            DocumentContent::Page { page, .. } => page.cover.as_ref(),
            _ => None,
        }
    }

    /// The documents a database or whiteboard links to: its rows, or its
    /// cards' documents.
    fn linked_documents(&self) -> Vec<DocumentId> {
        match self {
            DocumentContent::Database { database, .. } => database.source().rows().to_vec(),
            DocumentContent::Whiteboard(whiteboard) => whiteboard
                .elements
                .iter()
                .filter_map(|element| element.shown_document())
                .collect(),
            _ => Vec::new(),
        }
    }
}

/// The links one file needs, worked out before it is written.
pub(super) struct FileLinks {
    /// The file being written, from the export's root.
    file: String,
    /// The extension of the documents' files.
    extension: &'static str,
    /// Each document it links to: its title, and the relative link to its
    /// file (`None` when it isn't exported).
    documents: HashMap<DocumentId, (String, Option<String>)>,
    /// The names of the scenes of the whiteboards it links to.
    scenes: HashMap<SceneId, String>,
    /// Each attachment it uses: the relative link (`None` when missing).
    attachments: HashMap<AssetId, Option<String>>,
}

impl FileLinks {
    /// The title of `document` and the link to its file.
    fn document(&self, document: DocumentId) -> (&str, Option<&str>) {
        match self.documents.get(&document) {
            Some((title, link)) => (title.as_str(), link.as_deref()),
            None => ("", None),
        }
    }

    /// How a scene of `whiteboard` is written ("Board - Scene 1"), and the
    /// link to the board's file. A scene that is gone leaves the board's
    /// title alone.
    fn scene(&self, whiteboard: DocumentId, scene: SceneId) -> (String, Option<&str>) {
        let (title, link) = self.document(whiteboard);
        let title = html_files::shown_title(title);
        let written = match self.scenes.get(&scene) {
            Some(name) => format!("{title} - {name}"),
            None => title.to_string(),
        };
        (written, link)
    }

    /// The link to an attachment, `None` when it is missing.
    fn attachment(&self, asset: AssetId) -> Option<&str> {
        self.attachments
            .get(&asset)
            .and_then(|link| link.as_deref())
    }

    /// The link to the CSV file of the database at `stem`.
    fn csv(&self, stem: &str) -> String {
        relative_link(&self.file, &format!("{stem}.csv"))
    }

    /// The link to a file at `path` from the export's root.
    fn to_root_path(&self, path: &str) -> String {
        relative_link(&self.file, path)
    }

    /// The link to the document file at `stem`.
    fn to_stem(&self, stem: &str) -> String {
        relative_link(&self.file, &format!("{stem}.{}", self.extension))
    }
}

#[cfg(test)]
mod tests;
