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
//! | Bulleted list | `- text` (`*` and `+` are read too) |
//! | Numbered list | `1. text` (numbered in order; `1)` is read too) |
//! | To-do | `- [ ] text`, `- [x] text` |
//! | Quote | `> text` |
//! | Divider | `---` (`***` and `___` are read too) |
//! | Code | lines between two ```` ``` ```` fences (a language after the first one is ignored for now) |
//!
//! Markdown has no toggle nor callout: a toggle is written as a bulleted
//! item (its children indented under it) and a callout as a quote. Copying
//! inside Atelier loses nothing: the clipboard also carries the blocks
//! themselves (see the `clipboard` module). Page blocks are left out: a
//! sub-page has one place. Text formatting (`**bold**`…) stays as typed,
//! until blocks hold formatted text.

use crate::block::{Block, BlockKind};
use crate::page::Page;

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
    let shallowest = blocks.iter().map(|block| block.depth).min().unwrap_or(0);
    // The number of the next numbered item at each depth: a numbered list
    // restarts after anything else at its depth.
    let mut next_numbers: Vec<usize> = Vec::new();
    let mut lines = Vec::with_capacity(blocks.len());
    for block in blocks {
        if block.kind.linked_page().is_some() {
            continue;
        }
        let depth = block.depth - shallowest;
        next_numbers.truncate(depth + 1);
        next_numbers.resize(depth + 1, 1);
        let indentation = "  ".repeat(depth);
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
        let marker = match block.kind {
            BlockKind::Title | BlockKind::Heading1 => "# ".to_string(),
            BlockKind::Heading2 => "## ".to_string(),
            BlockKind::Heading3 => "### ".to_string(),
            BlockKind::Heading4 => "#### ".to_string(),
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
            BlockKind::Paragraph | BlockKind::Page { .. } | BlockKind::Code => String::new(),
        };
        if block.kind != BlockKind::Numbered {
            next_numbers[depth] = 1;
        }
        lines.push(format!("{indentation}{marker}{}", block.text));
    }
    lines.join("\n")
}

/// Reads Markdown (or any text) as blocks, one block per non-empty line, as
/// Notion does when text is pasted. Indentation nests the lines, and the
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
        let (kind, text) = kind_and_text(content);
        blocks.push(Block::new(kind, text).at_depth(depth));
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
            Block::new(BlockKind::Divider, ""),
        ];
        assert_eq!(
            blocks_to_markdown(&blocks),
            "# One\n#### Four\ntext\n- bullet\n- [ ] to do\n- [x] done\n> quote\n> callout\n- toggle\n---"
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

    #[test]
    fn windows_line_endings_are_read() {
        let blocks = blocks_from_markdown("- a\r\n- b\r\n");
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[1].text, "b");
    }
}
