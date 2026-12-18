//! The page an import writes about itself (ADR 0062): what was imported,
//! then every conversion, page by page, each page's title linking to it
//! and each conversion to the blocks it concerns.
//!
//! It is an ordinary page, made of ordinary blocks: it is kept, searched,
//! edited and deleted like any other.

use super::{ImportReport, ReportedNote};
use crate::block::{Block, BlockKind, INLINE_OBJECT_CHARACTER, TextMark, TextStyle};
use crate::dates::CalendarDate;
use crate::ids::{BlockId, DocumentId};
use crate::internal_link::{block_address, document_address};
use crate::page::Page;

/// The title of a report page.
const REPORT_TITLE: &str = "Import report";

/// How many blocks a line links to before saying how many more there are.
const LINKS_PER_NOTE: usize = 10;

/// How many characters of a block its link shows.
const EXCERPT_CHARACTERS: usize = 30;

/// Builds the report's page, imported on `date`. `excerpt` gives a few
/// words of an imported block, `None` when it isn't there. `None` when
/// there is nothing to report: nothing was converted or left out.
pub(super) fn report_page(
    report: &ImportReport,
    date: CalendarDate,
    excerpt: impl Fn(DocumentId, BlockId) -> Option<String>,
) -> Option<Page> {
    if report.pages.is_empty() && report.notes.is_empty() {
        return None;
    }
    let mut blocks = vec![
        Block::new(BlockKind::Title, REPORT_TITLE),
        summary(report.created.len(), date),
    ];
    blocks.extend(report.notes.iter().map(|note| bullet(note)));
    for page in &report.pages {
        let title = if page.title.trim().is_empty() {
            "Untitled"
        } else {
            &page.title
        };
        let mut heading = Block::new(BlockKind::Heading3, title);
        heading.marks = vec![TextMark::new(
            0..title.len(),
            TextStyle::Link {
                url: document_address(page.page),
            },
        )];
        blocks.push(heading);
        blocks.extend(
            page.notes
                .iter()
                .map(|note| note_line(page.page, note, &excerpt)),
        );
    }
    Some(Page::from_blocks(blocks))
}

/// The first paragraph: how many documents came in, and when.
fn summary(documents: usize, date: CalendarDate) -> Block {
    let plural = if documents == 1 { "" } else { "s" };
    let mut text = format!("{documents} document{plural} imported on ");
    let date_at = text.len();
    text.push(INLINE_OBJECT_CHARACTER);
    let date_range = date_at..text.len();
    text.push_str(". Everything that was converted or left out is listed below.");
    let mut block = Block::new(BlockKind::Paragraph, text);
    block.marks = vec![TextMark::new(
        date_range,
        TextStyle::Date { date: date.into() },
    )];
    block
}

/// The first words of `block`, or what it is when it has no text.
pub(super) fn excerpt(block: &Block) -> String {
    let text: String = block
        .text
        .chars()
        .filter(|&character| character != INLINE_OBJECT_CHARACTER)
        .map(|character| if character == '\n' { ' ' } else { character })
        .collect();
    let text = text.trim();
    if text.is_empty() {
        return match block.kind {
            BlockKind::Image { .. } | BlockKind::LinkedImage { .. } => "an image",
            BlockKind::DatabaseView { .. } => "a database",
            BlockKind::Divider => "a divider",
            BlockKind::Table => "a table",
            BlockKind::Page { .. } => "a sub-page",
            BlockKind::WhiteboardEmbed { .. } => "a whiteboard preview",
            _ => "this block",
        }
        .to_string();
    }
    let mut shown: String = text.chars().take(EXCERPT_CHARACTERS).collect();
    if shown.len() < text.len() {
        shown.truncate(shown.trim_end().len());
        shown.push('…');
    }
    shown
}

/// A note of `page` as a bulleted line, followed by a link to each block it
/// concerns: “the block's first words”.
fn note_line(
    page: DocumentId,
    note: &ReportedNote,
    excerpt: &impl Fn(DocumentId, BlockId) -> Option<String>,
) -> Block {
    let mut line = bullet(&note.message);
    let found: Vec<(BlockId, String)> = note
        .blocks
        .iter()
        .filter_map(|&block| Some((block, excerpt(page, block)?)))
        .collect();
    for (place, (block, words)) in found.iter().take(LINKS_PER_NOTE).enumerate() {
        line.text.push_str(if place == 0 { ": " } else { ", " });
        let start = line.text.len();
        line.text.push_str(&format!("“{words}”"));
        line.marks.push(TextMark::new(
            start..line.text.len(),
            TextStyle::Link {
                url: block_address(page, *block),
            },
        ));
    }
    if found.len() > LINKS_PER_NOTE {
        let more = found.len() - LINKS_PER_NOTE;
        line.text.push_str(&format!(" and {more} more"));
    }
    line
}

/// A note as a bulleted line, starting with a capital letter.
fn bullet(note: &str) -> Block {
    let mut characters = note.chars();
    let sentence: String = match characters.next() {
        Some(first) => first.to_uppercase().chain(characters).collect(),
        None => String::new(),
    };
    Block::new(BlockKind::Bulleted, sentence)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::DocumentId;
    use crate::internal_link::{linked_block, linked_document};
    use crate::workspace::ImportedPageNotes;

    fn today() -> CalendarDate {
        CalendarDate::today()
    }

    #[test]
    fn an_import_with_nothing_to_report_writes_no_page() {
        let report = ImportReport {
            created: vec![DocumentId::new()],
            ..ImportReport::default()
        };
        assert_eq!(report_page(&report, today(), |_, _| None), None);
    }

    #[test]
    fn the_report_lists_each_page_under_a_link_to_it() {
        let trip = DocumentId::new();
        let report = ImportReport {
            created: vec![trip],
            pages: vec![ImportedPageNotes {
                page: trip,
                title: "Trip".into(),
                notes: vec![ReportedNote {
                    message: "colours were left out".into(),
                    blocks: Vec::new(),
                }],
            }],
            notes: vec!["files no note uses weren't imported: 2".into()],
            report_page: None,
            web_covers: Vec::new(),
        };
        let page = report_page(&report, today(), |_, _| None).unwrap();
        assert_eq!(page.validate(), Ok(()));
        let lines: Vec<(BlockKind, &str)> = page
            .blocks
            .iter()
            .map(|block| (block.kind, block.text.as_str()))
            .collect();
        assert_eq!(lines[0], (BlockKind::Title, "Import report"));
        assert!(lines[1].1.starts_with("1 document imported on "));
        assert_eq!(
            lines[2..],
            [
                (
                    BlockKind::Bulleted,
                    "Files no note uses weren't imported: 2"
                ),
                (BlockKind::Heading3, "Trip"),
                (BlockKind::Bulleted, "Colours were left out"),
            ]
        );
        let TextStyle::Link { url } = &page.blocks[3].marks[0].style else {
            panic!("the title is a link");
        };
        assert_eq!(linked_document(url), Some(trip));
    }

    #[test]
    fn a_note_links_to_each_of_its_blocks_up_to_a_limit() {
        let page = DocumentId::new();
        let blocks: Vec<BlockId> = (0..12).map(|_| BlockId::new()).collect();
        let note = ReportedNote {
            message: "colours were left out".into(),
            blocks: blocks.clone(),
        };
        let line = note_line(page, &note, &|_, _| Some("Day 1".into()));
        assert!(
            line.text
                .starts_with("Colours were left out: “Day 1”, “Day 1”")
        );
        assert!(line.text.ends_with(" and 2 more"));
        assert_eq!(line.marks.len(), LINKS_PER_NOTE);
        let TextStyle::Link { url } = &line.marks[1].style else {
            panic!("an excerpt is a link");
        };
        assert_eq!(linked_block(url), Some(blocks[1]));
        assert_eq!(&line.text[line.marks[1].range.clone()], "“Day 1”");
    }

    #[test]
    fn an_excerpt_is_short_and_names_a_block_without_text() {
        let long = Block::new(BlockKind::Paragraph, "é".repeat(80));
        assert_eq!(
            excerpt(&long),
            format!("{}…", "é".repeat(EXCERPT_CHARACTERS))
        );
        assert_eq!(excerpt(&Block::new(BlockKind::Divider, "")), "a divider");
    }
}
