//! Blocks as Markdown, and back: what other apps get when blocks are copied
//! from Atelier, and how text pasted from elsewhere (a `.md` file, a chat,
//! a web page) becomes blocks.
//!
//! One block is one line. Nesting is written with two spaces per level, and
//! read back from any indentation (spaces or tabs). The types:
//!
//! | Block | Markdown |
//! |---|---|
//! | Text | `text` |
//! | Headings 1 to 4 | `# text` to `#### text` (`#####` and `######` are read as heading 4) |
//! | Toggle headings 1 to 4 | written as headings; read back as headings |
//! | Bulleted list | `- text` (`*` and `+` are read too) |
//! | Numbered list | `1. text` (numbered in order; `1)` is read too) |
//! | To-do | `- [ ] text`, `- [x] text` |
//! | Quote | `> text` |
//! | Divider | `---` (`***` and `___` are read too) |
//! | Table | `\| a \| b \|` lines, the second one `\|---\|---\|`; a table without a heading has an empty one |
//! | Code | lines between two ```` ``` ```` fences (a language after the first one is ignored for now) |
//!
//! Markdown has no toggle nor callout: a toggle is written as a bulleted
//! item (its children indented under it) and a callout as a quote. Copying
//! inside Atelier loses nothing: the clipboard also carries the blocks
//! themselves (see the `clipboard` module). Page blocks are left out: a
//! sub-page has one place.
//!
//! The cells of a table are plain text: a `|` is escaped and a line break
//! is written `<br>`. Styles read in a cell are left out, the address of a
//! link kept after its text.
//!
//! Text styles are written inline (ADR 0013): `**bold**`, `*italic*`,
//! `~~struck~~`, `` `code` ``, `[link](https://…)`, and read back the same
//! way (`_italic_` too). A marker only opens before text and only closes
//! after text, as in Markdown, so `2 * 3 * 4` stays as typed.
//!
//! Two limits, which copying inside Atelier doesn't have (the clipboard also
//! carries the blocks): Markdown has no underline, so it is left out; and
//! styles that cross without nesting (bold on "abc", italic on "bcd") are
//! written nested but may not be read back exactly.
//!
//! A mention of a page is written as `@` and the page's title
//! ([`blocks_to_markdown_with_titles`]), and a date in ISO form
//! (`2026-12-25`, ADR 0014); Markdown read back has no mentions and no
//! dates, only that text.

use crate::block::{Block, BlockKind, INLINE_OBJECT_CHARACTER, TextMark, TextStyle};
use crate::ids::{DocumentId, SceneId};
use crate::internal_link::is_internal_address;
use crate::page::Page;
use crate::text_table::TextTable;

/// Writes blocks as Markdown, one line per block. The shallowest blocks
/// are not indented.
///
/// ```
/// use atelier_core::{Block, BlockKind, blocks_to_markdown};
///
/// let blocks = [
///     Block::new(BlockKind::Heading2, "Trip"),
///     Block::new(BlockKind::Bulleted, "Kyoto"),
///     Block::new(BlockKind::Todo { checked: true }, "temples").at_depth(1),
/// ];
/// assert_eq!(blocks_to_markdown(&blocks), "## Trip\n- Kyoto\n  - [x] temples");
/// ```
pub fn blocks_to_markdown(blocks: &[Block]) -> String {
    blocks_to_markdown_with_titles(blocks, &|_| "page".to_string())
}

/// Writes blocks as Markdown, like [`blocks_to_markdown`], with each
/// mention written as `@` and the title `title_of` gives for its page.
pub fn blocks_to_markdown_with_titles(
    blocks: &[Block],
    title_of: &dyn Fn(DocumentId) -> String,
) -> String {
    blocks_to_markdown_with(blocks, &ClipboardLinks { title_of })
}

/// What a block that shows another thing (a sub-page, a database, an
/// image, a file) becomes in Markdown.
pub(crate) enum ObjectLine {
    /// Left out.
    LeftOut,
    /// Written like text: its own text, if any, without a marker.
    AsText,
    /// This line (without indentation).
    Line(String),
}

/// How the Markdown writer writes what points elsewhere: mentions, and the
/// blocks showing a sub-page, a database, an image or a file. The
/// clipboard writes titles only; an export writes links to its files.
pub(crate) trait MarkdownLinks {
    /// A mention of `page`, in the text.
    fn mention(&self, page: DocumentId) -> String;
    /// A scene of `whiteboard`, in the text: by default, a mention of the
    /// board.
    fn scene(&self, whiteboard: DocumentId, _scene: SceneId) -> String {
        self.mention(whiteboard)
    }
    /// The line of a block showing something else.
    fn object_line(&self, block: &Block) -> ObjectLine;
    /// What a line break inside a block's text (Shift+Enter) becomes.
    fn line_break(&self) -> &str {
        "\n"
    }
    /// Whether blocks are separated by an empty line (but list items
    /// following each other), so a Markdown reader shows each paragraph
    /// on its own instead of joining them.
    fn separates_blocks(&self) -> bool {
        false
    }
    /// The start of a callout's first line, after its `> `, if callouts are
    /// written as such (`[!note]`: what some apps draw as a boxed note): its
    /// first line of text follows it as the title, the other lines below.
    /// `None` writes a callout as a plain quote.
    fn callout_header(&self) -> Option<&str> {
        None
    }
}

/// The clipboard's way: a mention is `@` and a title, a sub-page has one
/// place (left out), and line breaks stay.
struct ClipboardLinks<'titles> {
    title_of: &'titles dyn Fn(DocumentId) -> String,
}

impl MarkdownLinks for ClipboardLinks<'_> {
    fn mention(&self, page: DocumentId) -> String {
        format!("@{}", (self.title_of)(page))
    }

    fn object_line(&self, block: &Block) -> ObjectLine {
        if block.kind.linked_page().is_some() {
            ObjectLine::LeftOut
        } else {
            ObjectLine::AsText
        }
    }

    fn line_break(&self) -> &str {
        "\n"
    }
}

/// Writes blocks as Markdown, like [`blocks_to_markdown`], with `links`
/// deciding what mentions and the blocks showing other things become.
pub(crate) fn blocks_to_markdown_with(blocks: &[Block], links: &dyn MarkdownLinks) -> String {
    let shallowest = blocks.iter().map(|block| block.depth).min().unwrap_or(0);
    // The number of the next numbered item at each depth: a numbered list
    // restarts after anything else at its depth.
    let mut next_numbers: Vec<usize> = Vec::new();
    let mut lines = Vec::with_capacity(blocks.len());
    // Where each written block's lines start, and whether it is a list
    // item.
    let mut block_starts: Vec<(usize, bool)> = Vec::with_capacity(blocks.len());
    let mut follows_table = false;
    for block in blocks {
        // Only an empty line ends a table: two of them would be read as one.
        if std::mem::replace(&mut follows_table, block.table.is_some()) && !links.separates_blocks()
        {
            lines.push(String::new());
        }
        let depth = block.depth - shallowest;
        let is_list_item = matches!(
            block.kind,
            BlockKind::Bulleted
                | BlockKind::Numbered
                | BlockKind::Todo { .. }
                | BlockKind::Toggle { .. }
        );
        let shows_object = matches!(
            block.kind,
            BlockKind::Page { .. }
                | BlockKind::DatabaseView { .. }
                | BlockKind::Image { .. }
                | BlockKind::LinkedImage { .. }
                | BlockKind::File { .. }
                | BlockKind::WhiteboardEmbed { .. }
        );
        if shows_object {
            match links.object_line(block) {
                ObjectLine::LeftOut => continue,
                ObjectLine::AsText => {}
                ObjectLine::Line(line) => {
                    next_numbers.truncate(depth + 1);
                    next_numbers.resize(depth + 1, 1);
                    next_numbers[depth] = 1;
                    block_starts.push((lines.len(), false));
                    lines.push(format!("{}{line}", "  ".repeat(depth)));
                    continue;
                }
            }
        }
        next_numbers.truncate(depth + 1);
        next_numbers.resize(depth + 1, 1);
        let indentation = "  ".repeat(depth);
        block_starts.push((lines.len(), is_list_item));
        if let Some(table) = &block.table {
            next_numbers[depth] = 1;
            lines.extend(
                table_lines(table)
                    .into_iter()
                    .map(|line| format!("{indentation}{line}")),
            );
            continue;
        }
        if block.kind == BlockKind::Equation {
            next_numbers[depth] = 1;
            lines.push(format!("{indentation}$$"));
            lines.extend(
                block
                    .text
                    .split('\n')
                    .map(|line| format!("{indentation}{line}")),
            );
            lines.push(format!("{indentation}$$"));
            continue;
        }
        if block.kind == BlockKind::Code {
            next_numbers[depth] = 1;
            lines.push(format!("{indentation}```"));
            lines.extend(
                block
                    .text
                    .split('\n')
                    .map(|line| format!("{indentation}{line}")),
            );
            lines.push(format!("{indentation}```"));
            continue;
        }
        if block.kind == BlockKind::Callout
            && let Some(header) = links.callout_header()
        {
            next_numbers[depth] = 1;
            let text =
                with_inline_objects(&styled_text(&block.text, &block.marks), &block.marks, links);
            // The first line is the callout's title, the others its body.
            let mut text_lines = text.split('\n');
            let title = text_lines.next().unwrap_or_default();
            lines.push(
                format!("{indentation}> {header} {title}")
                    .trim_end()
                    .to_string(),
            );
            lines.extend(text_lines.map(|line| format!("{indentation}> {line}")));
            continue;
        }
        let marker = match block.kind {
            // A toggle heading is written as a heading: Markdown can't fold.
            BlockKind::Title
            | BlockKind::Heading1
            | BlockKind::ToggleHeading1 { .. }
            | BlockKind::Heading2
            | BlockKind::ToggleHeading2 { .. }
            | BlockKind::Heading3
            | BlockKind::ToggleHeading3 { .. }
            | BlockKind::Heading4
            | BlockKind::ToggleHeading4 { .. } => {
                let level = block.kind.heading_level().unwrap_or(1);
                format!("{} ", "#".repeat(usize::from(level)))
            }
            BlockKind::Bulleted | BlockKind::Toggle { .. } => "- ".to_string(),
            BlockKind::Numbered => {
                let number = next_numbers[depth];
                next_numbers[depth] += 1;
                format!("{number}. ")
            }
            BlockKind::Todo { checked: false } => "- [ ] ".to_string(),
            BlockKind::Todo { checked: true } => "- [x] ".to_string(),
            BlockKind::Quote | BlockKind::Callout => "> ".to_string(),
            BlockKind::Divider => "---".to_string(),
            BlockKind::Paragraph
            | BlockKind::Page { .. }
            | BlockKind::DatabaseView { .. }
            | BlockKind::Image { .. }
            | BlockKind::LinkedImage { .. }
            | BlockKind::File { .. }
            | BlockKind::Equation
            | BlockKind::Table
            | BlockKind::WhiteboardEmbed { .. }
            | BlockKind::Url
            | BlockKind::Code => String::new(),
        };
        if block.kind != BlockKind::Numbered {
            next_numbers[depth] = 1;
        }
        let text =
            with_inline_objects(&styled_text(&block.text, &block.marks), &block.marks, links)
                .replace('\n', links.line_break());
        lines.push(format!("{indentation}{marker}{text}"));
    }
    if !links.separates_blocks() {
        return lines.join("\n");
    }
    let mut written = String::new();
    for (position, &(start, is_list_item)) in block_starts.iter().enumerate() {
        let end = block_starts
            .get(position + 1)
            .map_or(lines.len(), |&(next_start, _)| next_start);
        if position > 0 {
            let follows_list_item = block_starts[position - 1].1;
            written.push_str(if follows_list_item && is_list_item {
                "\n"
            } else {
                "\n\n"
            });
        }
        written.push_str(&lines[start..end].join("\n"));
    }
    written
}

/// Reads Markdown (or any text) as blocks, one block per non-empty line,
/// the way pasted text becomes blocks. Indentation nests the lines, and the
/// depths are then brought within what the tree allows (a line can't be
/// the child of a divider, for example).
///
/// ```
/// use atelier_core::{BlockKind, blocks_from_markdown};
///
/// let blocks = blocks_from_markdown("# Trip\n\n- Kyoto\n    1. temples");
/// let kinds: Vec<BlockKind> = blocks.iter().map(|block| block.kind).collect();
/// assert_eq!(kinds, [BlockKind::Heading1, BlockKind::Bulleted, BlockKind::Numbered]);
/// assert_eq!(blocks[2].text, "temples");
/// assert_eq!(blocks[2].depth, 1);
/// ```
pub fn blocks_from_markdown(markdown: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    // The indentation (in columns) of each level above the current line.
    let mut indentation_levels: Vec<usize> = Vec::new();
    let mut lines = markdown.lines();
    while let Some(line) = lines.next() {
        let content = line.trim();
        if content.is_empty() {
            continue;
        }
        // Mention characters come only from mentions made in Atelier.
        let line = &line.replace(INLINE_OBJECT_CHARACTER, "");
        let content = line.trim();
        let indentation = indentation_width(line);
        while indentation_levels
            .last()
            .is_some_and(|&level| level >= indentation)
        {
            indentation_levels.pop();
        }
        let depth = indentation_levels.len();
        indentation_levels.push(indentation);
        if content.starts_with("```") {
            // Every line up to the closing fence, as typed (spaces kept,
            // empty lines too), without the fence's own indentation.
            let code_lines: Vec<&str> = lines
                .by_ref()
                .take_while(|code_line| code_line.trim() != "```")
                .map(|code_line| without_indentation(code_line, indentation))
                .collect();
            blocks.push(Block::new(BlockKind::Code, code_lines.join("\n")).at_depth(depth));
            continue;
        }
        // An equation on its own lines, up to the closing `$$` (a lone `$$`
        // without one stays text).
        if content == "$$" && lines.clone().any(|later| later.trim() == "$$") {
            let latex_lines: Vec<&str> = lines
                .by_ref()
                .take_while(|latex_line| latex_line.trim() != "$$")
                .map(|latex_line| without_indentation(latex_line, indentation))
                .collect();
            blocks.push(Block::new(BlockKind::Equation, latex_lines.join("\n")).at_depth(depth));
            continue;
        }
        if content.contains('|') && lines.clone().next().is_some_and(is_table_rule) {
            lines.next();
            let mut rows = vec![table_row_cells(content)];
            while let Some(row) = lines.clone().next().filter(|row| row.contains('|')) {
                rows.push(table_row_cells(&row.replace(INLINE_OBJECT_CHARACTER, "")));
                lines.next();
            }
            for row in &mut rows {
                for cell in row {
                    let (text, marks) = text_and_styles(cell);
                    *cell = plain_text_of_cell(&text, &marks, &|_| None);
                }
            }
            blocks.extend(
                tables_from_markdown_rows(rows)
                    .into_iter()
                    .map(|table| Block::of_table(table).at_depth(depth)),
            );
            continue;
        }
        let (kind, marked_text) = kind_and_text(content);
        let (text, marks) = if kind.holds_styles() {
            text_and_styles(&marked_text)
        } else {
            (marked_text, Vec::new())
        };
        blocks.push(Block::new(kind, text).at_depth(depth).with_marks(marks));
    }
    // A title in front lets the page rules repair the depths, then goes.
    let mut page = Page::from_blocks(
        std::iter::once(Block::new(BlockKind::Title, ""))
            .chain(blocks)
            .collect(),
    );
    page.normalize_depths();
    page.blocks.split_off(1)
}

/// A table's lines in Markdown. Markdown tables always have a heading: a
/// table without one gets an empty one.
pub(crate) fn table_lines(table: &TextTable) -> Vec<String> {
    let line = |cells: &[String]| {
        let cells: Vec<String> = cells.iter().map(|cell| table_cell(cell)).collect();
        format!("| {} |", cells.join(" | "))
    };
    let column_count = table.column_count();
    let mut rows = table.rows().iter();
    let heading = if table.has_header {
        rows.next().map(|cells| line(cells)).unwrap_or_default()
    } else {
        line(&vec![String::new(); column_count])
    };
    let mut lines = vec![heading, format!("|{}", " --- |".repeat(column_count))];
    lines.extend(rows.map(|cells| line(cells)));
    lines
}

/// A cell of a Markdown table: `|` escaped, line breaks as `<br>`.
pub(crate) fn table_cell(text: &str) -> String {
    text.replace('|', "\\|").replace('\n', "<br>")
}

/// The cells of a line of a Markdown table, what [`table_cell`] wrote put
/// back.
pub(crate) fn table_row_cells(line: &str) -> Vec<String> {
    /// Stands for an escaped `|` while the line is cut at the others.
    const ESCAPED_BAR: &str = "\u{1}";
    let line = line.trim().replace("\\|", ESCAPED_BAR);
    let line = line.strip_prefix('|').unwrap_or(&line);
    let line = line.strip_suffix('|').unwrap_or(line);
    line.split('|')
        .map(|cell| {
            cell.trim()
                .replace(ESCAPED_BAR, "|")
                .replace("<br/>", "\n")
                .replace("<br />", "\n")
                .replace("<br>", "\n")
        })
        .collect()
}

/// Whether a line separates the heading of a Markdown table from its rows
/// (`|---|:---:|`).
pub(crate) fn is_table_rule(line: &str) -> bool {
    line.contains('-')
        && line.contains('|')
        && line
            .chars()
            .all(|character| matches!(character, '|' | '-' | ':' | ' ' | '\t'))
}

/// The tables made of the rows of a Markdown table, its heading first: an
/// empty heading is how a table without one is written.
pub(crate) fn tables_from_markdown_rows(mut rows: Vec<Vec<String>>) -> Vec<TextTable> {
    let has_header = rows
        .first()
        .is_some_and(|heading| heading.iter().any(|cell| !cell.is_empty()));
    if !has_header && rows.len() > 1 {
        rows.remove(0);
    }
    TextTable::from_rows(rows, has_header)
}

/// A styled text as the plain text of a table's cell: its styles go, the
/// address of a web link follows its text, an equation becomes its source, a
/// date its ISO form and a mention the title `title_of` gives.
pub(crate) fn plain_text_of_cell(
    text: &str,
    marks: &[TextMark],
    title_of: &dyn Fn(DocumentId) -> Option<String>,
) -> String {
    let mut plain = text.to_string();
    // From the end, so the marks still to read don't move.
    let mut from_the_end: Vec<&TextMark> = marks.iter().collect();
    from_the_end.sort_by_key(|mark| {
        let end = std::cmp::Reverse(mark.range.end);
        (end, mark.style.is_inline_object())
    });
    for mark in from_the_end {
        if plain.get(mark.range.clone()).is_none() {
            continue;
        }
        match &mark.style {
            TextStyle::Link { url }
                if !is_internal_address(url) && text.get(mark.range.clone()) != Some(url) =>
            {
                plain.insert_str(mark.range.end, &format!(" ({url})"));
            }
            style if style.is_inline_object() => {
                let written = match style.mentioned_page() {
                    Some(document) => title_of(document),
                    None => style.text_without_object(),
                };
                plain.replace_range(mark.range.clone(), &written.unwrap_or_default());
            }
            _ => {}
        }
    }
    plain
}

/// The Markdown markers that open and close a style: `None` for underline
/// (Markdown has none).
fn style_markers(style: &TextStyle) -> Option<(String, String)> {
    let same = |marker: &str| Some((marker.to_string(), marker.to_string()));
    match style {
        TextStyle::Bold => same("**"),
        TextStyle::Italic => same("*"),
        TextStyle::Strikethrough => same("~~"),
        TextStyle::Code => same("`"),
        // An address inside Atelier leads nowhere outside: the text alone.
        TextStyle::Link { url } if is_internal_address(url) => None,
        TextStyle::Link { url } => Some(("[".to_string(), format!("]({url})"))),
        // Objects are written by `with_inline_objects`.
        TextStyle::Underline
        | TextStyle::Mention { .. }
        | TextStyle::Equation { .. }
        | TextStyle::Date { .. }
        | TextStyle::Scene { .. } => None,
    }
}

/// Replaces each object character of a line, in the order of the block's
/// objects: a mention by `@` and its page's title, an equation by its
/// source between dollars (`$x^2$`), a date in ISO form (`2026-12-25`).
fn with_inline_objects(line: &str, marks: &[TextMark], links: &dyn MarkdownLinks) -> String {
    let mut objects = marks.iter().filter_map(|mark| match &mark.style {
        TextStyle::Mention { page } => Some(links.mention(*page)),
        TextStyle::Equation { latex } => Some(format!("${latex}$")),
        TextStyle::Date { date } => Some(date.to_string()),
        TextStyle::Scene { whiteboard, scene } => Some(links.scene(*whiteboard, *scene)),
        _ => None,
    });
    line.chars()
        .map(|character| {
            if character == INLINE_OBJECT_CHARACTER {
                objects.next().unwrap_or_default()
            } else {
                character.to_string()
            }
        })
        .collect()
}

/// Reads inline equations (`$x^2$`) in a line: returns the line with an
/// object character in place of each, and their sources in order. As in
/// Pandoc, the opening `$` is followed by a non-space, the closing one
/// preceded by a non-space and not followed by a digit, so `$5 and $6`
/// stays text; `\$` is a dollar, and code spans are left alone.
fn text_and_equations(line: &str) -> (String, Vec<String>) {
    let mut text = String::with_capacity(line.len());
    let mut sources = Vec::new();
    let mut in_code = false;
    let mut position = 0;
    while position < line.len() {
        let rest = &line[position..];
        let character = rest.chars().next().unwrap_or_default();
        if character == '`' {
            in_code = !in_code;
        }
        let escaped = line[..position].ends_with('\\');
        let opens = character == '$'
            && !in_code
            && !escaped
            && rest[1..]
                .chars()
                .next()
                .is_some_and(|next| !next.is_whitespace() && next != '$');
        let closing = opens.then(|| closing_dollar(&rest[1..])).flatten();
        match closing {
            Some(source_length) => {
                sources.push(rest[1..1 + source_length].to_string());
                text.push(INLINE_OBJECT_CHARACTER);
                position += 1 + source_length + 1;
            }
            None => {
                text.push(character);
                position += character.len_utf8();
            }
        }
    }
    (text, sources)
}

/// The length of an equation's source in `after_opening` (what follows an
/// opening `$`), up to the first `$` that can close it.
fn closing_dollar(after_opening: &str) -> Option<usize> {
    after_opening
        .char_indices()
        .filter(|&(_, character)| character == '$')
        .map(|(index, _)| index)
        .find(|&index| {
            let before = after_opening[..index].chars().next_back();
            let after = after_opening[index + 1..].chars().next();
            index > 0
                && before.is_some_and(|character| !character.is_whitespace() && character != '\\')
                && !after.is_some_and(|character| character.is_ascii_digit())
        })
}

/// A block's text with its styles written as Markdown markers. Marks that
/// cross instead of nesting are closed and opened again around the
/// crossing, so the markers always nest.
fn styled_text(text: &str, marks: &[TextMark]) -> String {
    styled_text_with(text, marks, &style_markers, &|piece| piece.to_string())
}

/// A block's text with its styles written as the markers `markers` gives
/// (`None`: a style left out), and each piece of text between markers
/// passed through `escape`. Marks that cross instead of nesting are closed
/// and opened again around the crossing, so the markers always nest: what
/// both Markdown and HTML need.
pub(crate) fn styled_text_with(
    text: &str,
    marks: &[TextMark],
    markers: &dyn Fn(&TextStyle) -> Option<(String, String)>,
    escape: &dyn Fn(&str) -> String,
) -> String {
    // Each written mark with its opening and closing markers.
    let written: Vec<(&TextMark, String, String)> = marks
        .iter()
        .filter_map(|mark| markers(&mark.style).map(|(opening, closing)| (mark, opening, closing)))
        .collect();
    if written.is_empty() {
        return escape(text);
    }
    let mut boundaries: Vec<usize> = written
        .iter()
        .flat_map(|(mark, _, _)| [mark.range.start, mark.range.end])
        .chain([0, text.len()])
        .collect();
    boundaries.sort_unstable();
    boundaries.dedup();
    let mut result = String::with_capacity(text.len() + written.len() * 4);
    // The marks open at this point of the text (indexes into `written`),
    // outermost first.
    let mut open: Vec<usize> = Vec::new();
    for window in boundaries.windows(2) {
        let (from, to) = (window[0], window[1]);
        // The marks over this piece of text.
        let mut wanted: Vec<usize> = (0..written.len())
            .filter(|&index| {
                let range = &written[index].0.range;
                range.start <= from && to <= range.end
            })
            .collect();
        // Marks already open stay outermost (in their order), so they are
        // not closed for nothing; the new ones open inside, longest first.
        wanted.sort_by_key(|&index| {
            let open_position = open.iter().position(|&open_index| open_index == index);
            (
                open_position.unwrap_or(usize::MAX),
                std::cmp::Reverse(written[index].0.range.end),
            )
        });
        // Keep the open marks that are still wanted, in order; close the
        // rest (and anything opened after them).
        let kept = open
            .iter()
            .zip(&wanted)
            .take_while(|(open_index, wanted_index)| open_index == wanted_index)
            .count();
        for index in open.drain(kept..).rev() {
            result.push_str(&written[index].2);
        }
        for &index in &wanted[kept..] {
            result.push_str(&written[index].1);
            open.push(index);
        }
        result.push_str(&escape(&text[from..to]));
    }
    for index in open.drain(..).rev() {
        result.push_str(&written[index].2);
    }
    result
}

/// Reads Markdown links (`[text](https://…)`) in a line: returns the line
/// with only the text of each link, and a link mark over it. A bracket
/// without a valid address after it stays text.
fn text_and_links(line: &str) -> (String, Vec<TextMark>) {
    let mut text = String::with_capacity(line.len());
    let mut links = Vec::new();
    let mut rest = line;
    while let Some(opening) = rest.find('[') {
        let after_opening = &rest[opening + 1..];
        let link = after_opening.find("](").and_then(|middle| {
            let label = &after_opening[..middle];
            let after_middle = &after_opening[middle + 2..];
            let closing = after_middle.find(')')?;
            let url = &after_middle[..closing];
            let valid = !label.is_empty() && !url.is_empty() && !url.contains(char::is_whitespace);
            valid.then(|| (label, url, opening + 1 + middle + 2 + closing + 1))
        });
        match link {
            Some((label, url, link_length)) => {
                text.push_str(&rest[..opening]);
                let start = text.len();
                text.push_str(label);
                links.push(TextMark::new(
                    start..text.len(),
                    TextStyle::Link {
                        url: url.to_string(),
                    },
                ));
                rest = &rest[link_length..];
            }
            None => {
                text.push_str(&rest[..=opening]);
                rest = &rest[opening + 1..];
            }
        }
    }
    text.push_str(rest);
    (text, links)
}

/// A marker that may open or close a style in Markdown text.
struct MarkerToken {
    /// Where it is in the Markdown text, in bytes.
    range: std::ops::Range<usize>,
    style: TextStyle,
    can_open: bool,
    can_close: bool,
}

/// Reads Markdown style markers in a line of text: returns the text
/// without the markers that pair up, and the styles they make. Markers
/// that don't pair up stay in the text.
fn text_and_styles(line: &str) -> (String, Vec<TextMark>) {
    // Equations first: their sources hold `_` and `*` that aren't styles.
    let (without_equations, equation_sources) = text_and_equations(line);
    // Links next: their text may hold style markers, read last.
    let (without_links, links) = text_and_links(&without_equations);
    let markdown = without_links.as_str();
    let tokens = marker_tokens(markdown);
    // Pairs of tokens (opening, closing) that make a style.
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    let mut openers: Vec<usize> = Vec::new();
    for (token_index, token) in tokens.iter().enumerate() {
        let matching_opener = openers
            .iter()
            .rposition(|&opener| tokens[opener].style == token.style);
        match matching_opener {
            Some(position) if token.can_close => {
                pairs.push((openers[position], token_index));
                // Openers between the two never close: they stay text.
                openers.truncate(position);
            }
            _ if token.can_open => openers.push(token_index),
            _ => {}
        }
    }
    let mut removed: Vec<&std::ops::Range<usize>> = pairs
        .iter()
        .flat_map(|&(opener, closer)| [&tokens[opener].range, &tokens[closer].range])
        .collect();
    removed.sort_by_key(|range| range.start);
    // Where a byte of the Markdown text lands in the text without markers.
    let output_offset = |position: usize| {
        position
            - removed
                .iter()
                .filter(|range| range.end <= position)
                .map(|range| range.len())
                .sum::<usize>()
    };
    let mut text = String::with_capacity(markdown.len());
    let mut copied_up_to = 0;
    for range in &removed {
        text.push_str(&markdown[copied_up_to..range.start]);
        copied_up_to = range.end;
    }
    text.push_str(&markdown[copied_up_to..]);
    let mut marks: Vec<TextMark> = pairs
        .iter()
        .map(|&(opener, closer)| {
            TextMark::new(
                output_offset(tokens[opener].range.end)..output_offset(tokens[closer].range.start),
                tokens[opener].style.clone(),
            )
        })
        .collect();
    // The links move with the markers removed before them.
    marks.extend(links.into_iter().map(|link| {
        TextMark::new(
            output_offset(link.range.start)..output_offset(link.range.end),
            link.style,
        )
    }));
    // Each object character left is an equation's, in order.
    let equation_characters = text.match_indices(INLINE_OBJECT_CHARACTER);
    marks.extend(
        equation_characters
            .zip(equation_sources)
            .map(|((start, character), latex)| {
                TextMark::new(
                    start..start + character.len(),
                    TextStyle::Equation { latex },
                )
            }),
    );
    crate::block::marks::normalize(&mut marks);
    (text, marks)
}

/// The style markers of a line, in order. Inside `` `code` ``, other
/// markers are plain text. A marker can open if text follows it, and close
/// if text precedes it; `_` only around a word, never inside one.
fn marker_tokens(markdown: &str) -> Vec<MarkerToken> {
    let mut tokens = Vec::new();
    let mut in_code = false;
    let mut position = 0;
    while position < markdown.len() {
        let rest = &markdown[position..];
        let found = if rest.starts_with('`') {
            Some(("`", TextStyle::Code))
        } else if in_code {
            None
        } else if rest.starts_with("**") {
            Some(("**", TextStyle::Bold))
        } else if rest.starts_with("~~") {
            Some(("~~", TextStyle::Strikethrough))
        } else if rest.starts_with('*') {
            Some(("*", TextStyle::Italic))
        } else if rest.starts_with('_') {
            Some(("_", TextStyle::Italic))
        } else {
            None
        };
        let Some((marker, style)) = found else {
            position += rest.chars().next().map_or(1, char::len_utf8);
            continue;
        };
        let before = markdown[..position].chars().next_back();
        let after = markdown[position + marker.len()..].chars().next();
        let mut can_open = after.is_some_and(|character| !character.is_whitespace());
        let mut can_close = before.is_some_and(|character| !character.is_whitespace());
        if marker == "_" {
            // `snake_case` stays text.
            can_open &= !before.is_some_and(char::is_alphanumeric);
            can_close &= !after.is_some_and(char::is_alphanumeric);
        }
        if style == TextStyle::Code {
            // Code opens and closes at any backtick.
            can_open = !in_code;
            can_close = in_code;
            in_code = !in_code;
        }
        tokens.push(MarkerToken {
            range: position..position + marker.len(),
            style,
            can_open,
            can_close,
        });
        position += marker.len();
    }
    tokens
}

/// A line without its first `width` columns of indentation (a code line
/// inside an indented fence).
fn without_indentation(line: &str, width: usize) -> &str {
    let mut removed_width = 0;
    let mut start = 0;
    for (byte_index, character) in line.char_indices() {
        if removed_width >= width || !character.is_whitespace() {
            break;
        }
        removed_width += if character == '\t' { 4 } else { 1 };
        start = byte_index + character.len_utf8();
    }
    &line[start..]
}

/// The width of a line's indentation, a tab counting as four columns.
fn indentation_width(line: &str) -> usize {
    line.chars()
        .take_while(|character| character.is_whitespace())
        .map(|character| if character == '\t' { 4 } else { 1 })
        .sum()
}

/// The block type of a trimmed line, and its text without the Markdown
/// marker.
fn kind_and_text(content: &str) -> (BlockKind, String) {
    let is_divider = content.len() >= 3
        && ["-", "*", "_"].iter().any(|mark| {
            content
                .chars()
                .all(|character| character.to_string() == *mark || character == ' ')
        });
    if is_divider {
        return (BlockKind::Divider, String::new());
    }
    let heading_marks = content
        .chars()
        .take_while(|&character| character == '#')
        .count();
    if (1..=6).contains(&heading_marks)
        && let Some(text) = content[heading_marks..].strip_prefix(' ')
    {
        let kind = match heading_marks {
            1 => BlockKind::Heading1,
            2 => BlockKind::Heading2,
            3 => BlockKind::Heading3,
            _ => BlockKind::Heading4,
        };
        return (kind, text.trim().to_string());
    }
    for bullet in ["- ", "* ", "+ "] {
        if let Some(item) = content.strip_prefix(bullet) {
            let item = item.trim_start();
            for (box_text, checked) in [("[ ]", false), ("[x]", true), ("[X]", true)] {
                if let Some(text) = item.strip_prefix(box_text)
                    && (text.is_empty() || text.starts_with(' '))
                {
                    return (BlockKind::Todo { checked }, text.trim().to_string());
                }
            }
            return (BlockKind::Bulleted, item.to_string());
        }
    }
    let digits = content.chars().take_while(char::is_ascii_digit).count();
    if digits > 0
        && let Some(text) = content[digits..]
            .strip_prefix(". ")
            .or_else(|| content[digits..].strip_prefix(") "))
    {
        return (BlockKind::Numbered, text.trim().to_string());
    }
    if let Some(text) = content.strip_prefix('>') {
        return (BlockKind::Quote, text.trim().to_string());
    }
    (BlockKind::Paragraph, content.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds_texts_depths(blocks: &[Block]) -> Vec<(BlockKind, &str, usize)> {
        blocks
            .iter()
            .map(|block| (block.kind, block.text.as_str(), block.depth))
            .collect()
    }

    #[test]
    fn every_type_is_written_with_its_marker() {
        let blocks = [
            Block::new(BlockKind::Heading1, "One"),
            Block::new(BlockKind::Heading4, "Four"),
            Block::new(BlockKind::Paragraph, "text"),
            Block::new(BlockKind::Bulleted, "bullet"),
            Block::new(BlockKind::Todo { checked: false }, "to do"),
            Block::new(BlockKind::Todo { checked: true }, "done"),
            Block::new(BlockKind::Quote, "quote"),
            Block::new(BlockKind::Callout, "callout"),
            Block::new(BlockKind::Toggle { open: false }, "toggle"),
            Block::new(BlockKind::ToggleHeading2 { open: false }, "Folded"),
            Block::new(BlockKind::Divider, ""),
        ];
        assert_eq!(
            blocks_to_markdown(&blocks),
            "# One\n#### Four\ntext\n- bullet\n- [ ] to do\n- [x] done\n> quote\n> callout\n- toggle\n## Folded\n---"
        );
    }

    #[test]
    fn numbered_items_are_counted_per_level_and_restart_after_a_break() {
        let blocks = [
            Block::new(BlockKind::Numbered, "a"),
            Block::new(BlockKind::Numbered, "a.1").at_depth(1),
            Block::new(BlockKind::Numbered, "a.2").at_depth(1),
            Block::new(BlockKind::Numbered, "b"),
            Block::new(BlockKind::Paragraph, "break"),
            Block::new(BlockKind::Numbered, "again"),
        ];
        assert_eq!(
            blocks_to_markdown(&blocks),
            "1. a\n  1. a.1\n  2. a.2\n2. b\nbreak\n1. again"
        );
    }

    #[test]
    fn nesting_is_relative_to_the_shallowest_block() {
        let blocks = [
            Block::new(BlockKind::Bulleted, "deep").at_depth(2),
            Block::new(BlockKind::Bulleted, "deeper").at_depth(3),
        ];
        assert_eq!(blocks_to_markdown(&blocks), "- deep\n  - deeper");
    }

    #[test]
    fn page_blocks_are_left_out() {
        let blocks = [
            Block::new(BlockKind::Paragraph, "before"),
            Block::new(
                BlockKind::Page {
                    page: crate::ids::DocumentId::new(),
                },
                "",
            ),
        ];
        assert_eq!(blocks_to_markdown(&blocks), "before");
    }

    #[test]
    fn every_marker_is_read_back() {
        let markdown = "# One\n###### Six\n* star\n+ plus\n- [ ] to do\n* [X] done\n3) three\n>quote\n***\nplain text";
        assert_eq!(
            kinds_texts_depths(&blocks_from_markdown(markdown)),
            [
                (BlockKind::Heading1, "One", 0),
                (BlockKind::Heading4, "Six", 0),
                (BlockKind::Bulleted, "star", 0),
                (BlockKind::Bulleted, "plus", 0),
                (BlockKind::Todo { checked: false }, "to do", 0),
                (BlockKind::Todo { checked: true }, "done", 0),
                (BlockKind::Numbered, "three", 0),
                (BlockKind::Quote, "quote", 0),
                (BlockKind::Divider, "", 0),
                (BlockKind::Paragraph, "plain text", 0),
            ]
        );
    }

    #[test]
    fn text_that_only_looks_like_markdown_stays_text() {
        let markdown = "#hashtag\n-dash\n12.50 euros\n[x]";
        let kinds: Vec<BlockKind> = blocks_from_markdown(markdown)
            .iter()
            .map(|block| block.kind)
            .collect();
        assert_eq!(kinds, [BlockKind::Paragraph; 4]);
    }

    #[test]
    fn any_indentation_nests_and_blank_lines_are_skipped() {
        let markdown = "- a\n\n\t- tab child\n        - deeper\n    - back to tab level\n- b";
        assert_eq!(
            kinds_texts_depths(&blocks_from_markdown(markdown)),
            [
                (BlockKind::Bulleted, "a", 0),
                (BlockKind::Bulleted, "tab child", 1),
                (BlockKind::Bulleted, "deeper", 2),
                (BlockKind::Bulleted, "back to tab level", 1),
                (BlockKind::Bulleted, "b", 0),
            ]
        );
    }

    #[test]
    fn depths_are_brought_within_what_the_tree_allows() {
        // Indented under a divider, or deeper than one level at once.
        let blocks = blocks_from_markdown("---\n  under a divider\n- a\n      - far");
        assert_eq!(
            kinds_texts_depths(&blocks)
                .iter()
                .map(|(_, _, depth)| *depth)
                .collect::<Vec<_>>(),
            [0, 0, 0, 1]
        );
    }

    #[test]
    fn code_is_written_between_fences_and_read_back_as_typed() {
        let blocks = [
            Block::new(BlockKind::Bulleted, "example"),
            Block::new(BlockKind::Code, "fn main() {\n    run();\n\n}").at_depth(1),
            Block::new(BlockKind::Paragraph, "after"),
        ];
        let markdown = blocks_to_markdown(&blocks);
        assert_eq!(
            markdown,
            "- example\n  ```\n  fn main() {\n      run();\n  \n  }\n  ```\nafter"
        );
        let read_back = blocks_from_markdown(&markdown);
        assert_eq!(
            kinds_texts_depths(&read_back),
            [
                (BlockKind::Bulleted, "example", 0),
                (BlockKind::Code, "fn main() {\n    run();\n\n}", 1),
                (BlockKind::Paragraph, "after", 0),
            ]
        );
    }

    #[test]
    fn a_fence_without_its_end_takes_the_rest_and_a_language_is_ignored() {
        let blocks = blocks_from_markdown("```rust\nlet a = 1;\n- not a list");
        assert_eq!(
            kinds_texts_depths(&blocks),
            [(BlockKind::Code, "let a = 1;\n- not a list", 0)]
        );
    }

    fn styled(text: &str, marks: &[(std::ops::Range<usize>, TextStyle)]) -> Block {
        Block::new(BlockKind::Paragraph, text).with_marks(
            marks
                .iter()
                .map(|(range, style)| TextMark::new(range.clone(), style.clone()))
                .collect(),
        )
    }

    #[test]
    fn styles_are_written_as_markers_and_underline_is_left_out() {
        let block = styled(
            "bold italic code struck under",
            &[
                (0..4, TextStyle::Bold),
                (5..11, TextStyle::Italic),
                (12..16, TextStyle::Code),
                (17..23, TextStyle::Strikethrough),
                (24..29, TextStyle::Underline),
            ],
        );
        assert_eq!(
            blocks_to_markdown(&[block]),
            "**bold** *italic* `code` ~~struck~~ under"
        );
    }

    #[test]
    fn crossing_styles_are_written_nested() {
        // "abcd": bold on "abc", italic on "bcd". Written nested, they need
        // a run of four `*`, which this reader doesn't split back (full
        // Markdown readers have special rules for such runs): crossing
        // styles only come back exactly through Atelier's own clipboard.
        let block = styled(
            "abcd",
            &[(0..3, TextStyle::Bold), (1..4, TextStyle::Italic)],
        );
        assert_eq!(blocks_to_markdown(&[block]), "**a*bc****d*");
    }

    #[test]
    fn markers_are_read_back_as_styles() {
        let blocks = blocks_from_markdown("- **bold**, *it*, _it_, ~~gone~~ and `a*b*c`");
        let block = &blocks[0];
        assert_eq!(block.kind, BlockKind::Bulleted);
        assert_eq!(block.text, "bold, it, it, gone and a*b*c");
        let styles: Vec<(&str, &TextStyle)> = block
            .marks
            .iter()
            .map(|mark| (&block.text[mark.range.clone()], &mark.style))
            .collect();
        assert_eq!(
            styles,
            [
                ("bold", &TextStyle::Bold),
                ("it", &TextStyle::Italic),
                ("it", &TextStyle::Italic),
                ("gone", &TextStyle::Strikethrough),
                ("a*b*c", &TextStyle::Code),
            ]
        );
    }

    #[test]
    fn markers_that_pair_up_with_nothing_stay_text() {
        for line in [
            "2 * 3 * 4",
            "a ** b",
            "snake_case_name",
            "unclosed *star",
            "`open code",
        ] {
            let block = &blocks_from_markdown(line)[0];
            assert_eq!(block.text, line, "{line}");
            assert!(block.marks.is_empty(), "{line}");
        }
    }

    #[test]
    fn code_blocks_and_headings_read_markers_their_own_way() {
        let blocks = blocks_from_markdown("# A **big** title\n```\n**not bold**\n```");
        assert_eq!(blocks[0].text, "A big title");
        assert_eq!(blocks[0].marks.len(), 1);
        assert_eq!(blocks[1].text, "**not bold**", "code keeps its markers");
        assert!(blocks[1].marks.is_empty());
    }

    #[test]
    fn a_link_inside_atelier_is_written_as_its_text_alone() {
        let mut block = Block::new(BlockKind::Paragraph, "Trip");
        block.marks = vec![TextMark::new(
            0..4,
            TextStyle::Link {
                url: crate::internal_link::document_address(crate::DocumentId::new()),
            },
        )];
        assert_eq!(blocks_to_markdown(&[block]).trim_end(), "Trip");
    }

    #[test]
    fn links_are_written_and_read_back_with_their_styles() {
        let link = TextStyle::Link {
            url: "https://a.org".to_string(),
        };
        let block = styled(
            "see the docs",
            &[(4..12, link.clone()), (8..12, TextStyle::Bold)],
        );
        let markdown = blocks_to_markdown(std::slice::from_ref(&block));
        assert_eq!(markdown, "see [the **docs**](https://a.org)");
        let read_back = &blocks_from_markdown(&markdown)[0];
        assert_eq!(read_back.text, "see the docs");
        assert_eq!(read_back.marks, block.marks);
    }

    #[test]
    fn brackets_without_an_address_stay_text() {
        for line in ["[todo] later", "[a](b c)", "[](https://a.org)", "a [b"] {
            let block = &blocks_from_markdown(line)[0];
            assert_eq!(block.text, line, "{line}");
            assert!(block.marks.is_empty(), "{line}");
        }
    }

    #[test]
    fn dates_are_written_in_iso_form() {
        let christmas = crate::CalendarDate::new(2026, 12, 25).unwrap();
        let evening = christmas.with_time(crate::TimeOfDay::new(17, 5));
        let block = Block::new(
            BlockKind::Paragraph,
            format!("from {INLINE_OBJECT_CHARACTER} to {INLINE_OBJECT_CHARACTER}"),
        )
        .with_marks(vec![
            TextMark::new(
                5..8,
                TextStyle::Date {
                    date: christmas.into(),
                },
            ),
            TextMark::new(
                12..15,
                TextStyle::Date {
                    date: evening.into(),
                },
            ),
        ]);
        assert_eq!(
            blocks_to_markdown(&[block]),
            "from 2026-12-25 to 2026-12-25 17:05"
        );
    }

    #[test]
    fn mentions_are_written_as_the_page_title() {
        let page = DocumentId::new();
        let block = Block::new(
            BlockKind::Paragraph,
            format!("see {INLINE_OBJECT_CHARACTER} now"),
        )
        .with_marks(vec![TextMark::new(4..7, TextStyle::Mention { page })]);
        let title_of = |mentioned: DocumentId| {
            assert_eq!(mentioned, page);
            "Kyoto".to_string()
        };
        assert_eq!(
            blocks_to_markdown_with_titles(&[block], &title_of),
            "see @Kyoto now"
        );
        let read_back = blocks_from_markdown(&format!("a{INLINE_OBJECT_CHARACTER}b"));
        assert_eq!(read_back[0].text, "ab", "no stray mention character");
    }

    #[test]
    fn equations_are_written_and_read_back_between_dollars() {
        let block = Block::new(
            BlockKind::Paragraph,
            format!("so {INLINE_OBJECT_CHARACTER} and **{INLINE_OBJECT_CHARACTER}**"),
        )
        .with_marks(vec![
            TextMark::new(
                3..6,
                TextStyle::Equation {
                    latex: "x_1 * y_2".to_string(),
                },
            ),
            TextMark::new(
                11..14,
                TextStyle::Equation {
                    latex: "z".to_string(),
                },
            ),
        ]);
        let markdown = blocks_to_markdown(std::slice::from_ref(&block));
        assert_eq!(markdown, "so $x_1 * y_2$ and **$z$**");
        let read_back = &blocks_from_markdown(&markdown)[0];
        assert_eq!(
            read_back.text,
            format!("so {INLINE_OBJECT_CHARACTER} and {INLINE_OBJECT_CHARACTER}")
        );
        assert_eq!(
            read_back.marks,
            [
                TextMark::new(
                    3..6,
                    TextStyle::Equation {
                        latex: "x_1 * y_2".to_string()
                    }
                ),
                TextMark::new(11..14, TextStyle::Bold),
                TextMark::new(
                    11..14,
                    TextStyle::Equation {
                        latex: "z".to_string()
                    }
                ),
            ]
        );
    }

    #[test]
    fn dollars_that_are_not_equations_stay_text() {
        for line in [
            "costs $5 and $6",
            "a $ b $ c",
            "`$x$` in code",
            "escaped \\$x$",
            "lone $",
            "$$",
        ] {
            let block = &blocks_from_markdown(line)[0];
            assert_eq!(block.text, line.replace('`', ""), "{line}");
            assert!(
                block
                    .marks
                    .iter()
                    .all(|mark| mark.style.equation_source().is_none()),
                "{line}"
            );
        }
    }

    #[test]
    fn windows_line_endings_are_read() {
        let blocks = blocks_from_markdown("- a\r\n- b\r\n");
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[1].text, "b");
    }

    #[test]
    fn an_equation_block_goes_between_double_dollars_and_comes_back() {
        let blocks = [
            Block::new(BlockKind::Paragraph, "Euler:"),
            Block::new(BlockKind::Equation, "e^{i\\pi} + 1 = 0\n\\text{again}"),
        ];
        let markdown = blocks_to_markdown(&blocks);
        assert_eq!(markdown, "Euler:\n$$\ne^{i\\pi} + 1 = 0\n\\text{again}\n$$");
        assert_eq!(
            kinds_texts_depths(&blocks_from_markdown(&markdown)),
            [
                (BlockKind::Paragraph, "Euler:", 0),
                (BlockKind::Equation, "e^{i\\pi} + 1 = 0\n\\text{again}", 0),
            ]
        );
    }

    /// A 2 by 2 table holding `cells`, row after row.
    fn table_of(cells: [&str; 4], has_header: bool) -> Block {
        let rows = cells
            .chunks(2)
            .map(|row| row.iter().map(ToString::to_string).collect());
        let mut tables = TextTable::from_rows(rows.collect(), has_header);
        Block::of_table(tables.remove(0))
    }

    #[test]
    fn a_table_is_written_and_read_back_with_its_heading_or_without() {
        let with_heading = table_of(["Place", "Day", "a | b", "1\n2"], true);
        let written = blocks_to_markdown(std::slice::from_ref(&with_heading));
        assert_eq!(
            written,
            "| Place | Day |\n| --- | --- |\n| a \\| b | 1<br>2 |"
        );
        let without_heading = table_of(["a", "b", "c", ""], false);
        for table in [with_heading, without_heading] {
            let written = blocks_to_markdown(std::slice::from_ref(&table));
            let read = blocks_from_markdown(&written);
            assert_eq!(read.len(), 1, "{written}");
            assert_eq!(read[0].table, table.table);
        }
    }

    #[test]
    fn two_tables_in_a_row_and_the_text_after_stay_apart() {
        let blocks = [
            table_of(["a", "b", "c", "d"], true),
            table_of(["e", "f", "g", "h"], false).at_depth(0),
            Block::new(BlockKind::Paragraph, "this | that"),
        ];
        let read = blocks_from_markdown(&blocks_to_markdown(&blocks));
        assert_eq!(read.len(), 3);
        for (read, block) in read.iter().zip(&blocks) {
            assert_eq!((read.kind, &read.table), (block.kind, &block.table));
        }
    }

    #[test]
    fn a_table_pasted_under_a_list_item_is_its_child_and_loses_its_styles() {
        let read =
            blocks_from_markdown("- Trip\n  a | b\n  ---|---\n  **c** | [d](https://example.org)");
        assert_eq!((read[1].kind, read[1].depth), (BlockKind::Table, 1));
        let table = read[1].table.as_ref().unwrap();
        assert_eq!(table.rows(), [["a", "b"], ["c", "d (https://example.org)"]]);
    }

    #[test]
    fn a_line_with_a_bar_is_not_a_table() {
        for text in ["this | that", "this | that\nand | then", "|---|"] {
            let read = blocks_from_markdown(text);
            assert!(read.iter().all(|block| block.table.is_none()), "{text}");
        }
    }
}
