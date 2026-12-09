//! The files of an HTML export: one web page per document, an
//! `index.html` listing them all, and a shared `style.css`.
//!
//! The pages are static: no script, nothing fetched from the network, so
//! the folder reads in any browser, offline, years from now. Each block is
//! one element, its depth a CSS variable (`--depth`) that indents it.
//! Equations keep their LaTeX source (drawing formulas needs the app's
//! renderer).

use crate::block::{Block, BlockKind, INLINE_OBJECT_CHARACTER, TextStyle};
use crate::database::{Database, PagePropertiesValues};
use crate::ids::DocumentId;
use crate::markdown::styled_text_with;
use crate::page::{PageCover, PageIcon, is_openable_address};
use crate::whiteboard::Whiteboard;
use crate::workspace::Workspace;

use super::markdown_files::view_table;
use super::plan::ExportPlan;
use super::values::{ValueStyle, is_exported, value_text};
use super::{DocumentContent, FileLinks};

/// The style sheet every page of an HTML export uses.
pub(super) const STYLE_SHEET: &str = r#"/* Atelier export */
:root { color-scheme: light; --text: #2b2a27; --muted: #77756f; --line: #e6e3dc; --paper: #fdfcf9; --accent: #3b6fd8; }
* { box-sizing: border-box; }
body { margin: 0; background: var(--paper); color: var(--text); font: 16px/1.6 -apple-system, BlinkMacSystemFont, "Inter", "Segoe UI", sans-serif; }
nav.breadcrumbs { padding: 12px 24px; font-size: 14px; color: var(--muted); }
nav.breadcrumbs a { color: var(--muted); text-decoration: none; }
main { max-width: 760px; margin: 0 auto; padding: 24px 24px 96px; }
.cover { width: 100%; max-height: 280px; object-fit: contain; display: block; margin-bottom: 24px; }
.icon { font-size: 48px; line-height: 1; }
h1.title { font-size: 36px; line-height: 1.2; margin: 8px 0 16px; }
.block { margin: 4px 0 4px calc(var(--depth, 0) * 24px); }
h2, h3, h4, h5 { line-height: 1.3; margin-top: 24px; }
.bulleted::before { content: "•"; display: inline-block; width: 20px; color: var(--muted); }
.toggle::before { content: "▸"; display: inline-block; width: 20px; color: var(--muted); }
.numbered .marker { display: inline-block; min-width: 20px; color: var(--muted); }
.todo input { margin-right: 8px; }
.todo.checked .text { text-decoration: line-through; color: var(--muted); }
blockquote { border-left: 3px solid var(--text); padding-left: 14px; }
.callout { background: #f1efe9; border-radius: 6px; padding: 12px 16px; }
pre { background: #f4f2ed; border-radius: 6px; padding: 12px 16px; overflow-x: auto; }
code { font-family: "Lilex", ui-monospace, Menlo, monospace; font-size: 0.9em; }
.equation { text-align: center; color: var(--muted); }
figure { margin: 12px 0; }
figure img { max-width: 100%; }
a { color: var(--accent); }
.mention, .sub-page a, .database-view a { font-weight: 500; }
.file .size { color: var(--muted); font-size: 14px; margin-left: 8px; }
table { border-collapse: collapse; width: 100%; margin: 16px 0; font-size: 15px; }
th, td { border: 1px solid var(--line); padding: 6px 10px; text-align: left; vertical-align: top; }
th { color: var(--muted); font-weight: 500; }
table.properties th { width: 30%; border: none; padding-left: 0; }
table.properties td { border: none; }
.board { position: relative; overflow: auto; border: 1px solid var(--line); border-radius: 8px; background: #faf9f5; }
.card { position: absolute; width: 220px; padding: 12px; border: 1px solid var(--line); border-radius: 8px; background: white; box-shadow: 0 1px 3px rgba(0,0,0,.06); }
ul.tree { list-style: none; padding-left: 0; }
ul.tree li { margin: 4px 0 4px calc(var(--depth, 0) * 24px); }
"#;

/// The height of a card on an exported whiteboard, in pixels: the board
/// leaves room for the lowest one.
const CARD_HEIGHT: f32 = 80.0;

/// The page of a document.
pub(super) fn document(
    workspace: &mut Workspace,
    plan: &ExportPlan,
    file: &str,
    content: &DocumentContent,
    links: &FileLinks,
) -> String {
    let document = plan
        .documents
        .iter()
        .find(|planned| format!("{}.html", planned.stem) == file);
    let title = document.map_or("", |planned| planned.title.as_str());
    let mut body = String::new();
    body.push_str(&breadcrumbs(
        plan,
        document.map(|planned| planned.id),
        workspace,
        links,
    ));
    body.push_str("<main>\n");
    match content {
        DocumentContent::Page { page, database } => {
            if let Some(PageCover::Image { image, .. }) = &page.cover
                && let Some(link) = links.attachment(*image)
            {
                body.push_str(&format!(
                    "<img class=\"cover\" src=\"{}\" alt=\"\">\n",
                    escape(link)
                ));
            }
            body.push_str(&icon(page.icon.as_ref()));
            let mut blocks = page.blocks.iter();
            if let Some(title_block) = blocks.next() {
                body.push_str(&format!(
                    "<h1 class=\"title\">{}</h1>\n",
                    inline_text(title_block, links)
                ));
            }
            if let Some(database) = database {
                body.push_str(&properties_table(database, &page.properties));
            }
            body.push_str(&blocks_html(&page.blocks[1..], links));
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
            body.push_str(&database_table(workspace, plan, *id, database, links));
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

/// The page listing every document of the export, as a tree.
pub(super) fn index_page(plan: &ExportPlan) -> String {
    let mut body =
        String::from("<main>\n<h1 class=\"title\">Atelier export</h1>\n<ul class=\"tree\">\n");
    for document in &plan.documents {
        let icon = match &document.icon {
            Some(PageIcon::Emoji(emoji)) => format!("{} ", escape(emoji)),
            _ => String::new(),
        };
        body.push_str(&format!(
            "<li style=\"--depth: {}\">{icon}<a href=\"{}\">{}</a></li>\n",
            document.depth,
            escape(&super::plan::relative_link(
                "index.html",
                &format!("{}.html", document.stem)
            )),
            escape(shown_title(&document.title))
        ));
    }
    body.push_str("</ul>\n</main>\n");
    web_page("Atelier export", "style.css", &body)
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

/// The way back up: the index, then the exported documents holding this
/// one.
fn breadcrumbs(
    plan: &ExportPlan,
    document: Option<DocumentId>,
    workspace: &Workspace,
    links: &FileLinks,
) -> String {
    let mut parts = vec![format!(
        "<a href=\"{}\">Index</a>",
        escape(&links.to_root_path("index.html"))
    )];
    if let Some(document) = document {
        for ancestor in workspace.ancestors(document) {
            if let Some(planned) = plan.document(ancestor) {
                parts.push(format!(
                    "<a href=\"{}\">{}</a>",
                    escape(&links.to_stem(&planned.stem)),
                    escape(shown_title(&planned.title))
                ));
            }
        }
    }
    format!("<nav class=\"breadcrumbs\">{}</nav>\n", parts.join(" › "))
}

/// An emoji icon above the title (a symbol of the apps' icon set has no
/// text to show).
fn icon(icon: Option<&PageIcon>) -> String {
    match icon {
        Some(PageIcon::Emoji(emoji)) => format!("<div class=\"icon\">{}</div>\n", escape(emoji)),
        _ => String::new(),
    }
}

/// The values of a row of `database`, under its title.
fn properties_table(database: &Database, values: &PagePropertiesValues) -> String {
    let source = database.source();
    let mut rows = String::new();
    for property in source.properties().iter().skip(1) {
        if !is_exported(property) {
            continue;
        }
        let value = source.visible_value(values, property.id);
        rows.push_str(&format!(
            "<tr><th>{}</th><td>{}</td></tr>\n",
            escape(&property.name),
            escape(&value_text(property, value, ValueStyle::Reading))
        ));
    }
    if rows.is_empty() {
        String::new()
    } else {
        format!("<table class=\"properties\">\n{rows}</table>\n")
    }
}

/// A database's first view as a table, and a link to its CSV file.
fn database_table(
    workspace: &Workspace,
    plan: &ExportPlan,
    database_id: DocumentId,
    database: &Database,
    links: &FileLinks,
) -> String {
    let table = view_table(workspace, database_id, database);
    let mut html = String::from("<table>\n<tr>");
    for name in &table.header {
        html.push_str(&format!("<th>{}</th>", escape(name)));
    }
    html.push_str("</tr>\n");
    for (row, cells) in &table.rows {
        html.push_str(&format!("<tr><td>{}</td>", document_link(links, *row)));
        for cell in cells {
            html.push_str(&format!("<td>{}</td>", escape(cell).replace('\n', "<br>")));
        }
        html.push_str("</tr>\n");
    }
    html.push_str("</table>\n");
    if let Some(planned) = plan.document(database_id) {
        html.push_str(&format!(
            "<p><a href=\"{}\">All rows and properties (CSV)</a></p>\n",
            escape(&links.csv(&planned.stem))
        ));
    }
    html
}

/// A whiteboard's cards where they are on the canvas, each a link to its
/// document.
fn board(whiteboard: &Whiteboard, links: &FileLinks) -> String {
    let positions: Vec<_> = whiteboard
        .cards
        .iter()
        .filter(|card| card.position.is_finite())
        .collect();
    if positions.is_empty() {
        return String::new();
    }
    let left = positions
        .iter()
        .map(|card| card.position.x)
        .fold(f32::MAX, f32::min);
    let top = positions
        .iter()
        .map(|card| card.position.y)
        .fold(f32::MAX, f32::min);
    let bottom = positions
        .iter()
        .map(|card| card.position.y)
        .fold(f32::MIN, f32::max);
    let mut html = format!(
        "<div class=\"board\" style=\"height: {}px\">\n",
        (bottom - top + CARD_HEIGHT + 32.0).round()
    );
    for card in positions {
        if let Some(document) = card.document() {
            html.push_str(&format!(
                "<div class=\"card\" style=\"left: {}px; top: {}px\">{}</div>\n",
                (card.position.x - left + 16.0).round(),
                (card.position.y - top + 16.0).round(),
                document_link(links, document)
            ));
        }
    }
    html.push_str("</div>\n");
    html
}

/// The blocks of a page, one element each.
fn blocks_html(blocks: &[Block], links: &FileLinks) -> String {
    let mut html = String::new();
    // The number of the next numbered item at each depth, as in the app.
    let mut next_numbers: Vec<usize> = Vec::new();
    for block in blocks {
        let depth = block.depth;
        next_numbers.truncate(depth + 1);
        next_numbers.resize(depth + 1, 1);
        let number = if block.kind == BlockKind::Numbered {
            let number = next_numbers[depth];
            next_numbers[depth] += 1;
            number
        } else {
            next_numbers[depth] = 1;
            0
        };
        let style = format!(" style=\"--depth: {depth}\"");
        let text = inline_text(block, links);
        let element = match block.kind {
            BlockKind::Title | BlockKind::Heading1 | BlockKind::ToggleHeading1 { .. } => {
                format!("<h2 class=\"block\"{style}>{text}</h2>")
            }
            BlockKind::Heading2 | BlockKind::ToggleHeading2 { .. } => {
                format!("<h3 class=\"block\"{style}>{text}</h3>")
            }
            BlockKind::Heading3 | BlockKind::ToggleHeading3 { .. } => {
                format!("<h4 class=\"block\"{style}>{text}</h4>")
            }
            BlockKind::Heading4 | BlockKind::ToggleHeading4 { .. } => {
                format!("<h5 class=\"block\"{style}>{text}</h5>")
            }
            BlockKind::Paragraph => format!("<p class=\"block\"{style}>{text}</p>"),
            BlockKind::Bulleted => format!("<p class=\"block bulleted\"{style}>{text}</p>"),
            BlockKind::Toggle { .. } => format!("<p class=\"block toggle\"{style}>{text}</p>"),
            BlockKind::Numbered => format!(
                "<p class=\"block numbered\"{style}><span class=\"marker\">{number}.</span> {text}</p>"
            ),
            BlockKind::Todo { checked } => format!(
                "<p class=\"block todo{}\"{style}><input type=\"checkbox\" disabled{}><span class=\"text\">{text}</span></p>",
                if checked { " checked" } else { "" },
                if checked { " checked" } else { "" }
            ),
            BlockKind::Quote => format!("<blockquote class=\"block\"{style}>{text}</blockquote>"),
            BlockKind::Callout => format!("<div class=\"block callout\"{style}>{text}</div>"),
            BlockKind::Divider => format!("<hr class=\"block\"{style}>"),
            BlockKind::Code => format!(
                "<pre class=\"block\"{style}><code>{}</code></pre>",
                escape(&block.text)
            ),
            BlockKind::Equation => format!(
                "<div class=\"block equation\"{style}><code>{}</code></div>",
                escape(&block.text).replace('\n', "<br>")
            ),
            BlockKind::Page { page } => format!(
                "<p class=\"block sub-page\"{style}>{}</p>",
                document_link(links, page)
            ),
            BlockKind::DatabaseView { database } => format!(
                "<p class=\"block database-view\"{style}>{}</p>",
                document_link(links, database)
            ),
            BlockKind::Image { image } => match links.attachment(image) {
                Some(link) => format!(
                    "<figure class=\"block\"{style}><img src=\"{}\" alt=\"\"></figure>",
                    escape(link)
                ),
                None => continue,
            },
            BlockKind::File { file, size } => match links.attachment(file) {
                Some(link) => format!(
                    "<p class=\"block file\"{style}><a href=\"{}\">📎 {}</a><span class=\"size\">{}</span></p>",
                    escape(link),
                    escape(&block.text),
                    file_size(size)
                ),
                None => format!(
                    "<p class=\"block file\"{style}>📎 {}</p>",
                    escape(&block.text)
                ),
            },
        };
        html.push_str(&element);
        html.push('\n');
    }
    html
}

/// A block's text as HTML: escaped, its styles as elements, its objects
/// (mentions, equations, dates) in place, line breaks as `<br>`.
fn inline_text(block: &Block, links: &FileLinks) -> String {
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
        TextStyle::Equation { latex } => {
            Some(format!("<code class=\"equation\">{}</code>", escape(latex)))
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
        | TextStyle::Date { .. } => None,
    }
}

/// A link to `document`, or its title alone when it isn't exported.
fn document_link(links: &FileLinks, document: DocumentId) -> String {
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
fn shown_title(title: &str) -> &str {
    if title.trim().is_empty() {
        "Untitled"
    } else {
        title
    }
}

/// `12 KB`, `3.4 MB`: a file's size for a reader.
fn file_size(size: u64) -> String {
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
