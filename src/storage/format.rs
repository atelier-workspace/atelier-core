//! The format a page is saved in: a format version, then the page encoded
//! with postcard (compact binary).
//!
//! ```text
//! ┌───────────────────┬──────────────────────────────────────────┐
//! │ version (2 bytes) │ the page: id, parent, icon, blocks…      │
//! └───────────────────┴──────────────────────────────────────────┘
//! ```
//!
//! Postcard writes fields **by position, not by name**, and an enum variant
//! **by its number** (`Title` is 0, `Paragraph` is 1…). Saves stay
//! readable only if the saved types keep their shape:
//!
//! - never reorder the fields of `Page` or `Block`, or the variants of
//!   `BlockKind`;
//! - a new `BlockKind` variant goes **last**;
//! - any other change (a new field, a renamed variant…) needs a new
//!   [`PAGE_FORMAT_VERSION`], and [`decode_page`] keeps reading the older
//!   versions and converts them.
//!
//! The test `the_saved_bytes_of_a_known_page_never_change` fails as soon as
//! one of these rules is broken by accident.

use std::fmt;

use crate::page::{InvariantError, Page};

/// The version written in front of every saved page. Raised whenever the
/// saved shape of a page changes (see the module documentation).
pub const PAGE_FORMAT_VERSION: u16 = 1;

/// Number of bytes taken by the version, in front of the page.
const VERSION_LENGTH: usize = 2;

/// Why saved bytes could not be read back as a page.
///
/// If this happens with data the app saved itself, the file is damaged or
/// was written by a newer version of Atelier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageFormatError {
    /// Fewer bytes than the version needs.
    TooShort,
    /// Written by a version of the format this build doesn't know (a newer
    /// Atelier, most likely).
    UnknownVersion(u16),
    /// The bytes after the version are not a page.
    Damaged(String),
    /// The bytes are a page, but one that breaks a page rule: saving never
    /// produces that, so the data was changed or damaged.
    InvalidPage(InvariantError),
}

impl fmt::Display for PageFormatError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PageFormatError::TooShort => {
                write!(formatter, "the saved page is too short to be read")
            }
            PageFormatError::UnknownVersion(version) => write!(
                formatter,
                "the page was saved in format version {version}, which this version of Atelier can't read"
            ),
            PageFormatError::Damaged(reason) => {
                write!(formatter, "the saved page is damaged: {reason}")
            }
            PageFormatError::InvalidPage(error) => {
                write!(formatter, "the saved page is not a valid page: {error}")
            }
        }
    }
}

impl std::error::Error for PageFormatError {}

/// Turns a page into the bytes that are saved: the format version, then
/// the page.
///
/// ```
/// use atelier_core::{Page, decode_page, encode_page};
///
/// let page = Page::new("Ideas");
/// let bytes = encode_page(&page);
/// assert_eq!(decode_page(&bytes), Ok(page));
/// ```
pub fn encode_page(page: &Page) -> Vec<u8> {
    let mut bytes = PAGE_FORMAT_VERSION.to_le_bytes().to_vec();
    // Postcard only fails on types it can't represent, and a page holds
    // none: strings, numbers, ids and enums.
    let encoded_page = postcard::to_allocvec(page).expect("every part of a page can be encoded");
    bytes.extend_from_slice(&encoded_page);
    bytes
}

/// Reads back a page saved by [`encode_page`], and checks that it respects
/// every page rule.
///
/// Fails if the bytes are too short, come from an unknown format version,
/// are damaged, or hold an invalid page: a damaged save is reported, never
/// shown as a broken page.
pub fn decode_page(bytes: &[u8]) -> Result<Page, PageFormatError> {
    if bytes.len() < VERSION_LENGTH {
        return Err(PageFormatError::TooShort);
    }
    let (version_bytes, page_bytes) = bytes.split_at(VERSION_LENGTH);
    let version = u16::from_le_bytes([version_bytes[0], version_bytes[1]]);
    let page: Page = match version {
        1 => decode_version_1(page_bytes)?,
        unknown => return Err(PageFormatError::UnknownVersion(unknown)),
    };
    page.validate().map_err(PageFormatError::InvalidPage)?;
    Ok(page)
}

/// Version 1: the page as it is today, nothing to convert. All the bytes
/// must be used: extra bytes mean the data is damaged.
fn decode_version_1(page_bytes: &[u8]) -> Result<Page, PageFormatError> {
    let (page, extra_bytes) = postcard::take_from_bytes::<Page>(page_bytes)
        .map_err(|error| PageFormatError::Damaged(error.to_string()))?;
    if !extra_bytes.is_empty() {
        return Err(PageFormatError::Damaged(format!(
            "{} unexpected bytes after the page",
            extra_bytes.len()
        )));
    }
    Ok(page)
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;
    use crate::block::{Block, BlockKind};
    use crate::ids::{BlockId, DocumentId};

    /// A page with fixed ids, so its saved bytes are always the same.
    fn known_page() -> Page {
        let block = |number: u128, kind, text: &str| Block {
            id: BlockId(Uuid::from_u128(number)),
            kind,
            text: text.to_string(),
        };
        let mut page = Page::from_blocks(vec![
            block(1, BlockKind::Title, "Kyoto"),
            block(2, BlockKind::Todo { checked: true }, "Book"),
            block(
                3,
                BlockKind::Page {
                    page: DocumentId(Uuid::from_u128(9)),
                },
                "",
            ),
        ]);
        page.id = DocumentId(Uuid::from_u128(7));
        page.parent = Some(DocumentId(Uuid::from_u128(8)));
        page.icon = Some("✈️".to_string());
        page
    }

    #[test]
    fn a_page_saved_then_read_back_is_identical() {
        let page = known_page();
        assert_eq!(decode_page(&encode_page(&page)), Ok(page));
    }

    #[test]
    fn saved_bytes_start_with_the_format_version() {
        let bytes = encode_page(&known_page());
        assert_eq!(bytes[..2], PAGE_FORMAT_VERSION.to_le_bytes());
    }

    #[test]
    fn the_saved_bytes_of_a_known_page_never_change() {
        // If this fails, the saved shape of a page changed: old saves can no
        // longer be read. Read the module documentation before updating it.
        let hex: String = encode_page(&known_page())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(hex, KNOWN_PAGE_BYTES);
    }

    /// The bytes of `known_page()` in format version 1, in hexadecimal.
    /// Ids are `10` (16 bytes) then their bytes, texts their length then
    /// their UTF-8 bytes, `01` before an optional value means "present".
    const KNOWN_PAGE_BYTES: &str = concat!(
        "0100",                                 // format version 1
        "1000000000000000000000000000000007",   // page id (16 bytes)
        "011000000000000000000000000000000008", // parent: Some, then its id
        "0106e29c88efb88f",                     // icon: Some, then "✈️" (6 bytes)
        "03",                                   // 3 blocks
        "1000000000000000000000000000000001",   // block 1: id
        "00054b796f746f",                       // Title (variant 0), "Kyoto"
        "1000000000000000000000000000000002",   // block 2: id
        "080104426f6f6b",                       // To-do (variant 8), ticked, "Book"
        "1000000000000000000000000000000003",   // block 3: id
        "0d1000000000000000000000000000000009", // Page block (variant 13), sub-page id
        "00",                                   // no text
    );

    #[test]
    fn an_unknown_version_is_refused() {
        let mut bytes = encode_page(&known_page());
        bytes[..2].copy_from_slice(&99u16.to_le_bytes());
        assert_eq!(
            decode_page(&bytes),
            Err(PageFormatError::UnknownVersion(99))
        );
    }

    #[test]
    fn too_few_bytes_are_refused() {
        assert_eq!(decode_page(&[]), Err(PageFormatError::TooShort));
        assert_eq!(decode_page(&[1]), Err(PageFormatError::TooShort));
    }

    #[test]
    fn a_cut_off_page_is_reported_as_damaged() {
        let bytes = encode_page(&known_page());
        let cut = &bytes[..bytes.len() - 3];
        assert!(matches!(decode_page(cut), Err(PageFormatError::Damaged(_))));
    }

    #[test]
    fn extra_bytes_after_the_page_are_reported_as_damaged() {
        let mut bytes = encode_page(&known_page());
        bytes.push(0);
        assert!(matches!(
            decode_page(&bytes),
            Err(PageFormatError::Damaged(_))
        ));
    }

    #[test]
    fn a_saved_page_that_breaks_a_page_rule_is_refused() {
        // No title: a page the editor can never produce.
        let page = Page::from_blocks(vec![Block::new(BlockKind::Paragraph, "orphan")]);
        assert_eq!(
            decode_page(&encode_page(&page)),
            Err(PageFormatError::InvalidPage(
                InvariantError::FirstBlockNotTitle
            ))
        );
    }

    #[test]
    fn errors_read_as_sentences() {
        assert_eq!(
            PageFormatError::UnknownVersion(3).to_string(),
            "the page was saved in format version 3, which this version of Atelier can't read"
        );
    }
}
