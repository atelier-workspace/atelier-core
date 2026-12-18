//! The files of an HTML export: one web page per document, an
//! `index.html` listing them all, and a shared `style.css`.
//!
//! The pages are static: no script, nothing fetched from the network, so
//! the folder reads in any browser, offline, years from now. Each block is
//! one element, its depth a CSS variable (`--depth`) that indents it.
//! Equations keep their LaTeX source (drawing formulas needs the app's
//! renderer).

mod blocks;
mod values;
mod views;

use crate::block::{Block, BlockKind, INLINE_OBJECT_CHARACTER, TextStyle};
use crate::database::{Database, PagePropertiesValues};
use crate::ids::DocumentId;
use crate::markdown::styled_text_with;
use crate::page::{COVER_POSITION_MAX, CoverPattern, PageCover, PageIcon, is_openable_address};
use crate::text_table::TextTable;
use crate::workspace::{DocumentKind, Workspace};

use super::board_html::board;
use super::plan::{ExportPlan, PlannedDocument};
use super::values::is_exported;
use super::{DocumentContent, FileLinks};
use blocks::BlockContext;
use values::value_html;
use views::ViewContext;

/// The style sheet every page of an HTML export uses: the app's look
/// (its "Blue" colours, light and dark, its fonts and spacing), and a
/// print layout.
pub(super) const STYLE_SHEET: &str = include_str!("html_files/style.css");

/// The page of a document: the way back up, the cover, then the icon,
/// the title and the content in the text's width.
pub(super) fn document(
    workspace: &mut Workspace,
    plan: &ExportPlan,
    file: &str,
    content: &DocumentContent,
    links: &FileLinks,
) -> String {
    // The databases the page's view blocks show, loaded with their rows'
    // values, so their views can be drawn.
    if let DocumentContent::Page { page, .. } = content {
        for block in &page.blocks {
            if let BlockKind::DatabaseView { database } = block.kind {
                workspace.open_database(database);
            }
        }
    }
    let workspace: &Workspace = workspace;
    let document = plan
        .documents
        .iter()
        .find(|planned| format!("{}.html", planned.stem) == file);
    let title = document.map_or("", |planned| planned.title.as_str());
    let mut body = String::new();
    body.push_str(&breadcrumbs(plan, document, workspace, links));
    if let DocumentContent::Page { page, .. } = content
        && let Some(cover) = &page.cover
    {
        body.push_str(&cover_html(cover, links));
    }
    body.push_str("<main>\n");
    match content {
        DocumentContent::Page { page, database } => {
            body.push_str(&icon(page.icon.as_ref()));
            let mut blocks = page.blocks.iter();
            if let Some(title_block) = blocks.next() {
                body.push_str(&format!(
                    "<h1 class=\"title\">{}</h1>\n",
                    inline_text(title_block, links)
                ));
            }
            if let Some(database) = database {
                body.push_str(&properties_list(database, &page.properties));
            }
            let context = BlockContext {
                workspace,
                plan,
                links,
            };
            body.push_str(&blocks::blocks_html(
                page.blocks.get(1..).unwrap_or_default(),
                &context,
            ));
        }
        DocumentContent::Database {
            id,
            title,
            icon: database_icon,
            database,
        } => {
            body.push_str(&icon(database_icon.as_ref()));
            body.push_str(&format!(
                "<h1 class=\"title\">{}</h1>\n",
                escape(shown_title(title))
            ));
            let context = ViewContext {
                workspace,
                plan,
                links,
            };
            body.push_str(&views::views_html(
                &context,
                *id,
                database,
                database.views(),
                "views",
            ));
        }
        DocumentContent::Whiteboard(whiteboard) => {
            body.push_str(&icon(whiteboard.icon.as_ref()));
            body.push_str(&format!(
                "<h1 class=\"title\">{}</h1>\n",
                escape(shown_title(&whiteboard.title))
            ));
            body.push_str(&board(whiteboard, links));
        }
        DocumentContent::Unreadable { title } => {
            body.push_str(&format!(
                "<h1 class=\"title\">{}</h1>\n",
                escape(shown_title(title))
            ));
        }
    }
    body.push_str("</main>\n");
    web_page(title, &links.to_root_path("style.css"), &body)
}

/// The page listing every document of the export, as the tree they make:
/// each one under the document holding it, with its icon and its kind.
pub(super) fn index_page(plan: &ExportPlan) -> String {
    let mut body = String::from(
        "<main class=\"index\">\n<h1 class=\"title\">Atelier export</h1>\n<ul class=\"tree\">\n",
    );
    // The depth of the list being written: a deeper document opens a
    // list in the previous one's item, a shallower one closes lists.
    let mut open_depth = 0;
    for (position, document) in plan.documents.iter().enumerate() {
        if position > 0 {
            if document.depth > open_depth {
                body.push_str("\n<ul>\n");
            } else {
                body.push_str("</li>\n");
                for _ in document.depth..open_depth {
                    body.push_str("</ul></li>\n");
                }
            }
        }
        open_depth = document.depth;
        body.push_str(&format!(
            "<li><a href=\"{}\"><span class=\"doc-icon\">{}</span>{}<span class=\"kind\">{}</span></a>",
            escape(&super::plan::relative_link(
                "index.html",
                &format!("{}.html", document.stem)
            )),
            icon_text(document.icon.as_ref()),
            escape(shown_title(&document.title)),
            kind_name(document.kind)
        ));
    }
    if !plan.documents.is_empty() {
        body.push_str("</li>\n");
        for _ in 0..open_depth {
            body.push_str("</ul></li>\n");
        }
    }
    body.push_str("</ul>\n</main>\n");
    web_page("Atelier export", "style.css", &body)
}

/// What a document is, as the index names it.
fn kind_name(kind: DocumentKind) -> &'static str {
    match kind {
        DocumentKind::Page => "Page",
        DocumentKind::Database => "Database",
        DocumentKind::Whiteboard => "Whiteboard",
    }
}

/// A whole web page around `body`.
fn web_page(title: &str, style_sheet: &str, body: &str) -> String {
    format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>{}</title>\n<link rel=\"stylesheet\" href=\"{}\">\n</head>\n<body>\n{body}</body>\n</html>\n",
        escape(shown_title(title)),
        escape(style_sheet)
    )
}

/// The way back up: the index, the exported documents holding this one,
/// then this one.
fn breadcrumbs(
    plan: &ExportPlan,
    document: Option<&PlannedDocument>,
    workspace: &Workspace,
    links: &FileLinks,
) -> String {
    let mut parts = vec![format!(
        "<a href=\"{}\">Index</a>",
        escape(&links.to_root_path("index.html"))
    )];
    if let Some(document) = document {
        for ancestor in workspace.ancestors(document.id) {
            if let Some(planned) = plan.document(ancestor) {
                parts.push(format!(
                    "<a href=\"{}\">{}{}</a>",
                    escape(&links.to_stem(&planned.stem)),
                    icon_prefix(planned.icon.as_ref()),
                    escape(shown_title(&planned.title))
                ));
            }
        }
        parts.push(format!(
            "<span>{}{}</span>",
            icon_prefix(document.icon.as_ref()),
            escape(shown_title(&document.title))
        ));
    }
    format!(
        "<nav class=\"breadcrumbs\">{}</nav>\n",
        parts.join("<span class=\"separator\">/</span>")
    )
}

/// A page's cover as a band across the window: its image, showing the
/// part of its height the page saved, or its pattern.
fn cover_html(cover: &PageCover, links: &FileLinks) -> String {
    match cover {
        PageCover::Image {
            image,
            vertical_position,
        } => match links.attachment(*image) {
            Some(link) => format!(
                "<div class=\"cover\"><img src=\"{}\" alt=\"\" style=\"object-position: center {}%\"></div>\n",
                escape(link),
                cover_position_percent(*vertical_position)
            ),
            None => String::new(),
        },
        PageCover::Pattern(CoverPattern::DotGrid) => {
            "<div class=\"cover dot-grid\"></div>\n".to_string()
        }
        PageCover::Pattern(CoverPattern::GraphPaper) => {
            "<div class=\"cover graph-paper\"></div>\n".to_string()
        }
    }
}

/// A cover's saved position as a percentage of its image's height (0:
/// the top shows, 100: the bottom).
fn cover_position_percent(vertical_position: u8) -> u32 {
    u32::from(vertical_position.min(COVER_POSITION_MAX)) * 100 / u32::from(COVER_POSITION_MAX)
}

/// An emoji icon above the title (a symbol of the apps' icon set has no
/// text to show).
fn icon(icon: Option<&PageIcon>) -> String {
    match icon {
        Some(PageIcon::Emoji(emoji)) => {
            format!("<div class=\"page-icon\">{}</div>\n", escape(emoji))
        }
        _ => String::new(),
    }
}

/// An emoji icon as text, escaped; empty for no icon or a symbol.
pub(super) fn icon_text(icon: Option<&PageIcon>) -> String {
    match icon {
        Some(PageIcon::Emoji(emoji)) => escape(emoji),
        _ => String::new(),
    }
}

/// An emoji icon and a space, to write before a title.
pub(super) fn icon_prefix(icon: Option<&PageIcon>) -> String {
    match icon {
        Some(PageIcon::Emoji(emoji)) => format!("{} ", escape(emoji)),
        _ => String::new(),
    }
}

/// A link to `document` with its icon, as a sub-page block shows it, or
/// its title alone when it isn't exported.
pub(super) fn page_link(workspace: &Workspace, links: &FileLinks, document: DocumentId) -> String {
    let icon = workspace
        .info(document)
        .map(|info| icon_text(info.icon.as_ref()))
        .unwrap_or_default();
    let icon = if icon.is_empty() {
        String::new()
    } else {
        format!("<span class=\"doc-icon\">{icon}</span>")
    };
    let (title, link) = links.document(document);
    match link {
        Some(link) => format!(
            "<a href=\"{}\">{icon}{}</a>",
            escape(link),
            escape(shown_title(title))
        ),
        None => format!("{icon}{}", escape(shown_title(title))),
    }
}

/// The values of a row of `database`, under its title: each property's
/// name, then its value as the app draws it.
fn properties_list(database: &Database, values: &PagePropertiesValues) -> String {
    let source = database.source();
    let mut rows = String::new();
    for property in source.properties().iter().skip(1) {
        if !is_exported(property) {
            continue;
        }
        let value = source.visible_value(values, property.id);
        rows.push_str(&format!(
            "<dt>{}</dt><dd>{}</dd>\n",
            escape(&property.name),
            value_html(property, value)
        ));
    }
    if rows.is_empty() {
        String::new()
    } else {
        format!("<dl class=\"properties\">\n{rows}</dl>\n")
    }
}

/// The rows of a simple table, its heading in `<th>` cells.
pub(super) fn text_table_rows(table: &TextTable) -> String {
    let mut html = String::new();
    for (index, row) in table.rows().iter().enumerate() {
        let cell = if index == 0 && table.has_header {
            "th"
        } else {
            "td"
        };
        html.push_str("<tr>");
        for content in row {
            let content = escape(content).replace('\n', "<br>");
            html.push_str(&format!("<{cell}>{content}</{cell}>"));
        }
        html.push_str("</tr>\n");
    }
    html
}

/// A block's text as HTML: escaped, its styles as elements, its objects
/// (mentions, equations, dates) in place, line breaks as `<br>`.
pub(super) fn inline_text(block: &Block, links: &FileLinks) -> String {
    let styled = styled_text_with(&block.text, &block.marks, &style_elements, &escape);
    let mut objects = block.marks.iter().filter_map(|mark| match &mark.style {
        TextStyle::Mention { page } => Some(match links.document(*page) {
            (title, Some(link)) => format!(
                "<a class=\"mention\" href=\"{}\">{}</a>",
                escape(link),
                escape(shown_title(title))
            ),
            (title, None) => format!("@{}", escape(title)),
        }),
        TextStyle::Equation { latex } => Some(format!(
            "<code class=\"inline-equation\">{}</code>",
            escape(latex)
        )),
        TextStyle::Scene { whiteboard, scene } => {
            let (title, link) = links.scene(*whiteboard, *scene);
            Some(match link {
                Some(link) => format!(
                    "<a class=\"mention\" href=\"{}\">{}</a>",
                    escape(link),
                    escape(&title)
                ),
                None => escape(&title),
            })
        }
        TextStyle::Date { date } => Some(format!(
            "<time datetime=\"{}\">{}</time>",
            date.start.to_string().replace(' ', "T"),
            escape(&date.to_string())
        )),
        _ => None,
    });
    styled
        .chars()
        .map(|character| match character {
            INLINE_OBJECT_CHARACTER => objects.next().unwrap_or_default(),
            '\n' => "<br>".to_string(),
            other => other.to_string(),
        })
        .collect()
}

/// The elements a style opens and closes; `None` for the objects, written
/// by [`inline_text`].
fn style_elements(style: &TextStyle) -> Option<(String, String)> {
    let element = |name: &str| Some((format!("<{name}>"), format!("</{name}>")));
    match style {
        TextStyle::Bold => element("strong"),
        TextStyle::Italic => element("em"),
        TextStyle::Strikethrough => element("s"),
        TextStyle::Underline => element("u"),
        TextStyle::Code => element("code"),
        // Only web and mail addresses become links: nothing runs a script.
        TextStyle::Link { url } if is_openable_address(url) => {
            Some((format!("<a href=\"{}\">", escape(url)), "</a>".to_string()))
        }
        TextStyle::Link { .. }
        | TextStyle::Mention { .. }
        | TextStyle::Equation { .. }
        | TextStyle::Date { .. }
        | TextStyle::Scene { .. } => None,
    }
}

/// A link to `document`, or its title alone when it isn't exported.
pub(super) fn document_link(links: &FileLinks, document: DocumentId) -> String {
    let (title, link) = links.document(document);
    match link {
        Some(link) => format!(
            "<a href=\"{}\">{}</a>",
            escape(link),
            escape(shown_title(title))
        ),
        None => escape(shown_title(title)),
    }
}

/// "Untitled" for an empty title, as the apps show it.
pub(super) fn shown_title(title: &str) -> &str {
    if title.trim().is_empty() {
        "Untitled"
    } else {
        title
    }
}

/// `12 KB`, `3.4 MB`: a file's size for a reader.
pub(super) fn file_size(size: u64) -> String {
    const KILOBYTE: f64 = 1000.0;
    let bytes = size as f64;
    if bytes < KILOBYTE {
        format!("{size} bytes")
    } else if bytes < KILOBYTE * KILOBYTE {
        format!("{:.0} KB", bytes / KILOBYTE)
    } else {
        format!("{:.1} MB", bytes / KILOBYTE / KILOBYTE)
    }
}

/// Text made safe inside HTML elements and attribute values.
pub(super) fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            other => escaped.push(other),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_escaped() {
        assert_eq!(
            escape("<b>\"Tom & Jerry's\"</b>"),
            "&lt;b&gt;&quot;Tom &amp; Jerry&#39;s&quot;&lt;/b&gt;"
        );
    }

    #[test]
    fn sizes_read_like_the_app() {
        assert_eq!(file_size(512), "512 bytes");
        assert_eq!(file_size(12_400), "12 KB");
        assert_eq!(file_size(3_400_000), "3.4 MB");
    }

    #[test]
    fn only_web_and_mail_links_become_links() {
        assert!(
            style_elements(&TextStyle::Link {
                url: "https://example.org".to_string()
            })
            .is_some()
        );
        assert!(
            style_elements(&TextStyle::Link {
                url: "javascript:alert(1)".to_string()
            })
            .is_none()
        );
    }
}
