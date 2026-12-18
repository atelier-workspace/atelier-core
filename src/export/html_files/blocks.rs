//! The blocks of a page as HTML, nested the way the page nests them.
//!
//! A page keeps its blocks in a flat list, each with a depth; a block's
//! children are the blocks right after it that are deeper (ADR 0004). The
//! export turns that list back into a tree, so a browser reads it the way
//! the app draws it:
//!
//! - consecutive bulleted, numbered or to-do items make one `<ul>` or
//!   `<ol>`, their children inside their `<li>`: the numbers are right,
//!   and copying the list keeps it a list;
//! - a toggle (or a toggle heading) is a `<details>` holding its
//!   children, open or closed as it was saved; a click opens it, with no
//!   script;
//! - a callout holds its children beside its icon;
//! - any other block is followed by its children, indented.

use crate::block::{Block, BlockFont, BlockKind, EmbedAlign};
use crate::workspace::Workspace;

use super::views::{ViewContext, views_html};
use super::{escape, file_size, inline_text, page_link, text_table_rows};
use crate::export::FileLinks;
use crate::export::plan::ExportPlan;
use crate::ids::DocumentId;

/// What every block needs to be written: the workspace (for the icons of
/// the documents it shows and the rows of its views), the export's plan
/// (where each row's page is) and the links of the file being written.
pub(super) struct BlockContext<'export> {
    pub(super) workspace: &'export Workspace,
    pub(super) plan: &'export ExportPlan,
    pub(super) links: &'export FileLinks,
}

/// The icon the app draws beside a callout's text.
const CALLOUT_ICON: &str = "💡";

/// The blocks of a page (without its title) as nested HTML.
pub(super) fn blocks_html(blocks: &[Block], context: &BlockContext) -> String {
    let mut html = String::new();
    let siblings = split_into_siblings(blocks);
    let mut index = 0;
    while index < siblings.len() {
        let (block, _) = siblings[index];
        match ListKind::of(&block.kind) {
            Some(list) => {
                let run = siblings[index..]
                    .iter()
                    .take_while(|(item, _)| ListKind::of(&item.kind) == Some(list))
                    .count();
                html.push_str(&list_html(list, &siblings[index..index + run], context));
                index += run;
            }
            None => {
                let (block, children) = siblings[index];
                html.push_str(&block_html(block, children, context));
                index += 1;
            }
        }
    }
    html
}

/// Splits `blocks` into its top-level blocks, each with its children: the
/// blocks right after it that are deeper.
fn split_into_siblings(blocks: &[Block]) -> Vec<(&Block, &[Block])> {
    let mut siblings = Vec::new();
    let mut start = 0;
    while start < blocks.len() {
        let depth = blocks[start].depth;
        let children_count = blocks[start + 1..]
            .iter()
            .take_while(|child| child.depth > depth)
            .count();
        let end = start + 1 + children_count;
        siblings.push((&blocks[start], &blocks[start + 1..end]));
        start = end;
    }
    siblings
}

/// The kinds of list whose consecutive items make one list element.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ListKind {
    Bulleted,
    Numbered,
    Todo,
}

impl ListKind {
    /// The list a block is an item of, `None` for a block that isn't one.
    fn of(kind: &BlockKind) -> Option<Self> {
        match kind {
            BlockKind::Bulleted => Some(Self::Bulleted),
            BlockKind::Numbered => Some(Self::Numbered),
            BlockKind::Todo { .. } => Some(Self::Todo),
            _ => None,
        }
    }
}

/// One list: its items, each holding its children.
fn list_html(list: ListKind, items: &[(&Block, &[Block])], context: &BlockContext) -> String {
    let (open, close) = match list {
        ListKind::Bulleted => ("<ul>", "</ul>"),
        ListKind::Numbered => ("<ol>", "</ol>"),
        ListKind::Todo => ("<ul class=\"todos\">", "</ul>"),
    };
    let mut html = format!("{open}\n");
    for (item, children) in items {
        let text = inline_text(item, context.links);
        let children = children_html(children, context);
        match item.kind {
            BlockKind::Todo { checked } => html.push_str(&format!(
                "<li{}><input type=\"checkbox\" disabled{}><div class=\"todo-body\"><span class=\"text\">{text}</span>{children}</div></li>\n",
                classes(&[if checked { "checked" } else { "" }, font_class(item.font)]),
                if checked { " checked" } else { "" },
            )),
            _ => html.push_str(&format!(
                "<li{}>{text}{children}</li>\n",
                classes(&[font_class(item.font)])
            )),
        }
    }
    html.push_str(close);
    html.push('\n');
    html
}

/// The children of a block, indented under it; nothing when it has none.
fn children_html(children: &[Block], context: &BlockContext) -> String {
    if children.is_empty() {
        String::new()
    } else {
        format!(
            "\n<div class=\"children\">\n{}</div>",
            blocks_html(children, context)
        )
    }
}

/// One block that isn't a list item, and its children.
fn block_html(block: &Block, children: &[Block], context: &BlockContext) -> String {
    let links = context.links;
    let font = font_class(block.font);
    let class = classes(&[font]);
    let text = || inline_text(block, links);
    let element = match &block.kind {
        BlockKind::Title | BlockKind::Heading1 => format!("<h2{class}>{}</h2>", text()),
        BlockKind::Heading2 => format!("<h3{class}>{}</h3>", text()),
        BlockKind::Heading3 => format!("<h4{class}>{}</h4>", text()),
        BlockKind::Heading4 => format!("<h5{class}>{}</h5>", text()),
        BlockKind::ToggleHeading1 { open } => toggle(
            *open,
            "toggle-heading",
            &format!("<h2{class}>{}</h2>", text()),
            children,
            context,
        ),
        BlockKind::ToggleHeading2 { open } => toggle(
            *open,
            "toggle-heading",
            &format!("<h3{class}>{}</h3>", text()),
            children,
            context,
        ),
        BlockKind::ToggleHeading3 { open } => toggle(
            *open,
            "toggle-heading",
            &format!("<h4{class}>{}</h4>", text()),
            children,
            context,
        ),
        BlockKind::ToggleHeading4 { open } => toggle(
            *open,
            "toggle-heading",
            &format!("<h5{class}>{}</h5>", text()),
            children,
            context,
        ),
        BlockKind::Toggle { open } => toggle(
            *open,
            "toggle",
            &format!("<span{class}>{}</span>", text()),
            children,
            context,
        ),
        BlockKind::Callout => {
            // The children sit in the callout, beside its icon.
            return format!(
                "<div{}><span class=\"callout-icon\">{CALLOUT_ICON}</span><div class=\"callout-body\"><div>{}</div>{}</div></div>\n",
                classes(&["callout", font]),
                text(),
                children_html(children, context)
            );
        }
        // List items are written by `list_html`; a paragraph if one ever
        // got here.
        BlockKind::Paragraph
        | BlockKind::Bulleted
        | BlockKind::Numbered
        | BlockKind::Todo { .. } => format!("<p{class}>{}</p>", text()),
        BlockKind::Url => {
            // Only a web address becomes a link: nothing typed here may
            // run a script.
            let typed = block.text.trim();
            let address = escape(typed);
            if typed.starts_with("https://") || typed.starts_with("http://") {
                format!("<p class=\"url\"><a href=\"{address}\">{address}</a></p>")
            } else {
                format!("<p class=\"url\">{address}</p>")
            }
        }
        BlockKind::Quote => format!("<blockquote{class}>{}</blockquote>", text()),
        BlockKind::Divider => "<hr>".to_string(),
        BlockKind::Code => format!("<pre><code>{}</code></pre>", escape(&block.text)),
        BlockKind::Equation => format!(
            "<div class=\"equation\"><code>{}</code></div>",
            escape(&block.text).replace('\n', "<br>")
        ),
        BlockKind::Page { page } => format!(
            "<p class=\"sub-page\">{}</p>",
            page_link(context.workspace, links, *page)
        ),
        BlockKind::DatabaseView { database } => database_view(block, *database, context),
        BlockKind::WhiteboardEmbed { whiteboard, .. } => format!(
            "<p class=\"sub-page\">{}</p>",
            page_link(context.workspace, links, *whiteboard)
        ),
        BlockKind::Table => match &block.table {
            Some(table) => format!(
                "<table class=\"text-table\">\n{}</table>",
                text_table_rows(table)
            ),
            None => String::new(),
        },
        BlockKind::Image { image } => match links.attachment(*image) {
            Some(link) => figure(block, link),
            None => String::new(),
        },
        BlockKind::LinkedImage { preview, full } => {
            let source = match full.or(*preview).and_then(|copy| links.attachment(copy)) {
                Some(link) => link,
                None => &block.text,
            };
            figure(block, source)
        }
        BlockKind::File { file, size } => match links.attachment(*file) {
            Some(link) => format!(
                "<p class=\"file\"><a href=\"{}\"><span>📎</span>{}<span class=\"size\">{}</span></a></p>",
                escape(link),
                escape(&block.text),
                file_size(*size)
            ),
            None => format!("<p class=\"file\">📎 {}</p>", escape(&block.text)),
        },
    };
    if is_toggle(&block.kind) {
        // A toggle already holds its children.
        return format!("{element}\n");
    }
    format!("{element}{}\n", children_html(children, context))
}

/// A database view block: the database's name when the block shows it,
/// then its views. Only a link when the database can't be read.
fn database_view(block: &Block, database_id: DocumentId, context: &BlockContext) -> String {
    let name = page_link(context.workspace, context.links, database_id);
    let Some(database) = context.workspace.database(database_id) else {
        return format!("<p class=\"sub-page\">{name}</p>");
    };
    let view_context = ViewContext {
        workspace: context.workspace,
        plan: context.plan,
        links: context.links,
    };
    let heading = if block
        .views
        .first()
        .is_some_and(|view| view.shows_database_name)
    {
        format!("<h3 class=\"database-name\">{name}</h3>\n")
    } else {
        String::new()
    };
    format!(
        "<section class=\"database-view\">\n{heading}{}</section>",
        views_html(
            &view_context,
            database_id,
            database,
            &block.views,
            &format!("views-{}", block.id.0.simple())
        )
    )
}

/// Whether a block holds its children in a `<details>`.
fn is_toggle(kind: &BlockKind) -> bool {
    matches!(
        kind,
        BlockKind::Toggle { .. }
            | BlockKind::ToggleHeading1 { .. }
            | BlockKind::ToggleHeading2 { .. }
            | BlockKind::ToggleHeading3 { .. }
            | BlockKind::ToggleHeading4 { .. }
    )
}

/// A toggle: `summary` always shown, the children only when open.
fn toggle(
    open: bool,
    class: &str,
    summary: &str,
    children: &[Block],
    context: &BlockContext,
) -> String {
    let children = if children.is_empty() {
        String::new()
    } else {
        format!(
            "<div class=\"children\">\n{}</div>",
            blocks_html(children, context)
        )
    };
    format!(
        "<details class=\"{class}\"{}><summary>{summary}</summary>{children}</details>",
        if open { " open" } else { "" }
    )
}

/// An image at its saved width and place in the text's width.
fn figure(block: &Block, source: &str) -> String {
    let media = block.media.clone().unwrap_or_default();
    let align = match media.align {
        EmbedAlign::Left => "align-left",
        EmbedAlign::Centre => "align-centre",
        EmbedAlign::Right => "align-right",
        EmbedAlign::Full => "align-full",
    };
    let width = match (media.align, media.width) {
        (EmbedAlign::Full, _) | (_, None) => String::new(),
        (_, Some(width)) => format!(" style=\"width: {width}px\""),
    };
    format!(
        "<figure class=\"{align}\"><img src=\"{}\" alt=\"\"{width}></figure>",
        escape(source)
    )
}

/// The class of a text drawn in `font`; empty for the page's own font.
fn font_class(font: BlockFont) -> &'static str {
    match font {
        BlockFont::Sans => "",
        BlockFont::Serif => "serif",
        BlockFont::Mono => "mono",
    }
}

/// A `class` attribute holding the non-empty `names`; nothing when all are
/// empty.
fn classes(names: &[&str]) -> String {
    let names: Vec<&str> = names
        .iter()
        .copied()
        .filter(|name| !name.is_empty())
        .collect();
    if names.is_empty() {
        String::new()
    } else {
        format!(" class=\"{}\"", names.join(" "))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn block(kind: BlockKind, text: &str, depth: usize) -> Block {
        let mut block = Block::new(kind, text);
        block.depth = depth;
        block
    }

    fn render(blocks: &[Block]) -> String {
        let workspace = Workspace::new();
        let plan = ExportPlan::new(&workspace, &[]);
        let links = FileLinks {
            file: "Page.html".to_string(),
            extension: "html",
            documents: HashMap::new(),
            scenes: HashMap::new(),
            attachments: HashMap::new(),
        };
        blocks_html(
            blocks,
            &BlockContext {
                workspace: &workspace,
                plan: &plan,
                links: &links,
            },
        )
    }

    #[test]
    fn a_block_s_children_are_the_deeper_blocks_after_it() {
        let blocks = [
            block(BlockKind::Paragraph, "a", 0),
            block(BlockKind::Paragraph, "a1", 1),
            block(BlockKind::Paragraph, "a2", 2),
            block(BlockKind::Paragraph, "b", 0),
        ];
        let siblings = split_into_siblings(&blocks);
        assert_eq!(siblings.len(), 2);
        assert_eq!(siblings[0].1.len(), 2);
        assert_eq!(siblings[1].1.len(), 0);
    }

    #[test]
    fn consecutive_bullets_make_one_list_with_nested_lists_inside_their_items() {
        let html = render(&[
            block(BlockKind::Bulleted, "one", 0),
            block(BlockKind::Bulleted, "one.a", 1),
            block(BlockKind::Bulleted, "two", 0),
        ]);
        assert_eq!(
            html,
            "<ul>\n<li>one\n<div class=\"children\">\n<ul>\n<li>one.a</li>\n</ul>\n</div></li>\n<li>two</li>\n</ul>\n"
        );
    }

    #[test]
    fn numbering_restarts_after_another_block() {
        let html = render(&[
            block(BlockKind::Numbered, "one", 0),
            block(BlockKind::Numbered, "two", 0),
            block(BlockKind::Paragraph, "between", 0),
            block(BlockKind::Numbered, "one again", 0),
        ]);
        assert_eq!(html.matches("<ol>").count(), 2, "{html}");
        assert!(html.contains("<ol>\n<li>one</li>\n<li>two</li>\n</ol>"));
    }

    #[test]
    fn a_bullet_after_a_numbered_item_starts_a_new_list() {
        let html = render(&[
            block(BlockKind::Numbered, "one", 0),
            block(BlockKind::Bulleted, "dot", 0),
        ]);
        assert!(html.contains("</ol>\n<ul>"), "{html}");
    }

    #[test]
    fn to_dos_are_a_list_of_checkboxes() {
        let html = render(&[
            block(BlockKind::Todo { checked: true }, "done", 0),
            block(BlockKind::Todo { checked: false }, "to do", 0),
        ]);
        assert!(html.starts_with("<ul class=\"todos\">"), "{html}");
        assert!(html.contains(
            "<li class=\"checked\"><input type=\"checkbox\" disabled checked><div class=\"todo-body\"><span class=\"text\">done</span></div></li>"
        ));
        assert!(html.contains("<li><input type=\"checkbox\" disabled><div"));
    }

    #[test]
    fn a_toggle_holds_its_children_and_keeps_its_saved_state() {
        let closed = render(&[
            block(BlockKind::Toggle { open: false }, "More", 0),
            block(BlockKind::Paragraph, "hidden", 1),
        ]);
        assert_eq!(
            closed,
            "<details class=\"toggle\"><summary><span>More</span></summary><div class=\"children\">\n<p>hidden</p>\n</div></details>\n"
        );
        let open = render(&[block(BlockKind::ToggleHeading2 { open: true }, "Day 1", 0)]);
        assert_eq!(
            open,
            "<details class=\"toggle-heading\" open><summary><h3>Day 1</h3></summary></details>\n"
        );
    }

    #[test]
    fn a_callout_shows_its_icon_and_holds_its_children() {
        let html = render(&[
            block(BlockKind::Callout, "Note", 0),
            block(BlockKind::Paragraph, "inside", 1),
        ]);
        assert!(html.starts_with("<div class=\"callout\"><span class=\"callout-icon\">💡</span>"));
        assert!(
            html.contains(
                "<div>Note</div>\n<div class=\"children\">\n<p>inside</p>\n</div></div></div>"
            ),
            "{html}"
        );
    }

    #[test]
    fn a_block_keeps_its_font() {
        let mut serif = block(BlockKind::Paragraph, "long read", 0);
        serif.font = BlockFont::Serif;
        let mut mono = block(BlockKind::Bulleted, "lined up", 0);
        mono.font = BlockFont::Mono;
        let html = render(&[serif, mono]);
        assert!(html.contains("<p class=\"serif\">long read</p>"));
        assert!(html.contains("<li class=\"mono\">lined up</li>"));
    }

    #[test]
    fn an_image_keeps_its_width_and_place() {
        let mut image = block(BlockKind::Paragraph, "", 0);
        image.media = Some(crate::block::BlockMedia {
            align: EmbedAlign::Centre,
            width: Some(320),
            ..Default::default()
        });
        assert_eq!(
            figure(&image, "attachments/photo.png"),
            "<figure class=\"align-centre\"><img src=\"attachments/photo.png\" alt=\"\" style=\"width: 320px\"></figure>"
        );
        image.media = None;
        assert_eq!(
            figure(&image, "a.png"),
            "<figure class=\"align-left\"><img src=\"a.png\" alt=\"\"></figure>"
        );
    }
}
