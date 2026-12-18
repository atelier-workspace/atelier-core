//! A note's lines as blocks: headings, lists, quotes, callouts, tables,
//! code and equations. Lines that follow each other make one paragraph,
//! with their line breaks.

use super::frontmatter::{self, Frontmatter};
use super::index::FolderIndex;
use super::inline::{self, Embed, Gathered, Line};
use crate::block::{Block, BlockKind};
use crate::import::page_content::TABLE_STYLES_NOTE;
use crate::import::{ImportedBlock, ImportedNote};
use crate::markdown::{
    is_table_rule, plain_text_of_cell, table_row_cells, tables_from_markdown_rows,
};

/// How many quotes may nest before the rest is kept as text.
const DEEPEST_QUOTE: usize = 16;

/// One note being read.
pub(super) struct NoteReading<'index> {
    gathered: Gathered<'index>,
    blocks: Vec<ImportedBlock>,
    /// The text of the footnotes, by name.
    footnotes: Vec<(String, String)>,
}

/// Whether a line is a web address alone, written as it is: its whole
/// text is one link to that same address.
fn is_only_its_address(line: &Line) -> bool {
    match line.marks.as_slice() {
        [mark] => {
            mark.range == (0..line.text.len())
                && matches!(&mark.style, crate::block::TextStyle::Link { url } if *url == line.text)
        }
        _ => false,
    }
}

/// The columns before a line's first character, a tab counting as four.
pub(super) fn indentation_width(line: &str) -> usize {
    line.chars()
        .take_while(|character| character.is_whitespace())
        .map(|character| if character == '\t' { 4 } else { 1 })
        .sum()
}

/// The fence opening a code block (three or more `` ` `` or `~`) and the
/// language after it.
fn opening_fence(content: &str) -> Option<(&str, &str)> {
    let mark = content.chars().next().filter(|&c| c == '`' || c == '~')?;
    let length = content.len() - content.trim_start_matches(mark).len();
    (length >= 3).then(|| (&content[..length], content[length..].trim()))
}

/// Whether a line draws a divider.
fn is_divider(content: &str) -> bool {
    ['-', '*', '_'].iter().any(|&mark| {
        content.chars().filter(|&c| c == mark).count() >= 3
            && content.chars().all(|c| c == mark || c == ' ')
    })
}

/// A heading's kind and text.
fn heading(content: &str) -> Option<(usize, &str)> {
    let level = content.len() - content.trim_start_matches('#').len();
    let text = content[level..].strip_prefix(' ')?;
    (1..=6).contains(&level).then_some((level, text.trim()))
}

/// A list item's kind, its text, and a note about its box.
fn list_item(content: &str) -> Option<(BlockKind, &str, bool)> {
    let after_marker = ["- ", "* ", "+ "]
        .iter()
        .find_map(|bullet| content.strip_prefix(bullet))
        .map(|item| (BlockKind::Bulleted, item))
        .or_else(|| {
            let digits = content.chars().take_while(char::is_ascii_digit).count();
            let after = &content[digits..];
            (digits > 0)
                .then(|| {
                    after
                        .strip_prefix(". ")
                        .or_else(|| after.strip_prefix(") "))
                })
                .flatten()
                .map(|item| (BlockKind::Numbered, item))
        });
    let (kind, item) = after_marker?;
    let item = item.trim_start();
    let mut characters = item.chars();
    if characters.next() == Some('[')
        && let Some(state) = characters.next()
        && characters.next() == Some(']')
        && matches!(characters.next(), None | Some(' '))
    {
        let checked = matches!(state, 'x' | 'X' | '-');
        let special = !matches!(state, ' ' | 'x' | 'X');
        let text = item[2 + state.len_utf8()..].trim_start();
        return Some((BlockKind::Todo { checked }, text, special));
    }
    Some((kind, item, false))
}

/// The text without its comments (`%%…%%`, `<!--…-->`), which may span
/// lines; code is left as it is.
pub(super) fn without_comments(text: &str, gathered: &mut Gathered) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut fence: Option<String> = None;
    // What closes the comment being skipped.
    let mut closing: Option<&str> = None;
    for line in text.lines() {
        let content = line.trim_start().trim_start_matches(['>', ' ']);
        if closing.is_none() {
            if let Some(open) = &fence {
                if content.starts_with(open.as_str()) {
                    fence = None;
                }
                kept.push_str(line);
                kept.push('\n');
                continue;
            }
            if let Some((opened, _)) = opening_fence(content) {
                fence = Some(opened.to_string());
                kept.push_str(line);
                kept.push('\n');
                continue;
            }
        }
        let mut rest = line;
        let mut in_code = false;
        let mut hid_something = false;
        let start_length = kept.len();
        while let Some(next) = rest.chars().next() {
            if let Some(end) = closing {
                hid_something = true;
                match rest.find(end) {
                    Some(found) => {
                        rest = &rest[found + end.len()..];
                        closing = None;
                    }
                    None => rest = "",
                }
                continue;
            }
            let opened = [("%%", "%%"), ("<!--", "-->")]
                .into_iter()
                .find(|(start, _)| !in_code && rest.starts_with(start));
            if let Some((start, end)) = opened {
                closing = Some(end);
                rest = &rest[start.len()..];
                gathered.note_on_page("hidden comments were left out");
                continue;
            }
            in_code ^= next == '`';
            kept.push(next);
            rest = &rest[next.len_utf8()..];
        }
        // A line that was only a comment leaves no empty line behind.
        if !(hid_something && kept[start_length..].trim().is_empty()) {
            kept.push('\n');
        }
    }
    kept
}

/// Whether a line is only the opening or closing tag of an HTML container.
fn is_layout_tag(content: &str) -> bool {
    let Some(inside) = content
        .strip_prefix('<')
        .and_then(|rest| rest.strip_suffix('>'))
    else {
        return false;
    };
    let name = inside.trim_start_matches('/').split(' ').next();
    !inside.contains('<') && matches!(name, Some("div" | "p" | "center"))
}

/// A block's text without its final `^identifier`.
pub(super) fn without_block_identifier(text: &str) -> &str {
    let Some(caret) = text.rfind('^') else {
        return text;
    };
    let identifier = &text[caret + 1..];
    let is_identifier = !identifier.is_empty()
        && identifier
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-');
    let apart = caret == 0 || text[..caret].ends_with(char::is_whitespace);
    if is_identifier && apart {
        text[..caret].trim_end()
    } else {
        text
    }
}

impl<'index> NoteReading<'index> {
    /// A reading of the note at `path` in the folder.
    pub fn new(index: &'index FolderIndex, path: &'index str) -> Self {
        Self {
            gathered: Gathered {
                index,
                from: path,
                notes: Vec::new(),
                next_block: 0,
                used_files: Vec::new(),
                inline_footnotes: Vec::new(),
                footnote_names: Vec::new(),
            },
            blocks: Vec::new(),
            footnotes: Vec::new(),
        }
    }

    /// The blocks, the notes for the report and the attachments used.
    pub fn finish(self) -> (Vec<ImportedBlock>, Vec<ImportedNote>, Vec<String>) {
        (self.blocks, self.gathered.notes, self.gathered.used_files)
    }

    /// A page standing for a file that isn't converted: its source as code,
    /// or the file itself.
    pub fn read_kept_file(&mut self, source: Option<&str>, note: &str) {
        self.gathered.note(note);
        match source {
            Some(source) => self.push(Block::new(BlockKind::Code, source.trim_end())),
            None => self.push_embed(self.own_file(), 0),
        }
    }

    /// The note's own file, to attach to the page.
    fn own_file(&self) -> Embed {
        Embed {
            export_path: self.gathered.index.export_path(self.gathered.from),
            path: self.gathered.from.to_string(),
        }
    }

    /// Reads a whole note: its properties, its lines, its footnotes.
    pub fn read_note(&mut self, text: &str) {
        let (properties, body) = frontmatter::split(text);
        self.read_properties(&properties);
        let is_drawing = self.gathered.from.ends_with(".excalidraw.md");
        if is_drawing {
            self.read_drawing(text);
            return;
        }
        let body = without_comments(body, &mut self.gathered);
        let mut lines = Vec::new();
        // Whether the line above defines a footnote, or continues one.
        let mut in_footnote = false;
        for line in body.lines() {
            if in_footnote && indentation_width(line) >= 2 && !line.trim().is_empty() {
                if let Some((_, footnote)) = self.footnotes.last_mut() {
                    footnote.push('\n');
                    footnote.push_str(line.trim());
                }
                continue;
            }
            in_footnote = line.starts_with("[^") && line.contains("]:");
            match line
                .strip_prefix("[^")
                .and_then(|after| after.split_once("]:"))
            {
                Some((name, written)) => self
                    .footnotes
                    .push((name.to_string(), written.trim().to_string())),
                None => lines.push(line),
            }
        }
        self.read_lines(&lines, 0, 0);
        self.append_footnotes();
    }

    /// The content of a board's card, as typed.
    pub fn read_card(&mut self, text: &str) {
        let lines: Vec<&str> = text.lines().collect();
        self.read_lines(&lines, 0, 0);
    }

    /// A drawing: its texts, then the file itself.
    fn read_drawing(&mut self, text: &str) {
        self.gathered
            .note("a drawing wasn't converted: its texts are kept and its file attached");
        let texts = text
            .split_once("## Text Elements")
            .map_or("", |(_, after)| after);
        let texts = texts.split("%%").next().unwrap_or_default();
        for line in texts.lines() {
            if line.starts_with('#') {
                break;
            }
            let line = without_block_identifier(line.trim());
            if !line.is_empty() {
                self.push_text(BlockKind::Paragraph, line, 0);
            }
        }
        self.push_embed(self.own_file(), 0);
    }

    /// The properties, in a closed toggle at the top.
    fn read_properties(&mut self, properties: &Frontmatter) {
        match properties {
            Frontmatter::None => {}
            Frontmatter::Raw(source) => {
                self.gathered
                    .note("properties that couldn't be read were kept as code");
                self.push(Block::new(BlockKind::Code, source.clone()));
            }
            Frontmatter::Properties(properties) => {
                let shown: Vec<_> = properties
                    .iter()
                    .filter(|(name, values)| {
                        !values.is_empty()
                            && !["aliases", "alias", "cssclasses", "publish", "permalink"]
                                .contains(&name.as_str())
                            && !name.ends_with("-plugin")
                    })
                    .collect();
                if shown.is_empty() {
                    return;
                }
                self.gathered
                    .note("properties became a “Properties” toggle at the top");
                self.push(Block::new(BlockKind::Toggle { open: false }, "Properties"));
                for (name, values) in shown {
                    let written = format!("{name}: {}", values.join(", "));
                    self.push_text(BlockKind::Bulleted, &written, 1);
                }
            }
        }
    }

    fn push(&mut self, block: Block) {
        self.add(ImportedBlock::Ready(block));
    }

    /// Adds a block; what is noted next is about the one after it.
    fn add(&mut self, block: ImportedBlock) {
        self.blocks.push(block);
        self.gathered.next_block = self.blocks.len();
    }

    fn push_embed(&mut self, embed: Embed, depth: usize) {
        let name = embed
            .path
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_string();
        let extension = name.rsplit('.').next().unwrap_or_default().to_lowercase();
        let is_image = ["png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "avif"]
            .contains(&extension.as_str());
        self.gathered.used_files.push(embed.path);
        self.add(ImportedBlock::File {
            path: embed.export_path,
            name,
            is_image,
            depth,
        });
    }

    /// A block of text with its styles, then the files it embeds.
    fn push_text(&mut self, kind: BlockKind, source: &str, depth: usize) {
        let line = inline::read(source, &mut self.gathered);
        self.push_line(kind, line, depth);
    }

    /// Adds a table, then the files its cells embed.
    fn push_table(&mut self, mut rows: Vec<Vec<String>>, depth: usize) {
        let mut embeds = Vec::new();
        let mut has_styles = false;
        for cell in rows.iter_mut().flatten() {
            let line = inline::read(cell, &mut self.gathered);
            has_styles |= !line.marks.is_empty();
            let index = self.gathered.index;
            *cell = plain_text_of_cell(&line.text, &line.marks, &|id| index.title_of(id));
            embeds.extend(line.embeds);
        }
        if has_styles {
            self.gathered.note(TABLE_STYLES_NOTE);
        }
        for table in tables_from_markdown_rows(rows) {
            self.push(Block::of_table(table).at_depth(depth));
        }
        for embed in embeds {
            self.push_embed(embed, depth);
        }
    }

    fn push_line(&mut self, kind: BlockKind, line: Line, depth: usize) {
        // A paragraph that only embeds files or web images is those.
        let only_files = kind == BlockKind::Paragraph
            && line.text.trim().is_empty()
            && !(line.embeds.is_empty() && line.web_images.is_empty());
        // A paragraph that is only a web address is a URL block.
        let url_block = (kind == BlockKind::Paragraph && is_only_its_address(&line))
            .then(|| super::super::web_blocks::web_block(&line.text, false, depth))
            .flatten();
        if let Some(block) = url_block {
            self.push(block);
        } else if !only_files {
            let mut block = Block::new(kind, line.text).at_depth(depth);
            block.marks = line.marks;
            self.push(block);
        }
        for embed in line.embeds {
            self.push_embed(embed, depth);
        }
        for address in line.web_images {
            if let Some(block) = super::super::web_blocks::web_block(&address, true, depth) {
                self.push(block);
            }
        }
    }

    /// Reads lines at `depth`, inside `quotes` quotes.
    fn read_lines(&mut self, lines: &[&str], depth: usize, quotes: usize) {
        // The indentation of each list item above the current line.
        let mut list_indents: Vec<usize> = Vec::new();
        let mut paragraph: Vec<&str> = Vec::new();
        let mut index = 0;
        let mut after_blank = true;
        while index < lines.len() {
            let line = lines[index];
            let content = line.trim();
            let indentation = indentation_width(line);
            index += 1;
            if content.is_empty() || is_layout_tag(content) {
                self.end_paragraph(&mut paragraph, depth);
                after_blank = true;
                continue;
            }
            let was_blank = std::mem::take(&mut after_blank);
            let item = list_item(content).filter(|_| !is_divider(content));
            while list_indents.last().is_some_and(|&above| {
                above > indentation || (item.is_some() && above == indentation)
            }) {
                list_indents.pop();
            }
            let in_list = list_indents
                .last()
                .is_some_and(|&above| indentation > above);
            if indentation == 0 && item.is_none() {
                list_indents.clear();
            }
            let level = depth + list_indents.len();
            if let Some((fence, language)) = opening_fence(content) {
                self.end_paragraph(&mut paragraph, depth);
                let mut code = Vec::new();
                while index < lines.len() {
                    let code_line = lines[index];
                    index += 1;
                    if code_line.trim().starts_with(fence)
                        && code_line
                            .trim()
                            .trim_start_matches(fence.chars().next().unwrap_or('`'))
                            .is_empty()
                    {
                        break;
                    }
                    code.push(strip_columns(code_line, indentation));
                }
                if ["mermaid", "dataview", "dataviewjs", "tasks", "base"].contains(&language) {
                    self.gathered
                        .note("a diagram or query was kept as code, not run");
                } else if !language.is_empty() {
                    self.gathered
                        .note("the language of code blocks was left out");
                }
                self.push(Block::new(BlockKind::Code, code.join("\n")).at_depth(level));
                continue;
            }
            if indentation >= 4 && was_blank && !in_list && item.is_none() {
                self.end_paragraph(&mut paragraph, depth);
                let mut code = vec![strip_columns(line, 4)];
                while index < lines.len() && indentation_width(lines[index]) >= 4 {
                    code.push(strip_columns(lines[index], 4));
                    index += 1;
                }
                self.push(Block::new(BlockKind::Code, code.join("\n")).at_depth(depth));
                continue;
            }
            if let Some(opened) = content.strip_prefix("$$") {
                self.end_paragraph(&mut paragraph, depth);
                let mut latex = Vec::new();
                match opened.strip_suffix("$$") {
                    Some(single) if !single.is_empty() => latex.push(single.to_string()),
                    _ => {
                        latex.extend(Some(opened.to_string()).filter(|text| !text.is_empty()));
                        while index < lines.len() {
                            let latex_line = lines[index].trim();
                            index += 1;
                            if let Some(last) = latex_line.strip_suffix("$$") {
                                latex
                                    .extend(Some(last.to_string()).filter(|text| !text.is_empty()));
                                break;
                            }
                            latex.push(latex_line.to_string());
                        }
                    }
                }
                self.push(Block::new(BlockKind::Equation, latex.join("\n")).at_depth(level));
                continue;
            }
            if content.starts_with('>') && quotes < DEEPEST_QUOTE {
                self.end_paragraph(&mut paragraph, depth);
                let mut quoted = vec![unquoted(content)];
                while index < lines.len() && lines[index].trim_start().starts_with('>') {
                    quoted.push(unquoted(lines[index].trim_start()));
                    index += 1;
                }
                self.read_quote(&quoted, level, quotes);
                continue;
            }
            if content.contains('|') && index < lines.len() && is_table_rule(lines[index]) {
                self.end_paragraph(&mut paragraph, depth);
                let mut rows = vec![table_row_cells(content)];
                index += 1;
                while index < lines.len() && lines[index].contains('|') {
                    rows.push(table_row_cells(lines[index]));
                    index += 1;
                }
                self.push_table(rows, level);
                continue;
            }
            if let Some((level_of_heading, text)) = heading(content) {
                self.end_paragraph(&mut paragraph, depth);
                let kind = match level_of_heading {
                    1 => BlockKind::Heading1,
                    2 => BlockKind::Heading2,
                    3 => BlockKind::Heading3,
                    _ => BlockKind::Heading4,
                };
                if level_of_heading > 4 {
                    self.gathered.note("small headings became heading 4");
                }
                self.push_text(kind, without_block_identifier(text), level);
                continue;
            }
            if is_divider(content) {
                self.end_paragraph(&mut paragraph, depth);
                self.push(Block::new(BlockKind::Divider, "").at_depth(level));
                continue;
            }
            if let Some((kind, text, special_box)) = item {
                self.end_paragraph(&mut paragraph, depth);
                if special_box {
                    self.gathered
                        .note("a box with its own mark became ticked or not");
                }
                list_indents.push(indentation);
                self.push_text(kind, without_block_identifier(text), level);
                continue;
            }
            // An identifier alone names the block above: nothing to show.
            if without_block_identifier(content).is_empty() {
                self.end_paragraph(&mut paragraph, depth);
                continue;
            }
            if in_list && paragraph.is_empty() {
                // A line indented under a list item is its child.
                self.push_text(
                    BlockKind::Paragraph,
                    without_block_identifier(content),
                    level,
                );
                continue;
            }
            paragraph.push(without_block_identifier(content));
        }
        self.end_paragraph(&mut paragraph, depth);
    }

    fn end_paragraph(&mut self, paragraph: &mut Vec<&str>, depth: usize) {
        if !paragraph.is_empty() {
            let text = paragraph.join("\n");
            paragraph.clear();
            self.push_text(BlockKind::Paragraph, &text, depth);
        }
    }

    /// A quote, or a callout when its first line is `[!type]`: the first
    /// lines are the block, what follows are its children.
    fn read_quote(&mut self, lines: &[&str], depth: usize, quotes: usize) {
        let callout = lines
            .first()
            .and_then(|first| first.trim().strip_prefix("[!"))
            .and_then(|after| after.split_once(']'));
        let (kind, first, rest) = match callout {
            Some((name, title)) => {
                self.gathered
                    .note("a callout's type, icon and colour were left out");
                let (kind, title) = match title.chars().next() {
                    Some('-') => (BlockKind::Toggle { open: false }, &title[1..]),
                    Some('+') => (BlockKind::Toggle { open: true }, &title[1..]),
                    _ => (BlockKind::Callout, title),
                };
                let title = title.trim();
                let title = if title.is_empty() {
                    let mut letters = name.chars();
                    letters
                        .next()
                        .map(|first| first.to_uppercase().chain(letters).collect())
                        .unwrap_or_default()
                } else {
                    title.to_string()
                };
                (kind, title, &lines[1..])
            }
            None => {
                let plain = lines
                    .iter()
                    .take_while(|line| {
                        let content = line.trim();
                        !content.is_empty()
                            && !content.starts_with('>')
                            && list_item(content).is_none()
                            && opening_fence(content).is_none()
                    })
                    .count();
                let text: Vec<&str> = lines[..plain].iter().map(|line| line.trim()).collect();
                (BlockKind::Quote, text.join("\n"), &lines[plain..])
            }
        };
        self.push_text(kind, without_block_identifier(&first), depth);
        self.read_lines(rest, depth + 1, quotes + 1);
    }

    /// The footnotes, after a divider at the end.
    fn append_footnotes(&mut self) {
        if self.gathered.footnote_names.is_empty() {
            return;
        }
        self.gathered
            .note("footnotes became numbers, with their text at the end");
        self.push(Block::new(BlockKind::Divider, ""));
        let mut number = 0;
        while number < self.gathered.footnote_names.len() {
            let name = self.gathered.footnote_names[number].clone();
            number += 1;
            let written = match name.strip_prefix('^') {
                Some(inline) => inline
                    .parse::<usize>()
                    .ok()
                    .and_then(|index| self.gathered.inline_footnotes.get(index).cloned()),
                None => self
                    .footnotes
                    .iter()
                    .find(|(known, _)| *known == name)
                    .map(|(_, text)| text.clone()),
            };
            let text = format!("\\[{number}] {}", written.unwrap_or_default());
            self.push_text(BlockKind::Paragraph, &text, 0);
        }
    }
}

/// A quoted line without its `>` and the space after.
fn unquoted(line: &str) -> &str {
    let inside = line.strip_prefix('>').unwrap_or(line);
    inside.strip_prefix(' ').unwrap_or(inside)
}

/// A line without its first `columns` of indentation.
fn strip_columns(line: &str, columns: usize) -> &str {
    let mut removed = 0;
    let mut start = 0;
    for (index, character) in line.char_indices() {
        if removed >= columns || !character.is_whitespace() {
            break;
        }
        removed += if character == '\t' { 4 } else { 1 };
        start = index + character.len_utf8();
    }
    &line[start..]
}
