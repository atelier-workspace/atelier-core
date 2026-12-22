//! Property-based tests for the page model: rules that must hold for any page
//! and any sequence of edits, checked on random inputs (see the "How we test"
//! page `guide/testing.md` in the docs repository).
//!
//! When a property finds a bug, the minimal failing case also becomes a named
//! unit test next to the fixed code (for example
//! `replace_text_refuses_dividers` in `src/page/editing.rs`).
//!
//! For a deeper search: `PROPTEST_CASES=10000 cargo test --release --test properties`.

use atelier_core::{
    AssetId, BackupFolder, BackupKind, Block, BlockFont, BlockKind, BlockPlace,
    CONTENT_SEARCH_MIN_CHARACTERS, CalendarDate, CanvasOffset, CanvasPoint, CanvasRect, Caret,
    Connector, ConnectorEnd, ConnectorRoute, ConnectorTip, DocumentDisplay, DocumentId,
    DocumentInfo, DocumentKind, EditKind, ElementId, ElementKind, ExportFormat, ExportJob,
    INLINE_OBJECT_CHARACTER, LayerMove, OptionColor, Page, PageCaret, PageIcon, PagePlace,
    SECTION_SIZE, SHAPE_SIZE, SearchFilter, Shape, ShapeForm, SqlitePageStore, Stroke, StrokePoint,
    StrokeTool, TextStyle, TimeOfDay, Whiteboard, WhiteboardElement, Workspace, WorkspaceId,
    blocks_from_markdown, blocks_to_markdown, decode_blocks, decode_board_clip, decode_page,
    decode_whiteboard, encode_blocks, encode_board_clip, encode_page, encode_whiteboard,
    next_boundary, next_word_end, previous_boundary, previous_word_start, restore_backup,
    search_words,
};
use proptest::prelude::*;
use proptest::sample::Index;

// --- Generators -------------------------------------------------------------

/// Short random text that mixes plain letters, accents, emoji (a thumbs-up and
/// a skin-tone modifier, which form one grapheme together), spaces, line
/// breaks, and the characters used by Markdown shortcuts and the `/` menu.
fn text() -> impl Strategy<Value = String> {
    "[abé👍🏽 \n#*_~`$\\-\\[\\]x>/1.]{0,12}"
}

/// Any block type, including `Title` and page blocks: some properties check
/// that the model refuses to create a second title or a page block.
fn any_kind() -> impl Strategy<Value = BlockKind> {
    prop_oneof![
        Just(BlockKind::Title),
        Just(BlockKind::Paragraph),
        Just(BlockKind::Heading1),
        Just(BlockKind::Heading2),
        Just(BlockKind::Heading3),
        Just(BlockKind::Heading4),
        Just(BlockKind::Bulleted),
        Just(BlockKind::Numbered),
        any::<bool>().prop_map(|checked| BlockKind::Todo { checked }),
        any::<bool>().prop_map(|open| BlockKind::Toggle { open }),
        Just(BlockKind::Quote),
        Just(BlockKind::Callout),
        Just(BlockKind::Divider),
        Just(BlockKind::Page {
            page: DocumentId::new()
        }),
        Just(BlockKind::Code),
        any::<bool>().prop_map(|open| BlockKind::ToggleHeading1 { open }),
        any::<bool>().prop_map(|open| BlockKind::ToggleHeading4 { open }),
        Just(BlockKind::Table),
    ]
}

/// A random but *valid* page: a title, then up to 8 blocks of any type except
/// `Title`, nested at random. Line breaks are removed, dividers are empty
/// and each block is at most as deep as the block above allows, so the page
/// respects every invariant before we start editing it.
fn page() -> impl Strategy<Value = Page> {
    let content_kind = any_kind().prop_filter("only one title", |kind| *kind != BlockKind::Title);
    (
        text(),
        prop::collection::vec(
            (
                content_kind,
                text(),
                0..4usize,
                prop::collection::vec((any::<Index>(), any::<Index>(), any_style()), 0..3),
            ),
            0..8,
        ),
    )
        .prop_map(|(title, blocks)| {
            let mut page = Page::new(title.replace('\n', " "));
            page.blocks.pop();
            for (kind, text, wanted_depth, styles) in blocks {
                let text = if kind.has_text() {
                    text.replace('\n', " ")
                } else {
                    String::new()
                };
                let above = page.blocks.last().expect("the title is there");
                let deepest_allowed = if above.kind.can_have_children() {
                    above.depth + 1
                } else {
                    above.depth
                };
                page.blocks
                    .push(Block::new(kind, text).at_depth(wanted_depth.min(deepest_allowed)));
                // Styles on random pieces of the text, through the page's
                // own function so they are valid.
                let block_index = page.blocks.len() - 1;
                for (start, end, style) in styles {
                    let offsets = boundaries(&page.blocks[block_index].text);
                    let (start, end) = (*start.get(&offsets), *end.get(&offsets));
                    page.toggle_style(block_index, start.min(end)..start.max(end), &style);
                }
            }
            page
        })
}

/// Any valid date, with a time or not.
fn any_date() -> impl Strategy<Value = CalendarDate> {
    (
        1..=9999i16,
        1..=12u8,
        1..=31u8,
        proptest::option::of((0..24u8, 0..60u8)),
    )
        .prop_filter_map("a day of the calendar", |(year, month, day, time)| {
            let time = time.and_then(|(hour, minute)| TimeOfDay::new(hour, minute));
            CalendarDate::new(year, month, day).map(|date| date.with_time(time))
        })
}

/// Any text style.
fn any_style() -> impl Strategy<Value = TextStyle> {
    prop_oneof![
        Just(TextStyle::Bold),
        Just(TextStyle::Italic),
        Just(TextStyle::Underline),
        Just(TextStyle::Strikethrough),
        Just(TextStyle::Code),
        "https://[a-c]{1,3}\\.org".prop_map(|url| TextStyle::Link { url }),
    ]
}

/// One editing action, as the editor would perform it.
#[derive(Clone, Debug)]
enum Op {
    /// Type (or paste) text at the cursor, then check Markdown shortcuts,
    /// like the editor does.
    Type(String),
    /// Replace a range of text (typing over a selection).
    ReplaceSelection(String),
    /// Backspace at the cursor (one grapheme, or the block-start behavior).
    Backspace,
    /// Delete at the cursor (one grapheme, or merge the next block).
    Delete,
    Enter,
    TurnInto(BlockKind),
    InsertAfter(BlockKind),
    ToggleTodo,
    /// Tab.
    Indent,
    /// Shift+Tab.
    Outdent,
    /// Click on a toggle's arrow.
    ToggleOpen,
    /// Delete on selected blocks (from the cursor's block to another one).
    DeleteBlocks,
    /// Cmd+D on selected blocks.
    DuplicateBlocks,
    /// Drag and drop of selected blocks.
    MoveBlocks {
        before: Index,
        depth: usize,
    },
    /// Copy the selected blocks, then paste them at the cursor.
    CopyPaste,
    /// Cmd+B, Cmd+I…: a style on the selected text, or off it.
    ToggleStyle(TextStyle),
    /// The block menu's "Font" on selected blocks.
    SetFont(BlockFont),
    /// Cmd+Shift+Up on selected blocks.
    MoveBlocksUp,
    /// Cmd+Shift+Down on selected blocks.
    MoveBlocksDown,
    /// Tab on selected blocks.
    IndentBlocks,
    /// Shift+Tab on selected blocks.
    OutdentBlocks,
    /// "Turn into" on selected blocks.
    TurnBlocksInto(BlockKind),
    /// Type at the start of *any* block, dividers included. The editor never
    /// does this, but the core must not break if another app does.
    TypeAnywhere(String),
    /// Mention a page at the cursor (the `@` menu).
    Mention,
    /// Put an equation of this source at the cursor.
    Equation(String),
    /// Cmd+Shift+E on the selection.
    TurnIntoEquation,
    /// Change the source of an equation at the cursor, if any (blank
    /// removes it).
    SetEquation(String),
    /// Put a date at the cursor (the `@` menu).
    Date(CalendarDate),
    /// Change the date at the cursor, if any (`None` removes it).
    SetDate(Option<CalendarDate>),
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        3 => text().prop_map(Op::Type),
        1 => text().prop_map(Op::ReplaceSelection),
        2 => Just(Op::Backspace),
        1 => Just(Op::Delete),
        2 => Just(Op::Enter),
        1 => any_kind().prop_map(Op::TurnInto),
        1 => any_kind().prop_map(Op::InsertAfter),
        1 => Just(Op::ToggleTodo),
        2 => Just(Op::Indent),
        1 => Just(Op::Outdent),
        1 => Just(Op::ToggleOpen),
        1 => text().prop_map(Op::TypeAnywhere),
        1 => Just(Op::DeleteBlocks),
        1 => Just(Op::DuplicateBlocks),
        2 => (any::<Index>(), 0..5usize).prop_map(|(before, depth)| Op::MoveBlocks { before, depth }),
        1 => Just(Op::CopyPaste),
        2 => any_style().prop_map(Op::ToggleStyle),
        1 => proptest::sample::select(BlockFont::ALL.to_vec()).prop_map(Op::SetFont),
        1 => Just(Op::MoveBlocksUp),
        1 => Just(Op::MoveBlocksDown),
        1 => Just(Op::IndentBlocks),
        1 => Just(Op::OutdentBlocks),
        1 => any_kind().prop_map(Op::TurnBlocksInto),
        1 => Just(Op::Mention),
        1 => text().prop_map(Op::Equation),
        1 => Just(Op::TurnIntoEquation),
        1 => text().prop_map(Op::SetEquation),
        1 => any_date().prop_map(Op::Date),
        1 => proptest::option::of(any_date()).prop_map(Op::SetDate),
    ]
}

/// An action plus where it happens. The positions are random indexes mapped
/// onto the page as it is at that moment, so a step stays valid whatever the
/// previous steps did.
#[derive(Clone, Debug)]
struct Step {
    op: Op,
    block: Index,
    offset: Index,
    selection_end: Index,
}

fn step() -> impl Strategy<Value = Step> {
    (op(), any::<Index>(), any::<Index>(), any::<Index>()).prop_map(
        |(op, block, offset, selection_end)| Step {
            op,
            block,
            offset,
            selection_end,
        },
    )
}

/// One workspace action. Pages are picked among those that exist.
#[derive(Clone, Debug)]
enum WorkspaceOperation {
    AddPage,
    /// Create a sub-page of a page, at one of its blocks.
    AddSubPage(Index, Index),
    /// Type in the title of a page (grouped with the previous typing, as
    /// in the app).
    TypeInTitle(Index, String),
    Open(Index),
    Delete(Index),
    /// Move a page to the trash (the app's "Delete").
    MoveToTrash(Index),
    /// Restore a page of the trash.
    Restore(Index),
    /// Mention the second page in the first one's first text that can
    /// hold styles.
    Mention(Index, Index),
    /// Drag a page before, after or inside another (the sidebar).
    MovePage(Index, Index, u8),
    /// Copy a page before, after or inside another (the sidebar).
    CopyPage(Index, Index, u8),
    /// Select blocks of a page and press Delete: links to sub-pages send
    /// them to the trash.
    DeleteBlocks(Index, Index, Index),
    EmptyTrash,
    Undo,
    Redo,
    /// Save every change (the app does it 1 second after the last one).
    Save,
    /// Create a top-level whiteboard.
    AddWhiteboard,
    /// Create a page (0), a database (1) or a whiteboard (2) on a
    /// whiteboard, at a place on its canvas (ADR 0025).
    AddOnWhiteboard(Index, u8, i16, i16),
    /// `/whiteboard` in a page, at one of its blocks.
    AddSubWhiteboard(Index, Index),
    /// Drag a card on a whiteboard's canvas.
    MoveCard(Index, Index, i16, i16),
    /// Copy blocks of a page (first and last block) and paste them in
    /// another page (at one of its blocks), through the clipboard's text.
    CopyPasteBlocks(Index, Index, Index, Index, Index),
    /// Drag blocks of a page (first and last block) above another of its
    /// blocks, at a depth.
    DragBlocks(Index, Index, Index, Index, u8),
    /// Add an image to a page, at one of its blocks.
    AddImage(Index, Index),
    /// "Collapse to page" on blocks of a page (first and last block).
    CollapseBlocks(Index, Index, Index),
    /// "Collapse to page" on cards of a whiteboard: a run of cards, from
    /// one card, taking every card of a given step.
    CollapseCards(Index, Index, u8),
    /// Drop a document from the tree in a page, above one of its blocks,
    /// at a depth (ADR 0029).
    PlaceInPage(Index, Index, Index, u8),
    /// Drop a document from the tree on a whiteboard, at a place.
    PlaceOnWhiteboard(Index, Index, i16, i16),
    /// Drop a page from the tree on a database: it becomes a row.
    PlaceInDatabase(Index, Index),
    /// Drag the selected cards of a whiteboard together: a run of cards,
    /// from one card, taking every card of a given step, moved by an
    /// offset.
    MoveCards(Index, Index, u8, i16, i16),
    /// Changes what a board holds besides its cards (see
    /// `run_board_operation`): which change, on which elements, where.
    ChangeBoard(Index, u8, Index, Index, i16, i16),
    /// "Move to" on several documents: a run of documents, from one,
    /// taking every one of a given step, moved before, after or inside a
    /// target.
    MovePages(Index, u8, Index, u8),
}

fn workspace_operation() -> impl Strategy<Value = WorkspaceOperation> {
    prop_oneof![4 => document_operation(), 1 => board_operation()]
}

/// Any change to what a whiteboard holds besides its cards.
fn board_operation() -> impl Strategy<Value = WorkspaceOperation> {
    (
        any::<Index>(),
        0..12u8,
        any::<Index>(),
        any::<Index>(),
        any::<i16>(),
        any::<i16>(),
    )
        .prop_map(|(board, change, first, second, x, y)| {
            WorkspaceOperation::ChangeBoard(board, change, first, second, x, y)
        })
}

/// Any operation on the documents themselves.
fn document_operation() -> impl Strategy<Value = WorkspaceOperation> {
    prop_oneof![
        Just(WorkspaceOperation::AddPage),
        (any::<Index>(), any::<Index>())
            .prop_map(|(page, block)| WorkspaceOperation::AddSubPage(page, block)),
        (any::<Index>(), "[abé👍🏽 ]{0,8}")
            .prop_map(|(page, text)| WorkspaceOperation::TypeInTitle(page, text)),
        any::<Index>().prop_map(WorkspaceOperation::Open),
        any::<Index>().prop_map(WorkspaceOperation::Delete),
        any::<Index>().prop_map(WorkspaceOperation::MoveToTrash),
        any::<Index>().prop_map(WorkspaceOperation::Restore),
        (any::<Index>(), any::<Index>())
            .prop_map(|(page, mentioned)| WorkspaceOperation::Mention(page, mentioned)),
        (any::<Index>(), any::<Index>(), 0..3u8)
            .prop_map(|(page, target, side)| WorkspaceOperation::MovePage(page, target, side)),
        (any::<Index>(), any::<Index>(), 0..3u8)
            .prop_map(|(page, target, side)| WorkspaceOperation::CopyPage(page, target, side)),
        (any::<Index>(), any::<Index>(), any::<Index>())
            .prop_map(|(page, start, end)| { WorkspaceOperation::DeleteBlocks(page, start, end) }),
        Just(WorkspaceOperation::EmptyTrash),
        Just(WorkspaceOperation::Undo),
        Just(WorkspaceOperation::Redo),
        Just(WorkspaceOperation::Save),
        Just(WorkspaceOperation::AddWhiteboard),
        (any::<Index>(), 0..3u8, any::<i16>(), any::<i16>())
            .prop_map(|(board, kind, x, y)| WorkspaceOperation::AddOnWhiteboard(board, kind, x, y)),
        (any::<Index>(), any::<Index>())
            .prop_map(|(page, block)| WorkspaceOperation::AddSubWhiteboard(page, block)),
        (any::<Index>(), any::<Index>(), any::<i16>(), any::<i16>())
            .prop_map(|(board, card, x, y)| WorkspaceOperation::MoveCard(board, card, x, y)),
        (
            any::<Index>(),
            any::<Index>(),
            any::<Index>(),
            any::<Index>(),
            any::<Index>()
        )
            .prop_map(|(from, start, end, to, at)| {
                WorkspaceOperation::CopyPasteBlocks(from, start, end, to, at)
            }),
        (
            any::<Index>(),
            any::<Index>(),
            any::<Index>(),
            any::<Index>(),
            0..4u8
        )
            .prop_map(|(page, start, end, before, depth)| {
                WorkspaceOperation::DragBlocks(page, start, end, before, depth)
            }),
        (any::<Index>(), any::<Index>())
            .prop_map(|(page, block)| WorkspaceOperation::AddImage(page, block)),
        (any::<Index>(), any::<Index>(), any::<Index>())
            .prop_map(|(page, start, end)| WorkspaceOperation::CollapseBlocks(page, start, end)),
        (any::<Index>(), any::<Index>(), 1..4u8)
            .prop_map(|(board, first, step)| WorkspaceOperation::CollapseCards(board, first, step)),
        (any::<Index>(), any::<Index>(), any::<Index>(), 0..4u8).prop_map(
            |(document, page, before, depth)| {
                WorkspaceOperation::PlaceInPage(document, page, before, depth)
            }
        ),
        (any::<Index>(), any::<Index>(), any::<i16>(), any::<i16>()).prop_map(
            |(document, board, x, y)| WorkspaceOperation::PlaceOnWhiteboard(document, board, x, y)
        ),
        (any::<Index>(), any::<Index>())
            .prop_map(|(page, database)| WorkspaceOperation::PlaceInDatabase(page, database)),
        (
            any::<Index>(),
            any::<Index>(),
            1..4u8,
            any::<i16>(),
            any::<i16>()
        )
            .prop_map(|(board, first, step, x, y)| {
                WorkspaceOperation::MoveCards(board, first, step, x, y)
            }),
        (any::<Index>(), 1..4u8, any::<Index>(), 0..3u8).prop_map(|(first, step, target, side)| {
            WorkspaceOperation::MovePages(first, step, target, side)
        }),
    ]
}

/// What a user could see of one document: a page (or a database) or a
/// whiteboard.
#[derive(Clone, Debug, PartialEq)]
enum Content {
    Page(Page),
    Whiteboard(Whiteboard),
}

/// From `first`, every `step`-th item of `items`: a selection of several
/// cards or documents. `items` must not be empty.
fn every_step(items: &[DocumentId], first: Index, step: u8) -> Vec<DocumentId> {
    items[first.index(items.len())..]
        .iter()
        .step_by(usize::from(step))
        .copied()
        .collect()
}

/// Whether a document is a whiteboard.
fn is_whiteboard(workspace: &Workspace, document_id: DocumentId) -> bool {
    workspace
        .info(document_id)
        .is_some_and(|info| info.kind == DocumentKind::Whiteboard)
}

/// The whiteboards among `documents`.
fn whiteboards_among(workspace: &Workspace, documents: &[DocumentId]) -> Vec<DocumentId> {
    documents
        .iter()
        .copied()
        .filter(|&document_id| is_whiteboard(workspace, document_id))
        .collect()
}

/// The pages and databases among `documents`.
fn pages_among(workspace: &Workspace, documents: &[DocumentId]) -> Vec<DocumentId> {
    documents
        .iter()
        .copied()
        .filter(|&document_id| !is_whiteboard(workspace, document_id))
        .collect()
}

/// Every document of a workspace, parents before their children.
/// Every document: the tree from the top level, then the trash, each
/// trashed page with its sub-pages.
fn all_documents(workspace: &Workspace) -> Vec<DocumentId> {
    let mut documents = Vec::new();
    let mut pending: Vec<DocumentId> = workspace
        .trash()
        .into_iter()
        .rev()
        .chain(workspace.root_documents().iter().rev().copied())
        .collect();
    while let Some(document_id) = pending.pop() {
        documents.push(document_id);
        if let Some(info) = workspace.info(document_id) {
            pending.extend(info.children.iter().rev());
        }
    }
    documents
}

/// Everything a user could see of a workspace: its tree and every
/// document.
fn workspace_contents(workspace: &mut Workspace) -> Vec<(DocumentInfo, Content)> {
    all_documents(workspace)
        .into_iter()
        .map(|document_id| {
            let info = workspace.info(document_id).unwrap().clone();
            let content = if is_whiteboard(workspace, document_id) {
                Content::Whiteboard(workspace.open_whiteboard(document_id).unwrap().clone())
            } else {
                Content::Page(workspace.open_page(document_id).unwrap().clone())
            };
            (info, content)
        })
        .collect()
}

/// The images some page shows but the workspace can't read.
fn missing_images(workspace: &mut Workspace) -> Vec<AssetId> {
    let mut missing = Vec::new();
    for (_, content) in workspace_contents(workspace) {
        let Content::Page(page) = content else {
            continue;
        };
        for block in &page.blocks {
            if let BlockKind::Image { image } = block.kind
                && workspace.asset(image).is_none()
            {
                missing.push(image);
            }
        }
    }
    missing
}

/// The bytes of every image and file the documents use, by id.
fn assets_of(workspace: &mut Workspace) -> Vec<(AssetId, Option<Vec<u8>>)> {
    let mut assets = Vec::new();
    for (_, content) in workspace_contents(workspace) {
        let Content::Page(page) = content else {
            continue;
        };
        for block in &page.blocks {
            let asset = match block.kind {
                BlockKind::Image { image } => image,
                BlockKind::File { file, .. } => file,
                _ => continue,
            };
            assets.push((asset, workspace.asset(asset).map(|bytes| bytes.to_vec())));
        }
    }
    assets
}

/// Every file under `root`, by its path from `root` (with `/`), with its
/// bytes.
fn files_in(root: &std::path::Path) -> Vec<(String, Vec<u8>)> {
    let mut files = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(folder) = pending.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let relative = path
                    .strip_prefix(root)
                    .unwrap()
                    .components()
                    .map(|part| part.as_os_str().to_string_lossy().to_string())
                    .collect::<Vec<_>>()
                    .join("/");
                files.push((relative, std::fs::read(&path).unwrap()));
            }
        }
    }
    files
}

/// The relative links of an exported file: `(…)` after `]` in Markdown,
/// `href` and `src` in HTML, web addresses left out.
fn local_links(text: &str) -> Vec<String> {
    let mut links = Vec::new();
    for (opening, closing) in [("](", ')'), ("href=\"", '"'), ("src=\"", '"')] {
        let mut rest = text;
        while let Some(start) = rest.find(opening) {
            let after = &rest[start + opening.len()..];
            let end = after.find(closing).unwrap_or(after.len());
            let link = &after[..end];
            if !link.contains("://") && !link.starts_with("mailto:") {
                links.push(link.replace("&amp;", "&"));
            }
            rest = &after[end..];
        }
    }
    links
}

/// Where the relative `link` of the file at `from` leads, from the
/// export's root: `..` climbs, `%XX` is decoded.
fn follow_link(from: &str, link: &str) -> String {
    let mut parts: Vec<String> = from.split('/').map(str::to_string).collect();
    parts.pop();
    for part in link.split('/') {
        if part == ".." {
            parts.pop();
            continue;
        }
        let bytes = part.as_bytes();
        let mut decoded = Vec::new();
        let mut index = 0;
        while index < bytes.len() {
            let hex = part.get(index + 1..index + 3);
            match (
                bytes[index],
                hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()),
            ) {
                (b'%', Some(byte)) => {
                    decoded.push(byte);
                    index += 3;
                }
                (byte, _) => {
                    decoded.push(byte);
                    index += 1;
                }
            }
        }
        parts.push(String::from_utf8(decoded).unwrap());
    }
    parts.join("/")
}

/// One change to what the whiteboard `board_id` holds besides its cards:
/// `change` says which, `picked` the two elements it is about, `place`
/// where. Refused changes are fine: the workspace must stay valid.
fn run_board_operation(
    workspace: &mut Workspace,
    board_id: DocumentId,
    linked: DocumentId,
    change: u8,
    picked: (&Index, &Index),
    place: (i16, i16),
) {
    let corner = CanvasPoint::new(f32::from(place.0), f32::from(place.1));
    let offset = CanvasOffset::new(corner.x, corner.y);
    let ids: Vec<ElementId> = workspace
        .open_whiteboard(board_id)
        .unwrap()
        .drawing_order()
        .iter()
        .map(|drawn| drawn.id())
        .collect();
    if change == 0 || ids.is_empty() {
        workspace.edit_whiteboard(board_id, |board| {
            board.add_element(WhiteboardElement::new(
                ElementKind::Shape(Shape::new(ShapeForm::Diamond)),
                CanvasRect::new(corner, SHAPE_SIZE),
            ))
        });
        return;
    }
    let (first, second) = (*picked.0.get(&ids), *picked.1.get(&ids));
    let edit = |workspace: &mut Workspace, edit: &dyn Fn(&mut Whiteboard)| {
        workspace.edit_whiteboard(board_id, edit);
    };
    match change {
        1 => edit(workspace, &|board| {
            let held = |id| match board.can_hold_arrow(id) {
                true => ConnectorEnd::Attached {
                    element: id,
                    side: None,
                },
                false => ConnectorEnd::Free(corner),
            };
            let arrow = Connector::new(held(first), held(second), ConnectorRoute::Elbow, true);
            board.add_element(WhiteboardElement::new(
                ElementKind::Connector(arrow),
                CanvasRect::default(),
            ));
        }),
        2 => edit(workspace, &|board| {
            let section = ElementKind::Section {
                title: "Section".to_string(),
                color: OptionColor::Default,
            };
            let frame = CanvasRect::new(corner, SECTION_SIZE);
            board.add_element(WhiteboardElement::new(section, frame));
        }),
        3 => edit(workspace, &|board| {
            board.add_stroke(Stroke {
                id: ElementId::new(),
                layer: 0,
                tool: StrokeTool::Pen,
                color: atelier_core::StrokeColor::Named(OptionColor::Default),
                width: 32,
                started_at: 0.0 / 1000.0,
                transform: None,
                mask: None,
                random_seed: 0,
                engine: None,
                points: vec![
                    StrokePoint::new(corner, 0),
                    StrokePoint::new(corner.moved_by(CanvasOffset::new(30.5, -7.0)), 12),
                ],
            });
        }),
        4 => {
            workspace.place_link_on_whiteboard(board_id, linked, corner);
        }
        5 => {
            workspace.remove_from_whiteboard(board_id, &[first, second]);
        }
        6 => {
            let clip = workspace
                .whiteboard(board_id)
                .unwrap()
                .copy(&[first, second]);
            let text = encode_board_clip(&clip);
            assert_eq!(decode_board_clip(&text).as_ref(), Some(&clip));
            // Small clips only, or the copies of copies never end.
            if ids.len() < 12 {
                workspace.paste_on_whiteboard(board_id, &clip, offset);
            }
        }
        7 => {
            workspace.show_on_whiteboard(board_id, first, DocumentDisplay::Content);
        }
        8 => edit(workspace, &|board| {
            board.move_by(&[first, second], offset);
        }),
        9 => edit(workspace, &|board| {
            let layer_move = if corner.x > 0.0 {
                LayerMove::ToFront
            } else {
                LayerMove::ToBack
            };
            board.reorder(&[first, second], layer_move);
        }),
        10 => edit(workspace, &|board| {
            board.create_scene(&[first, second]);
        }),
        _ => edit(workspace, &|board| {
            let arrow = board
                .elements
                .iter()
                .find(|element| element.connector().is_some());
            if let Some(arrow) = arrow.map(|arrow| arrow.id) {
                let target = ConnectorEnd::Attached {
                    element: first,
                    side: None,
                };
                board.rebind_connector_end(arrow, ConnectorTip::End, target);
                // Half of the arrows have a label: they outlive a holder.
                if corner.x > 0.0 {
                    board.change_element(arrow, |arrow| arrow.set_text("then"));
                }
            }
        }),
    }
}

/// Runs one operation the way the app does: an undo step first, then the
/// change. The cursor given to the undo step is at the start of the page.
fn run_workspace_operation(workspace: &mut Workspace, operation: &WorkspaceOperation) {
    let all = all_documents(workspace);
    let some_page = all.first().copied().unwrap_or_else(DocumentId::new);
    let whiteboards = whiteboards_among(workspace, &all);
    // The operations made for pages pick pages; whiteboards have theirs.
    let documents = pages_among(workspace, &all);
    let caret_in = |page| PageCaret {
        page,
        caret: Caret::new(0, 0),
    };
    match operation {
        WorkspaceOperation::AddPage => {
            workspace.start_undo_step(caret_in(some_page), EditKind::Other);
            workspace.create_page("Page");
        }
        WorkspaceOperation::AddSubPage(parent, block) if !documents.is_empty() => {
            let parent_id = *parent.get(&documents);
            let block_count = workspace.open_page(parent_id).unwrap().blocks.len();
            workspace.start_undo_step(caret_in(parent_id), EditKind::Other);
            let created =
                workspace.create_sub_page(parent_id, block.index(block_count), "Sub-page");
            // Refused only in a database: its sub-documents are its rows.
            let is_page = workspace.info(parent_id).unwrap().kind == DocumentKind::Page;
            assert_eq!(created.is_some(), is_page);
        }
        WorkspaceOperation::TypeInTitle(page, text) if !documents.is_empty() => {
            let page_id = *page.get(&documents);
            let title_end = workspace.open_page(page_id).unwrap().title().len();
            let caret = PageCaret {
                page: page_id,
                caret: Caret::new(0, title_end),
            };
            workspace.start_undo_step(caret, EditKind::Typing);
            workspace.edit_page(page_id, |page| {
                page.replace_text(0, title_end..title_end, text)
            });
        }
        WorkspaceOperation::Open(document) if !all.is_empty() => {
            let document_id = *document.get(&all);
            if is_whiteboard(workspace, document_id) {
                workspace.open_whiteboard(document_id).unwrap();
            } else {
                workspace.open_page(document_id).unwrap();
            }
        }
        WorkspaceOperation::Delete(page) if !all.is_empty() => {
            let page_id = *page.get(&all);
            workspace.start_undo_step(caret_in(page_id), EditKind::Other);
            workspace.delete_page(page_id).unwrap();
        }
        WorkspaceOperation::MoveToTrash(page) if !all.is_empty() => {
            let page_id = *page.get(&all);
            workspace.start_undo_step(caret_in(page_id), EditKind::Other);
            // Refused for a page already in the trash: nothing to check.
            workspace.move_to_trash(page_id);
        }
        WorkspaceOperation::Restore(page) if !workspace.trash().is_empty() => {
            let page_id = *page.get(&workspace.trash());
            workspace.start_undo_step(caret_in(page_id), EditKind::Other);
            workspace.restore(page_id).unwrap();
        }
        WorkspaceOperation::Mention(page, mentioned) if !documents.is_empty() => {
            let page_id = *page.get(&documents);
            let mentioned_id = *mentioned.get(&all);
            let blocks = &workspace.open_page(page_id).unwrap().blocks;
            if let Some(block_index) = blocks.iter().position(|block| block.kind.holds_styles()) {
                workspace.start_undo_step(caret_in(page_id), EditKind::Other);
                workspace.edit_page(page_id, |page| {
                    page.insert_mention(Caret::new(block_index, 0), mentioned_id)
                });
            }
        }
        WorkspaceOperation::MovePage(page, target, side) if !all.is_empty() => {
            let target_id = *target.get(&all);
            let place = match side {
                0 => PagePlace::Before(target_id),
                1 => PagePlace::After(target_id),
                _ => PagePlace::Inside(target_id),
            };
            let page_id = *page.get(&all);
            workspace.start_undo_step(caret_in(page_id), EditKind::Other);
            workspace.move_page(page_id, place);
        }
        WorkspaceOperation::CopyPage(page, target, side) if !all.is_empty() => {
            let target_id = *target.get(&all);
            let place = match side {
                0 => PagePlace::Before(target_id),
                1 => PagePlace::After(target_id),
                _ => PagePlace::Inside(target_id),
            };
            let page_id = *page.get(&all);
            workspace.start_undo_step(caret_in(page_id), EditKind::Other);
            workspace.copy_page(page_id, place);
        }
        WorkspaceOperation::DeleteBlocks(page, start, end) if !documents.is_empty() => {
            let page_id = *page.get(&documents);
            let block_count = workspace.open_page(page_id).unwrap().blocks.len();
            let (first, last) = (start.index(block_count), end.index(block_count));
            workspace.start_undo_step(caret_in(page_id), EditKind::Other);
            workspace.delete_blocks(page_id, first.min(last)..first.max(last) + 1);
        }
        WorkspaceOperation::EmptyTrash => {
            workspace.start_undo_step(caret_in(some_page), EditKind::Other);
            workspace.empty_trash();
        }
        WorkspaceOperation::Undo => {
            workspace.undo(caret_in(some_page));
        }
        WorkspaceOperation::Redo => {
            workspace.redo(caret_in(some_page));
        }
        WorkspaceOperation::Save => {
            workspace.save_changes().unwrap();
        }
        WorkspaceOperation::AddWhiteboard => {
            workspace.start_undo_step(caret_in(some_page), EditKind::Other);
            workspace.create_whiteboard("Board");
        }
        WorkspaceOperation::AddOnWhiteboard(board, kind, x, y) if !whiteboards.is_empty() => {
            let board_id = *board.get(&whiteboards);
            let kind = match kind {
                0 => DocumentKind::Page,
                1 => DocumentKind::Database,
                _ => DocumentKind::Whiteboard,
            };
            let position = CanvasPoint::new(f32::from(*x), f32::from(*y));
            workspace.start_undo_step(caret_in(board_id), EditKind::Other);
            let created = workspace.create_on_whiteboard(board_id, kind, "On a board", position);
            // Refused only on a board in the Bin.
            assert_eq!(created.is_some(), !workspace.is_in_trash(board_id));
        }
        WorkspaceOperation::AddSubWhiteboard(parent, block) if !documents.is_empty() => {
            let parent_id = *parent.get(&documents);
            let block_count = workspace.open_page(parent_id).unwrap().blocks.len();
            workspace.start_undo_step(caret_in(parent_id), EditKind::Other);
            // Refused in a database: its sub-documents are its rows.
            workspace.create_sub_whiteboard(parent_id, block.index(block_count), "Sub-board");
        }
        WorkspaceOperation::MoveCard(board, card, x, y) if !whiteboards.is_empty() => {
            let board_id = *board.get(&whiteboards);
            let cards = workspace.info(board_id).unwrap().children.clone();
            if !cards.is_empty() {
                let position = CanvasPoint::new(f32::from(*x), f32::from(*y));
                workspace.start_undo_step(caret_in(board_id), EditKind::Other);
                assert!(workspace.move_whiteboard_card(board_id, *card.get(&cards), position));
            }
        }
        WorkspaceOperation::MoveCards(board, first, step, x, y) if !whiteboards.is_empty() => {
            let board_id = *board.get(&whiteboards);
            let cards = workspace.info(board_id).unwrap().children.clone();
            if !cards.is_empty() {
                let selected = every_step(&cards, *first, *step);
                let offset = CanvasOffset::new(f32::from(*x), f32::from(*y));
                workspace.start_undo_step(caret_in(board_id), EditKind::Other);
                workspace.edit_whiteboard(board_id, |board| {
                    let dragged: Vec<ElementId> = board
                        .elements
                        .iter()
                        .filter(|card| card.document().is_some_and(|id| selected.contains(&id)))
                        .map(|card| card.id)
                        .collect();
                    assert!(board.move_by(&dragged, offset));
                });
            }
        }
        WorkspaceOperation::ChangeBoard(board, change, first, second, x, y)
            if !whiteboards.is_empty() =>
        {
            let board_id = *board.get(&whiteboards);
            workspace.start_undo_step(caret_in(board_id), EditKind::Other);
            let linked = *first.get(&all);
            run_board_operation(
                workspace,
                board_id,
                linked,
                *change,
                (first, second),
                (*x, *y),
            );
        }
        WorkspaceOperation::MovePages(first, step, target, side) if !all.is_empty() => {
            let moved = every_step(&all, *first, *step);
            let target_id = *target.get(&all);
            let place = match side {
                0 => PagePlace::Before(target_id),
                1 => PagePlace::After(target_id),
                _ => PagePlace::Inside(target_id),
            };
            workspace.start_undo_step(caret_in(target_id), EditKind::Other);
            // Often refused (a page inside another, a database row…):
            // whatever happens, the workspace must stay valid.
            workspace.move_pages(&moved, place);
        }
        WorkspaceOperation::CopyPasteBlocks(from, start, end, to, at) if !documents.is_empty() => {
            let from_id = *from.get(&documents);
            let blocks = workspace.open_page(from_id).unwrap().blocks.clone();
            let (first, last) = (start.index(blocks.len()), end.index(blocks.len()));
            let copied = encode_blocks(&blocks[first.min(last)..=first.max(last)]);
            let to_id = *to.get(&documents);
            let block_count = workspace.open_page(to_id).unwrap().blocks.len();
            workspace.start_undo_step(caret_in(to_id), EditKind::Other);
            workspace.edit_page(to_id, |page| {
                page.paste_blocks(at.index(block_count), decode_blocks(&copied).unwrap())
            });
        }
        WorkspaceOperation::DragBlocks(page, start, end, before, depth)
            if !documents.is_empty() =>
        {
            let page_id = *page.get(&documents);
            let block_count = workspace.open_page(page_id).unwrap().blocks.len();
            let (first, last) = (start.index(block_count), end.index(block_count));
            let place = BlockPlace {
                before: before.index(block_count + 1),
                depth: usize::from(*depth),
            };
            workspace.start_undo_step(caret_in(page_id), EditKind::Other);
            workspace.edit_page(page_id, |page| {
                page.move_blocks(first.min(last)..first.max(last) + 1, place)
            });
        }
        WorkspaceOperation::AddImage(page, block) if !documents.is_empty() => {
            let page_id = *page.get(&documents);
            let opened = workspace.open_page(page_id).unwrap();
            if !opened.is_database() {
                let block_count = opened.blocks.len();
                let image = workspace
                    .add_image(b"\x89PNG\r\n\x1a\n pixels".to_vec())
                    .unwrap();
                workspace.start_undo_step(caret_in(page_id), EditKind::Other);
                workspace.edit_page(page_id, |page| {
                    page.place_image_block(block.index(block_count), image)
                });
            }
        }
        WorkspaceOperation::CollapseBlocks(page, start, end) if !documents.is_empty() => {
            let page_id = *page.get(&documents);
            let block_count = workspace.open_page(page_id).unwrap().blocks.len();
            let (first, last) = (start.index(block_count), end.index(block_count));
            workspace.start_undo_step(caret_in(page_id), EditKind::Other);
            // Refused in a database or the Bin: nothing to check.
            workspace.collapse_blocks_to_page(page_id, first.min(last)..first.max(last) + 1);
        }
        WorkspaceOperation::CollapseCards(board, first, step) if !whiteboards.is_empty() => {
            let board_id = *board.get(&whiteboards);
            let cards = workspace.info(board_id).unwrap().children.clone();
            if !cards.is_empty() {
                let selected: Vec<DocumentId> = cards[first.index(cards.len())..]
                    .iter()
                    .step_by(usize::from(*step))
                    .copied()
                    .collect();
                workspace.start_undo_step(caret_in(board_id), EditKind::Other);
                // Refused on a board in the Bin: nothing to check.
                workspace.collapse_cards_to_page(board_id, &selected);
            }
        }
        // The three placings are refused for the wrong kinds of documents,
        // in the Bin, inside themselves: any pair is tried.
        WorkspaceOperation::PlaceInPage(document, page, before, depth) if !all.is_empty() => {
            let document_id = *document.get(&all);
            let page_id = *page.get(&all);
            let block_count = workspace
                .open_page(page_id)
                .map_or(1, |page| page.blocks.len());
            let place = BlockPlace {
                before: before.index(block_count + 1),
                depth: usize::from(*depth),
            };
            workspace.start_undo_step(caret_in(page_id), EditKind::Other);
            workspace.move_page_into_page(document_id, page_id, place);
        }
        WorkspaceOperation::PlaceOnWhiteboard(document, board, x, y) if !all.is_empty() => {
            let document_id = *document.get(&all);
            let board_id = *board.get(&all);
            let position = CanvasPoint::new(f32::from(*x), f32::from(*y));
            workspace.start_undo_step(caret_in(board_id), EditKind::Other);
            workspace.move_page_onto_whiteboard(document_id, board_id, position);
        }
        WorkspaceOperation::PlaceInDatabase(page, database) if !all.is_empty() => {
            let page_id = *page.get(&all);
            let database_id = *database.get(&all);
            workspace.start_undo_step(caret_in(page_id), EditKind::Other);
            workspace.move_page_into_database(page_id, database_id);
        }
        _ => {}
    }
}

// --- Helpers ----------------------------------------------------------------

/// Every valid cursor offset in `text`: the start of each character, plus the
/// end of the text.
fn boundaries(text: &str) -> Vec<usize> {
    text.char_indices()
        .map(|(index, _)| index)
        .chain([text.len()])
        .collect()
}

/// Picks a cursor position in a visible block that can hold text, as the
/// editor would. Every page has at least its title, so there is always one.
fn pick_caret(page: &Page, block: Index, offset: Index) -> Caret {
    let hidden = page.hidden_blocks();
    let text_blocks: Vec<usize> = (0..page.blocks.len())
        .filter(|&index| page.blocks[index].kind.has_text() && !hidden[index])
        .collect();
    let block_index = *block.get(&text_blocks);
    let offset = *offset.get(&boundaries(&page.blocks[block_index].text));
    Caret::new(block_index, offset)
}

/// Applies one step to the page. Returns the cursor position reported by the
/// model, when the operation returns one.
fn apply(page: &mut Page, step: &Step) -> Option<Caret> {
    let caret = pick_caret(page, step.block, step.offset);
    let text = &page.blocks[caret.block].text;
    // A block selection, from the cursor's block to any block.
    let group = page.group_between(caret.block, step.selection_end.index(page.blocks.len()));
    match &step.op {
        Op::Type(typed) => {
            let after_typing = page.replace_text(caret.block, caret.offset..caret.offset, typed)?;
            let after_shortcut = page
                .apply_markdown_shortcut(after_typing)
                .unwrap_or(after_typing);
            let after_inline_shortcut = page
                .apply_inline_shortcut(after_shortcut)
                .unwrap_or(after_shortcut);
            Some(
                page.apply_equation_shortcut(after_inline_shortcut)
                    .unwrap_or(after_inline_shortcut),
            )
        }
        Op::ReplaceSelection(typed) => {
            let selection_end = *step.selection_end.get(&boundaries(text));
            let range = caret.offset.min(selection_end)..caret.offset.max(selection_end);
            page.replace_text(caret.block, range, typed)
        }
        Op::Backspace if caret.offset == 0 => page.backspace_at_start(caret.block),
        Op::Backspace => {
            let start = previous_boundary(text, caret.offset);
            page.replace_text(caret.block, start..caret.offset, "")
        }
        Op::Delete if caret.offset == text.len() => page.delete_at_end(caret.block),
        Op::Delete => {
            let end = next_boundary(text, caret.offset);
            page.replace_text(caret.block, caret.offset..end, "")
        }
        Op::Enter => Some(page.split(caret)),
        Op::TurnInto(kind) => page.turn_into(caret.block, *kind),
        Op::InsertAfter(kind) => page.insert_block_after(caret.block, *kind),
        Op::ToggleTodo => {
            page.toggle_todo(caret.block);
            None
        }
        Op::Indent => page.tab(caret.block).then_some(caret),
        Op::Outdent => page.outdent(caret.block).then_some(caret),
        Op::ToggleOpen => Some(page.toggle_open(caret.block, caret)),
        Op::TypeAnywhere(typed) => {
            let any_block_index = step.block.index(page.blocks.len());
            page.replace_text(any_block_index, 0..0, typed)
        }
        Op::DeleteBlocks => page.delete_blocks(group),
        Op::DuplicateBlocks => {
            page.duplicate_blocks(group);
            None
        }
        Op::MoveBlocks { before, depth } => {
            let before = before.index(page.blocks.len() + 1);
            page.move_blocks(
                group,
                BlockPlace {
                    before,
                    depth: *depth,
                },
            );
            None
        }
        Op::ToggleStyle(style) => {
            let selection_end = *step.selection_end.get(&boundaries(text));
            let range = caret.offset.min(selection_end)..caret.offset.max(selection_end);
            page.toggle_style(caret.block, range, style);
            None
        }
        Op::SetFont(font) => {
            page.set_font(group, *font);
            None
        }
        Op::CopyPaste => {
            let copied = decode_blocks(&encode_blocks(&page.blocks[group])).unwrap();
            page.paste_blocks(caret.block, copied)
                .map(|(_, caret)| caret)
        }
        Op::MoveBlocksUp => {
            page.move_blocks_up(group);
            None
        }
        Op::MoveBlocksDown => {
            page.move_blocks_down(group);
            None
        }
        Op::IndentBlocks => {
            page.tab_blocks(group);
            None
        }
        Op::OutdentBlocks => {
            page.outdent_blocks(group);
            None
        }
        Op::TurnBlocksInto(kind) => {
            page.turn_blocks_into(group, *kind);
            None
        }
        Op::Mention => page.insert_mention(caret, DocumentId::new()),
        Op::Equation(latex) => page.insert_equation(caret, latex),
        Op::TurnIntoEquation => {
            let selection_end = *step.selection_end.get(&boundaries(text));
            let range = caret.offset.min(selection_end)..caret.offset.max(selection_end);
            page.turn_into_equation(caret.block, range)
        }
        Op::SetEquation(latex) => page.set_equation(caret.block, caret.offset, latex),
        Op::Date(date) => page.insert_date(caret, *date),
        Op::SetDate(date) => page.set_date(caret.block, caret.offset, date.map(Into::into)),
    }
}

/// The page blocks of a page, sorted by id: editing must never create,
/// delete or change them. Only their depth changes when the blocks around
/// them move, and their order when they are moved (drag and drop).
fn page_blocks(page: &Page) -> Vec<Block> {
    let mut page_blocks: Vec<Block> = page
        .blocks
        .iter()
        .filter(|block| block.kind.linked_page().is_some())
        .map(|block| block.clone().at_depth(0))
        .collect();
    page_blocks.sort_by_key(|block| block.id.0);
    page_blocks
}

/// The ids of a page's blocks, sorted.
fn sorted_ids(blocks: &[Block]) -> Vec<uuid::Uuid> {
    let mut ids: Vec<uuid::Uuid> = blocks.iter().map(|block| block.id.0).collect();
    ids.sort_unstable();
    ids
}

/// The block types that Markdown can hold (no toggle, callout, title or
/// page block), code included (between fences).
fn markdown_kind() -> impl Strategy<Value = BlockKind> {
    prop_oneof![
        Just(BlockKind::Paragraph),
        Just(BlockKind::Heading1),
        Just(BlockKind::Heading2),
        Just(BlockKind::Heading3),
        Just(BlockKind::Heading4),
        Just(BlockKind::Bulleted),
        Just(BlockKind::Numbered),
        Just(BlockKind::Todo { checked: false }),
        Just(BlockKind::Todo { checked: true }),
        Just(BlockKind::Quote),
        Just(BlockKind::Divider),
        Just(BlockKind::Code),
    ]
}

/// Every character of a page, sorted: used to check that an operation
/// neither loses nor invents text, wherever it moves it.
fn sorted_characters(page: &Page) -> Vec<char> {
    let mut characters: Vec<char> = page
        .blocks
        .iter()
        .flat_map(|block| block.text.chars())
        .collect();
    characters.sort_unstable();
    characters
}

// --- Properties -------------------------------------------------------------

proptest! {
    /// The core property: whatever the user does, the page stays valid and
    /// the cursor position returned by the model is usable.
    #[test]
    fn any_edit_sequence_keeps_the_page_valid(
        mut page in page(),
        steps in prop::collection::vec(step(), 0..30),
    ) {
        for step in &steps {
            let caret = apply(&mut page, step);
            prop_assert_eq!(page.validate(), Ok(()), "after {:?}", step.op);
            if let Some(caret) = caret {
                prop_assert!(
                    page.is_valid_caret(caret),
                    "invalid caret {:?} after {:?}", caret, step.op
                );
                // TypeAnywhere types in hidden blocks on purpose: only the
                // editor's own actions must keep the cursor in sight.
                let typed_anywhere = matches!(step.op, Op::TypeAnywhere(_));
                prop_assert!(
                    typed_anywhere || !page.is_hidden(caret.block),
                    "caret {:?} hidden in a closed toggle after {:?}", caret, step.op
                );
            }
        }
    }

    /// Editing never deletes, changes or creates a page block: pages are
    /// only created and deleted by the workspace (ADR 0004).
    #[test]
    fn editing_never_touches_page_blocks(
        mut page in page(),
        steps in prop::collection::vec(step(), 0..30),
    ) {
        let page_blocks_before = page_blocks(&page);
        for step in &steps {
            apply(&mut page, step);
            prop_assert_eq!(&page_blocks(&page), &page_blocks_before, "after {:?}", step.op);
        }
    }

    /// Whatever pages are created, opened, edited, undone and redone, in any
    /// order, the workspace stays valid. More pages are created than the
    /// cache holds, so pages are released to the store and loaded back along
    /// the way.
    #[test]
    fn any_workspace_operation_sequence_keeps_it_valid(
        operations in prop::collection::vec(workspace_operation(), 1..60),
    ) {
        let mut workspace = Workspace::new();
        for operation in &operations {
            run_workspace_operation(&mut workspace, operation);
            prop_assert_eq!(workspace.validate(), Ok(()), "after {:?}", operation);
        }
        prop_assert_eq!(workspace.document_count(), all_documents(&workspace).len());
    }

    /// The heart of saving: after any sequence of actions (creating,
    /// typing, deleting, undoing, saving now and then), a final save then
    /// opening the database again gives back exactly the same workspace:
    /// same tree, same order, same pages.
    #[test]
    fn any_workspace_saved_and_reopened_is_identical(
        operations in prop::collection::vec(workspace_operation(), 1..50),
    ) {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("workspace.db");
        let mut workspace = Workspace::open(SqlitePageStore::open(&path).unwrap()).unwrap();
        for operation in &operations {
            run_workspace_operation(&mut workspace, operation);
            prop_assert_eq!(workspace.validate(), Ok(()), "after {:?}", operation);
        }
        workspace.save_changes().unwrap();
        prop_assert!(!workspace.has_unsaved_changes());
        let before = workspace_contents(&mut workspace);
        let root_order = workspace.root_documents().to_vec();
        drop(workspace);

        let mut reopened = Workspace::open(SqlitePageStore::open(&path).unwrap()).unwrap();
        prop_assert_eq!(reopened.validate(), Ok(()));
        prop_assert_eq!(reopened.root_documents(), root_order.as_slice());
        prop_assert_eq!(workspace_contents(&mut reopened), before);
        prop_assert!(reopened.take_load_errors().is_empty());
    }

    /// A crash at any moment: after any sequence of actions with saves
    /// along the way, the workspace dropped without saving (the app
    /// killed) opens again exactly as its last save left it. Nothing
    /// changed after that save reaches the disk, and nothing saved is
    /// lost.
    #[test]
    fn a_workspace_dropped_without_saving_reopens_as_its_last_save(
        operations in prop::collection::vec(workspace_operation(), 1..60),
    ) {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("workspace.db");
        let mut workspace = Workspace::open(SqlitePageStore::open(&path).unwrap()).unwrap();
        let mut last_save = (workspace_contents(&mut workspace), Vec::new());
        for operation in &operations {
            run_workspace_operation(&mut workspace, operation);
            if matches!(operation, WorkspaceOperation::Save) {
                last_save = (
                    workspace_contents(&mut workspace),
                    workspace.root_documents().to_vec(),
                );
            }
        }
        drop(workspace);

        let mut reopened = Workspace::open(SqlitePageStore::open(&path).unwrap()).unwrap();
        prop_assert_eq!(reopened.validate(), Ok(()));
        prop_assert_eq!(reopened.root_documents(), last_save.1.as_slice());
        prop_assert_eq!(workspace_contents(&mut reopened), last_save.0);
        prop_assert!(reopened.take_load_errors().is_empty());
        prop_assert_eq!(missing_images(&mut reopened), Vec::<AssetId>::new());
    }

    /// Never lose anything (ADR 0032): any workspace backed up, then
    /// changed, then restored from the backup is exactly the workspace
    /// that was backed up, images and files included.
    #[test]
    fn any_workspace_backed_up_then_restored_is_identical(
        operations in prop::collection::vec(workspace_operation(), 1..40),
        later_operations in prop::collection::vec(workspace_operation(), 1..10),
    ) {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("workspace.db");
        let mut store = SqlitePageStore::open(&path).unwrap();
        store.set_workspace_id(WorkspaceId::new()).unwrap();
        let mut workspace = Workspace::open(store).unwrap();
        for operation in &operations {
            run_workspace_operation(&mut workspace, operation);
        }
        workspace.save_changes().unwrap();
        let backed_up = (
            workspace_contents(&mut workspace),
            workspace.root_documents().to_vec(),
            assets_of(&mut workspace),
        );
        let source = workspace.backup_source().unwrap().unwrap();
        let backups = BackupFolder::new(folder.path().join("backups"));
        let backup = backups
            .back_up(&source, BackupKind::Regular, std::time::SystemTime::now())
            .unwrap();
        for operation in &later_operations {
            run_workspace_operation(&mut workspace, operation);
        }
        workspace.save_changes().unwrap();
        drop(workspace);

        restore_backup(&source, backup.path(), &backups, std::time::SystemTime::now()).unwrap();
        let mut restored = Workspace::open(SqlitePageStore::open(&path).unwrap()).unwrap();
        prop_assert_eq!(restored.validate(), Ok(()));
        prop_assert_eq!(restored.root_documents(), backed_up.1.as_slice());
        prop_assert_eq!(workspace_contents(&mut restored), backed_up.0);
        prop_assert_eq!(assets_of(&mut restored), backed_up.2);
        prop_assert!(restored.take_load_errors().is_empty());
    }

    /// Never lose anything (ADR 0032): any workspace exported, to
    /// Markdown or HTML, writes every document outside the Bin, every image
    /// and file byte for byte, and no link that leads nowhere.
    #[test]
    fn any_workspace_exported_keeps_every_document_and_link(
        operations in prop::collection::vec(workspace_operation(), 1..40),
        html in any::<bool>(),
    ) {
        let mut workspace = Workspace::new();
        for operation in &operations {
            run_workspace_operation(&mut workspace, operation);
        }
        let roots = workspace.root_documents().to_vec();
        let outside_bin: Vec<DocumentId> = all_documents(&workspace)
            .into_iter()
            .filter(|&document| !workspace.is_in_trash(document))
            .collect();
        // Each image or file once, even if several blocks show it.
        let mut used_assets: Vec<AssetId> = Vec::new();
        for &document in &outside_bin {
            let Some(page) = workspace.open_page(document).cloned() else {
                continue;
            };
            for block in &page.blocks {
                if let BlockKind::Image { image: asset } | BlockKind::File { file: asset, .. } = block.kind
                    && !used_assets.contains(&asset)
                {
                    used_assets.push(asset);
                }
            }
        }
        let mut expected_assets: Vec<Vec<u8>> = used_assets
            .iter()
            .map(|&asset| workspace.asset(asset).unwrap().to_vec())
            .collect();
        let format = if html { ExportFormat::Html } else { ExportFormat::Markdown };
        let folder = tempfile::tempdir().unwrap();
        let destination = folder.path().join("Export");
        match ExportJob::new(&workspace, &roots, format, &destination) {
            Ok(job) => {
                let report = job.run(&mut workspace).unwrap();
                prop_assert_eq!(report.documents, outside_bin.len());
                prop_assert_eq!(report.missing_attachments, 0);
            }
            Err(error) => {
                prop_assert!(outside_bin.is_empty(), "{}", error);
                return Ok(());
            }
        }
        let files = files_in(&destination);
        let mut written_assets: Vec<Vec<u8>> = files
            .iter()
            .filter(|(path, _)| path.starts_with("attachments/"))
            .map(|(_, bytes)| bytes.clone())
            .collect();
        written_assets.sort();
        expected_assets.sort();
        prop_assert_eq!(written_assets, expected_assets);
        for (path, bytes) in &files {
            if !(path.ends_with(".md") || path.ends_with(".html")) {
                continue;
            }
            let text = String::from_utf8(bytes.clone()).unwrap();
            for link in local_links(&text) {
                let target = follow_link(path, &link);
                prop_assert!(
                    files.iter().any(|(other, _)| *other == target),
                    "{} links to {}, which isn't there", path, link
                );
            }
        }
    }

    /// Undoing every step gives back the workspace as it was before the
    /// first one, and redoing every step gives back the latest version (with
    /// the steps that were undone along the way redone too).
    #[test]
    fn undo_everything_then_redo_everything_is_a_round_trip(
        operations in prop::collection::vec(workspace_operation(), 1..40),
    ) {
        let mut workspace = Workspace::new();
        let first_page = workspace.create_page("Start");
        let start = workspace_contents(&mut workspace);
        for operation in &operations {
            run_workspace_operation(&mut workspace, operation);
        }
        let caret = PageCaret { page: first_page, caret: Caret::new(0, 0) };
        while workspace.redo(caret).is_some() {}
        let end = workspace_contents(&mut workspace);

        while workspace.undo(caret).is_some() {}
        prop_assert_eq!(workspace_contents(&mut workspace), start);
        prop_assert_eq!(workspace.validate(), Ok(()));

        while workspace.redo(caret).is_some() {}
        prop_assert_eq!(workspace_contents(&mut workspace), end);
        prop_assert_eq!(workspace.validate(), Ok(()));
    }

    /// Any page, saved then read back, is exactly the same page: same ids,
    /// types, text, icon and parent (ADR 0007).
    #[test]
    fn any_page_saved_then_read_back_is_identical(mut page in page(), icon in proptest::option::of("[a-z👍🏽📘]{1,3}")) {
        page.icon = icon.map(PageIcon::emoji);
        page.parent = Some(DocumentId::new());
        prop_assert_eq!(decode_page(&encode_page(&page)), Ok(page));
    }

    /// Pages produced by real editing (typing, Enter, Backspace, Markdown
    /// shortcuts, "Turn into…") come back identical too, not only pages
    /// built directly.
    #[test]
    fn any_edited_page_saved_then_read_back_is_identical(
        mut page in page(),
        steps in prop::collection::vec(step(), 0..40),
    ) {
        for step in &steps {
            apply(&mut page, step);
        }
        prop_assert_eq!(decode_page(&encode_page(&page)), Ok(page));
    }

    /// Any Unicode text (any script, emoji, control characters, unassigned
    /// code points), except line breaks which a block never holds, comes
    /// back identical.
    #[test]
    fn any_unicode_text_saved_then_read_back_is_identical(texts in prop::collection::vec(any::<String>(), 1..6)) {
        let mut page = Page::new("Title");
        page.blocks.pop();
        for text in texts {
            // Line breaks and lone mention characters make a page invalid.
            let text = text.replace(['\n', '\r', INLINE_OBJECT_CHARACTER], " ");
            page.blocks.push(Block::new(BlockKind::Paragraph, text));
        }
        prop_assert_eq!(decode_page(&encode_page(&page)), Ok(page));
    }

    /// A saved page cut anywhere before its end is always refused: a save
    /// interrupted half-way is never read as a shorter page.
    #[test]
    fn a_saved_page_cut_short_is_always_refused(page in page(), cut in any::<Index>()) {
        let bytes = encode_page(&page);
        let length = cut.index(bytes.len());
        prop_assert!(decode_page(&bytes[..length]).is_err());
    }

    /// Bytes added after a saved page are always refused: two saves glued
    /// together are never read as one page.
    #[test]
    fn bytes_added_after_a_saved_page_are_always_refused(
        page in page(),
        extra in prop::collection::vec(any::<u8>(), 1..20),
    ) {
        let mut bytes = encode_page(&page);
        bytes.extend_from_slice(&extra);
        prop_assert!(decode_page(&bytes).is_err());
    }

    /// Reading then saving again gives back exactly the same bytes: saving
    /// a page that didn't change never rewrites it differently.
    #[test]
    fn a_page_read_back_saves_to_the_same_bytes(page in page()) {
        let bytes = encode_page(&page);
        let read_back = decode_page(&bytes).unwrap();
        prop_assert_eq!(encode_page(&read_back), bytes);
    }

    /// Two different pages never save to the same bytes (nothing is lost
    /// when saving).
    #[test]
    fn different_pages_save_to_different_bytes(first in page(), second in page()) {
        if first != second {
            prop_assert_ne!(encode_page(&first), encode_page(&second));
        }
    }

    /// Damaged data never crashes the app: reading any bytes either gives
    /// a valid page or a clear error.
    #[test]
    fn reading_any_bytes_never_panics(bytes in prop::collection::vec(any::<u8>(), 0..200)) {
        if let Ok(page) = decode_page(&bytes) {
            prop_assert_eq!(page.validate(), Ok(()));
        }
    }

    /// Same, with a valid version in front, so the reader goes past the
    /// version and really tries to read a page from random bytes.
    #[test]
    fn reading_random_bytes_after_a_valid_version_never_panics(
        bytes in prop::collection::vec(any::<u8>(), 0..300),
    ) {
        let mut saved = atelier_core::PAGE_FORMAT_VERSION.to_le_bytes().to_vec();
        saved.extend_from_slice(&bytes);
        if let Ok(page) = decode_page(&saved) {
            prop_assert_eq!(page.validate(), Ok(()));
        }
    }

    /// Every document of a workspace (pages and whiteboards), after
    /// documents are created, typed in, deleted, undone and redone in any
    /// order, comes back identical.
    #[test]
    fn every_document_of_any_workspace_saves_and_reads_back(
        operations in prop::collection::vec(workspace_operation(), 1..40),
    ) {
        let mut workspace = Workspace::new();
        for operation in &operations {
            run_workspace_operation(&mut workspace, operation);
        }
        for (_, content) in workspace_contents(&mut workspace) {
            match content {
                Content::Page(page) => {
                    prop_assert_eq!(decode_page(&encode_page(&page)), Ok(page));
                }
                Content::Whiteboard(board) => {
                    prop_assert_eq!(decode_whiteboard(&encode_whiteboard(&board), board.strokes.clone()), Ok(board));
                }
            }
        }
    }

    /// Changing one byte of a saved page never gives back a broken page:
    /// either the change is caught, or the result is still a valid page.
    #[test]
    fn a_damaged_saved_page_is_refused_or_still_valid(
        page in page(),
        position in any::<Index>(),
        new_byte in any::<u8>(),
    ) {
        let mut bytes = encode_page(&page);
        let position = position.index(bytes.len());
        bytes[position] = new_byte;
        if let Ok(read_back) = decode_page(&bytes) {
            prop_assert_eq!(read_back.validate(), Ok(()));
        }
    }

    /// Enter never loses or invents text: the page holds the same
    /// characters before and after a split. (Not always in the same order
    /// in the list: Enter in a closed toggle puts the rest of its text in a
    /// new toggle *after* the hidden children, which stay with the first
    /// part. Found by this property, on a closed toggle "#"
    /// hiding "é".)
    #[test]
    fn split_preserves_all_text(mut page in page(), block in any::<Index>(), offset in any::<Index>()) {
        // Line breaks aside: Enter in a code block adds one, or removes an
        // empty last line to leave the block (found by this property).
        let characters_but_line_breaks = |page: &Page| {
            let mut characters = sorted_characters(page);
            characters.retain(|&character| character != '\n');
            characters
        };
        let caret = pick_caret(&page, block, offset);
        let characters_before = characters_but_line_breaks(&page);
        page.split(caret);
        prop_assert_eq!(characters_but_line_breaks(&page), characters_before);
    }

    /// Enter then Backspace in a paragraph is a perfect round trip: same
    /// blocks, same text, cursor back where it was.
    #[test]
    fn split_then_backspace_restores_a_paragraph(text in "[abé👍🏽 ]{0,12}", offset in any::<Index>()) {
        let mut page = Page::new("T");
        page.blocks[1].text = text.clone();
        let offset = *offset.get(&boundaries(&text));

        let caret_after_enter = page.split(Caret::new(1, offset));
        let caret_after_backspace = page.backspace_at_start(caret_after_enter.block);

        prop_assert_eq!(page.blocks.len(), 2);
        prop_assert_eq!(&page.blocks[1].text, &text);
        prop_assert_eq!(caret_after_backspace, Some(Caret::new(1, offset)));
    }

    /// `replace_text` does exactly what it says: before + inserted + after,
    /// with line breaks turned into spaces, and the cursor after the insert.
    #[test]
    fn replace_text_splices_and_flattens(
        original in "[abé👍🏽 ]{0,12}",
        inserted in text(),
        selection_start in any::<Index>(),
        selection_end in any::<Index>(),
    ) {
        let mut page = Page::new("T");
        page.blocks[1].text = original.clone();
        let original_boundaries = boundaries(&original);
        let start = *selection_start.get(&original_boundaries);
        let end = *selection_end.get(&original_boundaries);
        let range = start.min(end)..start.max(end);

        let caret = page.replace_text(1, range.clone(), &inserted);

        let single_line = inserted.replace(['\n', '\r'], " ");
        let expected = format!("{}{}{}", &original[..range.start], single_line, &original[range.end..]);
        prop_assert_eq!(&page.blocks[1].text, &expected);
        prop_assert_eq!(caret, Some(Caret::new(1, range.start + single_line.len())));
    }

    /// The navigation helpers always move in the right direction and always
    /// land on a character boundary, so slicing the text there is safe.
    #[test]
    fn navigation_moves_to_char_boundaries(text in "[abé👍🏽 .,]{0,16}", offset in any::<Index>()) {
        let offset = *offset.get(&boundaries(&text));

        let previous = previous_boundary(&text, offset);
        let next = next_boundary(&text, offset);
        let word_start = previous_word_start(&text, offset);
        let word_end = next_word_end(&text, offset);

        for position in [previous, next, word_start, word_end] {
            prop_assert!(text.is_char_boundary(position), "{position} is not a boundary of {text:?}");
        }
        prop_assert!(previous < offset || offset == 0);
        prop_assert!(next > offset || offset == text.len());
        prop_assert!(word_start <= offset);
        prop_assert!(word_end >= offset);
    }

    /// Numbering starts at 1 and counts up through consecutive numbered
    /// siblings: the children in between are skipped, and each level counts
    /// on its own.
    #[test]
    fn list_numbers_count_consecutive_siblings(page in page()) {
        for index in 1..page.blocks.len() {
            let depth = page.blocks[index].depth;
            let previous_sibling = (0..index)
                .rev()
                .find(|&above| page.blocks[above].depth <= depth)
                .filter(|&above| page.blocks[above].depth == depth);
            let number = page.list_number(index);
            match previous_sibling {
                Some(sibling) if page.blocks[sibling].kind == BlockKind::Numbered => {
                    prop_assert_eq!(number, page.list_number(sibling) + 1);
                }
                _ => prop_assert_eq!(number, 1),
            }
        }
    }

    /// Tab then Shift+Tab on the same block gives back the same tree when
    /// the block is the last of its siblings (otherwise Shift+Tab adopts the
    /// siblings below).
    #[test]
    fn indent_then_outdent_of_a_last_sibling_is_a_round_trip(page in page(), block in any::<Index>()) {
        let mut page = page;
        let index = block.index(page.blocks.len());
        let branch_end = page.subtree_end(index);
        let is_last_sibling = page
            .blocks
            .get(branch_end)
            .is_none_or(|below| below.depth < page.blocks[index].depth);
        let before = page.clone();
        if is_last_sibling && page.indent(index) {
            prop_assert!(page.outdent(index));
            // A closed toggle above may have been opened: compare depths.
            let depths = |page: &Page| page.blocks.iter().map(|block| block.depth).collect::<Vec<_>>();
            prop_assert_eq!(depths(&page), depths(&before));
        }
    }

    /// A moved group neither loses nor gains a block, keeps its own order,
    /// and the page stays valid, wherever it is dropped.
    #[test]
    fn moving_a_group_keeps_every_block(
        page in page(),
        anchor in any::<Index>(),
        focus in any::<Index>(),
        before in any::<Index>(),
        depth in 0..6usize,
    ) {
        let mut page = page;
        let group = page.group_between(anchor.index(page.blocks.len()), focus.index(page.blocks.len()));
        let group_ids: Vec<_> = page.blocks[group.clone()].iter().map(|block| block.id).collect();
        let ids_before = sorted_ids(&page.blocks);
        let before = before.index(page.blocks.len() + 1);
        if let Some(moved) = page.move_blocks(group, BlockPlace { before, depth }) {
            let moved_ids: Vec<_> = page.blocks[moved].iter().map(|block| block.id).collect();
            prop_assert_eq!(moved_ids, group_ids);
        }
        prop_assert_eq!(sorted_ids(&page.blocks), ids_before);
        prop_assert_eq!(page.validate(), Ok(()));
    }

    /// The depths the editor shows for a drop are those a move gives: the
    /// group's shallowest block lands at the wished depth, brought within
    /// `depths_for_move`, and a move is refused exactly where there is no
    /// such range.
    #[test]
    fn a_move_lands_at_a_depth_that_depths_for_move_allows(
        page in page(),
        anchor in any::<Index>(),
        focus in any::<Index>(),
        before in any::<Index>(),
        depth in 0..6usize,
    ) {
        let mut page = page;
        let group = page.group_between(anchor.index(page.blocks.len()), focus.index(page.blocks.len()));
        let before = before.index(page.blocks.len() + 1);
        let allowed = page.depths_for_move(&group, before);
        let moved = page.move_blocks(group, BlockPlace { before, depth });
        prop_assert_eq!(allowed.is_some(), moved.is_some());
        if let (Some(allowed), Some(moved)) = (allowed, moved) {
            let landed = page.blocks[moved].iter().map(|block| block.depth).min().unwrap();
            prop_assert_eq!(landed, depth.clamp(*allowed.start(), *allowed.end()));
        }
    }

    /// A drag never goes deeper than a move could, and always has somewhere
    /// to go where a move has.
    #[test]
    fn drag_depths_are_a_part_of_move_depths(
        page in page(),
        anchor in any::<Index>(),
        focus in any::<Index>(),
        before in any::<Index>(),
    ) {
        let group = page.group_between(anchor.index(page.blocks.len()), focus.index(page.blocks.len()));
        let before = before.index(page.blocks.len() + 1);
        let move_depths = page.depths_for_move(&group, before);
        let drag_depths = page.depths_for_drag(&group, before);
        prop_assert_eq!(move_depths.is_some(), drag_depths.is_some());
        if let (Some(move_depths), Some(drag_depths)) = (move_depths, drag_depths) {
            prop_assert_eq!(drag_depths.start(), move_depths.start());
            prop_assert!(drag_depths.end() <= move_depths.end());
            prop_assert!(drag_depths.start() <= drag_depths.end());
        }
    }

    /// Cmd+Shift+Up then Cmd+Shift+Down gives the page back when the group
    /// jumped over a sibling (rather than leaving its parent) and starts at
    /// its shallowest level, and a move never loses or gains a block. (A
    /// group that starts deeper than it ends can't keep its shape above a
    /// deep sibling: found by this property, see
    /// `a_group_that_ends_shallower_moves_up_inside_the_branch_above`.)
    #[test]
    fn moving_up_over_a_sibling_then_down_is_a_round_trip(
        page in page(),
        anchor in any::<Index>(),
        focus in any::<Index>(),
    ) {
        let mut page = page;
        let group = page.group_between(anchor.index(page.blocks.len()), focus.index(page.blocks.len()));
        // Only the title drawn: nothing to move.
        if group.is_empty() {
            return Ok(());
        }
        let first_depth = page.blocks[group.start].depth;
        // The nearest block above at the same depth or shallower: a sibling
        // when it is at the same depth (and isn't the title).
        let above = (0..group.start).rev().find(|&index| page.blocks[index].depth <= first_depth);
        let has_previous_sibling = above
            .is_some_and(|index| index > 0 && page.blocks[index].depth == first_depth);
        let starts_at_its_shallowest = page.blocks[group.clone()]
            .iter()
            .all(|block| block.depth >= first_depth);
        let before = page.clone();
        let ids_before = sorted_ids(&page.blocks);
        let moved_start = group.start;
        if let Some(moved) = page.move_blocks_up(group) {
            prop_assert_eq!(sorted_ids(&page.blocks), ids_before);
            prop_assert_eq!(page.validate(), Ok(()));
            // A hidden group (the editor never moves one) opens the closed
            // toggle around its new place.
            let visible = !before.is_hidden(moved_start);
            if has_previous_sibling && starts_at_its_shallowest && visible {
                prop_assert!(page.move_blocks_down(moved).is_some());
                prop_assert_eq!(&page.blocks, &before.blocks);
            }
        }
    }

    /// Moving a page to the trash then restoring it keeps every document,
    /// and brings the page back under the same parent (at its end).
    #[test]
    fn a_page_moved_to_the_trash_and_restored_keeps_its_place_and_its_family(
        operations in prop::collection::vec(workspace_operation(), 1..30),
        page in any::<Index>(),
    ) {
        let mut workspace = Workspace::new();
        for operation in &operations {
            run_workspace_operation(&mut workspace, operation);
        }
        // Pages in the tree, not inside the trash.
        let in_the_tree: Vec<DocumentId> = all_documents(&workspace)
            .into_iter()
            .filter(|&document_id| !workspace.is_in_trash(document_id))
            .collect();
        if in_the_tree.is_empty() {
            return Ok(());
        }
        let page_id = *page.get(&in_the_tree);
        let parent = workspace.info(page_id).unwrap().parent;
        let documents_before = {
            let mut documents = all_documents(&workspace);
            documents.sort_unstable_by_key(|document_id| document_id.0);
            documents
        };
        prop_assert!(workspace.move_to_trash(page_id).is_some());
        prop_assert_eq!(workspace.validate(), Ok(()));
        prop_assert_eq!(workspace.restore(page_id), Some(parent));
        prop_assert_eq!(workspace.validate(), Ok(()));
        let mut documents_after = all_documents(&workspace);
        documents_after.sort_unstable_by_key(|document_id| document_id.0);
        prop_assert_eq!(documents_after, documents_before);
        let listed_last = match parent {
            Some(parent_id) => workspace.info(parent_id).unwrap().children.last().copied(),
            None => workspace.root_documents().last().copied(),
        };
        prop_assert_eq!(listed_last, Some(page_id));
    }

    /// Cards dragged together by an offset, then back by the opposite
    /// offset, are where they were; the other cards never move, and the
    /// order of the cards (the sidebar's order) never changes.
    #[test]
    fn cards_dragged_together_and_back_return_to_their_places(
        operations in prop::collection::vec(workspace_operation(), 1..30),
        board in any::<Index>(),
        first in any::<Index>(),
        step in 1..4u8,
        x in any::<i16>(),
        y in any::<i16>(),
    ) {
        let mut workspace = Workspace::new();
        for operation in &operations {
            run_workspace_operation(&mut workspace, operation);
        }
        let whiteboards = whiteboards_among(&workspace, &all_documents(&workspace));
        if whiteboards.is_empty() {
            return Ok(());
        }
        let board_id = *board.get(&whiteboards);
        let children = workspace.info(board_id).unwrap().children.clone();
        if children.is_empty() {
            return Ok(());
        }
        let selected = every_step(&children, first, step);
        let cards_before = workspace.whiteboard(board_id).unwrap().elements.clone();
        let dragged: Vec<ElementId> = cards_before
            .iter()
            .filter(|card| card.document().is_some_and(|document| selected.contains(&document)))
            .map(|card| card.id)
            .collect();
        let offset = CanvasOffset::new(f32::from(x), f32::from(y));

        prop_assert_eq!(workspace.edit_whiteboard(board_id, |board| board.move_by(&dragged, offset)), Some(true));
        let cards_moved = workspace.whiteboard(board_id).unwrap().elements.clone();
        prop_assert_eq!(cards_moved.len(), cards_before.len());
        for (before, moved) in cards_before.iter().zip(&cards_moved) {
            prop_assert_eq!(before.document(), moved.document());
            let is_selected = before.document().is_some_and(|document| selected.contains(&document));
            let origin = before.frame.origin;
            let expected = if is_selected { origin.moved_by(offset) } else { origin };
            prop_assert_eq!(moved.frame.origin, expected);
        }
        prop_assert_eq!(&workspace.info(board_id).unwrap().children, &children);

        let back = CanvasOffset::new(-offset.x, -offset.y);
        prop_assert_eq!(workspace.edit_whiteboard(board_id, |board| board.move_by(&dragged, back)), Some(true));
        prop_assert_eq!(&workspace.whiteboard(board_id).unwrap().elements, &cards_before);
        prop_assert_eq!(workspace.validate(), Ok(()));
    }

    /// "Move to" on several documents is all or nothing: refused, nothing
    /// changed; accepted, the documents sit side by side under their new
    /// parent, in the order they were given.
    #[test]
    fn several_documents_move_all_together_or_not_at_all(
        operations in prop::collection::vec(workspace_operation(), 1..30),
        first in any::<Index>(),
        step in 1..4u8,
        target in any::<Index>(),
        side in 0..3u8,
    ) {
        let mut workspace = Workspace::new();
        for operation in &operations {
            run_workspace_operation(&mut workspace, operation);
        }
        let all = all_documents(&workspace);
        if all.is_empty() {
            return Ok(());
        }
        let moved = every_step(&all, first, step);
        let target_id = *target.get(&all);
        let place = match side {
            0 => PagePlace::Before(target_id),
            1 => PagePlace::After(target_id),
            _ => PagePlace::Inside(target_id),
        };
        let tree_before: Vec<_> = all.iter().map(|&document| workspace.info(document).cloned()).collect();
        let roots_before = workspace.root_documents().to_vec();

        if workspace.move_pages(&moved, place) {
            let new_parent = workspace.info(moved[0]).unwrap().parent;
            let siblings = match new_parent {
                Some(parent_id) => workspace.info(parent_id).unwrap().children.clone(),
                None => workspace.root_documents().to_vec(),
            };
            let start = siblings.iter().position(|&sibling| sibling == moved[0]).unwrap();
            prop_assert_eq!(&siblings[start..start + moved.len()], moved.as_slice());
        } else {
            let tree_after: Vec<_> = all.iter().map(|&document| workspace.info(document).cloned()).collect();
            prop_assert_eq!(tree_after, tree_before);
            prop_assert_eq!(workspace.root_documents(), roots_before.as_slice());
        }
        prop_assert_eq!(workspace.validate(), Ok(()));
    }

    /// Blocks copied in Atelier come back identical from the clipboard.
    #[test]
    fn copied_blocks_come_back_identical(page in page()) {
        prop_assert_eq!(decode_blocks(&encode_blocks(&page.blocks)), Some(page.blocks.clone()));
    }

    /// Blocks of the types Markdown has, with plain text, written as
    /// Markdown then read back give the same types, texts and nesting.
    #[test]
    fn blocks_written_as_markdown_are_read_back_the_same(
        lines in prop::collection::vec((markdown_kind(), "[a-zé][a-zé ]{0,10}[a-zé]", 0..4usize), 1..12),
    ) {
        let blocks: Vec<Block> = lines
            .into_iter()
            .map(|(kind, text, depth)| {
                let text = if kind == BlockKind::Divider { String::new() } else { text };
                Block::new(kind, text).at_depth(depth)
            })
            .collect();
        // Depths the tree allows, as a page would have them: at most one
        // level under a block that can have children.
        let mut blocks = blocks;
        for index in 0..blocks.len() {
            let deepest = match index.checked_sub(1).map(|above| &blocks[above]) {
                None => 0,
                Some(above) if above.kind.can_have_children() => above.depth + 1,
                Some(above) => above.depth,
            };
            blocks[index].depth = blocks[index].depth.min(deepest);
        }
        let read_back = blocks_from_markdown(&blocks_to_markdown(&blocks));
        let shape = |blocks: &[Block]| {
            blocks.iter().map(|block| (block.kind, block.text.clone(), block.depth)).collect::<Vec<_>>()
        };
        prop_assert_eq!(shape(&read_back), shape(&blocks));
    }

    /// Deleting a group removes exactly its blocks, except page blocks.
    #[test]
    fn deleting_a_group_removes_exactly_its_text_blocks(
        page in page(),
        anchor in any::<Index>(),
        focus in any::<Index>(),
    ) {
        let mut page = page;
        let group = page.group_between(anchor.index(page.blocks.len()), focus.index(page.blocks.len()));
        let kept: Vec<Block> = page
            .blocks
            .iter()
            .enumerate()
            .filter(|(index, block)| !group.contains(index) || block.kind.linked_page().is_some())
            .map(|(_, block)| block.clone())
            .collect();
        page.delete_blocks(group);
        let ids = |blocks: &[Block]| blocks.iter().map(|block| block.id).collect::<Vec<_>>();
        prop_assert_eq!(ids(&page.blocks), ids(&kept));
        prop_assert_eq!(page.validate(), Ok(()));
    }

    /// Duplicating a group adds one copy of each of its text blocks, with
    /// the same text, right after it.
    #[test]
    fn duplicating_a_group_adds_a_copy_of_its_text(
        page in page(),
        anchor in any::<Index>(),
        focus in any::<Index>(),
    ) {
        let mut page = page;
        let group = page.group_between(anchor.index(page.blocks.len()), focus.index(page.blocks.len()));
        let texts: Vec<String> = page.blocks[group.clone()]
            .iter()
            .filter(|block| block.kind.linked_page().is_none())
            .map(|block| block.text.clone())
            .collect();
        if let Some(copies) = page.duplicate_blocks(group) {
            let copied: Vec<String> = page.blocks[copies].iter().map(|block| block.text.clone()).collect();
            prop_assert_eq!(copied, texts);
        }
        prop_assert_eq!(page.validate(), Ok(()));
    }

    /// A date written out (`2026-12-25 17:00`, as Markdown and the date
    /// panel write it) reads back as the same date, whatever today is.
    #[test]
    fn a_written_date_reads_back_the_same(date in any_date(), today in any_date()) {
        prop_assert_eq!(CalendarDate::parse(&date.to_string(), today), Some(date));
    }

    /// A time's label (`9:05 PM`, as the Settings page shows it) reads
    /// back as the same time.
    #[test]
    fn a_time_label_reads_back_the_same(hour in 0..24u8, minute in 0..60u8) {
        let time = TimeOfDay::new(hour, minute).unwrap();
        prop_assert_eq!(TimeOfDay::parse(&time.label()), Some(time));
    }

    /// Reading any typed text never panics, and only ever gives valid
    /// dates; their label is never empty.
    #[test]
    fn reading_any_typed_text_gives_valid_dates_or_none(
        typed in "(in|next|last|at|dec|25|25th|2026-12-25|5|pm|am|5:30|17:45|monday|today|yesterday|9999|years|[a-z0-9:]{1,4}| ){0,6}",
        today in any_date(),
    ) {
        if let Some(date) = CalendarDate::parse(&typed, today) {
            prop_assert!(date.is_valid());
            prop_assert!(!date.label(today).is_empty());
        }
    }
}

// --- Search (ADR 0027) --------------------------------------------------------

/// Text made of a few words that share their starts ("cafe", "café",
/// "caf", "Cafés"…), with punctuation, so that prefixes, accents and case
/// are all exercised.
fn searchable_text() -> impl Strategy<Value = String> {
    proptest::collection::vec(
        "(caf|cafe|café|Cafés|CRÈME|creme|tea|t|Té|osaka|osa|42|4|-|, |: )",
        0..8,
    )
    .prop_map(|words| words.join(" "))
}

/// The documents `query` finds in `workspace`, sorted: the two stores may
/// rank content matches differently, but must find the same documents.
fn found_set(workspace: &Workspace, query: &str) -> Vec<DocumentId> {
    let mut found: Vec<DocumentId> = workspace
        .search(query, SearchFilter::Everything, usize::MAX)
        .unwrap()
        .into_iter()
        .map(|result| result.document)
        .collect();
    found.sort_by_key(|id| id.0);
    found
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// The FTS5 index of the database and the memory store follow the same
    /// rules: once saved, any pages are found by the same queries in both,
    /// and every page is found by any word of its text.
    #[test]
    fn both_stores_find_the_same_documents(
        pages in proptest::collection::vec((searchable_text(), searchable_text()), 1..6),
        query in searchable_text(),
    ) {
        let mut in_memory = Workspace::new();
        let mut on_disk = Workspace::open(SqlitePageStore::open_in_memory().unwrap()).unwrap();
        let mut ids = Vec::new();
        for (title, body) in &pages {
            let id = in_memory.create_page(title.as_str());
            let twin = on_disk.create_page(title.as_str());
            for (workspace, page) in [(&mut in_memory, id), (&mut on_disk, twin)] {
                workspace.edit_page(page, |page| page.blocks[1].text = body.clone());
            }
            ids.push((id, twin));
        }
        // Once saved, only the stores know the content: the loaded pages
        // are not searched in memory.
        in_memory.save_changes().unwrap();
        on_disk.save_changes().unwrap();
        let twins: std::collections::HashMap<DocumentId, DocumentId> =
            ids.iter().map(|&(id, twin)| (twin, id)).collect();
        let found_on_disk = |query: &str| -> Vec<DocumentId> {
            let mut found: Vec<DocumentId> =
                found_set(&on_disk, query).into_iter().map(|twin| twins[&twin]).collect();
            found.sort_by_key(|id| id.0);
            found
        };

        prop_assert_eq!(found_set(&in_memory, &query), found_on_disk(&query));
        for ((_, body), (id, _)) in pages.iter().zip(&ids) {
            for word in search_words(body) {
                if word.chars().count() >= CONTENT_SEARCH_MIN_CHARACTERS {
                    prop_assert!(found_on_disk(&word).contains(id), "{} in {:?}", word, body);
                }
            }
        }
    }
}
