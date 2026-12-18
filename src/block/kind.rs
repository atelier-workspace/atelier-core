//! Block types, and the rules that depend only on the type.

use serde::{Deserialize, Serialize};

use super::EmbedFrame;
use crate::ids::{AssetId, DocumentId, SceneId};

/// The type of a block.
///
/// Adding a type means handling it in every `match` on `BlockKind`, in the
/// core and in the apps: the compiler lists each place to update.
///
/// Types that need their own data (an image needs a file, a database block
/// a database, a code block its language for highlighting) will get it when
/// that data is designed (see `product/features/blocks.fr.md` in the docs
/// repository).
///
/// A new type always goes **last**: a saved page stores a type by its
/// position in this list, so pages saved before keep their meaning.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlockKind {
    /// Title of the page. Always the first block, and only the first block.
    Title,
    /// Plain text.
    Paragraph,
    /// Largest section heading (`# ` shortcut).
    Heading1,
    /// Section heading (`## ` shortcut).
    Heading2,
    /// Sub-section heading (`### ` shortcut).
    Heading3,
    /// Smallest heading (`#### ` shortcut).
    Heading4,
    /// Bulleted list item (`- ` shortcut).
    Bulleted,
    /// Numbered list item (`1. ` shortcut). The number is computed when
    /// drawing, see [`Page::list_number`](crate::Page::list_number).
    Numbered,
    /// To-do item with a checkbox (`[] ` shortcut).
    Todo {
        /// Whether the checkbox is ticked.
        checked: bool,
    },
    /// Toggle list item: a line that folds its children (`> ` shortcut). Its children are hidden while it is closed.
    Toggle {
        /// Whether its children are shown. Saved with the page.
        open: bool,
    },
    /// Quotation (`" ` shortcut).
    Quote,
    /// Highlighted note with an icon, to make a piece of text stand out
    /// (`| ` shortcut).
    Callout,
    /// Horizontal line (`---` shortcut). Holds no text.
    Divider,
    /// A sub-page, shown as its icon and title (read from the workspace).
    /// Clicking it opens the page. Holds no text, and editing never deletes
    /// it: deleting a page will be an explicit action (see ADR 0004 in the
    /// docs repository).
    Page {
        /// The sub-page this block opens.
        page: DocumentId,
    },
    /// Code, in a fixed-width font (```` ``` ```` shortcut). The only type
    /// whose text holds line breaks: Enter adds a line, Enter on an empty
    /// last line leaves the block. It has no children.
    Code,
    /// A database shown in the page (ADR 0023): its rows, through the
    /// views the block keeps ([`Block::views`](crate::Block::views)), which
    /// are copies, never synced with the database's own views. The database
    /// lives elsewhere: the block is not its link (unlike
    /// [`BlockKind::Page`]), so deleting, moving or copying the block never
    /// touches the database. Holds no text. Saved in the place the old
    /// inline database block had.
    DatabaseView {
        /// The database shown.
        database: DocumentId,
    },
    /// An image, as wide as the text at most, never cropped. Holds no
    /// text. The image is kept in the workspace (`Workspace::add_image`).
    /// Added last: saved pages keep the other types' numbers.
    Image {
        /// The image shown.
        image: AssetId,
    },
    /// A file attached to the page, kept encrypted in the workspace
    /// (`Workspace::add_file`). Its text is the file's name, shown and
    /// never edited ([`BlockKind::holds_file_name`]). Added last: saved
    /// pages keep the other types' numbers.
    File {
        /// The file's content.
        file: AssetId,
        /// Its size in bytes, shown without reading the file.
        size: u64,
    },
    /// An equation on its own lines: its text is LaTeX, drawn as a formula
    /// in display style (`/equation`). Like code, its text is a source: it
    /// holds line breaks and no styles ([`BlockKind::holds_source`]). Added
    /// last: saved pages keep the other types' numbers.
    Equation,
    /// Largest heading that folds its children, like a toggle
    /// (`/toggle h1`). Added last: saved pages keep the other types'
    /// numbers.
    ToggleHeading1 {
        /// Whether its children are shown. Saved with the page.
        open: bool,
    },
    /// Section heading that folds its children (`/toggle h2`).
    ToggleHeading2 {
        /// Whether its children are shown. Saved with the page.
        open: bool,
    },
    /// Sub-section heading that folds its children (`/toggle h3`).
    ToggleHeading3 {
        /// Whether its children are shown. Saved with the page.
        open: bool,
    },
    /// Smallest heading that folds its children (`/toggle h4`).
    ToggleHeading4 {
        /// Whether its children are shown. Saved with the page.
        open: bool,
    },
    /// A simple table (`/table`): rows and columns of plain text, kept in
    /// [`Block::table`](crate::Block::table) (ADR 0074). Holds no text of
    /// its own: its cells are typed in one by one. Added last: saved pages
    /// keep the other types' numbers.
    Table,
    /// A live preview of a whiteboard, or of one of its scenes, in a frame
    /// of the page (ADR 0078). Like a view block it is not the board's
    /// link: deleting the block never touches the board. It counts as a
    /// mention of its board, for the backlinks. Holds no text. Added last:
    /// saved pages keep the other types' numbers.
    WhiteboardEmbed {
        /// The whiteboard shown.
        whiteboard: DocumentId,
        /// The scene framed, or `None` for the whole board. A scene that
        /// is gone shows the whole board.
        scene: Option<SceneId>,
        /// Where the frame sits and how big it is.
        frame: EmbedFrame,
    },
    /// An image shown from a web address (ADR 0080). The address, HTTPS
    /// only, is the block's text ([`BlockKind::holds_address`]): shown in
    /// the block's menu, never typed in the page. Holds no editable text.
    /// Added last: saved pages keep the other types' numbers.
    LinkedImage {
        /// The light copy kept in the workspace, made the first time the
        /// image is loaded, so something is shown offline or once the
        /// address is dead. `None` until the first load.
        preview: Option<AssetId>,
        /// The full-size copy, when the user asked to keep it. The block
        /// then shows it and never goes to the web.
        full: Option<AssetId>,
    },
    /// A web address on its own line, drawn as a link (`/url`). Its text
    /// is the address; it is typed like any text but has no styles and one
    /// line only. A linked image turns into one. Added last: saved pages
    /// keep the other types' numbers.
    Url,
}

impl BlockKind {
    /// Block types offered in the `/` menu and in "Turn into…", in display
    /// order. `Title` is excluded: a page has exactly one title. `Page` is
    /// excluded too: a page block needs a page, which only the
    /// [`Workspace`](crate::Workspace) can create. `Table` is placed by
    /// [`Page::place_table_block`](crate::Page::place_table_block): no
    /// text turns into one.
    pub const MENU: [BlockKind; 19] = [
        BlockKind::Paragraph,
        BlockKind::Heading1,
        BlockKind::Heading2,
        BlockKind::Heading3,
        BlockKind::Heading4,
        BlockKind::ToggleHeading1 { open: true },
        BlockKind::ToggleHeading2 { open: true },
        BlockKind::ToggleHeading3 { open: true },
        BlockKind::ToggleHeading4 { open: true },
        BlockKind::Bulleted,
        BlockKind::Numbered,
        BlockKind::Todo { checked: false },
        BlockKind::Toggle { open: true },
        BlockKind::Quote,
        BlockKind::Callout,
        BlockKind::Code,
        BlockKind::Equation,
        BlockKind::Url,
        BlockKind::Divider,
    ];

    /// Name shown to the user.
    ///
    /// User-facing text will probably move to the apps when we add
    /// translations: the core shouldn't decide how things are worded.
    pub fn label(self) -> &'static str {
        match self {
            BlockKind::Title => "Page title",
            BlockKind::Paragraph => "Text",
            BlockKind::Heading1 => "Heading 1",
            BlockKind::Heading2 => "Heading 2",
            BlockKind::Heading3 => "Heading 3",
            BlockKind::Heading4 => "Heading 4",
            BlockKind::Bulleted => "Bulleted list",
            BlockKind::Numbered => "Numbered list",
            BlockKind::Todo { .. } => "To-do",
            BlockKind::Toggle { .. } => "Toggle list",
            BlockKind::Quote => "Quote",
            BlockKind::Callout => "Callout",
            BlockKind::Divider => "Divider",
            BlockKind::Page { .. } => "Page",
            BlockKind::Code => "Code",
            BlockKind::DatabaseView { .. } => "Database",
            BlockKind::Image { .. } => "Image",
            BlockKind::File { .. } => "File",
            BlockKind::Equation => "Equation",
            BlockKind::ToggleHeading1 { .. } => "Toggle heading 1",
            BlockKind::ToggleHeading2 { .. } => "Toggle heading 2",
            BlockKind::ToggleHeading3 { .. } => "Toggle heading 3",
            BlockKind::ToggleHeading4 { .. } => "Toggle heading 4",
            BlockKind::Table => "Table",
            BlockKind::WhiteboardEmbed { .. } => "Whiteboard preview",
            BlockKind::LinkedImage { .. } => "Linked image",
            BlockKind::Url => "URL",
        }
    }

    /// Extra search words for the `/` menu, on top of [`label`](Self::label),
    /// so that `/todo` or `/h1` work too.
    pub fn keywords(self) -> &'static str {
        match self {
            BlockKind::Title => "",
            BlockKind::Paragraph => "paragraph plain",
            BlockKind::Heading1 => "h1 heading",
            BlockKind::Heading2 => "h2 heading",
            BlockKind::Heading3 => "h3 heading",
            BlockKind::Heading4 => "h4 heading",
            BlockKind::Bulleted => "bullet ul",
            BlockKind::Numbered => "ol",
            BlockKind::Todo { .. } => "todo checkbox task",
            BlockKind::Toggle { .. } => "toggle collapse fold",
            BlockKind::Quote => "blockquote citation",
            BlockKind::Callout => "callout note tip",
            BlockKind::Divider => "hr line separator",
            BlockKind::Page { .. } => "page subpage document",
            BlockKind::Code => "code snippet program monospace",
            BlockKind::DatabaseView { .. } => "database table inline",
            BlockKind::Image { .. } => "image picture photo",
            BlockKind::File { .. } => "file attachment document pdf",
            BlockKind::Equation => "math latex formula tex",
            BlockKind::ToggleHeading1 { .. } => "toggle h1 heading collapse fold",
            BlockKind::ToggleHeading2 { .. } => "toggle h2 heading collapse fold",
            BlockKind::ToggleHeading3 { .. } => "toggle h3 heading collapse fold",
            BlockKind::ToggleHeading4 { .. } => "toggle h4 heading collapse fold",
            BlockKind::Table => "simple table grid cells rows columns",
            BlockKind::WhiteboardEmbed { .. } => "whiteboard preview embed scene canvas",
            BlockKind::LinkedImage { .. } => "image picture photo link web address url",
            BlockKind::Url => "url link web address http",
        }
    }

    /// Markdown shortcut that creates this type, as shown in the `/` menu.
    /// Typed at the start of a paragraph and followed by a space (except
    /// `---` and ```` ``` ````, which need no space).
    pub fn markdown_shortcut(self) -> Option<&'static str> {
        match self {
            BlockKind::Heading1 => Some("#"),
            BlockKind::Heading2 => Some("##"),
            BlockKind::Heading3 => Some("###"),
            BlockKind::Heading4 => Some("####"),
            BlockKind::Bulleted => Some("-"),
            BlockKind::Numbered => Some("1."),
            BlockKind::Todo { .. } => Some("[]"),
            BlockKind::Quote => Some("\""),
            BlockKind::Divider => Some("---"),
            BlockKind::Toggle { .. } => Some(">"),
            BlockKind::Callout => Some("|"),
            BlockKind::Code => Some("```"),
            BlockKind::Title
            | BlockKind::Paragraph
            | BlockKind::Page { .. }
            | BlockKind::DatabaseView { .. }
            | BlockKind::Image { .. }
            | BlockKind::File { .. }
            | BlockKind::Equation
            | BlockKind::ToggleHeading1 { .. }
            | BlockKind::ToggleHeading2 { .. }
            | BlockKind::ToggleHeading3 { .. }
            | BlockKind::ToggleHeading4 { .. }
            | BlockKind::Table
            | BlockKind::LinkedImage { .. }
            | BlockKind::Url
            | BlockKind::WhiteboardEmbed { .. } => None,
        }
    }

    /// The type created by a Markdown prefix typed at the start of a
    /// paragraph, space included (`"## "` → [`BlockKind::Heading2`]).
    /// Accepts a few alternative spellings (`* `, `[ ] `, `[x] `).
    /// The divider and code shortcuts, which have no space, are handled by
    /// the page.
    pub(crate) fn from_markdown_prefix(prefix: &str) -> Option<BlockKind> {
        match prefix {
            "# " => Some(BlockKind::Heading1),
            "## " => Some(BlockKind::Heading2),
            "### " => Some(BlockKind::Heading3),
            "#### " => Some(BlockKind::Heading4),
            "- " | "* " => Some(BlockKind::Bulleted),
            "1. " => Some(BlockKind::Numbered),
            "[] " | "[ ] " => Some(BlockKind::Todo { checked: false }),
            "[x] " => Some(BlockKind::Todo { checked: true }),
            "\" " => Some(BlockKind::Quote),
            "> " => Some(BlockKind::Toggle { open: true }),
            "| " => Some(BlockKind::Callout),
            _ => None,
        }
    }

    /// Whether blocks of this type hold editable text. Dividers, page
    /// blocks, databases and tables (whose cells are typed in one by one)
    /// don't; the cursor never stops on them.
    pub fn has_text(self) -> bool {
        !matches!(
            self,
            BlockKind::Divider
                | BlockKind::Page { .. }
                | BlockKind::DatabaseView { .. }
                | BlockKind::Image { .. }
                | BlockKind::File { .. }
                | BlockKind::Table
                | BlockKind::LinkedImage { .. }
                | BlockKind::WhiteboardEmbed { .. }
        )
    }

    /// Whether blocks of this type keep a web address as their text: a
    /// linked image (a URL block is plain text, typed in the page). The address is shown in the block's menu, never edited
    /// in the page (the block has no text for the cursor, see
    /// [`BlockKind::has_text`]).
    pub fn holds_address(self) -> bool {
        matches!(self, BlockKind::LinkedImage { .. })
    }

    /// Whether blocks of this type keep a file's name as their text: a file
    /// block. The name is shown, never edited (the block has no text for
    /// the cursor, see [`BlockKind::has_text`]).
    pub fn holds_file_name(self) -> bool {
        matches!(self, BlockKind::File { .. })
    }

    /// Whether blocks of this type can have children (nested blocks): every
    /// block holding text, except the title (it is the page itself) and
    /// code. Dividers and page blocks can't.
    pub fn can_have_children(self) -> bool {
        self.has_text() && !matches!(self, BlockKind::Title) && !self.holds_source()
    }

    /// Whether the text of this type is a source, typed as is: code and
    /// equations. It holds line breaks typed with Enter (Enter on an empty
    /// last line leaves the block), keeps pasted line breaks, takes four
    /// spaces for Tab, and has no styles nor children.
    pub fn holds_source(self) -> bool {
        matches!(self, BlockKind::Code | BlockKind::Equation)
    }

    /// Whether the text of this type may have styles (bold, italic…):
    /// every type with text, but the title and code.
    pub fn holds_styles(self) -> bool {
        self.has_text()
            && !matches!(self, BlockKind::Title | BlockKind::Url)
            && !self.holds_source()
    }

    /// Whether the text of this type may hold line breaks (`\n`): the lines
    /// of code, and the line breaks of Shift+Enter in every other block with
    /// text, except the title (always one line).
    pub fn holds_line_breaks(self) -> bool {
        self.has_text() && !matches!(self, BlockKind::Title | BlockKind::Url)
    }

    /// Whether Tab nests blocks of this type under the block above: list
    /// items and toggles only. Other blocks get children by Enter inside a
    /// toggle or a list item, or by drag and drop.
    pub fn nests_with_tab(self) -> bool {
        matches!(
            self,
            BlockKind::Bulleted | BlockKind::Numbered | BlockKind::Toggle { .. }
        )
    }

    /// Whether a block of this type folds its children, and if so whether
    /// they are shown: `Some(open)` for a toggle and a toggle heading,
    /// `None` for every other type. Every folding rule (hiding, opening,
    /// where Enter writes) goes through it, so both kinds of toggle behave
    /// alike.
    pub fn toggle_open(self) -> Option<bool> {
        match self {
            BlockKind::Toggle { open }
            | BlockKind::ToggleHeading1 { open }
            | BlockKind::ToggleHeading2 { open }
            | BlockKind::ToggleHeading3 { open }
            | BlockKind::ToggleHeading4 { open } => Some(open),
            _ => None,
        }
    }

    /// Opens or closes a toggle or a toggle heading. Does nothing on other
    /// types.
    pub(crate) fn set_open(&mut self, new_open: bool) {
        match self {
            BlockKind::Toggle { open }
            | BlockKind::ToggleHeading1 { open }
            | BlockKind::ToggleHeading2 { open }
            | BlockKind::ToggleHeading3 { open }
            | BlockKind::ToggleHeading4 { open } => *open = new_open,
            _ => {}
        }
    }

    /// Whether this is a toggle or a toggle heading whose children are
    /// hidden.
    pub fn is_closed_toggle(self) -> bool {
        self.toggle_open() == Some(false)
    }

    /// The level of a heading, from 1 (largest) to 4, folding or not;
    /// `None` for every other type, the page title included. Both kinds of
    /// heading of one level look the same and are written the same in
    /// Markdown.
    pub fn heading_level(self) -> Option<u8> {
        match self {
            BlockKind::Heading1 | BlockKind::ToggleHeading1 { .. } => Some(1),
            BlockKind::Heading2 | BlockKind::ToggleHeading2 { .. } => Some(2),
            BlockKind::Heading3 | BlockKind::ToggleHeading3 { .. } => Some(3),
            BlockKind::Heading4 | BlockKind::ToggleHeading4 { .. } => Some(4),
            _ => None,
        }
    }

    /// The sub-page a page block opens; `None` for every other type. Such
    /// a block is the link of its sub-page in the page. A database view
    /// block is not a link: its database lives elsewhere (ADR 0023).
    pub fn linked_page(self) -> Option<DocumentId> {
        match self {
            BlockKind::Page { page } => Some(page),
            _ => None,
        }
    }

    /// Whether only the [`Workspace`](crate::Workspace) makes blocks of this
    /// type, as they need a document: a page block (its sub-page), a
    /// database view (its database) and a whiteboard preview (its board).
    /// The page never turns a block into one, nor inserts one.
    pub fn needs_a_document(self) -> bool {
        matches!(
            self,
            BlockKind::Page { .. }
                | BlockKind::DatabaseView { .. }
                | BlockKind::WhiteboardEmbed { .. }
        )
    }

    /// Whether typing next to blocks of this type (Backspace below, Delete
    /// above) leaves them: a page block (ADR 0004) and a table, whose
    /// cells would go with it. They are deleted on purpose only.
    pub(crate) fn survives_typing(self) -> bool {
        matches!(self, BlockKind::Page { .. } | BlockKind::Table)
    }

    /// Whether Enter at the end of this block creates another one of the same
    /// type, like list items in every text editor.
    pub(crate) fn continues_on_enter(self) -> bool {
        matches!(
            self,
            BlockKind::Bulleted
                | BlockKind::Numbered
                | BlockKind::Todo { .. }
                | BlockKind::Toggle { .. }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_never_offers_a_title() {
        assert!(!BlockKind::MENU.contains(&BlockKind::Title));
    }

    #[test]
    fn every_menu_type_has_a_label_and_keywords() {
        for kind in BlockKind::MENU {
            assert!(!kind.label().is_empty(), "{kind:?}");
            assert!(!kind.keywords().is_empty(), "{kind:?}");
        }
    }

    #[test]
    fn displayed_shortcut_matches_the_typed_prefix() {
        // What the menu shows, followed by a space, must create that type.
        for kind in BlockKind::MENU {
            let Some(shortcut) = kind.markdown_shortcut() else {
                continue;
            };
            if matches!(kind, BlockKind::Divider | BlockKind::Code) {
                continue;
            }
            let created = BlockKind::from_markdown_prefix(&format!("{shortcut} "));
            assert_eq!(created, Some(kind), "{shortcut}");
        }
    }

    #[test]
    fn a_database_view_is_not_a_link_but_needs_its_database() {
        let kind = BlockKind::DatabaseView {
            database: DocumentId::new(),
        };
        assert!(!kind.has_text());
        assert_eq!(kind.linked_page(), None);
        assert!(kind.needs_a_document());
        assert!(!BlockKind::Paragraph.needs_a_document());
    }

    #[test]
    fn page_blocks_hold_no_text_and_link_their_page() {
        let sub_page = DocumentId::new();
        let kind = BlockKind::Page { page: sub_page };
        assert!(!kind.has_text());
        assert_eq!(kind.linked_page(), Some(sub_page));
        assert_eq!(BlockKind::Paragraph.linked_page(), None);
    }

    #[test]
    fn unknown_prefixes_create_nothing() {
        for prefix in ["#", "##### ", "2. ", "-", "text "] {
            assert_eq!(BlockKind::from_markdown_prefix(prefix), None, "{prefix:?}");
        }
    }

    #[test]
    fn every_text_but_the_title_holds_line_breaks() {
        let one_line: Vec<BlockKind> = BlockKind::MENU
            .into_iter()
            .filter(|kind| kind.has_text() && !kind.holds_line_breaks())
            .collect();
        assert_eq!(one_line, [BlockKind::Url]);
        assert!(!BlockKind::Title.holds_line_breaks());
        assert!(!BlockKind::Divider.holds_line_breaks());
        assert!(!BlockKind::Code.can_have_children());
    }

    #[test]
    fn only_lists_continue_on_enter() {
        let continuing: Vec<BlockKind> = BlockKind::MENU
            .into_iter()
            .filter(|kind| kind.continues_on_enter())
            .collect();
        assert_eq!(
            continuing,
            [
                BlockKind::Bulleted,
                BlockKind::Numbered,
                BlockKind::Todo { checked: false },
                BlockKind::Toggle { open: true },
            ]
        );
    }

    #[test]
    fn toggle_headings_fold_like_toggles_and_keep_their_level() {
        let headings = [
            BlockKind::ToggleHeading1 { open: true },
            BlockKind::ToggleHeading2 { open: true },
            BlockKind::ToggleHeading3 { open: true },
            BlockKind::ToggleHeading4 { open: true },
        ];
        for (level, heading) in (1..=4).zip(headings) {
            assert!(BlockKind::MENU.contains(&heading), "{heading:?}");
            assert_eq!(heading.heading_level(), Some(level));
            assert_eq!(heading.toggle_open(), Some(true));
            assert!(heading.can_have_children());
            assert!(!heading.nests_with_tab(), "a heading never nests with Tab");
            let mut closed = heading;
            closed.set_open(false);
            assert!(closed.is_closed_toggle());
            assert_eq!(closed.heading_level(), Some(level));
        }
        assert_eq!(BlockKind::Heading2.heading_level(), Some(2));
        assert_eq!(BlockKind::Heading2.toggle_open(), None);
        assert_eq!(BlockKind::Title.heading_level(), None);
    }

    #[test]
    fn set_open_changes_nothing_on_other_types() {
        let mut paragraph = BlockKind::Paragraph;
        paragraph.set_open(false);
        assert_eq!(paragraph, BlockKind::Paragraph);
        let mut toggle = BlockKind::Toggle { open: true };
        toggle.set_open(false);
        assert!(toggle.is_closed_toggle());
    }

    #[test]
    fn an_equation_holds_a_source_like_code() {
        let equation = BlockKind::Equation;
        assert!(BlockKind::MENU.contains(&equation));
        assert!(equation.has_text());
        assert!(equation.holds_source());
        assert!(equation.holds_line_breaks());
        assert!(!equation.holds_styles());
        assert!(!equation.can_have_children());
        assert!(!BlockKind::Paragraph.holds_source());
    }
}
