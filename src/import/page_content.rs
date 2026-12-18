//! The content of an exported page (ADR 0024, step 2): its title, icon and
//! blocks, read from its HTML.
//!
//! The page's HTML is an `article` with a `header` (icon, title,
//! description) and a `.page-body` holding the blocks, one element each:
//! `p`, headings, lists (`ul.bulleted-list`, `ol.numbered-list`,
//! `ul.to-do-list`), `details` for toggles, `aside` for callouts, `figure`
//! for images, files, equations and sub-pages, `pre` for code… Nested blocks
//! sit inside their parent (a list item, a `div.indented`).
//!
//! What fits an Atelier block becomes that block, its text styles included.
//! What doesn't is converted the way ADR 0024 decided, and every conversion
//! leaves a note for the import's report: nothing is dropped silently.
//! Links to other imported pages already point to the documents they will
//! become ([`ImportedDocument::id`](super::ImportedDocument::id)).

use scraper::node::Element;
use scraper::{ElementRef, Html, Node};

use super::{
    ExportFiles, ImportError, ImportedKind, ImportedNote, ImportedTree, ImportedView,
    add_imported_note,
};
use crate::block::{Block, BlockKind, INLINE_OBJECT_CHARACTER, TextMark, TextStyle};
use crate::dates::{CalendarDate, TimeOfDay};
use crate::ids::DocumentId;
use crate::markdown::plain_text_of_cell;
use crate::page::{COVER_POSITION_MAX, check_image_address};
use crate::text_table::TextTable;

/// The content of one page of an export, ready for the writer.
#[derive(Clone, Debug, PartialEq)]
pub struct ImportedPage {
    /// Its title, from its content (more faithful than its file name).
    pub title: String,
    /// Its icon, if it has one.
    pub icon: Option<ImportedIcon>,
    /// Its cover image, if it has one.
    pub cover: Option<ImportedCover>,
    /// Its blocks, in order, the title left out.
    pub blocks: Vec<ImportedBlock>,
    /// What was converted or left out, for the report, each sentence once.
    pub notes: Vec<ImportedNote>,
}

/// The cover of an imported page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportedCover {
    /// The path of its image in the export, or its `https` address when
    /// the other app kept it on the web. A path may be missing from the
    /// export: the writer reports it.
    pub source: String,
    /// Which part of the image's height the cover's frame shows, as in
    /// [`PageCover`](crate::page::PageCover): 0 is the top,
    /// [`COVER_POSITION_MAX`] the bottom.
    pub vertical_position: u8,
}

impl ImportedCover {
    /// A cover showing the middle of the image's height, for formats that
    /// don't say which part shows.
    pub fn centered(source: String) -> Self {
        Self {
            source,
            vertical_position: COVER_POSITION_MAX / 2,
        }
    }
}

/// The icon of an imported page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportedIcon {
    /// An emoji: kept as it is.
    Emoji(String),
    /// One of the exporting app's own symbols, by its name
    /// (`iterate_blue`): matched to an Atelier symbol later.
    Symbol(String),
}

/// One block of an imported page.
#[derive(Clone, Debug, PartialEq)]
pub enum ImportedBlock {
    /// A block ready as it is: its text, styles, mentions and sub-page
    /// link already point to the documents of the import.
    Ready(Block),
    /// A file of the export, to add to the workspace: an image block or a
    /// file block.
    File {
        /// Its path in the export.
        path: String,
        /// Its name, shown on a file block.
        name: String,
        /// Whether it is shown as an image.
        is_image: bool,
        /// Its depth in the page's tree of blocks.
        depth: usize,
    },
    /// A database of the import shown in the page: a view block (ADR 0023).
    DatabaseView {
        /// The database, by its id in the workspace.
        database: DocumentId,
        /// Its depth in the page's tree of blocks.
        depth: usize,
        /// The views of this block. Empty shows the database's views.
        views: Vec<ImportedView>,
    },
}

/// The report's note for a table whose cells had styles, links or
/// mentions: Atelier's cells are plain text (ADR 0074).
pub(crate) const TABLE_STYLES_NOTE: &str = "the cells of tables became plain text";

/// The report's note for a page with comments.
pub(crate) const COMMENTS_NOTE: &str = "comments were not imported";

/// Reads the content of `tree.documents[document]` from its HTML.
///
/// Refused when its HTML can't be read. A document without HTML (a
/// database exported without its page) gives an empty page titled after
/// it.
pub fn read_page_content(
    export: &mut ExportFiles,
    tree: &ImportedTree,
    document: usize,
) -> Result<ImportedPage, ImportError> {
    let imported = &tree.documents[document];
    if imported.content_path.is_empty() {
        return Ok(ImportedPage {
            title: imported.title.clone(),
            icon: None,
            cover: None,
            blocks: Vec::new(),
            notes: Vec::new(),
        });
    }
    let bytes = export.read(&imported.content_path)?;
    let html = String::from_utf8_lossy(&bytes);
    let folder = imported
        .content_path
        .rsplit_once('/')
        .map_or("", |(folder, _)| folder);
    let mut reader = PageReader {
        export,
        tree,
        folder,
        page: ImportedPage {
            title: imported.title.clone(),
            icon: None,
            cover: None,
            blocks: Vec::new(),
            notes: Vec::new(),
        },
    };
    reader.read_document(&Html::parse_document(&html));
    Ok(reader.page)
}

/// The part of a cover's height its frame shows, from the
/// `object-position` of its style (`center 22.18%`: the second value is the
/// height's); the middle when the style doesn't say.
fn cover_position(style: Option<&str>) -> u8 {
    let middle = COVER_POSITION_MAX / 2;
    let Some(position) = style.and_then(|style| {
        style.split(';').find_map(|declaration| {
            let (name, value) = declaration.split_once(':')?;
            (name.trim() == "object-position").then(|| value.trim())
        })
    }) else {
        return middle;
    };
    match position.split_whitespace().nth(1) {
        Some("top") => 0,
        Some("bottom") => COVER_POSITION_MAX,
        Some(height) => height
            .strip_suffix('%')
            .and_then(|percent| percent.parse::<f32>().ok())
            .filter(|percent| percent.is_finite())
            .map_or(middle, |percent| {
                // Clamped first, so the cast can't overflow.
                percent.clamp(0.0, f32::from(COVER_POSITION_MAX)).round() as u8
            }),
        None => middle,
    }
}

/// Reads one page's HTML into an [`ImportedPage`].
struct PageReader<'reading> {
    export: &'reading ExportFiles,
    tree: &'reading ImportedTree,
    /// The folder of the page's HTML: its links are relative to it.
    folder: &'reading str,
    page: ImportedPage,
}

impl PageReader<'_> {
    fn read_document(&mut self, html: &Html) {
        let root = html.root_element();
        for element in descendants(root) {
            let tag = element.value().name();
            if tag == "article" {
                if let Some(icon) = element.value().attr("data-notion-page-icon") {
                    self.page.icon = icon_of(icon);
                }
            } else if has_class(element, "page-title") {
                self.page.title = text_of(element).trim().to_string();
            } else if tag == "img" && has_class(element, "page-cover-image") {
                let vertical_position = cover_position(element.value().attr("style"));
                self.page.cover = element
                    .value()
                    .attr("src")
                    .and_then(|source| self.cover_source(source))
                    .map(|source| ImportedCover {
                        source,
                        vertical_position,
                    });
            } else if has_class(element, "page-description") {
                let (text, marks) = self.inline_content(element, BlockKind::Paragraph);
                if !text.trim().is_empty() {
                    self.push_text_block(BlockKind::Paragraph, text, marks, 0);
                    self.note_on_last("its description became the first paragraph");
                }
            } else if has_class(element, "page-body") {
                self.read_blocks(element, 0);
            } else if tag == "summary" && text_of(element).trim() == "Inline comments" {
                add_imported_note(&mut self.page.notes, COMMENTS_NOTE, None);
            }
        }
    }

    /// Reads every block inside `container`, at `depth`.
    fn read_blocks(&mut self, container: ElementRef, depth: usize) {
        for child in child_elements(container) {
            self.read_block(child, depth);
        }
    }

    /// Reads one block element (and the blocks nested in it).
    fn read_block(&mut self, element: ElementRef, depth: usize) {
        let value = element.value();
        match value.name() {
            "p" => self.read_text_block(element, BlockKind::Paragraph, depth),
            "h1" => self.read_text_block(element, BlockKind::Heading1, depth),
            "h2" => self.read_text_block(element, BlockKind::Heading2, depth),
            "h3" => self.read_text_block(element, BlockKind::Heading3, depth),
            "h4" | "h5" | "h6" => self.read_text_block(element, BlockKind::Heading4, depth),
            "blockquote" => self.read_text_block(element, BlockKind::Quote, depth),
            "hr" => self.push_ready(Block::new(BlockKind::Divider, "").at_depth(depth)),
            "ul" if has_class(element, "to-do-list") => self.read_to_dos(element, depth),
            "ul" | "ol" => {
                let kind = if value.name() == "ol" {
                    BlockKind::Numbered
                } else {
                    BlockKind::Bulleted
                };
                self.read_list(element, kind, depth);
            }
            "details" => self.read_toggle(element, depth),
            "aside" => self.read_callout(element, depth),
            "pre" => {
                let code = text_of(element);
                self.push_ready(Block::new(BlockKind::Code, code).at_depth(depth));
            }
            "figure" => self.read_figure(element, depth),
            "table" if has_class(element, "simple-table") => self.read_simple_table(element, depth),
            "nav" if has_class(element, "table_of_contents") => {
                self.note_on_last("the table of contents was left out: Atelier will make its own");
            }
            "div" => self.read_div(element, depth),
            // Code colouring scripts and styles.
            "script" | "link" | "style" => {}
            _ => {
                let (text, marks) = self.inline_content(element, BlockKind::Paragraph);
                if !text.trim().is_empty() {
                    self.push_text_block(BlockKind::Paragraph, text, marks, depth);
                    self.note_on_last("an unknown kind of block became text");
                }
            }
        }
    }

    fn read_div(&mut self, element: ElementRef, depth: usize) {
        if has_class(element, "collection-content") {
            return self.read_database_view(element, depth);
        }
        if has_class(element, "column-list") {
            self.note("columns were put one after the other");
            for column in child_elements(element) {
                self.read_blocks(column, depth);
            }
            return;
        }
        if has_class(element, "tab") {
            self.note("tabs became toggles");
            return self.read_blocks(element, depth);
        }
        if element.value().attr("data-notion-highlight").is_some() {
            self.note("colours were left out");
        }
        // A plain container (a coloured block, a synced block, meeting
        // notes): its blocks, or its text when it holds no block.
        if child_elements(element).any(is_block_element) {
            self.read_blocks(element, depth);
        } else {
            self.read_text_block(element, BlockKind::Paragraph, depth);
        }
    }

    fn read_text_block(&mut self, element: ElementRef, kind: BlockKind, depth: usize) {
        if has_class(element, "block-color")
            || element.value().attr("data-notion-highlight").is_some()
        {
            self.note("colours were left out");
        }
        let (text, marks) = self.inline_content(element, kind);
        self.push_text_block(kind, text, marks, depth);
    }

    /// The items of a bulleted or numbered list: their text, then the
    /// blocks nested in them, one level deeper.
    fn read_list(&mut self, list: ElementRef, kind: BlockKind, depth: usize) {
        for item in child_elements(list).filter(|item| item.value().name() == "li") {
            let (text, marks) = self.inline_content(item, kind);
            self.push_text_block(kind, text, marks, depth);
            for nested in child_elements(item).filter(|nested| is_block_element(*nested)) {
                self.read_block_or_children(nested, depth + 1);
            }
        }
    }

    fn read_to_dos(&mut self, list: ElementRef, depth: usize) {
        if list.value().attr("data-notion-highlight").is_some() || has_class(list, "block-color") {
            self.note("colours were left out");
        }
        for item in child_elements(list).filter(|item| item.value().name() == "li") {
            let checked = descendants(item)
                .any(|input| input.value().name() == "input" && has_class(input, "checkbox-on"));
            let label = child_elements(item).find(|span| span.value().name() == "span");
            let (text, marks) = match label {
                Some(label) => self.inline_content(label, BlockKind::Todo { checked }),
                None => (String::new(), Vec::new()),
            };
            self.push_text_block(BlockKind::Todo { checked }, text, marks, depth);
            for nested in child_elements(item).filter(|nested| has_class(*nested, "indented")) {
                self.read_blocks(nested, depth + 1);
            }
        }
    }

    /// A toggle (`details`): a toggle heading when its summary is a
    /// heading, a plain toggle otherwise (tabs too). Its blocks go one
    /// level deeper.
    fn read_toggle(&mut self, details: ElementRef, depth: usize) {
        let open = details.value().attr("open").is_some();
        let summary = child_elements(details).find(|summary| summary.value().name() == "summary");
        let heading = summary.and_then(|summary| {
            child_elements(summary)
                .find(|heading| matches!(heading.value().name(), "h1" | "h2" | "h3" | "h4"))
        });
        let (kind, label) = match heading {
            Some(heading) => {
                let kind = match heading.value().name() {
                    "h1" => BlockKind::ToggleHeading1 { open },
                    "h2" => BlockKind::ToggleHeading2 { open },
                    "h3" => BlockKind::ToggleHeading3 { open },
                    _ => BlockKind::ToggleHeading4 { open },
                };
                (kind, Some(heading))
            }
            None => (BlockKind::Toggle { open }, summary),
        };
        let (text, marks) = match label {
            Some(label) => self.inline_content(label, kind),
            None => (String::new(), Vec::new()),
        };
        self.push_text_block(kind, text, marks, depth);
        for content in child_elements(details).filter(|content| has_class(*content, "indented")) {
            self.read_blocks(content, depth + 1);
        }
    }

    /// A callout: its first paragraph is its text, the rest goes inside
    /// it, one level deeper.
    fn read_callout(&mut self, aside: ElementRef, depth: usize) {
        if let Some(icon) = aside.value().attr("data-notion-callout-icon")
            && icon != "💡"
        {
            self.note("callout icons other than 💡 were left out");
        }
        if aside
            .value()
            .attr("data-notion-callout-background")
            .is_some()
        {
            self.note("colours were left out");
        }
        let content = child_elements(aside).last();
        let mut blocks = content.map(child_elements).into_iter().flatten();
        let first = blocks.next();
        let (text, marks) = match first.filter(|first| first.value().name() == "p") {
            Some(first) => self.inline_content(first, BlockKind::Callout),
            None => (String::new(), Vec::new()),
        };
        self.push_text_block(BlockKind::Callout, text, marks, depth);
        if let Some(first) = first.filter(|first| first.value().name() != "p") {
            self.read_block(first, depth + 1);
        }
        for block in blocks {
            self.read_block(block, depth + 1);
        }
    }

    fn read_figure(&mut self, figure: ElementRef, depth: usize) {
        if has_class(figure, "equation") {
            let latex = figure
                .value()
                .attr("data-notion-equation")
                .unwrap_or_default();
            return self.push_ready(Block::new(BlockKind::Equation, latex).at_depth(depth));
        }
        if has_class(figure, "link-to-page") {
            return self.read_page_link(figure, depth);
        }
        let link = descendants(figure).find(|link| link.value().name() == "a");
        let source = link.and_then(|link| link.value().attr("href")).or_else(|| {
            descendants(figure)
                .find(|image| image.value().name() == "img")
                .and_then(|image| image.value().attr("src"))
        });
        let Some(source) = source else {
            return;
        };
        match self.file_in_export(source) {
            Some(path) => {
                let name = path
                    .rsplit_once('/')
                    .map_or(path.as_str(), |(_, name)| name)
                    .to_string();
                self.page.blocks.push(ImportedBlock::File {
                    path,
                    name,
                    is_image: has_class(figure, "image"),
                    depth,
                });
            }
            // On the web: an image is shown from its address; a bookmark, or
            // an embed shown as its bare address, is a URL block. A named
            // file stays a link with its name.
            None if let Some(block) = self.web_figure_block(figure, link, source, depth) => {
                self.push_ready(block);
            }
            None => {
                // Not in the export: kept as a link.
                let text = link
                    .map(text_of)
                    .filter(|text| !text.trim().is_empty())
                    .unwrap_or_else(|| source.to_string());
                let range = 0..text.len();
                let marks = vec![TextMark::new(
                    range,
                    TextStyle::Link {
                        url: source.to_string(),
                    },
                )];
                self.push_text_block(BlockKind::Paragraph, text, marks, depth);
                self.note_on_last("a file outside the export was kept as a link");
            }
        }
    }

    /// The block of a figure whose source is on the web (see
    /// `web_blocks`), or `None` when it stays a link: a file with a name.
    fn web_figure_block(
        &self,
        figure: ElementRef,
        link: Option<ElementRef>,
        source: &str,
        depth: usize,
    ) -> Option<Block> {
        let is_image = has_class(figure, "image");
        let is_bookmark =
            has_class(figure, "bookmark") || link.is_some_and(|link| has_class(link, "bookmark"));
        let shown = link.map(text_of).unwrap_or_default();
        let shows_its_address = shown.trim().is_empty() || shown.trim() == source;
        (is_image || is_bookmark || shows_its_address)
            .then(|| super::web_blocks::web_block(source, is_image, depth))
            .flatten()
    }

    /// A link to a sub-page: a page block when the page is imported too.
    fn read_page_link(&mut self, figure: ElementRef, depth: usize) {
        let link = descendants(figure).find(|link| link.value().name() == "a");
        let target = link
            .and_then(|link| link.value().attr("data-notion-page-id"))
            .and_then(|id| self.document_with_id(id));
        match target {
            Some(page) => {
                self.push_ready(Block::new(BlockKind::Page { page }, "").at_depth(depth));
            }
            None => {
                let title = link.map(text_of).unwrap_or_default();
                self.push_text_block(BlockKind::Paragraph, title, Vec::new(), depth);
                self.note_on_last("a link to a page that isn't in the export became text");
            }
        }
    }

    /// A database shown in the page: found by the link to it, or by its
    /// rows, or by its title.
    fn read_database_view(&mut self, collection: ElementRef, depth: usize) {
        // A link to the database itself (a table of rows links to rows,
        // which are not it).
        let by_link = descendants(collection)
            .filter_map(|link| link.value().attr("href"))
            .find_map(|href| self.database_with_id(&id_in_file_name(href)?));
        let by_rows = || {
            descendants(collection)
                .filter_map(|row| row.value().attr("data-notion-page-id"))
                .find_map(|row| self.database_holding(row))
        };
        let title = descendants(collection)
            .find(|title| has_class(*title, "collection-title"))
            .map(|title| text_of(title).trim().to_string());
        let by_title = || {
            let title = title.as_deref()?;
            self.tree
                .documents
                .iter()
                .find(|document| {
                    document.kind == ImportedKind::Database && document.title.trim() == title
                })
                .map(|document| document.id)
        };
        match by_link.or_else(by_rows).or_else(by_title) {
            Some(database) => self.page.blocks.push(ImportedBlock::DatabaseView {
                database,
                depth,
                views: Vec::new(),
            }),
            None => self.note_on_last("a database shown in the page isn't in the export"),
        }
    }

    /// A simple table, with a heading when its first row is made of
    /// heading cells only (one heading cell a row is a heading column).
    fn read_simple_table(&mut self, table: ElementRef, depth: usize) {
        let mut has_header = false;
        let mut has_styles = false;
        let mut rows = Vec::new();
        for row in descendants(table).filter(|row| row.value().name() == "tr") {
            if rows.is_empty() {
                let mut cells = child_elements(row).peekable();
                has_header =
                    cells.peek().is_some() && cells.all(|cell| cell.value().name() == "th");
            }
            let mut cells = Vec::new();
            for cell in child_elements(row) {
                let (text, marks) = self.inline_content(cell, BlockKind::Paragraph);
                has_styles |= !marks.is_empty();
                let text = plain_text_of_cell(&text, &marks, &|id| self.tree.title_of(id));
                cells.push(text.trim().to_string());
            }
            rows.push(cells);
        }
        for table in TextTable::from_rows(rows, has_header) {
            self.push_ready(Block::of_table(table).at_depth(depth));
        }
        if has_styles {
            self.note_on_last(TABLE_STYLES_NOTE);
        }
    }

    /// Reads a nested element: a block, or a container of blocks.
    fn read_block_or_children(&mut self, element: ElementRef, depth: usize) {
        if has_class(element, "indented") {
            self.read_blocks(element, depth);
        } else {
            self.read_block(element, depth);
        }
    }

    // --- Text and styles ----------------------------------------------------

    /// The text of `element` and its styles, nested blocks left out.
    /// Line breaks are kept where `kind` holds them, spaces otherwise.
    fn inline_content(&mut self, element: ElementRef, kind: BlockKind) -> (String, Vec<TextMark>) {
        let mut text = String::new();
        let mut marks = Vec::new();
        self.read_inline(element, kind, &mut text, &mut marks);
        (text, marks)
    }

    fn read_inline(
        &mut self,
        element: ElementRef,
        kind: BlockKind,
        text: &mut String,
        marks: &mut Vec<TextMark>,
    ) {
        for child in element.children() {
            match child.value() {
                Node::Text(piece) => text.push_str(piece),
                Node::Element(_) => {
                    let Some(child) = ElementRef::wrap(child) else {
                        continue;
                    };
                    if is_block_element(child) {
                        continue;
                    }
                    self.read_inline_element(child, kind, text, marks);
                }
                _ => {}
            }
        }
    }

    fn read_inline_element(
        &mut self,
        element: ElementRef,
        kind: BlockKind,
        text: &mut String,
        marks: &mut Vec<TextMark>,
    ) {
        let value = element.value();
        // Objects on one character: equations, dates, mentions.
        if let Some(latex) = value.attr("data-notion-inline-equation") {
            return push_object(
                text,
                marks,
                TextStyle::Equation {
                    latex: latex.to_string(),
                },
            );
        }
        if value.name() == "time"
            && let Some(date) = value.attr("datetime").and_then(date_of)
        {
            return push_object(text, marks, TextStyle::Date { date: date.into() });
        }
        if value.name() == "br" {
            text.push(if kind.holds_line_breaks() { '\n' } else { ' ' });
            return;
        }
        if matches!(value.name(), "img" | "input" | "script") {
            return;
        }
        if value.name() == "a"
            && let Some(page) = value
                .attr("data-notion-page-id")
                .and_then(|id| self.document_with_id(id))
        {
            return push_object(text, marks, TextStyle::Mention { page });
        }
        let start = text.len();
        self.read_inline(element, kind, text, marks);
        let range = start..text.len();
        if range.is_empty() {
            return;
        }
        let style = match value.name() {
            "strong" | "b" => Some(TextStyle::Bold),
            "em" | "i" => Some(TextStyle::Italic),
            "del" | "s" => Some(TextStyle::Strikethrough),
            "code" => Some(TextStyle::Code),
            "a" => value
                .attr("href")
                .filter(|href| is_web_address(href))
                .map(|url| TextStyle::Link {
                    url: url.to_string(),
                }),
            "span"
                if value
                    .attr("style")
                    .is_some_and(|style| style.contains("border-bottom")) =>
            {
                Some(TextStyle::Underline)
            }
            "mark" => {
                self.note("colours were left out");
                None
            }
            _ => None,
        };
        if let Some(style) = style {
            marks.push(TextMark::new(range, style));
        }
    }

    // --- Helpers ------------------------------------------------------------

    fn push_text_block(
        &mut self,
        kind: BlockKind,
        mut text: String,
        mut marks: Vec<TextMark>,
        depth: usize,
    ) {
        // A line break at the end (`Summary<br/>`), or a block holding only
        // line breaks, is the export's layout, not text.
        let kept_length = text.trim_end_matches(['\n', '\r']).len();
        text.truncate(kept_length);
        if text.trim().is_empty() {
            text.clear();
        }
        marks.retain(|mark| mark.range.end <= text.len());
        let mut block = Block::new(kind, text).at_depth(depth);
        if kind.holds_styles() {
            block.marks = marks;
            crate::block::marks::normalize(&mut block.marks);
            if !crate::block::marks::are_valid(&block.marks, &block.text) {
                block.clear_styles();
            }
        } else if !marks.is_empty() {
            block.marks = marks;
            block.clear_styles();
        }
        if !kind.holds_line_breaks() {
            block.text = block.text.replace('\n', " ");
        }
        self.push_ready(block);
    }

    fn push_ready(&mut self, block: Block) {
        self.page.blocks.push(ImportedBlock::Ready(block));
    }

    /// Notes a conversion of the block about to be added.
    fn note(&mut self, message: &str) {
        let next = self.page.blocks.len();
        add_imported_note(&mut self.page.notes, message, Some(next));
    }

    /// Notes a conversion of the block just added, or something left out
    /// after it.
    fn note_on_last(&mut self, message: &str) {
        let last = self.page.blocks.len().saturating_sub(1);
        add_imported_note(&mut self.page.notes, message, Some(last));
    }

    /// The path in the export of a file linked from the page, if it is
    /// there.
    fn file_in_export(&self, link: &str) -> Option<String> {
        if is_web_address(link) {
            return None;
        }
        let path = resolve(self.folder, &percent_decode(link));
        self.export.contains(&path).then_some(path)
    }

    /// Where the cover's image is: its checked web address, or its path in
    /// the export, kept even when the export left the file out so that the
    /// writer can say so.
    fn cover_source(&self, link: &str) -> Option<String> {
        if is_web_address(link) {
            return check_image_address(link).ok();
        }
        Some(resolve(self.folder, &percent_decode(link)))
    }

    /// The workspace id of the imported document with this source id
    /// (written with or without dashes).
    fn document_with_id(&self, id: &str) -> Option<DocumentId> {
        let id = id.replace('-', "");
        self.tree.find(&id).map(|document| document.id)
    }

    /// The workspace id of the imported database with this source id.
    fn database_with_id(&self, id: &str) -> Option<DocumentId> {
        let id = id.replace('-', "");
        self.tree
            .find(&id)
            .filter(|document| document.kind == ImportedKind::Database)
            .map(|document| document.id)
    }

    /// The database of the import holding this row.
    fn database_holding(&self, row: &str) -> Option<DocumentId> {
        let row = row.replace('-', "");
        self.tree
            .documents
            .iter()
            .filter(|document| document.kind == ImportedKind::Database)
            .find(|database| {
                database
                    .children
                    .iter()
                    .any(|&child| self.tree.documents[child].source_id == row)
            })
            .map(|database| database.id)
    }
}

/// Puts an object (an equation, a date, a mention) at the end of `text`,
/// on one character.
fn push_object(text: &mut String, marks: &mut Vec<TextMark>, style: TextStyle) {
    let start = text.len();
    text.push(INLINE_OBJECT_CHARACTER);
    marks.push(TextMark::new(start..text.len(), style));
}

/// The icon written on a page: an emoji, or the exporting app's symbol
/// (`/icons/iterate_blue.svg` → `iterate_blue`).
fn icon_of(written: &str) -> Option<ImportedIcon> {
    if written.trim().is_empty() {
        return None;
    }
    if let Some(symbol) = written.strip_prefix("/icons/") {
        let name = symbol.strip_suffix(".svg").unwrap_or(symbol);
        return Some(ImportedIcon::Symbol(name.to_string()));
    }
    if written.contains('/') {
        // An uploaded picture: not an emoji, matched later like a symbol.
        return None;
    }
    Some(ImportedIcon::Emoji(written.to_string()))
}

/// A date written `2025-03-24`, or `2026-11-28T21:12` with a time.
pub(super) fn date_of(written: &str) -> Option<CalendarDate> {
    let (day, time) = written.split_once('T').unwrap_or((written, ""));
    let mut parts = day.split('-');
    let year = parts.next()?.parse().ok()?;
    let month = parts.next()?.parse().ok()?;
    let day_of_month = parts.next()?.parse().ok()?;
    let date = CalendarDate::new(year, month, day_of_month)?;
    let time = time.split_once(':').and_then(|(hour, minute)| {
        TimeOfDay::new(hour.parse().ok()?, minute.get(..2)?.parse().ok()?)
    });
    Some(date.with_time(time))
}

/// The id in a file name or link (`Title%20<id>.html`, `…_all.csv`).
pub(super) fn id_in_file_name(link: &str) -> Option<String> {
    let decoded = percent_decode(link);
    let name = decoded.rsplit('/').next()?;
    let stem = name
        .strip_suffix(".html")
        .or_else(|| name.strip_suffix("_all.csv"))
        .or_else(|| name.strip_suffix(".csv"))?;
    let id = stem.rsplit(' ').next()?;
    (id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit())).then(|| id.to_string())
}

/// Whether a link leaves the export: a web address, an email address.
fn is_web_address(link: &str) -> bool {
    ["http://", "https://", "mailto:"]
        .iter()
        .any(|scheme| link.starts_with(scheme))
}

/// A link's path with its `%20`-style escapes read back.
pub(super) fn percent_decode(link: &str) -> String {
    let bytes = link.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let escaped = (bytes[index] == b'%')
            .then(|| link.get(index + 1..index + 3))
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match escaped {
            Some(byte) => {
                decoded.push(byte);
                index += 3;
            }
            None => {
                decoded.push(bytes[index]);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// `relative` seen from `folder`, with `..` and `.` resolved.
pub(super) fn resolve(folder: &str, relative: &str) -> String {
    let mut parts: Vec<&str> = folder.split('/').filter(|part| !part.is_empty()).collect();
    for part in relative.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    parts.join("/")
}

/// The element children of `element`.
fn child_elements(element: ElementRef) -> impl Iterator<Item = ElementRef> {
    element.children().filter_map(ElementRef::wrap)
}

/// Every element inside `element`, depth first.
fn descendants(element: ElementRef) -> impl Iterator<Item = ElementRef> {
    element.descendants().filter_map(ElementRef::wrap)
}

/// All the text inside `element`.
fn text_of(element: ElementRef) -> String {
    element.text().collect()
}

fn has_class(element: ElementRef, class: &str) -> bool {
    element_has_class(element.value(), class)
}

fn element_has_class(element: &Element, class: &str) -> bool {
    element.classes().any(|each| each == class)
}

/// Whether an element is a block of its own rather than text inside one.
fn is_block_element(element: ElementRef) -> bool {
    matches!(
        element.value().name(),
        "p" | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "ul"
            | "ol"
            | "details"
            | "aside"
            | "figure"
            | "pre"
            | "table"
            | "nav"
            | "hr"
            | "blockquote"
            | "div"
            | "script"
            | "link"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::read_page_export;
    use crate::test_support::zip_of;

    const NOTES: &str = "0123456789abcdef0123456789abcdef";
    const KYOTO: &str = "11111111111111111111111111111111";

    #[test]
    fn a_cover_position_reads_the_height_of_its_object_position() {
        assert_eq!(cover_position(Some("object-position:center 22.18%")), 22);
        assert_eq!(
            cover_position(Some("width: 1px; object-position: 50% 80%")),
            80
        );
        assert_eq!(cover_position(Some("object-position:center top")), 0);
        assert_eq!(cover_position(Some("object-position:center bottom")), 100);
        assert_eq!(cover_position(Some("object-position:center 250%")), 100);
        assert_eq!(cover_position(Some("object-position:center -4%")), 0);
    }

    #[test]
    fn a_cover_position_is_the_middle_when_the_style_does_not_say() {
        assert_eq!(cover_position(None), 50);
        assert_eq!(cover_position(Some("max-height: 30vh")), 50);
        assert_eq!(cover_position(Some("object-position:center")), 50);
        assert_eq!(cover_position(Some("object-position:center NaN%")), 50);
        assert_eq!(cover_position(Some("object-position:center 12px")), 50);
    }

    /// Reads a page "Notes" whose body is `body`, next to a sub-page
    /// "Kyoto" and a file `Notes/photo 1.png`.
    fn read_body(body: &str) -> (ImportedPage, ImportedTree) {
        let html = format!(
            r#"<html><body><article data-notion-page-icon="🗒️"><header><h1 class="page-title">My notes</h1></header><div class="page-body">{body}</div></article></body></html>"#
        );
        let notes = format!("Notes {NOTES}.html");
        let kyoto = format!("Notes/Kyoto {KYOTO}.html");
        let mut export = ExportFiles::new();
        export
            .add_zip_bytes(
                zip_of(&[
                    (notes.as_str(), html.as_bytes()),
                    (kyoto.as_str(), b""),
                    ("Notes/photo 1.png", b"PNG"),
                ]),
                "export.zip",
            )
            .unwrap();
        let tree = read_page_export(&export).unwrap();
        let page = read_page_content(&mut export, &tree, 0).unwrap();
        (page, tree)
    }

    /// The ready blocks of a page, as (kind, text, depth).
    fn ready_blocks(page: &ImportedPage) -> Vec<(BlockKind, String, usize)> {
        page.blocks
            .iter()
            .filter_map(|block| match block {
                ImportedBlock::Ready(block) => Some((block.kind, block.text.clone(), block.depth)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_title_and_icon_come_from_the_content() {
        let (page, _) = read_body("");
        assert_eq!(page.title, "My notes");
        assert_eq!(page.icon, Some(ImportedIcon::Emoji("🗒️".into())));
        assert_eq!(
            icon_of("/icons/iterate_blue.svg"),
            Some(ImportedIcon::Symbol("iterate_blue".into()))
        );
    }

    #[test]
    fn nested_lists_to_dos_and_toggles_keep_their_depth_and_state() {
        let (page, _) = read_body(concat!(
            r#"<ul class="bulleted-list"><li>Trip<ul class="bulleted-list"><li>Kyoto</li></ul></li></ul>"#,
            r#"<ul class="to-do-list"><li><input type="checkbox" class="checkbox checkbox-on"/> <span>Book</span><div class="indented"><p>Soon</p></div></li></ul>"#,
            r#"<details><summary><h2>Plans</h2></summary><div class="indented"><p>Inside</p></div></details>"#,
            r#"<details open=""><summary>More</summary><div class="indented"></div></details>"#,
        ));
        assert_eq!(
            ready_blocks(&page),
            [
                (BlockKind::Bulleted, "Trip".into(), 0),
                (BlockKind::Bulleted, "Kyoto".into(), 1),
                (BlockKind::Todo { checked: true }, "Book".into(), 0),
                (BlockKind::Paragraph, "Soon".into(), 1),
                (BlockKind::ToggleHeading2 { open: false }, "Plans".into(), 0),
                (BlockKind::Paragraph, "Inside".into(), 1),
                (BlockKind::Toggle { open: true }, "More".into(), 0),
            ]
        );
    }

    #[test]
    fn styles_links_dates_equations_and_mentions_become_marks() {
        let mention = format!(
            r#"<a href="Notes/Kyoto%20{KYOTO}.html" data-notion-page-id="{KYOTO}">Kyoto</a>"#
        );
        let (page, tree) = read_body(&format!(
            r#"<p><strong>Go</strong> to <a href="https://example.com">here</a> on <time datetime="2026-12-25T17:30">Dec 25</time>, {mention}, <span data-notion-inline-equation="x^2"><span>x2</span></span>.</p>"#
        ));
        let ImportedBlock::Ready(block) = &page.blocks[0] else {
            panic!("a paragraph");
        };
        let kyoto = tree.find(KYOTO).unwrap().id;
        let date = CalendarDate::new(2026, 12, 25)
            .unwrap()
            .with_time(TimeOfDay::new(17, 30));
        let styles: Vec<&TextStyle> = block.marks.iter().map(|mark| &mark.style).collect();
        assert_eq!(
            styles,
            [
                &TextStyle::Bold,
                &TextStyle::Link {
                    url: "https://example.com".into()
                },
                &TextStyle::Date { date: date.into() },
                &TextStyle::Mention { page: kyoto },
                &TextStyle::Equation {
                    latex: "x^2".into()
                },
            ]
        );
        assert_eq!(block.text.matches(INLINE_OBJECT_CHARACTER).count(), 3);
    }

    #[test]
    fn line_breaks_stay_inside_a_block_but_not_at_its_end() {
        let (page, _) = read_body("<p>roses<br/>violets</p><div>Summary<br/></div><p>\n</p>");
        assert_eq!(
            ready_blocks(&page),
            [
                (BlockKind::Paragraph, "roses\nviolets".into(), 0),
                (BlockKind::Paragraph, "Summary".into(), 0),
                (BlockKind::Paragraph, String::new(), 0),
            ]
        );
    }

    #[test]
    fn files_of_the_export_become_files_web_images_linked_and_bookmarks_urls() {
        let (page, _) = read_body(concat!(
            r#"<figure class="image"><a href="Notes/photo%201.png"><img src="Notes/photo%201.png"/></a></figure>"#,
            r#"<figure><div class="source"><a href="https://example.com/a.pdf">a.pdf</a></div></figure>"#,
            r#"<figure class="image"><img src="https://example.com/cat.png"/></figure>"#,
            r#"<figure><a class="bookmark source" href="https://example.com/post">A post</a></figure>"#,
            r#"<figure><div class="source"><a href="https://example.com/v">https://example.com/v</a></div></figure>"#,
        ));
        assert_eq!(
            page.blocks[0],
            ImportedBlock::File {
                path: "Notes/photo 1.png".into(),
                name: "photo 1.png".into(),
                is_image: true,
                depth: 0,
            }
        );
        assert_eq!(
            ready_blocks(&page),
            [
                (BlockKind::Paragraph, "a.pdf".into(), 0),
                (
                    BlockKind::LinkedImage {
                        preview: None,
                        full: None
                    },
                    "https://example.com/cat.png".into(),
                    0
                ),
                (BlockKind::Url, "https://example.com/post".into(), 0),
                (BlockKind::Url, "https://example.com/v".into(), 0),
            ]
        );
        assert_eq!(page.notes, ["a file outside the export was kept as a link"]);
    }

    #[test]
    fn a_link_to_a_sub_page_becomes_its_page_block() {
        let (page, tree) = read_body(&format!(
            r#"<figure class="link-to-page"><a href="Notes/Kyoto%20{KYOTO}.html" data-notion-page-id="11111111-1111-1111-1111-111111111111">Kyoto</a></figure><figure class="link-to-page"><a data-notion-page-id="9999">Gone</a></figure>"#
        ));
        let kyoto = tree.find(KYOTO).unwrap().id;
        // The link's id may be written with dashes.
        assert_eq!(
            ready_blocks(&page)[0],
            (BlockKind::Page { page: kyoto }, String::new(), 0)
        );
        assert_eq!(
            ready_blocks(&page)[1],
            (BlockKind::Paragraph, "Gone".into(), 0)
        );
        assert_eq!(
            page.notes,
            ["a link to a page that isn't in the export became text"]
        );
    }

    #[test]
    fn helpers_read_ids_paths_and_dates() {
        assert_eq!(
            id_in_file_name(&format!("Books%20{KYOTO}_all.csv")),
            Some(KYOTO.to_string())
        );
        assert_eq!(id_in_file_name("Books.html"), None);
        assert_eq!(resolve("A/B", "../C/d%20e.png"), "A/C/d%20e.png");
        assert_eq!(percent_decode("d%20e%C3%A9.png"), "d eé.png");
        assert_eq!(date_of("2025-03-24"), CalendarDate::new(2025, 3, 24));
        assert_eq!(date_of("not a date"), None);
    }

    #[test]
    fn a_simple_table_keeps_its_cells_and_its_heading() {
        let (page, _) = read_body(
            r#"<table class="simple-table"><thead class="simple-table-header"><tr><th>Place</th><th>Day</th></tr></thead><tbody><tr><td>Kyoto<br/>Gion</td><td><strong>1</strong></td></tr></tbody></table><table class="simple-table"><tbody><tr><th>a</th><td>b</td></tr></tbody></table>"#,
        );
        let tables: Vec<&TextTable> = page
            .blocks
            .iter()
            .filter_map(|block| match block {
                ImportedBlock::Ready(block) => block.table.as_ref(),
                _ => None,
            })
            .collect();
        assert_eq!(tables.len(), 2);
        assert_eq!(tables[0].rows(), [["Place", "Day"], ["Kyoto\nGion", "1"]]);
        assert!(tables[0].has_header);
        assert!(!tables[1].has_header, "a heading column only");
        assert_eq!(page.notes.len(), 1);
        assert_eq!(page.notes[0].message, TABLE_STYLES_NOTE);
    }
}
