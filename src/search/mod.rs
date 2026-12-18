//! Finding documents by what they say (ADR 0027).
//!
//! This module holds the rules every store and the workspace share:
//!
//! - [`SearchableText`]: the text of a document the search looks at (its
//!   title, and a body made of its blocks' text and a row's text values).
//!   `SqlitePageStore` keeps it in an FTS5 index, `MemoryPageStore` in
//!   memory;
//! - [`search_words`] and the matching rule: a document matches when every
//!   word of the query starts a word of its title or body, case and accents
//!   ignored;
//! - [`Excerpt`]: the line of a body where the query was found, cut around
//!   it, with the matched words highlighted;
//! - [`SearchFilter`]: the filters the keywords of the search field turn
//!   into ("db", "page", "wb"…).
//!
//! [`Workspace::search`](crate::Workspace::search) puts them together.

use std::ops::Range;

use unicode_normalization::char::is_combining_mark;

use crate::block::{BlockKind, INLINE_OBJECT_CHARACTER};
use crate::database::{PropertyValue, comparable_text};
use crate::ids::DocumentId;
use crate::page::Page;
use crate::whiteboard::{ElementKind, Whiteboard};

/// Fewest characters a query needs before the content is searched. A single
/// letter starts a word of nearly every page: only titles are searched then.
pub const CONTENT_SEARCH_MIN_CHARACTERS: usize = 2;

/// Most characters in an excerpt, without its ellipses.
const EXCERPT_LENGTH: usize = 100;

/// Characters kept before the first match when a long line is cut.
const EXCERPT_LEAD: usize = 30;

/// The text of a document that the search looks at.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchableText {
    /// The document's title.
    pub title: String,
    /// Everything else, one line per block, value or element of a
    /// whiteboard.
    pub body: String,
}

impl SearchableText {
    /// The searchable text of `page`: its title, then as the body the text
    /// of each block that has some (an inline object such as a mention
    /// becomes a space), each cell of its tables, the names of its files, and its text, URL, email
    /// and phone values when it is a database row.
    pub fn of_page(page: &Page) -> Self {
        let mut lines: Vec<String> = Vec::new();
        for block in &page.blocks {
            if let Some(table) = &block.table {
                let cells = table.rows().iter().flatten();
                lines.extend(cells.filter(|cell| !cell.trim().is_empty()).cloned());
                continue;
            }
            let holds_text = block.kind.has_text() || block.kind.holds_file_name();
            if block.kind == BlockKind::Title || !holds_text {
                continue;
            }
            let text = block.text.replace(INLINE_OBJECT_CHARACTER, " ");
            if !text.trim().is_empty() {
                lines.push(text);
            }
        }
        for entry in page.properties.entries() {
            if let PropertyValue::Text(text)
            | PropertyValue::Url(text)
            | PropertyValue::Email(text)
            | PropertyValue::Phone(text) = &entry.value
                && !text.trim().is_empty()
            {
                lines.push(text.clone());
            }
        }
        Self {
            title: page.title().to_string(),
            body: lines.join("\n"),
        }
    }

    /// The searchable text of `whiteboard`: its title, then as the body
    /// the text of its elements (shapes, texts, sections, arrows, tables)
    /// and the names of its files. What is drawn by hand isn't read.
    pub fn of_whiteboard(whiteboard: &Whiteboard) -> Self {
        let mut lines: Vec<&str> = Vec::new();
        for element in &whiteboard.elements {
            match &element.kind {
                ElementKind::Table(table) => {
                    lines.extend(table.rows().iter().flatten().map(String::as_str));
                }
                ElementKind::File { name, .. } => lines.push(name),
                _ => lines.extend(element.text()),
            }
        }
        lines.retain(|line| !line.trim().is_empty());
        Self {
            title: whiteboard.title.clone(),
            body: lines.join("\n"),
        }
    }

    /// Whether every one of `words` (from [`search_words`]) starts a word
    /// of the title or the body. No words match nothing.
    pub fn matches(&self, words: &[String]) -> bool {
        if words.is_empty() {
            return false;
        }
        let document_words: Vec<String> = words_in(&self.title)
            .chain(words_in(&self.body))
            .map(|(_, word)| word)
            .collect();
        words.iter().all(|query_word| {
            document_words
                .iter()
                .any(|document_word| document_word.starts_with(query_word.as_str()))
        })
    }
}

/// Whether `character` belongs to a word: letters, digits, and the accents
/// that follow a letter in decomposed text. Everything else separates words.
fn is_word_character(character: char) -> bool {
    character.is_alphanumeric() || is_combining_mark(character)
}

/// The words of `text`, each with where it is in `text` (bytes) and its
/// comparable form (lowercase, without accents).
fn words_in(text: &str) -> impl Iterator<Item = (Range<usize>, String)> + '_ {
    let mut characters = text.char_indices().peekable();
    std::iter::from_fn(move || {
        // Skip to the start of the next word.
        while let Some(&(_, character)) = characters.peek() {
            if is_word_character(character) {
                break;
            }
            characters.next();
        }
        let (start, _) = *characters.peek()?;
        let mut end = start;
        while let Some(&(index, character)) = characters.peek() {
            if !is_word_character(character) {
                break;
            }
            end = index + character.len_utf8();
            characters.next();
        }
        Some((start..end, comparable_text(&text[start..end])))
    })
    .filter(|(_, word)| !word.is_empty())
}

/// The words of a query, in their comparable form (lowercase, without
/// accents), each once, in the order typed. Punctuation and spaces only
/// separate words.
///
/// ```
/// assert_eq!(atelier_core::search_words("Été, à OSAKA été"), ["ete", "a", "osaka"]);
/// ```
pub fn search_words(query: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    for (_, word) in words_in(query) {
        if !words.contains(&word) {
            words.push(word);
        }
    }
    words
}

/// Whether `title` holds every one of `words` at the start of one of its
/// words: "trip osaka" finds "Trip to Osaka".
pub(crate) fn title_holds_words(title: &str, words: &[String]) -> bool {
    SearchableText {
        title: title.to_string(),
        body: String::new(),
    }
    .matches(words)
}

/// Where a search query is first found in a page's blocks (see
/// [`first_match`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockMatch {
    /// The index of the block in the page.
    pub block_index: usize,
    /// The row and the column of the cell holding the word, when the block
    /// is a table.
    pub cell: Option<(usize, usize)>,
    /// Where the first matched word is in the block's text, or in the
    /// cell's (bytes, on character boundaries).
    pub word: Range<usize>,
}

/// Where `words` (from [`search_words`]) are first found in `page`: the
/// first block, after the title, holding a word that starts with one of
/// them, the way [`excerpt`] finds its line. Only the blocks the search
/// reads are looked at (text blocks, tables and file names). `None` when the
/// title or a row's value matched, not a block: the app then opens the
/// page at its top.
///
/// ```
/// use atelier_core::{Page, first_match, search_words};
///
/// let mut page = Page::new("Trip");
/// page.blocks[1].text = "Book the ryokan".to_string();
/// let found = first_match(&page, &search_words("ryo")).unwrap();
/// assert_eq!((found.block_index, found.word), (1, 9..15));
/// ```
pub fn first_match(page: &Page, words: &[String]) -> Option<BlockMatch> {
    page.blocks
        .iter()
        .enumerate()
        .filter(|(_, block)| {
            block.kind != BlockKind::Title
                && (block.kind.has_text()
                    || block.kind.holds_file_name()
                    || block.kind == BlockKind::Table)
        })
        .find_map(|(block_index, block)| {
            let Some(table) = &block.table else {
                let word = first_word_found(&block.text, words)?;
                return Some(BlockMatch {
                    block_index,
                    cell: None,
                    word,
                });
            };
            table.rows().iter().enumerate().find_map(|(row, cells)| {
                cells.iter().enumerate().find_map(|(column, text)| {
                    Some(BlockMatch {
                        block_index,
                        cell: Some((row, column)),
                        word: first_word_found(text, words)?,
                    })
                })
            })
        })
}

/// Where the first word of `text` starting with one of `words` is.
fn first_word_found(text: &str, words: &[String]) -> Option<Range<usize>> {
    words_in(text)
        .find(|(_, word)| {
            words
                .iter()
                .any(|query_word| word.starts_with(query_word.as_str()))
        })
        .map(|(range, _)| range)
}

/// A piece of a document's body where the query was found, to show under
/// its title in the results.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Excerpt {
    /// The text shown: one line of the body, cut around the first match
    /// with "…" when it is long.
    pub text: String,
    /// Where the matched words are in `text` (bytes, on character
    /// boundaries), in order, never overlapping.
    pub highlights: Vec<Range<usize>>,
}

/// The excerpt of `body` for `words`: the first line where one of them
/// starts a word, with every such word highlighted. `None` when no line
/// holds any of them (the query matched the title only).
pub fn excerpt(body: &str, words: &[String]) -> Option<Excerpt> {
    let is_match = |word: &str| {
        words
            .iter()
            .any(|query_word| word.starts_with(query_word.as_str()))
    };
    let (line, highlights) = body.lines().find_map(|line| {
        let highlights: Vec<Range<usize>> = words_in(line)
            .filter(|(_, word)| is_match(word))
            .map(|(range, _)| range)
            .collect();
        (!highlights.is_empty()).then_some((line, highlights))
    })?;
    Some(cut_around(line, highlights))
}

/// `line` cut to at most [`EXCERPT_LENGTH`] characters around its first
/// highlight, on word boundaries, with "…" where text was left out.
fn cut_around(line: &str, highlights: Vec<Range<usize>>) -> Excerpt {
    if line.chars().count() <= EXCERPT_LENGTH {
        return Excerpt {
            text: line.to_string(),
            highlights,
        };
    }
    let first_match = highlights[0].start;
    // Start a few characters before the first match, at a word's start.
    let lead_start = line[..first_match]
        .char_indices()
        .rev()
        .nth(EXCERPT_LEAD - 1)
        .map_or(0, |(index, _)| index);
    let start = if lead_start == 0 {
        0
    } else {
        line[lead_start..first_match]
            .find(char::is_whitespace)
            .map_or(first_match, |space| {
                let after_space = lead_start + space;
                after_space + line[after_space..].chars().next().map_or(0, char::len_utf8)
            })
    };
    // End at most EXCERPT_LENGTH characters later, before a word's start,
    // but never inside the first match.
    let mut end = line[start..]
        .char_indices()
        .nth(EXCERPT_LENGTH)
        .map_or(line.len(), |(index, _)| start + index);
    if end < line.len()
        && let Some(space) = line[start..end].rfind(char::is_whitespace)
        && start + space >= highlights[0].end
    {
        end = start + space;
    }
    let lead = if start > 0 { "…" } else { "" };
    let tail = if end < line.len() { "…" } else { "" };
    let shift = lead.len();
    Excerpt {
        text: format!("{lead}{}{tail}", line[start..end].trim_end()),
        highlights: highlights
            .into_iter()
            .filter(|range| range.start >= start && range.end <= end)
            .map(|range| range.start - start + shift..range.end - start + shift)
            .collect(),
    }
}

/// What a search looks at. A keyword typed alone in the search field, then
/// Tab, turns into one (see [`SearchFilter::from_keyword`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SearchFilter {
    /// Titles and content of every document outside the Bin.
    #[default]
    Everything,
    /// Like `Everything`, with pages (and database rows) before databases
    /// and whiteboards.
    PagesFirst,
    /// The names of databases only.
    Databases,
    /// The titles of whiteboards only.
    Whiteboards,
    /// The titles of every document, not their content.
    Titles,
    /// Titles and content of the documents in the Bin.
    Bin,
    /// Titles and content of what a document contains: a page's sub-pages,
    /// a database's rows, a whiteboard's cards, at any depth.
    Inside(DocumentId),
}

impl SearchFilter {
    /// The filter a keyword of the search field stands for, case ignored:
    /// "db" or "database", "page" or "pages", "wb" or "whiteboard", "title"
    /// or "titles", "bin". `None` for any other text.
    ///
    /// ```
    /// use atelier_core::SearchFilter;
    ///
    /// assert_eq!(SearchFilter::from_keyword(" DB "), Some(SearchFilter::Databases));
    /// assert_eq!(SearchFilter::from_keyword("dbx"), None);
    /// ```
    pub fn from_keyword(keyword: &str) -> Option<Self> {
        match keyword.trim().to_lowercase().as_str() {
            "db" | "database" | "databases" => Some(Self::Databases),
            "page" | "pages" => Some(Self::PagesFirst),
            "wb" | "whiteboard" | "whiteboards" => Some(Self::Whiteboards),
            "title" | "titles" => Some(Self::Titles),
            "bin" => Some(Self::Bin),
            _ => None,
        }
    }

    /// Whether the documents' content is searched, not only their titles.
    pub fn searches_content(self) -> bool {
        !matches!(self, Self::Databases | Self::Whiteboards | Self::Titles)
    }
}

/// One document found by [`Workspace::search`](crate::Workspace::search).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchResult {
    /// The document found.
    pub document: DocumentId,
    /// Where its content matched, `None` when its title did.
    pub excerpt: Option<Excerpt>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::Block;

    fn words(query: &str) -> Vec<String> {
        search_words(query)
    }

    fn highlighted(excerpt: &Excerpt) -> Vec<&str> {
        excerpt
            .highlights
            .iter()
            .map(|range| &excerpt.text[range.clone()])
            .collect()
    }

    #[test]
    fn query_words_ignore_case_accents_punctuation_and_repeats() {
        assert_eq!(words("  Café-CRÈME, café! "), ["cafe", "creme"]);
        assert!(words(" ,;- ").is_empty());
    }

    #[test]
    fn decomposed_accents_stay_inside_their_word() {
        // "é" written as "e" followed by a combining accent.
        assert_eq!(words("e\u{301}te\u{301}"), ["ete"]);
    }

    #[test]
    fn every_query_word_must_start_a_word_of_the_document() {
        let text = SearchableText {
            title: "Trip to Osaka".to_string(),
            body: "Book the ryokan\nBudget: 300 €".to_string(),
        };
        assert!(text.matches(&words("osa")));
        assert!(text.matches(&words("trip RYO bud")));
        assert!(text.matches(&words("300")));
        assert!(
            !text.matches(&words("saka")),
            "inside a word is not a start"
        );
        assert!(!text.matches(&words("osaka kyoto")), "every word is needed");
        assert!(!text.matches(&[]));
    }

    #[test]
    fn a_page_body_holds_its_text_blocks_files_and_text_values() {
        let mut page = Page::from_blocks(vec![
            Block::new(BlockKind::Title, "Notes"),
            Block::new(
                BlockKind::Paragraph,
                format!("See {INLINE_OBJECT_CHARACTER}today"),
            ),
            Block::new(BlockKind::Paragraph, "   "),
            Block::new(BlockKind::Divider, ""),
            Block::new(BlockKind::Code, "let a = 1;\nlet b = 2;"),
        ]);
        let link = crate::database::Property::new("Link", crate::database::PropertyType::Url);
        let note = crate::database::Property::new("Note", crate::database::PropertyType::Text);
        let done = crate::database::Property::new("Done", crate::database::PropertyType::Checkbox);
        let properties = &mut page.properties;
        properties.set(&link, PropertyValue::Url("https://example.org".to_string()));
        properties.set(&note, PropertyValue::Text(String::new()));
        properties.set(&done, PropertyValue::Checkbox(true));
        let text = SearchableText::of_page(&page);
        assert_eq!(text.title, "Notes");
        assert_eq!(
            text.body,
            "See  today\nlet a = 1;\nlet b = 2;\nhttps://example.org"
        );
    }

    #[test]
    fn a_whiteboard_is_searched_by_the_text_of_its_elements() {
        use crate::text_table::TextTable;
        use crate::whiteboard::{CanvasRect, Shape, ShapeForm, TABLE_CELL_SIZE, WhiteboardElement};
        let mut board = Whiteboard::new("Plans");
        let mut shape = Shape::new(ShapeForm::Ellipse);
        shape.text = "Ryokan".to_string();
        let mut table = TextTable::new(2, 2);
        table.set_cell(1, 1, "onsen");
        for kind in [ElementKind::Shape(shape), ElementKind::Table(table)] {
            board.add_element(WhiteboardElement::new(
                kind,
                CanvasRect::new(Default::default(), TABLE_CELL_SIZE),
            ));
        }
        let text = SearchableText::of_whiteboard(&board);
        assert_eq!(text.body, "Ryokan\nonsen");
        assert!(text.matches(&search_words("plan onsen")));
    }

    #[test]
    fn a_whiteboard_is_searched_by_its_title() {
        let text = SearchableText::of_whiteboard(&Whiteboard::new("Plans"));
        assert_eq!(text.title, "Plans");
        assert!(text.body.is_empty());
    }

    #[test]
    fn an_excerpt_is_the_first_line_with_a_match_all_its_matches_highlighted() {
        let body = "Nothing here\nThe ryokan in Osaka, then another ryokan";
        let found = excerpt(body, &words("ryo")).unwrap();
        assert_eq!(found.text, "The ryokan in Osaka, then another ryokan");
        assert_eq!(highlighted(&found), ["ryokan", "ryokan"]);
        assert_eq!(excerpt(body, &words("kyoto")), None);
    }

    #[test]
    fn accented_matches_are_highlighted_on_the_text_as_written() {
        let found = excerpt("Un CAFÉ crème", &words("cafe creme")).unwrap();
        assert_eq!(highlighted(&found), ["CAFÉ", "crème"]);
    }

    #[test]
    fn a_long_line_is_cut_around_its_first_match_on_word_boundaries() {
        let before = "word ".repeat(40);
        let after = " tail".repeat(40);
        let body = format!("{before}ryokan{after}");
        let found = excerpt(&body, &words("ryokan")).unwrap();
        assert!(found.text.starts_with("…word "), "{}", found.text);
        assert!(found.text.ends_with(" tail…"), "{}", found.text);
        assert!(found.text.chars().count() <= EXCERPT_LENGTH + 2);
        assert_eq!(highlighted(&found), ["ryokan"]);
    }

    #[test]
    fn a_long_line_with_a_match_at_its_start_is_cut_at_its_end_only() {
        let body = format!("ryokan{}", " tail".repeat(40));
        let found = excerpt(&body, &words("ryokan")).unwrap();
        assert!(found.text.starts_with("ryokan"));
        assert!(found.text.ends_with('…'));
        assert_eq!(highlighted(&found), ["ryokan"]);
    }

    #[test]
    fn the_first_match_is_the_first_block_holding_a_query_word() {
        let page = Page::from_blocks(vec![
            Block::new(BlockKind::Title, "Ryokan notes"),
            Block::new(BlockKind::Paragraph, "Nothing here"),
            Block::new(BlockKind::Divider, ""),
            Block::new(
                BlockKind::Paragraph,
                format!("See {INLINE_OBJECT_CHARACTER} the Ryōkan"),
            ),
            Block::new(BlockKind::Paragraph, "ryokan again"),
        ]);
        let found = first_match(&page, &words("ryokan")).unwrap();
        assert_eq!(found.block_index, 3);
        assert_eq!(
            &page.blocks[3].text[found.word], "Ryōkan",
            "accents ignored"
        );
    }

    #[test]
    fn a_match_in_the_title_only_has_no_block() {
        let page = Page::new("Ryokan notes");
        assert_eq!(first_match(&page, &words("ryokan")), None);
        assert_eq!(first_match(&page, &[]), None);
    }

    #[test]
    fn a_file_name_is_a_match_too() {
        let file = crate::ids::AssetId::new();
        let page = Page::from_blocks(vec![
            Block::new(BlockKind::Title, "Papers"),
            Block::new(BlockKind::File { file, size: 3 }, "invoice.pdf"),
        ]);
        assert_eq!(
            first_match(&page, &words("invoice")).unwrap().block_index,
            1
        );
    }

    #[test]
    fn keywords_turn_into_filters_whatever_their_case() {
        assert_eq!(
            SearchFilter::from_keyword("DB"),
            Some(SearchFilter::Databases)
        );
        assert_eq!(
            SearchFilter::from_keyword("Database"),
            Some(SearchFilter::Databases)
        );
        assert_eq!(
            SearchFilter::from_keyword("Page"),
            Some(SearchFilter::PagesFirst)
        );
        assert_eq!(
            SearchFilter::from_keyword("wb"),
            Some(SearchFilter::Whiteboards)
        );
        assert_eq!(
            SearchFilter::from_keyword("Whiteboard"),
            Some(SearchFilter::Whiteboards)
        );
        assert_eq!(
            SearchFilter::from_keyword("titles"),
            Some(SearchFilter::Titles)
        );
        assert_eq!(SearchFilter::from_keyword("Bin"), Some(SearchFilter::Bin));
        assert_eq!(SearchFilter::from_keyword("osaka"), None);
        assert_eq!(SearchFilter::from_keyword(""), None);
    }

    #[test]
    fn only_some_filters_search_the_content() {
        assert!(SearchFilter::Everything.searches_content());
        assert!(SearchFilter::Bin.searches_content());
        assert!(!SearchFilter::Databases.searches_content());
        assert!(!SearchFilter::Titles.searches_content());
    }

    #[test]
    fn the_cells_of_a_table_are_found_where_they_are() {
        let mut page = Page::new("Trip");
        let index = page.place_table_block(1);
        let table = page.blocks[index].table.as_mut().unwrap();
        table.set_cell(0, 1, "Day");
        table.set_cell(2, 0, "The Ryōkan");
        assert_eq!(SearchableText::of_page(&page).body, "Day\nThe Ryōkan");
        let found = first_match(&page, &search_words("ryokan")).unwrap();
        assert_eq!((found.block_index, found.cell), (index, Some((2, 0))));
        assert_eq!(&"The Ryōkan"[found.word], "Ryōkan");
    }
}
