//! The page an import writes about itself (ADR 0062): what was imported,
//! then every conversion, page by page, each page's title linking to it.
//!
//! It is an ordinary page, made of ordinary blocks: it is kept, searched,
//! edited and deleted like any other.

use super::ImportReport;
use crate::block::{Block, BlockKind, INLINE_OBJECT_CHARACTER, TextMark, TextStyle};
use crate::dates::CalendarDate;
use crate::internal_link::document_address;
use crate::page::Page;

/// The title of a report page.
const REPORT_TITLE: &str = "Import report";

/// Builds the report's page, imported on `date`. `None` when there is
/// nothing to report: nothing was converted or left out.
pub(super) fn report_page(report: &ImportReport, date: CalendarDate) -> Option<Page> {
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
        blocks.extend(page.notes.iter().map(|note| bullet(note)));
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
    use crate::internal_link::linked_document;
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
        assert_eq!(report_page(&report, today()), None);
    }

    #[test]
    fn the_report_lists_each_page_under_a_link_to_it() {
        let trip = DocumentId::new();
        let report = ImportReport {
            created: vec![trip],
            pages: vec![ImportedPageNotes {
                page: trip,
                title: "Trip".into(),
                notes: vec!["colours were left out".into()],
            }],
            notes: vec!["files no note uses weren't imported: 2".into()],
            report_page: None,
        };
        let page = report_page(&report, today()).unwrap();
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
}
