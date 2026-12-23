//! A page, ready for the app to draw, read-only: its title, icon, cover
//! and blocks, the text of each block cut into styled runs.
//!
//! Everything that needs the workspace or byte offsets is resolved here, so
//! Swift only lays out what it is given: the names of mentioned pages and
//! scenes, the words of a date, the number of a numbered item, what a page
//! block or a preview points to. Toggles say whether they are saved open;
//! the app folds them itself (the blocks under one are those that follow it
//! with a greater depth) and saves nothing.
//!
//! Reading changes nothing: no call here edits or saves. A linked image
//! gives its local copy or nothing, never its web address, so drawing a
//! page never goes to the web.

use atelier_core::{
    AssetId, Block, BlockFont, BlockKind, CalendarDate, DocumentId, DocumentKind, EmbedAlign, Page,
    PageCover, PageIcon, TextStyle, Workspace, is_openable_address, linked_document,
};

/// The icon of a document.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum DocumentIcon {
    /// An emoji.
    Emoji {
        /// The emoji itself.
        emoji: String,
    },
    /// A symbol of the apps' icon set.
    Symbol {
        /// Its name, such as `grid-2x2`.
        name: String,
    },
}

impl From<&PageIcon> for DocumentIcon {
    fn from(icon: &PageIcon) -> Self {
        match icon {
            PageIcon::Emoji(emoji) => Self::Emoji {
                emoji: emoji.clone(),
            },
            PageIcon::Symbol(name) => Self::Symbol { name: name.clone() },
        }
    }
}

/// The image across the top of a page.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct CoverImage {
    /// The image, for [`asset`](crate::AtelierWorkspace::asset).
    pub asset_id: String,
    /// Which part of the image's height the frame shows: 0 is the top, 100
    /// the bottom.
    pub vertical_position: u8,
}

/// A page as the app draws it.
#[derive(Clone, Debug, uniffi::Record)]
pub struct PageContent {
    /// Its document id.
    pub id: String,
    /// Its title, as typed (may be empty: show "Untitled").
    pub title: String,
    /// Its icon, if it has one.
    pub icon: Option<DocumentIcon>,
    /// Its cover, if it is an image (patterns are not sent).
    pub cover: Option<CoverImage>,
    /// Its blocks in order, the title left out.
    pub blocks: Vec<PageBlock>,
}

/// The font family of a block's text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum PageFont {
    /// The sans-serif font.
    Sans,
    /// A serif font.
    Serif,
    /// A fixed-width font.
    Mono,
}

impl From<BlockFont> for PageFont {
    fn from(font: BlockFont) -> Self {
        match font {
            BlockFont::Sans => Self::Sans,
            BlockFont::Serif => Self::Serif,
            BlockFont::Mono => Self::Mono,
        }
    }
}

impl From<PageFont> for BlockFont {
    fn from(font: PageFont) -> Self {
        match font {
            PageFont::Sans => Self::Sans,
            PageFont::Serif => Self::Serif,
            PageFont::Mono => Self::Mono,
        }
    }
}

/// Where a picture, a file or a preview sits across the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum BlockAlign {
    /// Against the left of the text.
    Left,
    /// In the middle.
    Centre,
    /// Against the right.
    Right,
    /// As wide as the text.
    Full,
}

impl From<EmbedAlign> for BlockAlign {
    fn from(align: EmbedAlign) -> Self {
        match align {
            EmbedAlign::Left => Self::Left,
            EmbedAlign::Centre => Self::Centre,
            EmbedAlign::Right => Self::Right,
            EmbedAlign::Full => Self::Full,
        }
    }
}

/// What a run of text stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum RunKind {
    /// Text as typed.
    Text,
    /// A mention of a page: the run's text is the page's title, without
    /// the `@` the apps write before it.
    Mention,
    /// A date: the run's text is its words ("Tomorrow", "Dec 25"), without
    /// the `@`.
    Date,
    /// An inline equation: the run's text is its LaTeX source.
    Equation,
    /// A scene of a whiteboard: the run's text is the board's title and
    /// the scene's name.
    Scene,
}

/// A piece of a block's text drawn in one style.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct TextRun {
    /// What to draw.
    pub text: String,
    /// What the text stands for.
    pub kind: RunKind,
    /// Bold.
    pub bold: bool,
    /// Italic.
    pub italic: bool,
    /// Underlined.
    pub underline: bool,
    /// Struck through.
    pub strikethrough: bool,
    /// Inline code, in a fixed-width font.
    pub code: bool,
    /// The web (or `mailto:`) address a tap opens.
    pub link: Option<String>,
    /// The document a tap opens: the mentioned page, the scene's board, or
    /// the document a link inside Atelier points to.
    pub document_id: Option<String>,
    /// The scene a scene run frames.
    pub scene_id: Option<String>,
    /// The mentioned page's icon.
    pub icon: Option<DocumentIcon>,
}

impl TextRun {
    /// `text` with no style.
    fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            kind: RunKind::Text,
            bold: false,
            italic: false,
            underline: false,
            strikethrough: false,
            code: false,
            link: None,
            document_id: None,
            scene_id: None,
            icon: None,
        }
    }
}

/// What a block that points to something shows of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum TargetKind {
    /// A page.
    Page,
    /// A database.
    Database,
    /// A whiteboard.
    Whiteboard,
    /// A file kept in the workspace.
    File,
}

/// The document or file a block points to.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct BlockTarget {
    /// The document's id, or the asset's for a file.
    pub id: String,
    /// What it is.
    pub kind: TargetKind,
    /// Its title, or the file's name; "Deleted page" (database,
    /// whiteboard) when it is no longer available.
    pub title: String,
    /// The document's icon.
    pub icon: Option<DocumentIcon>,
    /// `false` when the document is gone or in the Bin: nothing to open.
    pub available: bool,
    /// The name of the view a database view shows first, or of the scene a
    /// whiteboard preview frames (`None` for the whole board).
    pub detail: Option<String>,
    /// The scene a whiteboard preview frames.
    pub scene_id: Option<String>,
    /// A file's size in bytes.
    pub size: Option<u64>,
}

/// A row of a simple table.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct TableRow {
    /// The text of each cell, all rows as long.
    pub cells: Vec<String>,
}

/// What a block is, with what only that type has.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum BlockContent {
    /// Plain text.
    Paragraph,
    /// A heading, level 1 (largest) to 4.
    Heading {
        /// 1 to 4.
        level: u8,
        /// For a heading that folds: whether it is saved open. `None` for
        /// a plain heading.
        open: Option<bool>,
    },
    /// An item of a bulleted list.
    Bulleted {
        /// How many bulleted items it sits under, which picks the bullet's
        /// look.
        level: u32,
    },
    /// An item of a numbered list.
    Numbered {
        /// The number to write before it.
        number: u32,
    },
    /// A to-do.
    Todo {
        /// Whether it is ticked.
        checked: bool,
    },
    /// A toggle list item.
    Toggle {
        /// Whether it is saved open.
        open: bool,
    },
    /// A quotation.
    Quote,
    /// A highlighted note.
    Callout,
    /// A horizontal line.
    Divider,
    /// Code: the block's one run is the source, line breaks included.
    Code,
    /// An equation on its own lines: the block's one run is the LaTeX
    /// source.
    Equation,
    /// A web address on its own line, drawn as a link.
    Url,
    /// A simple table.
    Table {
        /// Its rows, top to bottom.
        rows: Vec<TableRow>,
        /// Whether the first row is a heading.
        has_header: bool,
    },
    /// An image, or a linked image (its local copy only).
    Image {
        /// The image, for [`asset`](crate::AtelierWorkspace::asset).
        /// `None` for a linked image with no copy on this device.
        asset_id: Option<String>,
        /// Where it sits.
        align: BlockAlign,
        /// The width it was given, in points; `None` for its own size, at
        /// most the text's width.
        width: Option<u16>,
    },
    /// A sub-page, shown as its icon and title.
    SubPage {
        /// The page.
        target: BlockTarget,
    },
    /// A database shown in the page. Its rows are not sent yet.
    DatabaseView {
        /// The database.
        target: BlockTarget,
    },
    /// An attached file.
    File {
        /// The file.
        target: BlockTarget,
    },
    /// A preview of a whiteboard, or of one of its scenes.
    WhiteboardEmbed {
        /// The board.
        target: BlockTarget,
        /// Where the frame sits.
        align: BlockAlign,
        /// The frame's width, in points (ignored when `align` is full).
        width: u16,
        /// The frame's height, in points.
        height: u16,
    },
}

/// One block of a page.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct PageBlock {
    /// Its id.
    pub id: String,
    /// How deep it is in the page's tree: 0 at the top level.
    pub depth: u32,
    /// The font of its text.
    pub font: PageFont,
    /// Its text, cut where the style changes; empty for a block without
    /// text.
    pub runs: Vec<TextRun>,
    /// Its type.
    pub content: BlockContent,
}

/// The loaded page `page` as the app draws it, its dates seen from
/// `today`.
pub(crate) fn page_content(workspace: &Workspace, page: &Page, today: CalendarDate) -> PageContent {
    let cover = match page.cover {
        Some(PageCover::Image {
            image,
            vertical_position,
        }) => Some(CoverImage {
            asset_id: image.0.to_string(),
            vertical_position,
        }),
        Some(PageCover::Pattern(_)) | None => None,
    };
    let blocks = page
        .blocks
        .iter()
        .enumerate()
        // The first block is the title, sent apart.
        .skip(1)
        .map(|(block_index, block)| PageBlock {
            id: block.id.0.to_string(),
            depth: block.depth as u32,
            font: block.font.into(),
            runs: runs_of(workspace, block, today),
            content: content_of(workspace, page, block_index),
        })
        .collect();
    PageContent {
        id: page.id.0.to_string(),
        title: page.title().to_string(),
        icon: page.icon.as_ref().map(DocumentIcon::from),
        cover,
        blocks,
    }
}

/// The text of `block` cut where its styles change.
fn runs_of(workspace: &Workspace, block: &Block, today: CalendarDate) -> Vec<TextRun> {
    match block.kind {
        // A file's text is its name and a linked image's its address:
        // neither is drawn as text, and the address stays in the core.
        BlockKind::File { .. } | BlockKind::LinkedImage { .. } => return Vec::new(),
        _ => {}
    }
    if block.text.is_empty() {
        return Vec::new();
    }
    let mut cuts: Vec<usize> = block
        .marks
        .iter()
        .flat_map(|mark| [mark.range.start, mark.range.end])
        .chain([0, block.text.len()])
        .collect();
    cuts.sort_unstable();
    cuts.dedup();
    cuts.windows(2)
        .map(|bounds| {
            let (start, end) = (bounds[0], bounds[1]);
            let mut run = TextRun::plain(&block.text[start..end]);
            for mark in &block.marks {
                if mark.range.start <= start && end <= mark.range.end {
                    apply_style(workspace, &mut run, &mark.style, today);
                }
            }
            // The whole of a URL block is its link.
            if block.kind == BlockKind::Url {
                set_link(&mut run, &block.text);
            }
            run
        })
        .collect()
}

/// Puts `style` on `run`, replacing an inline object's placeholder by what
/// it shows.
fn apply_style(workspace: &Workspace, run: &mut TextRun, style: &TextStyle, today: CalendarDate) {
    match style {
        TextStyle::Bold => run.bold = true,
        TextStyle::Italic => run.italic = true,
        TextStyle::Underline => run.underline = true,
        TextStyle::Strikethrough => run.strikethrough = true,
        TextStyle::Code => run.code = true,
        TextStyle::Link { url } => set_link(run, url),
        TextStyle::Mention { page } => {
            run.kind = RunKind::Mention;
            run.text = workspace.mention_title(*page).to_string();
            run.document_id = Some(page.0.to_string());
            run.icon = icon_of(workspace, *page);
        }
        TextStyle::Equation { latex } => {
            run.kind = RunKind::Equation;
            run.text = latex.clone();
        }
        TextStyle::Date { date } => {
            run.kind = RunKind::Date;
            run.text = date.label(today);
        }
        TextStyle::Scene { whiteboard, scene } => {
            run.kind = RunKind::Scene;
            run.text = workspace.scene_title(*whiteboard, *scene);
            run.document_id = Some(whiteboard.0.to_string());
            run.scene_id = Some(scene.0.to_string());
        }
    }
}

/// Makes `run` lead to `address`: a document of the workspace, or a web
/// address the app may open. Any other address leads nowhere.
fn set_link(run: &mut TextRun, address: &str) {
    if let Some(document) = linked_document(address) {
        run.document_id = Some(document.0.to_string());
    } else if is_openable_address(address) {
        run.link = Some(address.to_string());
    }
}

/// The type of the block at `block_index` of `page`, with its own data.
fn content_of(workspace: &Workspace, page: &Page, block_index: usize) -> BlockContent {
    let block = &page.blocks[block_index];
    match block.kind {
        // Only the first block is a title, and it isn't sent as a block.
        BlockKind::Title | BlockKind::Paragraph => BlockContent::Paragraph,
        BlockKind::Heading1 => heading(1, None),
        BlockKind::Heading2 => heading(2, None),
        BlockKind::Heading3 => heading(3, None),
        BlockKind::Heading4 => heading(4, None),
        BlockKind::ToggleHeading1 { open } => heading(1, Some(open)),
        BlockKind::ToggleHeading2 { open } => heading(2, Some(open)),
        BlockKind::ToggleHeading3 { open } => heading(3, Some(open)),
        BlockKind::ToggleHeading4 { open } => heading(4, Some(open)),
        BlockKind::Bulleted => BlockContent::Bulleted {
            level: page.bullet_level(block_index) as u32,
        },
        BlockKind::Numbered => BlockContent::Numbered {
            number: page.list_number(block_index) as u32,
        },
        BlockKind::Todo { checked } => BlockContent::Todo { checked },
        BlockKind::Toggle { open } => BlockContent::Toggle { open },
        BlockKind::Quote => BlockContent::Quote,
        BlockKind::Callout => BlockContent::Callout,
        BlockKind::Divider => BlockContent::Divider,
        BlockKind::Code => BlockContent::Code,
        BlockKind::Equation => BlockContent::Equation,
        BlockKind::Url => BlockContent::Url,
        BlockKind::Table => table_of(block),
        BlockKind::Image { image } => picture(block, Some(image)),
        BlockKind::LinkedImage { preview, full } => picture(block, full.or(preview)),
        BlockKind::Page { page: sub_page } => BlockContent::SubPage {
            target: document_target(workspace, sub_page, DocumentKind::Page),
        },
        BlockKind::DatabaseView { database } => {
            let mut target = document_target(workspace, database, DocumentKind::Database);
            target.detail = block.views.first().map(|view| view.name.clone());
            BlockContent::DatabaseView { target }
        }
        BlockKind::File { file, size } => BlockContent::File {
            target: BlockTarget {
                id: file.0.to_string(),
                kind: TargetKind::File,
                title: block.text.clone(),
                icon: None,
                available: true,
                detail: None,
                scene_id: None,
                size: Some(size),
            },
        },
        BlockKind::WhiteboardEmbed {
            whiteboard,
            scene,
            frame,
        } => {
            let mut target = document_target(workspace, whiteboard, DocumentKind::Whiteboard);
            // A scene that is gone shows the whole board.
            if let Some(scene) = scene
                && let Some(name) = workspace.scene_name(whiteboard, scene)
            {
                target.detail = Some(name.to_string());
                target.scene_id = Some(scene.0.to_string());
            }
            BlockContent::WhiteboardEmbed {
                target,
                align: frame.align.into(),
                width: frame.width,
                height: frame.height,
            }
        }
    }
}

fn heading(level: u8, open: Option<bool>) -> BlockContent {
    BlockContent::Heading { level, open }
}

/// The cells of a table block.
fn table_of(block: &Block) -> BlockContent {
    let Some(table) = &block.table else {
        return BlockContent::Table {
            rows: Vec::new(),
            has_header: false,
        };
    };
    BlockContent::Table {
        rows: table
            .rows()
            .iter()
            .map(|cells| TableRow {
                cells: cells.to_vec(),
            })
            .collect(),
        has_header: table.has_header,
    }
}

/// An image block showing `asset`, laid out as the block says.
fn picture(block: &Block, asset: Option<AssetId>) -> BlockContent {
    let media = block.media.clone().unwrap_or_default();
    BlockContent::Image {
        asset_id: asset.map(|asset| asset.0.to_string()),
        align: media.align.into(),
        width: media.width,
    }
}

/// What a block pointing to the document `document_id`, a `kind`, shows.
fn document_target(
    workspace: &Workspace,
    document_id: DocumentId,
    kind: DocumentKind,
) -> BlockTarget {
    let title = workspace.shown_title(document_id);
    let (kind, deleted_title) = match kind {
        DocumentKind::Page => (TargetKind::Page, "Deleted page"),
        DocumentKind::Database => (TargetKind::Database, "Deleted database"),
        DocumentKind::Whiteboard => (TargetKind::Whiteboard, "Deleted whiteboard"),
    };
    BlockTarget {
        id: document_id.0.to_string(),
        kind,
        title: title.unwrap_or(deleted_title).to_string(),
        icon: title.and_then(|_| icon_of(workspace, document_id)),
        available: title.is_some(),
        detail: None,
        scene_id: None,
        size: None,
    }
}

/// The icon of `document_id`, if it has one.
fn icon_of(workspace: &Workspace, document_id: DocumentId) -> Option<DocumentIcon> {
    workspace
        .info(document_id)?
        .icon
        .as_ref()
        .map(DocumentIcon::from)
}

#[cfg(test)]
mod tests {
    use atelier_core::{
        BlockMedia, CalendarDate, INLINE_OBJECT_CHARACTER, TextMark, TextTable, document_address,
    };

    use super::*;

    fn today() -> CalendarDate {
        CalendarDate::new(2026, 12, 22).unwrap()
    }

    /// A page holding `blocks` after its title, and the workspace of it.
    fn page_of(mut workspace: Workspace, blocks: Vec<Block>) -> (Workspace, PageContent) {
        let page_id = workspace.create_page("Notes");
        workspace.edit_page(page_id, |page| {
            page.blocks.truncate(1);
            page.blocks.extend(blocks);
            page.validate().unwrap();
        });
        let content = page_content(&workspace, workspace.page(page_id).unwrap(), today());
        (workspace, content)
    }

    fn read(blocks: Vec<Block>) -> Vec<PageBlock> {
        page_of(Workspace::new(), blocks).1.blocks
    }

    fn texts(runs: &[TextRun]) -> Vec<&str> {
        runs.iter().map(|run| run.text.as_str()).collect()
    }

    #[test]
    fn styles_that_overlap_cut_the_text_into_runs() {
        let block = Block::new(BlockKind::Paragraph, "café bold both end").with_marks(vec![
            TextMark::new(6..15, TextStyle::Bold),
            TextMark::new(11..15, TextStyle::Italic),
        ]);
        let runs = read(vec![block]).remove(0).runs;
        assert_eq!(texts(&runs), ["café ", "bold ", "both", " end"]);
        let styles: Vec<(bool, bool)> = runs.iter().map(|run| (run.bold, run.italic)).collect();
        assert_eq!(
            styles,
            [(false, false), (true, false), (true, true), (false, false)]
        );
    }

    #[test]
    fn every_style_reaches_its_run() {
        let block = Block::new(BlockKind::Paragraph, "uscl").with_marks(vec![
            TextMark::new(0..1, TextStyle::Underline),
            TextMark::new(1..2, TextStyle::Strikethrough),
            TextMark::new(2..3, TextStyle::Code),
            TextMark::new(
                3..4,
                TextStyle::Link {
                    url: "https://example.org".to_string(),
                },
            ),
        ]);
        let runs = read(vec![block]).remove(0).runs;
        assert!(runs[0].underline && runs[1].strikethrough && runs[2].code);
        assert_eq!(runs[3].link.as_deref(), Some("https://example.org"));
    }

    #[test]
    fn a_link_inside_atelier_leads_to_its_document_and_an_unsafe_one_nowhere() {
        let document = DocumentId::new();
        let block = Block::new(BlockKind::Paragraph, "ab").with_marks(vec![
            TextMark::new(
                0..1,
                TextStyle::Link {
                    url: document_address(document),
                },
            ),
            TextMark::new(
                1..2,
                TextStyle::Link {
                    url: "file:///etc/hosts".to_string(),
                },
            ),
        ]);
        let runs = read(vec![block]).remove(0).runs;
        assert_eq!(runs[0].document_id, Some(document.0.to_string()));
        assert_eq!(runs[0].link, None);
        assert_eq!((&runs[1].link, &runs[1].document_id), (&None, &None));
    }

    #[test]
    fn inline_objects_are_given_as_what_they_show() {
        let mut workspace = Workspace::new();
        let ideas = workspace.create_page("Ideas");
        workspace.edit_page(ideas, |page| page.icon = Some(PageIcon::emoji("💡")));
        let object = INLINE_OBJECT_CHARACTER.to_string();
        let width = object.len();
        let text = object.repeat(3);
        let block = Block::new(BlockKind::Paragraph, text).with_marks(vec![
            TextMark::new(0..width, TextStyle::Mention { page: ideas }),
            TextMark::new(
                width..2 * width,
                TextStyle::Date {
                    date: CalendarDate::new(2026, 12, 23).unwrap().into(),
                },
            ),
            TextMark::new(
                2 * width..3 * width,
                TextStyle::Equation {
                    latex: "x^2".to_string(),
                },
            ),
        ]);
        let (_, content) = page_of(workspace, vec![block]);
        let runs = &content.blocks[0].runs;
        assert_eq!(texts(runs), ["Ideas", "Tomorrow", "x^2"]);
        assert_eq!(
            runs.iter().map(|run| run.kind).collect::<Vec<_>>(),
            [RunKind::Mention, RunKind::Date, RunKind::Equation]
        );
        assert_eq!(runs[0].document_id, Some(ideas.0.to_string()));
        assert_eq!(
            runs[0].icon,
            Some(DocumentIcon::Emoji {
                emoji: "💡".to_string()
            })
        );
    }

    #[test]
    fn list_numbers_bullet_levels_and_folding_come_with_the_block() {
        let blocks = read(vec![
            Block::new(BlockKind::Numbered, "one"),
            Block::new(BlockKind::Numbered, "two"),
            Block::new(BlockKind::Bulleted, "outer"),
            Block::new(BlockKind::Bulleted, "inner").at_depth(1),
            Block::new(BlockKind::Todo { checked: true }, "done"),
            Block::new(BlockKind::Toggle { open: false }, "more"),
            Block::new(BlockKind::Paragraph, "hidden").at_depth(1),
            Block::new(BlockKind::ToggleHeading2 { open: true }, "Part"),
        ]);
        let contents: Vec<&BlockContent> = blocks.iter().map(|block| &block.content).collect();
        assert_eq!(
            contents,
            [
                &BlockContent::Numbered { number: 1 },
                &BlockContent::Numbered { number: 2 },
                &BlockContent::Bulleted { level: 0 },
                &BlockContent::Bulleted { level: 1 },
                &BlockContent::Todo { checked: true },
                &BlockContent::Toggle { open: false },
                &BlockContent::Paragraph,
                &BlockContent::Heading {
                    level: 2,
                    open: Some(true)
                },
            ]
        );
        // What a closed toggle hides is sent too: the app folds it.
        assert_eq!(blocks[6].depth, 1);
    }

    #[test]
    fn sources_keep_their_line_breaks_and_a_url_block_is_a_link() {
        let blocks = read(vec![
            Block::new(BlockKind::Code, "a\nb"),
            Block::new(BlockKind::Equation, "E = mc^2"),
            Block::new(BlockKind::Url, "https://example.org"),
            Block::new(BlockKind::Divider, ""),
        ]);
        assert_eq!(texts(&blocks[0].runs), ["a\nb"]);
        assert_eq!(blocks[1].content, BlockContent::Equation);
        assert_eq!(texts(&blocks[1].runs), ["E = mc^2"]);
        assert_eq!(
            blocks[2].runs[0].link.as_deref(),
            Some("https://example.org")
        );
        assert!(blocks[3].runs.is_empty());
    }

    #[test]
    fn a_table_is_given_row_by_row() {
        let rows = vec![
            vec!["City".to_string(), "Days".to_string()],
            vec!["Leeds".to_string(), "2".to_string()],
        ];
        let table = TextTable::from_rows(rows.clone(), true).remove(0);
        let content = read(vec![Block::of_table(table)]).remove(0).content;
        assert_eq!(
            content,
            BlockContent::Table {
                rows: rows.into_iter().map(|cells| TableRow { cells }).collect(),
                has_header: true,
            }
        );
    }

    #[test]
    fn a_linked_image_gives_its_local_copy_and_never_its_address() {
        let (preview, full) = (AssetId::new(), AssetId::new());
        let linked = |preview, full| {
            Block::new(
                BlockKind::LinkedImage { preview, full },
                "https://example.org/picture.png",
            )
        };
        let blocks = read(vec![
            linked(Some(preview), Some(full)),
            linked(Some(preview), None),
            linked(None, None),
        ]);
        let shown: Vec<Option<String>> = blocks
            .iter()
            .map(|block| match &block.content {
                BlockContent::Image { asset_id, .. } => asset_id.clone(),
                other => panic!("not an image: {other:?}"),
            })
            .collect();
        assert_eq!(
            shown,
            [Some(full.0.to_string()), Some(preview.0.to_string()), None]
        );
        assert!(blocks.iter().all(|block| block.runs.is_empty()));
    }

    #[test]
    fn an_image_keeps_its_width_and_alignment() {
        let mut block = Block::new(
            BlockKind::Image {
                image: AssetId::new(),
            },
            "",
        );
        block.media = Some(BlockMedia {
            align: EmbedAlign::Centre,
            width: Some(320),
            ..BlockMedia::default()
        });
        let content = read(vec![block]).remove(0).content;
        assert!(matches!(
            content,
            BlockContent::Image {
                align: BlockAlign::Centre,
                width: Some(320),
                ..
            }
        ));
    }

    #[test]
    fn a_file_gives_its_name_and_size() {
        let file = AssetId::new();
        let block = Block::new(BlockKind::File { file, size: 1200 }, "list.txt");
        let block = read(vec![block]).remove(0);
        assert!(block.runs.is_empty());
        let BlockContent::File { target } = block.content else {
            panic!("not a file");
        };
        assert_eq!(
            (target.title.as_str(), target.kind, target.size),
            ("list.txt", TargetKind::File, Some(1200))
        );
    }

    #[test]
    fn a_block_pointing_to_a_document_in_the_bin_says_so() {
        let mut workspace = Workspace::new();
        let old = workspace.create_page("Old");
        workspace.move_to_trash(old);
        let (_, content) = page_of(
            workspace,
            vec![Block::new(BlockKind::Page { page: old }, "")],
        );
        let BlockContent::SubPage { target } = &content.blocks[0].content else {
            panic!("not a sub-page");
        };
        assert!(!target.available);
        assert_eq!(target.title, "Deleted page");
    }

    #[test]
    fn a_cover_pattern_is_not_sent() {
        let mut workspace = Workspace::new();
        let page_id = workspace.create_page("Notes");
        workspace.edit_page(page_id, |page| {
            page.cover = Some(PageCover::Pattern(atelier_core::CoverPattern::DotGrid));
        });
        let content = page_content(&workspace, workspace.page(page_id).unwrap(), today());
        assert_eq!(content.cover, None);
    }
}
