//! The sample page "Page showcase": every block type and text style a page
//! can hold, to try the iPad's pages on. Its words are invented, in British
//! English. It is a card of the welcome board.

use atelier_core::{
    AssetId, Block, BlockFont, BlockKind, BlockMedia, CalendarDate, CanvasPoint, DocumentId,
    DocumentKind, EmbedAlign, INLINE_OBJECT_CHARACTER, PageCover, PageIcon, SceneId, TextMark,
    TextStyle, TextTable, ViewSource, ViewStart, Workspace,
};

use crate::sample_image::landscape_png;

/// The documents the showcase page refers to.
pub(crate) struct ShowcaseLinks {
    /// The board that holds its card, and that its preview shows.
    pub(crate) welcome_board: DocumentId,
    /// The page its mention names.
    pub(crate) mentioned_page: DocumentId,
    /// The database its view shows.
    pub(crate) database: DocumentId,
}

/// Makes the showcase page, with its card on the welcome board.
pub(crate) fn add_showcase(workspace: &mut Workspace, links: &ShowcaseLinks) -> DocumentId {
    let page = workspace
        .create_on_whiteboard(
            links.welcome_board,
            DocumentKind::Page,
            "Page showcase",
            CanvasPoint::new(720.0, 540.0),
        )
        .expect("the welcome board is a whiteboard of the tree");
    let picture = workspace
        .add_image(landscape_png())
        .expect("the sample's picture is a small PNG");
    let seed_list = b"Sow in March: basil, chives, parsley.\n".to_vec();
    let file_size = seed_list.len() as u64;
    let file = workspace
        .add_file(seed_list)
        .expect("the sample's file is a few bytes");
    let scene = workspace
        .info(links.welcome_board)
        .and_then(|info| info.scenes.first())
        .map(|scene| scene.id)
        .expect("the welcome board has a scene");

    workspace.edit_page(page, |page| {
        page.icon = Some(PageIcon::emoji("🌿"));
        page.cover = Some(PageCover::centered(picture));
        page.blocks.truncate(1);
        page.blocks.extend(text_blocks(links, scene));
        page.blocks.extend(list_blocks());
        page.blocks.extend(folding_blocks());
        page.blocks.extend(source_blocks());
        page.blocks.extend(media_blocks(picture, file, file_size));
        page.blocks
            .push(Block::new(BlockKind::Heading2, "Other documents"));
    });

    // Sub-pages, views and previews are made by the workspace, which checks
    // what they point to: each goes below the last block.
    let sub_page = workspace
        .create_sub_page(page, last_block(workspace, page), "Packing list")
        .expect("the showcase is a page");
    workspace.edit_page(sub_page, |sub_page| {
        sub_page.icon = Some(PageIcon::symbol("airplane"));
        sub_page.blocks[1].text = "Boots, a flask and a map.".to_string();
    });
    let below = last_block(workspace, page);
    workspace
        .create_database_view(
            page,
            below,
            ViewSource::Existing {
                database: links.database,
                start: ViewStart::NewView,
            },
        )
        .expect("the sample's database takes a view");
    let below = last_block(workspace, page);
    workspace
        .place_whiteboard_embed(page, below, links.welcome_board, Some(scene))
        .expect("the welcome board and its scene can be previewed");
    page
}

/// The index of the last block of the page, which is loaded.
fn last_block(workspace: &Workspace, page: DocumentId) -> usize {
    workspace
        .page(page)
        .expect("the showcase was just written")
        .blocks
        .len()
        - 1
}

/// Headings, paragraphs in every style and font, and inline objects.
fn text_blocks(links: &ShowcaseLinks, scene: SceneId) -> Vec<Block> {
    let object = INLINE_OBJECT_CHARACTER.to_string();
    let date = CalendarDate::new(2026, 12, 25).expect("a day of the calendar");
    vec![
        Block::new(BlockKind::Heading1, "A garden notebook"),
        rich(&[
            ("Text can be ", None),
            ("bold", Some(TextStyle::Bold)),
            (", ", None),
            ("italic", Some(TextStyle::Italic)),
            (", ", None),
            ("underlined", Some(TextStyle::Underline)),
            (", ", None),
            ("struck through", Some(TextStyle::Strikethrough)),
            (" or ", None),
            ("code", Some(TextStyle::Code)),
            (", with a ", None),
            (
                "web link",
                Some(TextStyle::Link {
                    url: "https://example.org".to_string(),
                }),
            ),
            (".", None),
        ]),
        rich(&[
            ("See ", None),
            (
                &object,
                Some(TextStyle::Mention {
                    page: links.mentioned_page,
                }),
            ),
            (" before ", None),
            (&object, Some(TextStyle::Date { date: date.into() })),
            (". A round bed of radius r covers ", None),
            (
                &object,
                Some(TextStyle::Equation {
                    latex: "\\pi r^2".to_string(),
                }),
            ),
            (". The plan is in ", None),
            (
                &object,
                Some(TextStyle::Scene {
                    whiteboard: links.welcome_board,
                    scene,
                }),
            ),
            (".", None),
        ]),
        Block::new(BlockKind::Paragraph, "A paragraph in a serif font.").in_font(BlockFont::Serif),
        Block::new(BlockKind::Paragraph, "A paragraph in a fixed-width font.")
            .in_font(BlockFont::Mono),
        Block::new(BlockKind::Heading2, "Smaller headings"),
        Block::new(BlockKind::Heading3, "Third level"),
        Block::new(BlockKind::Heading4, "Fourth level"),
    ]
}

/// Bulleted, numbered and to-do lists, a quotation, a callout and a
/// divider.
fn list_blocks() -> Vec<Block> {
    vec![
        Block::new(BlockKind::Heading2, "Lists"),
        Block::new(BlockKind::Bulleted, "Herbs"),
        Block::new(BlockKind::Bulleted, "Basil").at_depth(1),
        Block::new(BlockKind::Bulleted, "Genovese").at_depth(2),
        Block::new(BlockKind::Bulleted, "Flowers"),
        Block::new(BlockKind::Numbered, "Fill the pots"),
        Block::new(BlockKind::Numbered, "Sow the seeds"),
        Block::new(BlockKind::Numbered, "Cover them lightly").at_depth(1),
        Block::new(BlockKind::Numbered, "Water"),
        Block::new(BlockKind::Todo { checked: true }, "Buy compost"),
        Block::new(BlockKind::Todo { checked: false }, "Label the trays"),
        Block::new(BlockKind::Quote, "A garden is never finished."),
        Block::new(
            BlockKind::Callout,
            "Frost is forecast: cover the seedlings.",
        ),
        Block::new(BlockKind::Divider, ""),
    ]
}

/// Toggles and toggle headings, some saved open, some closed.
fn folding_blocks() -> Vec<Block> {
    let mut blocks = vec![
        Block::new(BlockKind::Toggle { open: true }, "An open toggle"),
        Block::new(BlockKind::Paragraph, "Its content shows.").at_depth(1),
        Block::new(BlockKind::Toggle { open: false }, "A closed toggle"),
        Block::new(BlockKind::Paragraph, "Its content waits for a tap.").at_depth(1),
    ];
    let headings = [
        (BlockKind::ToggleHeading1 { open: true }, "Spring"),
        (BlockKind::ToggleHeading2 { open: false }, "Summer"),
        (BlockKind::ToggleHeading3 { open: true }, "Autumn"),
        (BlockKind::ToggleHeading4 { open: false }, "Winter"),
    ];
    for (kind, season) in headings {
        blocks.push(Block::new(kind, season));
        blocks.push(Block::new(BlockKind::Paragraph, format!("Notes for {season}.")).at_depth(1));
    }
    blocks
}

/// Code, an equation, a web address and a table.
fn source_blocks() -> Vec<Block> {
    let rows = [
        ["Plant", "Sow", "Pick"],
        ["Basil", "March", "July"],
        ["Leek", "April", "November"],
    ];
    let rows = rows
        .iter()
        .map(|row| row.iter().map(|cell| cell.to_string()).collect())
        .collect();
    let mut blocks = vec![
        Block::new(
            BlockKind::Code,
            "for tray in trays:\n    water(tray)\n    turn(tray)",
        ),
        Block::new(BlockKind::Equation, "V = \\pi r^2 h"),
        Block::new(BlockKind::Url, "https://example.org/seed-catalogue"),
    ];
    blocks.extend(
        TextTable::from_rows(rows, true)
            .into_iter()
            .map(Block::of_table),
    );
    blocks
}

/// An image, a linked image with its copy, and a file.
fn media_blocks(picture: AssetId, file: AssetId, file_size: u64) -> Vec<Block> {
    let mut image = Block::new(BlockKind::Image { image: picture }, "");
    image.media = Some(BlockMedia {
        align: EmbedAlign::Centre,
        width: Some(360),
        ..BlockMedia::default()
    });
    // The full copy is kept, so no app goes to the web for it.
    let linked_image = Block::new(
        BlockKind::LinkedImage {
            preview: Some(picture),
            full: Some(picture),
        },
        "https://example.org/hill.png",
    );
    let attachment = Block::new(
        BlockKind::File {
            file,
            size: file_size,
        },
        "seed-list.txt",
    );
    vec![image, linked_image, attachment]
}

/// A paragraph made of `pieces`, each in its style.
fn rich(pieces: &[(&str, Option<TextStyle>)]) -> Block {
    let mut text = String::new();
    let mut marks = Vec::new();
    for (piece, style) in pieces {
        let start = text.len();
        text.push_str(piece);
        if let Some(style) = style {
            marks.push(TextMark::new(start..text.len(), style.clone()));
        }
    }
    // Marks are kept sorted by style, then by place.
    marks.sort_by(|first, second| {
        (first.range.start, &first.style).cmp(&(second.range.start, &second.style))
    });
    Block::new(BlockKind::Paragraph, text).with_marks(marks)
}
