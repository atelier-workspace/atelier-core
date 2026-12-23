//! The format a page is saved in: a format version, then the page encoded
//! with postcard (compact binary).
//!
//! ```text
//! ┌───────────────────┬──────────────────────────────────────────────┐
//! │ version (2 bytes) │ the page: id, parent, icon, blocks, database │
//! └───────────────────┴──────────────────────────────────────────────┘
//! ```
//!
//! A whiteboard is saved the same way, with its own version
//! ([`WHITEBOARD_FORMAT_VERSION`], ADR 0025): [`encode_whiteboard`] and
//! [`decode_whiteboard`]. The same rules apply to `Whiteboard`,
//! `WhiteboardElement` and every type they hold as to pages. Its strokes
//! are saved apart, tile by tile ([`encode_strokes`], ADR 0068).
//!
//! A page's property values are saved apart, in the same way (a version,
//! then postcard), by [`encode_property_values`]: a database reads them for
//! all its rows without reading their blocks. The workspace's settings are
//! saved the same way too (`encode_settings`).
//!
//! History of the page format:
//!
//! - version 1: id, parent, icon, blocks;
//! - version 2 (databases, ADR 0008): `database` added last. Version 1
//!   pages are read as pages that are not databases;
//! - version 3 (nested blocks, ADR 0004): each block gains `depth` (last),
//!   and a toggle gains `open`;
//! - version 4 (the trash, ADR 0011): `trashed_at` added after `database`;
//! - version 5 (text styles, ADR 0013): each block gains `marks` (last);
//! - version 6 (a font per block, ADR 0013): each block gains `font` (last);
//! - version 7 (icons and covers): `icon` is an emoji or a symbol, and
//!   `cover` is added after `trashed_at`;
//! - version 8 (cover patterns): `cover` is an image or a pattern;
//! - version 9 (database views, ADR 0008): a database gains `views` (last);
//! - version 10 (property and view icons): a property and a view each gain
//!   `icon` (last). The property values went to version 2 at the same
//!   time: their property snapshots gain the same `icon`;
//! - version 11 (column widths): a view gains `column_widths` (last);
//! - version 12 (sorts): a view gains `sorts` (last);
//! - version 13 (filters): a view gains `filters` (last);
//! - version 14 (database view blocks, ADR 0023): each block gains `views`
//!   (last), the inline database block becomes a view block that is no
//!   longer its database's link, and a database gains `made_in_a_page`
//!   (last).
//! - version 15 (view settings, ADR 0051): each view gains, last, its row
//!   limit, its own column order, where its pages open, whether a view
//!   block shows its database's name, whether a board's columns are
//!   coloured and its cards' size; a database gains `locked` (last).
//! - version 16 (periods and reminders, ADR 0054): a date in the text
//!   gains its end and its reminder.
//! - version 17 (simple tables, ADR 0074): each block gains `table` (last),
//!   the cells of the new table block.
//! - version 18 (linked images, ADR 0080): the new `BlockKind::LinkedImage`
//!   and `BlockKind::Url` (last); no other shape changes.
//!
//! Postcard writes fields **by position, not by name**, and an enum variant
//! **by its number** (`Title` is 0, `Paragraph` is 1…). Saves stay
//! readable only if the saved types keep their shape:
//!
//! - never reorder the fields of `Page` or `Block`, or the variants of
//!   `BlockKind`;
//! - a new `BlockKind` variant goes **last**;
//! - any other change (a new field, a renamed variant…) needs a new
//!   [`PAGE_FORMAT_VERSION`].
//!
//! Until the first release, older versions are **not converted** (ADR
//! 0009): only prototypes wrote them, so [`decode_page`] refuses them with
//! [`PageFormatError::OlderPrototype`], and a new workspace is created.
//! From the first release on, each new version comes with the conversion
//! of the older ones.
//!
//! The test `the_saved_bytes_of_a_known_page_never_change` fails as soon as
//! one of these rules is broken by accident.

use std::fmt;
use std::sync::Arc;

use serde::Deserialize;

use crate::database::PagePropertiesValues;
use crate::page::{InvariantError, Page};
use crate::whiteboard::saved::WhiteboardV3;
use crate::whiteboard::{Stroke, Strokes, Whiteboard, WhiteboardError};
use crate::workspace::WorkspaceSettings;

/// The version written in front of every saved page. Raised whenever the
/// saved shape of a page changes (see the module documentation).
pub const PAGE_FORMAT_VERSION: u16 = 18;

/// The version written in front of every saved whiteboard. Raised
/// whenever the saved shape of a whiteboard changes.
///
/// History: version 1, the first whiteboards (ADR 0025): id, parent,
/// title, icon, date in the Bin, cards for sub-documents; version 2 (ADR
/// 0067): the cards become elements of every kind, and the scenes are
/// added after them; version 3 (ADR 0069): a shape's text and a free text
/// gain their font, last; version 4 (ADR 0108): an arrow gains the font of
/// its text, last.
pub const WHITEBOARD_FORMAT_VERSION: u16 = 4;

/// The whiteboards of Atelier 0.1.0, still read: its workspaces and its
/// Atelier files hold them.
const WHITEBOARD_FORMAT_VERSION_3: u16 = 3;

/// The version written in front of every saved tile of strokes (ADR 0068).
/// Raised whenever the saved shape of a stroke changes. Version 2 (the
/// PencilKit spike): inks, free colours, brushes, transform, mask, columns.
pub const STROKES_FORMAT_VERSION: u16 = 2;

/// The first strokes format (ADR 0068), still read: today's strokes hold
/// everything it held.
const STROKES_FORMAT_VERSION_1: u16 = 1;

/// The version written in front of every page's saved property values.
pub const PROPERTY_VALUES_FORMAT_VERSION: u16 = 3;

/// The version written in front of the saved settings of a workspace.
/// Raised whenever `WorkspaceSettings` changes shape (a new setting).
const SETTINGS_FORMAT_VERSION: u16 = 1;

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
    /// Written by an older prototype of Atelier, in a format version this
    /// build no longer reads (ADR 0009: no conversions before the first
    /// release).
    OlderPrototype(u16),
    /// Written by a version of the format this build doesn't know (a newer
    /// Atelier, most likely).
    UnknownVersion(u16),
    /// The bytes after the version are not a page.
    Damaged(String),
    /// The bytes are a page, but one that breaks a page rule: saving never
    /// produces that, so the data was changed or damaged.
    InvalidPage(InvariantError),
    /// The bytes are a whiteboard, but one that breaks a whiteboard rule.
    InvalidWhiteboard(WhiteboardError),
}

impl fmt::Display for PageFormatError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PageFormatError::TooShort => {
                write!(formatter, "the saved page is too short to be read")
            }
            PageFormatError::OlderPrototype(version) => write!(
                formatter,
                "the page was saved by an older prototype of Atelier (format version {version}), which this version no longer reads"
            ),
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
            PageFormatError::InvalidWhiteboard(error) => {
                write!(
                    formatter,
                    "the saved whiteboard is not a valid whiteboard: {error}"
                )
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
    let page = decode_page_unchecked(bytes)?;
    page.validate().map_err(PageFormatError::InvalidPage)?;
    Ok(page)
}

/// [`decode_page`], repairing a broken rule that can be repaired without
/// losing anything (ADR 0026), for opening a page in the workspace. Gives
/// the repaired page and the rule it broke, if it broke one.
///
/// A bug of an editing operation may save a page that breaks a rule;
/// refusing it would make the whole page unreadable. Repaired today:
/// blocks deeper than the tree allows, which go up until the block above
/// can be their parent. Every other broken rule still refuses the page.
pub(crate) fn decode_page_repairing(
    bytes: &[u8],
) -> Result<(Page, Option<InvariantError>), PageFormatError> {
    let mut page = decode_page_unchecked(bytes)?;
    match page.validate() {
        Ok(()) => Ok((page, None)),
        Err(broken_rule @ InvariantError::MisplacedDepth(_)) => {
            page.normalize_depths();
            page.validate().map_err(PageFormatError::InvalidPage)?;
            Ok((page, Some(broken_rule)))
        }
        Err(broken_rule) => Err(PageFormatError::InvalidPage(broken_rule)),
    }
}

/// The page in `bytes`, without checking its rules.
fn decode_page_unchecked(bytes: &[u8]) -> Result<Page, PageFormatError> {
    if bytes.len() < VERSION_LENGTH {
        return Err(PageFormatError::TooShort);
    }
    let (version_bytes, page_bytes) = bytes.split_at(VERSION_LENGTH);
    let version = u16::from_le_bytes([version_bytes[0], version_bytes[1]]);
    let page: Page = match version {
        PAGE_FORMAT_VERSION => decode_all::<Page>(page_bytes)?,
        1..PAGE_FORMAT_VERSION => return Err(PageFormatError::OlderPrototype(version)),
        unknown => return Err(PageFormatError::UnknownVersion(unknown)),
    };
    Ok(page)
}

/// Turns a whiteboard into the bytes that are saved: the format version,
/// then the whiteboard without its strokes ([`encode_strokes`]).
///
/// ```
/// use atelier_core::{Strokes, Whiteboard, decode_whiteboard, encode_whiteboard};
///
/// let board = Whiteboard::new("Trip ideas");
/// let bytes = encode_whiteboard(&board);
/// assert_eq!(decode_whiteboard(&bytes, Strokes::default()), Ok(board));
/// ```
pub fn encode_whiteboard(whiteboard: &Whiteboard) -> Vec<u8> {
    let mut bytes = WHITEBOARD_FORMAT_VERSION.to_le_bytes().to_vec();
    // Like a page, a whiteboard holds only strings, numbers, ids and enums.
    let encoded_whiteboard =
        postcard::to_allocvec(whiteboard).expect("every part of a whiteboard can be encoded");
    bytes.extend_from_slice(&encoded_whiteboard);
    bytes
}

/// Reads back a whiteboard saved by [`encode_whiteboard`], gives it its
/// `strokes`, saved apart, and checks its rules. One of format 3 (Atelier
/// 0.1.0) is read too, its arrows' text in the interface's font. Fails like
/// [`decode_page`].
pub fn decode_whiteboard(bytes: &[u8], strokes: Strokes) -> Result<Whiteboard, PageFormatError> {
    if bytes.len() < VERSION_LENGTH {
        return Err(PageFormatError::TooShort);
    }
    let (version_bytes, whiteboard_bytes) = bytes.split_at(VERSION_LENGTH);
    let version = u16::from_le_bytes([version_bytes[0], version_bytes[1]]);
    let mut whiteboard: Whiteboard = match version {
        WHITEBOARD_FORMAT_VERSION => decode_all(whiteboard_bytes)?,
        WHITEBOARD_FORMAT_VERSION_3 => decode_all::<WhiteboardV3>(whiteboard_bytes)?.into(),
        1..WHITEBOARD_FORMAT_VERSION_3 => return Err(PageFormatError::OlderPrototype(version)),
        unknown => return Err(PageFormatError::UnknownVersion(unknown)),
    };
    whiteboard.strokes = strokes;
    whiteboard
        .validate()
        .map_err(PageFormatError::InvalidWhiteboard)?;
    Ok(whiteboard)
}

/// Turns the strokes of a tile into the bytes that are saved: the format
/// version, then the strokes.
pub fn encode_strokes(strokes: &[Arc<Stroke>]) -> Vec<u8> {
    let mut bytes = STROKES_FORMAT_VERSION.to_le_bytes().to_vec();
    let strokes: Vec<&Stroke> = strokes.iter().map(Arc::as_ref).collect();
    let encoded_strokes =
        postcard::to_allocvec(&strokes).expect("a stroke holds only numbers and ids");
    bytes.extend_from_slice(&encoded_strokes);
    bytes
}

/// Reads back the strokes of a tile saved by [`encode_strokes`]. Their
/// rules are checked with their whiteboard ([`decode_whiteboard`]).
pub fn decode_strokes(bytes: &[u8]) -> Result<Vec<Stroke>, PageFormatError> {
    let (version, strokes) = bytes
        .split_first_chunk::<VERSION_LENGTH>()
        .ok_or(PageFormatError::TooShort)?;
    match u16::from_le_bytes(*version) {
        STROKES_FORMAT_VERSION => decode_all(strokes),
        STROKES_FORMAT_VERSION_1 => {
            let old: Vec<crate::whiteboard::StrokeV1> = decode_all(strokes)?;
            Ok(old.into_iter().map(Stroke::from).collect())
        }
        unknown => Err(PageFormatError::UnknownVersion(unknown)),
    }
}

/// Decodes postcard bytes that must hold exactly one `T`: extra bytes mean
/// the data is damaged.
fn decode_all<'bytes, T: Deserialize<'bytes>>(bytes: &'bytes [u8]) -> Result<T, PageFormatError> {
    let (decoded, extra_bytes) = postcard::take_from_bytes::<T>(bytes)
        .map_err(|error| PageFormatError::Damaged(error.to_string()))?;
    if !extra_bytes.is_empty() {
        return Err(PageFormatError::Damaged(format!(
            "{} unexpected bytes after the saved data",
            extra_bytes.len()
        )));
    }
    Ok(decoded)
}

/// Turns a page's property values into the bytes that are saved: the
/// format version, then the values.
pub fn encode_property_values(values: &PagePropertiesValues) -> Vec<u8> {
    let mut bytes = PROPERTY_VALUES_FORMAT_VERSION.to_le_bytes().to_vec();
    let encoded_values =
        postcard::to_allocvec(values).expect("every part of a property value can be encoded");
    bytes.extend_from_slice(&encoded_values);
    bytes
}

/// Reads back property values saved by [`encode_property_values`], and
/// checks their rules. Fails like [`decode_page`].
pub fn decode_property_values(bytes: &[u8]) -> Result<PagePropertiesValues, PageFormatError> {
    if bytes.len() < VERSION_LENGTH {
        return Err(PageFormatError::TooShort);
    }
    let (version_bytes, values_bytes) = bytes.split_at(VERSION_LENGTH);
    let version = u16::from_le_bytes([version_bytes[0], version_bytes[1]]);
    let values: PagePropertiesValues = match version {
        PROPERTY_VALUES_FORMAT_VERSION => decode_all(values_bytes)?,
        1..PROPERTY_VALUES_FORMAT_VERSION => return Err(PageFormatError::OlderPrototype(version)),
        unknown => return Err(PageFormatError::UnknownVersion(unknown)),
    };
    values.validate().map_err(|error| {
        PageFormatError::InvalidPage(InvariantError::InvalidPropertyValues(error))
    })?;
    Ok(values)
}

/// Turns a workspace's settings into bytes to save: the version, then
/// postcard.
pub(crate) fn encode_settings(settings: &WorkspaceSettings) -> Vec<u8> {
    let mut bytes = SETTINGS_FORMAT_VERSION.to_le_bytes().to_vec();
    let encoded_settings = postcard::to_allocvec(settings).expect("every setting can be encoded");
    bytes.extend_from_slice(&encoded_settings);
    bytes
}

/// Reads back settings saved by [`encode_settings`]. Fails like
/// [`decode_page`], and on a setting out of its range (a time of day of
/// 25:00).
pub(crate) fn decode_settings(bytes: &[u8]) -> Result<WorkspaceSettings, PageFormatError> {
    if bytes.len() < VERSION_LENGTH {
        return Err(PageFormatError::TooShort);
    }
    let (version_bytes, settings_bytes) = bytes.split_at(VERSION_LENGTH);
    let version = u16::from_le_bytes([version_bytes[0], version_bytes[1]]);
    let settings: WorkspaceSettings = match version {
        SETTINGS_FORMAT_VERSION => decode_all(settings_bytes)?,
        unknown => return Err(PageFormatError::UnknownVersion(unknown)),
    };
    if !settings.is_valid() {
        return Err(PageFormatError::Damaged(
            "a setting is out of its range".to_string(),
        ));
    }
    Ok(settings)
}

#[cfg(test)]
pub(crate) mod tests {
    use uuid::Uuid;

    use super::*;
    use crate::block::{Block, BlockKind};
    use crate::ids::{BlockId, DocumentId};
    use crate::ids::{ElementId, SceneId};
    use crate::whiteboard::{PenTilt, StrokePoint, StrokeTool};

    /// A page with fixed ids, so its saved bytes are always the same.
    fn known_page() -> Page {
        let block = |number: u128, kind, text: &str| Block {
            id: BlockId(Uuid::from_u128(number)),
            kind,
            text: text.to_string(),
            depth: 0,
            marks: Vec::new(),
            font: crate::block::BlockFont::Sans,
            views: Vec::new(),
            table: None,
            media: None,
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
        // The page block is a child of the to-do.
        page.blocks[2].depth = 1;
        page.id = DocumentId(Uuid::from_u128(7));
        page.parent = Some(DocumentId(Uuid::from_u128(8)));
        page.icon = Some(crate::page::PageIcon::emoji("✈️"));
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

    #[test]
    fn a_database_page_comes_back_identical() {
        assert_round_trip(&reading_list_page());
    }

    #[test]
    fn a_database_is_saved_as_its_fields_in_a_row() {
        // The saved shape of a database: its properties, the order of its
        // rows, its views, whether it was made in a page, then whether it
        // is locked, one after the other, however the code groups these
        // fields (ADR 0023, ADR 0051).
        let page = reading_list_page();
        let database = page.database.as_ref().unwrap();
        let fields_in_a_row = (
            database.source().properties(),
            database.source().rows(),
            database.views(),
            database.is_made_in_a_page(),
            database.is_locked(),
        );
        assert_eq!(
            postcard::to_allocvec(database).unwrap(),
            postcard::to_allocvec(&fields_in_a_row).unwrap()
        );
    }

    /// A database page using every saved part of a database: a row, a
    /// second property with an icon, and a second view with a hidden
    /// property, an icon, a column width, a sort and a filter.
    fn reading_list_page() -> Page {
        let mut page = Page::new_database("Reading list");
        if let Some(database) = &mut page.database {
            database.source_mut().add_row(DocumentId::new());
            let score = database
                .source_mut()
                .add_property("Score", crate::PropertyType::Text)
                .unwrap();
            let view = database
                .views_mut()
                .add_view("Short", crate::ViewLayout::Table);
            database
                .views_mut()
                .set_property_hidden(view, score, true)
                .unwrap();
            database
                .source_mut()
                .set_property_icon(score, Some(crate::PageIcon::emoji("⭐")))
                .unwrap();
            database
                .views_mut()
                .set_view_icon(view, Some(crate::PageIcon::symbol("book")))
                .unwrap();
            database
                .views_mut()
                .set_column_width(view, score, 240.)
                .unwrap();
            database
                .views_mut()
                .set_sort(view, score, crate::SortDirection::Descending)
                .unwrap();
            database
                .views_mut()
                .set_row_limit(view, crate::RowLimit::Hundred)
                .unwrap();
            database
                .views_mut()
                .add_filter(
                    view,
                    crate::Filter {
                        property: score,
                        condition: crate::FilterCondition::TextContains("good".into()),
                    },
                )
                .unwrap();
        }
        page
    }

    #[test]
    fn property_values_come_back_identical() {
        let score = crate::Property::new("Score", crate::PropertyType::Text);
        let mut values = PagePropertiesValues::new();
        values.set(&score, crate::PropertyValue::Text("Great".into()));
        let bytes = encode_property_values(&values);
        assert_eq!(bytes[..2], PROPERTY_VALUES_FORMAT_VERSION.to_le_bytes());
        assert_eq!(decode_property_values(&bytes), Ok(values));
    }

    #[test]
    fn date_values_come_back_identical() {
        // `PropertyType::Date` and `PropertyValue::Date` were added last:
        // the format versions didn't change.
        let due = crate::Property::new("Due", crate::PropertyType::Date);
        let mut values = PagePropertiesValues::new();
        values.set(
            &due,
            crate::PropertyValue::Date {
                start: crate::CalendarDate::new(2026, 12, 24).unwrap(),
                end: crate::CalendarDate::new(2026, 12, 28)
                    .map(|end| end.with_time(crate::TimeOfDay::new(18, 0))),
                reminder: None,
            },
        );
        let bytes = encode_property_values(&values);
        assert_eq!(decode_property_values(&bytes), Ok(values));

        let mut page = Page::new_database("Tasks");
        if let Some(database) = &mut page.database {
            database
                .source_mut()
                .add_property("Due", crate::PropertyType::Date)
                .unwrap();
        }
        assert_round_trip(&page);
    }

    #[test]
    fn damaged_property_values_are_refused() {
        let score = crate::Property::new("Score", crate::PropertyType::Text);
        let mut values = PagePropertiesValues::new();
        values.set(&score, crate::PropertyValue::Text("Great".into()));
        let bytes = encode_property_values(&values);
        for length in 0..bytes.len() {
            assert!(
                decode_property_values(&bytes[..length]).is_err(),
                "cut at {length}"
            );
        }
    }

    #[test]
    fn pages_from_older_prototypes_are_refused() {
        for version in 1..PAGE_FORMAT_VERSION {
            let mut bytes = encode_page(&known_page());
            bytes[..2].copy_from_slice(&version.to_le_bytes());
            assert_eq!(
                decode_page(&bytes),
                Err(PageFormatError::OlderPrototype(version))
            );
        }
    }

    #[test]
    fn property_values_from_older_prototypes_are_refused() {
        let mut bytes = encode_property_values(&PagePropertiesValues::new());
        bytes[..2].copy_from_slice(&1u16.to_le_bytes());
        assert_eq!(
            decode_property_values(&bytes),
            Err(PageFormatError::OlderPrototype(1))
        );
    }

    #[test]
    fn a_page_in_the_trash_comes_back_identical() {
        let mut page = known_page();
        page.trashed_at = Some(1_795_000_000);
        assert_round_trip(&page);
    }

    #[test]
    fn nested_blocks_and_closed_toggles_come_back_identical() {
        let mut page = Page::new("Nested");
        page.blocks = vec![
            Block::new(BlockKind::Title, "Nested"),
            Block::new(BlockKind::Toggle { open: false }, "toggle"),
            Block::new(BlockKind::Bulleted, "child").at_depth(1),
            Block::new(BlockKind::Paragraph, "grandchild").at_depth(2),
        ];
        assert_round_trip(&page);
    }

    /// The bytes of `known_page()` in format version 18, in hexadecimal.
    /// Ids are `10` (16 bytes) then their bytes, texts their length then
    /// their UTF-8 bytes, `01` before an optional value means "present".
    const KNOWN_PAGE_BYTES: &str = concat!(
        "1200",                                 // format version 18
        "1000000000000000000000000000000007",   // page id (16 bytes)
        "011000000000000000000000000000000008", // parent: Some, then its id
        "010006e29c88efb88f",                   // icon: Some, emoji, "✈️" (6 bytes)
        "03",                                   // 3 blocks
        "1000000000000000000000000000000001",   // block 1: id
        "00054b796f746f",                       // Title (variant 0), "Kyoto"
        "00",                                   // depth 0
        "00",                                   // no styles
        "00",                                   // font: sans
        "00",                                   // no views
        "00",                                   // no table
        "00",                                   // no media
        "1000000000000000000000000000000002",   // block 2: id
        "080104426f6f6b",                       // To-do (variant 8), ticked, "Book"
        "00",                                   // depth 0
        "00",                                   // no styles
        "00",                                   // font: sans
        "00",                                   // no views
        "00",                                   // no table
        "00",                                   // no media
        "1000000000000000000000000000000003",   // block 3: id
        "0d1000000000000000000000000000000009", // Page block (variant 13), sub-page id
        "00",                                   // no text
        "01",                                   // depth 1: inside the to-do
        "00",                                   // no styles
        "00",                                   // font: sans
        "00",                                   // no views
        "00",                                   // no table
        "00",                                   // no media
        "00",                                   // database: None
        "00",                                   // trashed_at: None
        "00",                                   // cover: None
        "00",                                   // cover address: None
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
    fn two_blocks_with_the_same_id_are_refused() {
        // Every block has its own id (sync and the block tree rely on it):
        // a save that repeats one is damaged.
        let mut page = known_page();
        let first_id = page.blocks[1].id;
        page.blocks[2].id = first_id;
        assert_eq!(
            decode_page(&encode_page(&page)),
            Err(PageFormatError::InvalidPage(
                InvariantError::DuplicateBlockId(2)
            ))
        );
    }

    // --- Every valid page comes back identical -------------------------

    /// A page holding `blocks` after its title, with fresh ids.
    fn page_with_blocks(blocks: Vec<Block>) -> Page {
        let mut all_blocks = vec![Block::new(BlockKind::Title, "Title")];
        all_blocks.extend(blocks);
        Page::from_blocks(all_blocks)
    }

    /// A whiteboard with fixed ids and one card, so its saved bytes are
    /// always the same.
    fn known_whiteboard() -> Whiteboard {
        let mut board = Whiteboard::new("Kyoto");
        board.id = DocumentId(Uuid::from_u128(7));
        board.parent = Some(DocumentId(Uuid::from_u128(8)));
        board.icon = Some(crate::page::PageIcon::emoji("✈️"));
        board.place_document_card(
            DocumentId(Uuid::from_u128(9)),
            crate::whiteboard::CanvasPoint::new(1.5, -2.0),
        );
        board.elements[0].id = ElementId(Uuid::from_u128(10));
        board.create_scene(&[ElementId(Uuid::from_u128(10))]);
        board.scenes[0].id = SceneId(Uuid::from_u128(11));
        board
    }

    /// A stroke of two points with fixed ids, with everything a tablet
    /// gives.
    fn known_stroke() -> Stroke {
        let point = |x: f32, y: f32, time: f32| StrokePoint {
            x,
            y,
            time,
            force: Some(19),
            tilt: Some(PenTilt {
                altitude: 43690,
                azimuth: 40959,
            }),
            brush: None,
        };
        Stroke {
            id: ElementId(Uuid::from_u128(12)),
            layer: 3,
            tool: StrokeTool::Highlighter,
            color: crate::StrokeColor::Named(crate::database::OptionColor::Yellow),
            width: 200,
            // 1000 ms after 1970, counted from 2001.
            started_at: 1.0 - 978_307_200.0,
            transform: None,
            mask: None,
            random_seed: 0,
            engine: None,
            points: vec![point(10.0, -2.0, 0.0), point(10.0625, -1.875, 0.008)],
        }
    }

    /// Every kind of element and everything it holds, with ids made up by
    /// the number of each: what is saved by variant number.
    #[test]
    fn every_kind_of_element_keeps_its_saved_number() {
        use crate::text_table::TextTable;
        use crate::whiteboard::{
            BoardText, BoardTextSize, Connector, ConnectorEnd, ConnectorRoute, DocumentCard,
            ElementKind, Shape, ShapeForm,
        };
        let asset = crate::ids::AssetId(Uuid::from_u128(1));
        let card = DocumentCard::new(DocumentId(Uuid::from_u128(2)));
        let free = ConnectorEnd::Free(crate::whiteboard::CanvasPoint::default());
        let kinds = [
            ElementKind::Document(card.clone()),
            ElementKind::Link(card),
            ElementKind::Shape(Shape::new(ShapeForm::Rectangle)),
            ElementKind::Text(BoardText {
                text: String::new(),
                size: BoardTextSize::Medium,
                color: crate::database::OptionColor::Default,
                font: crate::block::BlockFont::Sans,
            }),
            ElementKind::Section {
                title: String::new(),
                color: crate::database::OptionColor::Default,
            },
            ElementKind::Connector(Connector::new(free, free, ConnectorRoute::Elbow, true)),
            ElementKind::Table(TextTable::new(1, 1)),
            ElementKind::Image { image: asset },
            ElementKind::File {
                file: asset,
                name: String::new(),
                size: 0,
            },
        ];
        for (number, kind) in kinds.iter().enumerate() {
            // No catch-all: a new kind fails to compile here until it is
            // added above, last.
            let expected = match kind {
                ElementKind::Document(_) => 0,
                ElementKind::Link(_) => 1,
                ElementKind::Shape(_) => 2,
                ElementKind::Text(_) => 3,
                ElementKind::Section { .. } => 4,
                ElementKind::Connector(_) => 5,
                ElementKind::Table(_) => 6,
                ElementKind::Image { .. } => 7,
                ElementKind::File { .. } => 8,
            };
            assert_eq!(number, expected);
            assert_eq!(
                usize::from(postcard::to_allocvec(kind).unwrap()[0]),
                expected
            );
        }
        for (number, form) in ShapeForm::ALL.iter().enumerate() {
            assert_eq!(usize::from(postcard::to_allocvec(form).unwrap()[0]), number);
        }
    }

    #[test]
    fn strokes_saved_then_read_back_are_identical() {
        let mut dot = known_stroke();
        dot.points.truncate(1);
        dot.points[0].force = None;
        dot.points[0].x = -100_000_000.0;
        let strokes = [Arc::new(known_stroke()), Arc::new(dot)];
        let read = decode_strokes(&encode_strokes(&strokes)).unwrap();
        assert_eq!(
            read,
            [strokes[0].as_ref().clone(), strokes[1].as_ref().clone()]
        );
        assert!(decode_strokes(&[]).is_err());
        assert!(decode_strokes(&[9, 0, 0]).is_err());
        let mut cut = encode_strokes(&strokes);
        cut.pop();
        assert!(decode_strokes(&cut).is_err());
    }

    /// A stroke as the iPad's inking engine draws it: every field set,
    /// values that change from point to point as a hand's do.
    fn engine_stroke(point_count: usize, finger: bool) -> Stroke {
        use crate::whiteboard::{BrushPoint, EngineState, MaskStep, StrokeTransform};
        let points = (0..point_count)
            .map(|index| {
                let step = index as f32;
                StrokePoint {
                    x: 312.418_3 + step * 2.731_9 + (step * 0.7).sin() * 3.1,
                    y: 901.775_1 + (step * 0.31).cos() * 14.2,
                    time: step * 0.011_7,
                    force: Some(if finger {
                        1000
                    } else {
                        1200 + (index as u32 * 37) % 900
                    }),
                    tilt: Some(PenTilt {
                        altitude: if finger {
                            65535
                        } else {
                            40000 + (index as u16 * 11) % 300
                        },
                        azimuth: if finger {
                            32767
                        } else {
                            51000 + (index as u16 * 7) % 200
                        },
                    }),
                    brush: Some(BrushPoint {
                        width: 3.25 + (step * 0.2).sin() * 0.8,
                        aspect: 1000,
                        opacity: 32767,
                        secondary_scale: 1.0,
                        threshold: 0,
                        lateral_jitter: 0,
                    }),
                }
            })
            .collect();
        Stroke {
            id: ElementId(Uuid::from_u128(77)),
            layer: 9,
            tool: StrokeTool::Other("com.example.ink.brand-new".to_string()),
            color: crate::StrokeColor::Rgba {
                red: 0.123_4,
                green: 0.509,
                blue: 0.929_8,
                alpha: 0.75,
            },
            width: 65,
            started_at: 1_800_000_000.123_456,
            points,
            transform: Some(StrokeTransform {
                matrix: [1.0, 0.0, 0.0, 1.0, 40.123_456_789, -12.5],
            }),
            mask: Some(vec![
                MaskStep::Move([203.49, 7.25]),
                MaskStep::Line([203.49, 13.25]),
                MaskStep::Cubic([1.0, 2.0], [3.0, 4.0], [158.25, 4.78]),
                MaskStep::Close,
            ]),
            random_seed: 0xdead_beef,
            engine: Some(EngineState {
                path_id: Some(Uuid::from_u128(78)),
                render_group: None,
                grain_offset: Some([0.25, 1.5]),
            }),
        }
    }

    #[test]
    fn a_stroke_of_the_inking_engine_reads_back_bit_for_bit() {
        let stroke = engine_stroke(60, false);
        let read = decode_strokes(&encode_strokes(&[Arc::new(stroke.clone())])).unwrap();
        assert_eq!(read, std::slice::from_ref(&stroke));
        // Bit for bit, not only equal as floats.
        for (before, after) in stroke.points.iter().zip(&read[0].points) {
            assert_eq!(before.x.to_bits(), after.x.to_bits());
            assert_eq!(before.time.to_bits(), after.time.to_bits());
        }
        assert_eq!(read[0].tool.engine_name(), "com.example.ink.brand-new");
        assert_eq!(read[0].tool.drawn_as(), StrokeTool::Pen);
    }

    /// Prints the saved size per point of strokes of each kind, for the
    /// spike's report (`cargo test saved_size -- --nocapture`).
    #[test]
    fn saved_size_per_point() {
        let per_point = |stroke: &Stroke, empty: &Stroke| {
            let bytes = encode_strokes(&[Arc::new(stroke.clone())]).len();
            let header = encode_strokes(&[Arc::new(empty.clone())]).len();
            (
                bytes,
                (bytes - header) as f64 / (stroke.points.len() - 1) as f64,
            )
        };
        for (name, stroke) in [
            ("engine, pencil", engine_stroke(200, false)),
            ("engine, finger", engine_stroke(200, true)),
        ] {
            let mut one = stroke.clone();
            one.points.truncate(1);
            let (total, point) = per_point(&stroke, &one);
            println!("{name}: {total} bytes for 200 points, {point:.2} bytes per point");
        }
        // The same line without brush: what a desktop stroke holds today.
        let mut desktop = engine_stroke(200, false);
        for point in &mut desktop.points {
            point.brush = None;
        }
        let mut one = desktop.clone();
        one.points.truncate(1);
        let (total, point) = per_point(&desktop, &one);
        println!("no brush, pressure and tilt: {total} bytes, {point:.2} bytes per point");
    }

    proptest::proptest! {
        #[test]
        fn any_stroke_reads_back_identical(
            values in proptest::collection::vec(
                (-1e6f32..1e6, -1e6f32..1e6, 0f32..100.0, proptest::option::of(0u32..60_000),
                 proptest::option::of((proptest::prelude::any::<u16>(), proptest::prelude::any::<u16>())),
                 proptest::option::of((0.01f32..200.0, 0u32..100_000, proptest::prelude::any::<u16>(), 0f64..10.0,
                                       proptest::prelude::any::<u16>(), 0u32..60))),
                1..40),
        ) {
            use crate::whiteboard::BrushPoint;
            let mut stroke = engine_stroke(1, false);
            // Brushes all or none, as the inking engine gives them.
            let with_brush = values[0].5.is_some();
            stroke.points = values.iter().map(|(x, y, time, force, tilt, brush)| StrokePoint {
                x: *x, y: *y, time: *time, force: *force,
                tilt: tilt.map(|(altitude, azimuth)| PenTilt { altitude, azimuth }),
                brush: if with_brush {
                    let (width, aspect, opacity, secondary_scale, threshold, lateral_jitter) =
                        brush.unwrap_or((1.0, 1000, 32767, 1.0, 0, 0));
                    Some(BrushPoint { width, aspect, opacity, secondary_scale, threshold, lateral_jitter })
                } else { None },
            }).collect();
            let read = decode_strokes(&encode_strokes(&[Arc::new(stroke.clone())])).unwrap();
            proptest::prop_assert_eq!(read, vec![stroke]);
        }
    }

    #[test]
    fn strokes_of_format_1_read_as_todays() {
        let bytes: Vec<u8> = (0..KNOWN_STROKE_BYTES.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&KNOWN_STROKE_BYTES[index..index + 2], 16).unwrap())
            .collect();
        let read = decode_strokes(&bytes).unwrap();
        // Pressure 300 of 65535, altitude 60° and azimuth 45° from the right.
        assert_eq!(read, [known_stroke()]);
        // Written again, they take today's format and read back the same.
        let again = decode_strokes(&encode_strokes(&[Arc::new(read[0].clone())])).unwrap();
        assert_eq!(again, read);
    }

    const KNOWN_STROKE_BYTES: &str = concat!(
        "0100", // format version 1
        "01",   // one stroke
        "10",
        "0000000000000000000000000000000c", // id (16 bytes)
        "06",                               // layer 3
        "01",                               // highlighter
        "04",                               // yellow
        "c801",                             // 200 sixteenths wide
        "e807",                             // started at 1000 ms
        "02",                               // two points
        "c002",
        "3f",
        "00", // 160 right, 32 up, at 0 ms
        "01ac02",
        "013c2d", // pressure 300, altitude 60, azimuth 45
        "02",
        "04",
        "08", // then 1 right, 2 down, 8 ms later
        "01ac02",
        "013c2d",
    );

    #[test]
    fn a_whiteboard_saved_then_read_back_is_identical() {
        let board = known_whiteboard();
        assert_eq!(
            decode_whiteboard(&encode_whiteboard(&board), Strokes::default()),
            Ok(board)
        );
    }

    #[test]
    fn the_saved_bytes_of_a_known_whiteboard_never_change() {
        // If this fails, the saved shape of a whiteboard changed: read the
        // module documentation before updating it.
        let hex: String = encode_whiteboard(&known_whiteboard())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(hex, KNOWN_WHITEBOARD_BYTES);
    }

    const KNOWN_WHITEBOARD_BYTES: &str = concat!(
        "0400", // format version 4
        "10",
        "00000000000000000000000000000007", // id (16 bytes)
        "01",
        "10",
        "00000000000000000000000000000008", // parent
        "05",
        "4b796f746f", // title "Kyoto"
        "01",
        "00",
        "06",
        "e29c88efb88f", // icon: an emoji "✈️"
        "00",           // not in the Bin
        "01",           // one element
        "10",
        "0000000000000000000000000000000a", // its id
        "00",                               // layer 0
        "0000c03f",
        "000000c0", // at x 1.5, y -2.0
        "00007c43",
        "00005842", // 252 wide, 54 high
        "00",
        "10",
        "00000000000000000000000000000009", // a sub-document: document 9
        "00",                               // as a card
        "00",                               // no view of its own
        "01",                               // one scene
        "10",
        "0000000000000000000000000000000b", // its id
        "07",
        "5363656e652031", // named "Scene 1"
        "01",
        "10",
        "0000000000000000000000000000000a", // holding the element
    );

    /// A board as Atelier 0.1.0 saved it (made with its code): a rectangle
    /// saying "Go" in the serif font, an arrow from it saying "then", and a
    /// text in the fixed-width font after them.
    pub(crate) const WHITEBOARD_OF_FORMAT_3: &str = concat!(
        "0300", // format version 3
        "100000000000000000000000000000000700054b796f746f0000031000000000",
        "00000000000000000000000a0000000000000000000000c84200007042020000",
        "0102476f01100000000000000000000000000000000b02000000000000000000",
        "000000000000000501100000000000000000000000000000000a010100000048",
        "430000484200000106047468656e100000000000000000000000000000000c04",
        "00004843000000000000c8420000704203046e6f746501000200",
    );

    /// The bytes written in hexadecimal in `hex`.
    pub(crate) fn bytes_of(hex: &str) -> Vec<u8> {
        (0..hex.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn a_whiteboard_of_format_3_reads_with_its_arrow_in_the_interface_font() {
        use crate::block::BlockFont;
        use crate::whiteboard::{ConnectorEnd, ConnectorRoute, ElementSide};

        let bytes = bytes_of(WHITEBOARD_OF_FORMAT_3);
        let board = decode_whiteboard(&bytes, Strokes::default()).unwrap();

        let read: Vec<_> = board
            .elements
            .iter()
            .map(|element| {
                (
                    element.layer,
                    element.text().unwrap(),
                    element.font().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            read,
            [
                (0, "Go", BlockFont::Serif),
                (1, "then", BlockFont::Sans),
                (2, "note", BlockFont::Mono),
            ]
        );
        let arrow = board.elements[1].connector().unwrap();
        assert_eq!(
            arrow.start,
            ConnectorEnd::Attached {
                element: board.elements[0].id,
                side: Some(ElementSide::Right),
            }
        );
        assert_eq!(
            arrow.end,
            ConnectorEnd::Free(crate::whiteboard::CanvasPoint::new(200.0, 50.0))
        );
        assert_eq!(arrow.route, ConnectorRoute::Elbow);
        assert!(arrow.end_arrow && !arrow.start_arrow);
        assert_eq!(arrow.color, crate::database::OptionColor::Blue);
        // Cut short, it is damaged, never read as something else.
        assert!(decode_whiteboard(&bytes[..bytes.len() - 1], Strokes::default()).is_err());
    }

    #[test]
    fn the_font_of_an_arrow_s_text_is_saved_after_its_text() {
        use crate::block::BlockFont;

        let mut board =
            decode_whiteboard(&bytes_of(WHITEBOARD_OF_FORMAT_3), Strokes::default()).unwrap();
        board.elements[1].set_font(BlockFont::Mono);
        let saved = encode_whiteboard(&board);
        assert_eq!(decode_whiteboard(&saved, Strokes::default()), Ok(board));
        // "then", then the font: 2 is the fixed-width one.
        let label = b"\x04then\x02";
        assert!(saved.windows(label.len()).any(|bytes| bytes == label));
    }

    #[test]
    fn a_whiteboard_older_than_0_1_0_is_refused() {
        let mut bytes = bytes_of(WHITEBOARD_OF_FORMAT_3);
        bytes[0] = 2;
        assert_eq!(
            decode_whiteboard(&bytes, Strokes::default()),
            Err(PageFormatError::OlderPrototype(2))
        );
    }

    #[test]
    fn a_whiteboard_from_an_unknown_version_is_refused() {
        let mut bytes = encode_whiteboard(&known_whiteboard());
        bytes[..2].copy_from_slice(&(WHITEBOARD_FORMAT_VERSION + 1).to_le_bytes());
        assert_eq!(
            decode_whiteboard(&bytes, Strokes::default()),
            Err(PageFormatError::UnknownVersion(
                WHITEBOARD_FORMAT_VERSION + 1
            ))
        );
    }

    #[test]
    fn a_saved_whiteboard_breaking_its_rules_is_refused() {
        let mut board = known_whiteboard();
        let mut card = board.elements[0].clone();
        card.id = ElementId::new();
        board.elements.push(card);
        assert_eq!(
            decode_whiteboard(&encode_whiteboard(&board), Strokes::default()),
            Err(PageFormatError::InvalidWhiteboard(
                WhiteboardError::DocumentPlacedTwice(DocumentId(Uuid::from_u128(9)))
            ))
        );
    }

    #[test]
    fn a_page_is_not_read_as_a_whiteboard() {
        assert!(decode_whiteboard(&encode_page(&known_page()), Strokes::default()).is_err());
    }

    fn assert_round_trip(page: &Page) {
        assert_eq!(decode_page(&encode_page(page)).as_ref(), Ok(page));
    }

    /// Every block type, in the order of `BlockKind`. The `match` has no
    /// catch-all: adding a variant fails to compile here until it is added
    /// with its saved number.
    fn every_kind_with_its_saved_number() -> Vec<(BlockKind, u8)> {
        let sub_page = DocumentId(Uuid::from_u128(42));
        let kinds = [
            BlockKind::Title,
            BlockKind::Paragraph,
            BlockKind::Heading1,
            BlockKind::Heading2,
            BlockKind::Heading3,
            BlockKind::Heading4,
            BlockKind::Bulleted,
            BlockKind::Numbered,
            BlockKind::Todo { checked: false },
            BlockKind::Toggle { open: true },
            BlockKind::Quote,
            BlockKind::Callout,
            BlockKind::Divider,
            BlockKind::Page { page: sub_page },
            BlockKind::Code,
            BlockKind::DatabaseView { database: sub_page },
            BlockKind::Image {
                image: crate::ids::AssetId(uuid::Uuid::from_u128(17)),
            },
            BlockKind::File {
                file: crate::ids::AssetId(uuid::Uuid::from_u128(18)),
                size: 1,
            },
            BlockKind::Equation,
            BlockKind::ToggleHeading1 { open: true },
            BlockKind::ToggleHeading2 { open: false },
            BlockKind::ToggleHeading3 { open: true },
            BlockKind::ToggleHeading4 { open: false },
            BlockKind::Table,
            BlockKind::WhiteboardEmbed {
                whiteboard: crate::ids::DocumentId::new(),
                scene: Some(crate::ids::SceneId::new()),
                frame: crate::block::EmbedFrame::default(),
            },
            BlockKind::LinkedImage {
                preview: Some(crate::ids::AssetId(uuid::Uuid::from_u128(19))),
                full: None,
            },
            BlockKind::Url,
        ];
        kinds
            .into_iter()
            .map(|kind| {
                let saved_number = match kind {
                    BlockKind::Title => 0,
                    BlockKind::Paragraph => 1,
                    BlockKind::Heading1 => 2,
                    BlockKind::Heading2 => 3,
                    BlockKind::Heading3 => 4,
                    BlockKind::Heading4 => 5,
                    BlockKind::Bulleted => 6,
                    BlockKind::Numbered => 7,
                    BlockKind::Todo { .. } => 8,
                    BlockKind::Toggle { .. } => 9,
                    BlockKind::Quote => 10,
                    BlockKind::Callout => 11,
                    BlockKind::Divider => 12,
                    BlockKind::Page { .. } => 13,
                    BlockKind::Code => 14,
                    BlockKind::DatabaseView { .. } => 15,
                    BlockKind::Image { .. } => 16,
                    BlockKind::File { .. } => 17,
                    BlockKind::Equation => 18,
                    BlockKind::ToggleHeading1 { .. } => 19,
                    BlockKind::ToggleHeading2 { .. } => 20,
                    BlockKind::ToggleHeading3 { .. } => 21,
                    BlockKind::ToggleHeading4 { .. } => 22,
                    BlockKind::Table => 23,
                    BlockKind::WhiteboardEmbed { .. } => 24,
                    BlockKind::LinkedImage { .. } => 25,
                    BlockKind::Url => 26,
                };
                (kind, saved_number)
            })
            .collect()
    }

    #[test]
    fn every_block_type_keeps_its_saved_number() {
        // Reordering `BlockKind` would silently turn saved headings into
        // lists: each type must keep its number forever.
        for (kind, saved_number) in every_kind_with_its_saved_number() {
            let block = Block::new(kind, "");
            let bytes = postcard::to_allocvec(&block).unwrap();
            // A block is its id (1 length byte + 16 bytes), then its type.
            assert_eq!(bytes[17], saved_number, "{kind:?}");
        }
    }

    #[test]
    fn every_block_type_comes_back_identical() {
        let blocks = every_kind_with_its_saved_number()
            .into_iter()
            .filter(|(kind, _)| *kind != BlockKind::Title)
            .map(|(kind, _)| {
                let text = if kind.has_text() { "text" } else { "" };
                let mut block = Block::new(kind, text);
                if matches!(kind, BlockKind::DatabaseView { .. }) {
                    block.views = vec![crate::View::new("Table", crate::ViewLayout::Table)];
                }
                block
            })
            .chain([Block::new(BlockKind::Todo { checked: true }, "done")])
            .collect();
        assert_round_trip(&page_with_blocks(blocks));
    }

    #[test]
    fn unusual_texts_come_back_identical() {
        let texts = [
            String::new(),
            " ".to_string(),
            "\t tabs \t and spaces   ".to_string(),
            "NUL \0 inside".to_string(),
            "é è ê ë ç œ æ ß".to_string(),
            "e\u{301} (e + combining accent)".to_string(),
            "👨‍👩‍👧‍👦 🏳️‍🌈 👍🏽 🇫🇷".to_string(),
            "مرحبا بالعالم (right to left)".to_string(),
            "日本語のテキスト、中文、한국어".to_string(),
            "\u{200b}zero width\u{feff}".to_string(),
            "\u{1F600}".repeat(1_000),
            "a".repeat(200_000),
        ];
        let blocks = texts
            .iter()
            .map(|text| Block::new(BlockKind::Paragraph, text.clone()))
            .collect();
        assert_round_trip(&page_with_blocks(blocks));
    }

    #[test]
    fn missing_and_empty_optional_parts_come_back_identical() {
        let mut page = known_page();
        page.parent = None;
        page.icon = None;
        assert_round_trip(&page);
        page.icon = Some(crate::page::PageIcon::symbol("airplane"));
        assert_round_trip(&page);
        page.icon = Some(crate::page::PageIcon::emoji("👨‍👩‍👧‍👦"));
        assert_round_trip(&page);
    }

    #[test]
    fn a_page_with_a_symbol_and_a_cover_comes_back_identical() {
        let mut page = known_page();
        page.icon = Some(crate::page::PageIcon::symbol("grid-2x2"));
        page.cover = Some(crate::page::PageCover::Image {
            image: crate::ids::AssetId::new(),
            vertical_position: 35,
        });
        assert_round_trip(&page);
    }

    #[test]
    fn a_page_with_a_pattern_cover_comes_back_identical() {
        for pattern in crate::page::CoverPattern::ALL {
            let mut page = known_page();
            page.cover = Some(crate::page::PageCover::Pattern(pattern));
            assert_round_trip(&page);
        }
    }

    #[test]
    fn a_saved_page_with_an_invalid_icon_or_cover_is_refused() {
        let mut bad_icon = known_page();
        bad_icon.icon = Some(crate::page::PageIcon::symbol("../secret"));
        assert_eq!(
            decode_page(&encode_page(&bad_icon)),
            Err(PageFormatError::InvalidPage(InvariantError::InvalidIcon))
        );
        let mut bad_cover = known_page();
        bad_cover.cover = Some(crate::page::PageCover::Image {
            image: crate::ids::AssetId::new(),
            vertical_position: 101,
        });
        assert_eq!(
            decode_page(&encode_page(&bad_cover)),
            Err(PageFormatError::InvalidPage(InvariantError::InvalidCover))
        );
    }

    #[test]
    fn a_page_with_only_its_title_comes_back_identical() {
        assert_round_trip(&Page::from_blocks(vec![Block::new(BlockKind::Title, "")]));
    }

    #[test]
    fn a_page_of_twenty_thousand_blocks_comes_back_identical_and_stays_compact() {
        let sentence = "Lorem ipsum dolor sit amet, consectetur adipiscing elit sed do.";
        let blocks: Vec<Block> = (0..20_000)
            .map(|number| Block::new(BlockKind::Bulleted, format!("{number} {sentence}")))
            .collect();
        let text_bytes: usize = blocks.iter().map(|block| block.text.len()).sum();
        let page = page_with_blocks(blocks);
        let bytes = encode_page(&page);
        assert_eq!(decode_page(&bytes).as_ref(), Ok(&page));
        // Per block: an id (17 bytes), a type and a text length (a few
        // bytes), one byte for its empty list of views (ADR 0023), one for
        // its absent table (ADR 0074) and one for its absent media
        // (ADR 0080). No hidden bloat on big pages.
        let overhead_per_block = (bytes.len() - text_bytes) / page.blocks.len();
        assert!(
            overhead_per_block <= 25,
            "{overhead_per_block} bytes per block"
        );
    }

    #[test]
    fn saving_the_same_page_twice_gives_the_same_bytes() {
        let page = known_page();
        let bytes = encode_page(&page);
        assert_eq!(encode_page(&page), bytes);
        // Read back, then saved again: still the same bytes.
        assert_eq!(encode_page(&decode_page(&bytes).unwrap()), bytes);
    }

    // --- Damaged or foreign bytes are refused --------------------------------

    /// Where `needle` starts in `bytes`.
    fn position_of(bytes: &[u8], needle: &[u8]) -> usize {
        bytes
            .windows(needle.len())
            .position(|window| window == needle)
            .expect("the needle is in the saved page")
    }

    #[test]
    fn version_zero_and_next_versions_are_refused() {
        for version in [0u16, PAGE_FORMAT_VERSION + 1, u16::MAX] {
            let mut bytes = encode_page(&known_page());
            bytes[..2].copy_from_slice(&version.to_le_bytes());
            assert_eq!(
                decode_page(&bytes),
                Err(PageFormatError::UnknownVersion(version))
            );
        }
    }

    #[test]
    fn the_version_is_read_little_endian() {
        // Bytes `00 01` are version 256, not 1: a big-endian writer would be
        // caught here.
        let mut bytes = encode_page(&known_page());
        bytes[..2].copy_from_slice(&[0, 1]);
        assert_eq!(
            decode_page(&bytes),
            Err(PageFormatError::UnknownVersion(256))
        );
    }

    #[test]
    fn a_version_alone_is_reported_as_damaged() {
        let bytes = PAGE_FORMAT_VERSION.to_le_bytes();
        assert!(matches!(
            decode_page(&bytes),
            Err(PageFormatError::Damaged(_))
        ));
    }

    #[test]
    fn a_page_cut_anywhere_is_refused() {
        let bytes = encode_page(&known_page());
        for length in 0..bytes.len() {
            assert!(decode_page(&bytes[..length]).is_err(), "cut at {length}");
        }
    }

    #[test]
    fn text_that_is_not_utf8_is_reported_as_damaged() {
        let mut bytes = encode_page(&known_page());
        let kyoto = position_of(&bytes, b"Kyoto");
        // 0xff never appears in UTF-8.
        bytes[kyoto] = 0xff;
        assert!(matches!(
            decode_page(&bytes),
            Err(PageFormatError::Damaged(_))
        ));
    }

    #[test]
    fn a_huge_text_length_is_refused_without_reserving_memory() {
        // The length of "Kyoto" (5) replaced by about 4 billion: the reader
        // must notice the bytes aren't there, not try to reserve 4 GB.
        let bytes = encode_page(&known_page());
        let kyoto = position_of(&bytes, b"Kyoto");
        let mut damaged = bytes[..kyoto - 1].to_vec();
        damaged.extend_from_slice(&[0xff, 0xff, 0xff, 0xff, 0x0f]);
        damaged.extend_from_slice(&bytes[kyoto..]);
        assert!(matches!(
            decode_page(&damaged),
            Err(PageFormatError::Damaged(_))
        ));
    }

    #[test]
    fn a_huge_block_count_is_refused_without_reserving_memory() {
        let bytes = encode_page(&known_page());
        // The block count (3) comes right after the icon.
        let block_count = position_of(&bytes, "✈️".as_bytes()) + "✈️".len();
        assert_eq!(bytes[block_count], 3);
        let mut damaged = bytes[..block_count].to_vec();
        damaged.extend_from_slice(&[0xff, 0xff, 0xff, 0xff, 0x0f]);
        damaged.extend_from_slice(&bytes[block_count + 1..]);
        assert!(matches!(
            decode_page(&damaged),
            Err(PageFormatError::Damaged(_))
        ));
    }

    #[test]
    fn a_block_count_larger_than_the_blocks_saved_is_refused() {
        let mut bytes = encode_page(&known_page());
        let block_count = position_of(&bytes, "✈️".as_bytes()) + "✈️".len();
        bytes[block_count] = 4;
        assert!(matches!(
            decode_page(&bytes),
            Err(PageFormatError::Damaged(_))
        ));
    }

    #[test]
    fn an_unknown_block_type_is_reported_as_damaged() {
        let mut bytes = encode_page(&known_page());
        // "Book" is the text of the to-do: its type (8) is two bytes before
        // its text length.
        let book = position_of(&bytes, b"Book");
        assert_eq!(bytes[book - 3], 8);
        bytes[book - 3] = 0x7f;
        assert!(matches!(
            decode_page(&bytes),
            Err(PageFormatError::Damaged(_))
        ));
    }

    #[test]
    fn a_tick_that_is_neither_true_nor_false_is_reported_as_damaged() {
        let mut bytes = encode_page(&known_page());
        let book = position_of(&bytes, b"Book");
        assert_eq!(bytes[book - 2], 1, "the to-do is ticked");
        bytes[book - 2] = 2;
        assert!(matches!(
            decode_page(&bytes),
            Err(PageFormatError::Damaged(_))
        ));
    }

    #[test]
    fn an_optional_part_marked_neither_present_nor_absent_is_damaged() {
        let mut bytes = encode_page(&known_page());
        // The parent is marked present (1) right after the page id.
        assert_eq!(bytes[2 + 17], 1);
        bytes[2 + 17] = 2;
        assert!(matches!(
            decode_page(&bytes),
            Err(PageFormatError::Damaged(_))
        ));
    }

    // --- Readable pages that break a page rule are refused -------------------

    #[test]
    fn every_broken_page_rule_is_refused_on_reading() {
        let title = || Block::new(BlockKind::Title, "T");
        let cases = [
            (Page::from_blocks(vec![]), InvariantError::Empty),
            (
                Page::from_blocks(vec![Block::new(BlockKind::Paragraph, "x")]),
                InvariantError::FirstBlockNotTitle,
            ),
            (
                Page::from_blocks(vec![title(), title()]),
                InvariantError::ExtraTitle(1),
            ),
            (
                Page::from_blocks(vec![Block::new(BlockKind::Title, "a\nb")]),
                InvariantError::LineBreak(0),
            ),
            (
                Page::from_blocks(vec![title(), Block::new(BlockKind::Paragraph, "a\rb")]),
                InvariantError::LineBreak(1),
            ),
            (
                Page::from_blocks(vec![title(), Block::new(BlockKind::Divider, "text")]),
                InvariantError::UnexpectedText(1),
            ),
        ];
        for (page, broken_rule) in cases {
            assert_eq!(
                decode_page(&encode_page(&page)),
                Err(PageFormatError::InvalidPage(broken_rule))
            );
        }
    }

    /// A page whose last block is deeper than the tree allows: below a
    /// divider, which takes no children.
    fn page_with_a_misplaced_depth() -> Page {
        Page::from_blocks(vec![
            Block::new(BlockKind::Title, "Notes"),
            Block::new(BlockKind::Divider, ""),
            Block::new(BlockKind::Paragraph, "Too deep").at_depth(1),
        ])
    }

    #[test]
    fn a_misplaced_depth_is_repaired_when_a_page_opens_but_not_by_decode_page() {
        let bytes = encode_page(&page_with_a_misplaced_depth());
        assert_eq!(
            decode_page(&bytes),
            Err(PageFormatError::InvalidPage(
                InvariantError::MisplacedDepth(2)
            ))
        );
        let (page, broken_rule) = decode_page_repairing(&bytes).unwrap();
        assert_eq!(broken_rule, Some(InvariantError::MisplacedDepth(2)));
        assert_eq!(page.blocks[2].text, "Too deep");
        assert_eq!(page.blocks[2].depth, 0);
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn a_valid_page_needs_no_repair() {
        let (page, broken_rule) = decode_page_repairing(&encode_page(&known_page())).unwrap();
        assert_eq!(broken_rule, None);
        assert_eq!(page, known_page());
    }

    #[test]
    fn other_broken_rules_are_still_refused_when_a_page_opens() {
        let two_titles = Page::from_blocks(vec![
            Block::new(BlockKind::Title, "Notes"),
            Block::new(BlockKind::Title, "Again"),
        ]);
        assert_eq!(
            decode_page_repairing(&encode_page(&two_titles)),
            Err(PageFormatError::InvalidPage(InvariantError::ExtraTitle(1)))
        );
    }

    #[test]
    fn every_error_reads_as_a_sentence() {
        let errors = [
            PageFormatError::TooShort,
            PageFormatError::OlderPrototype(2),
            PageFormatError::UnknownVersion(3),
            PageFormatError::Damaged("unexpected end".to_string()),
            PageFormatError::InvalidPage(InvariantError::Empty),
        ];
        for error in errors {
            let message = error.to_string();
            assert!(message.starts_with("the "), "{message}");
            assert!(!message.ends_with('.'), "{message}");
        }
        assert_eq!(
            PageFormatError::UnknownVersion(3).to_string(),
            "the page was saved in format version 3, which this version of Atelier can't read"
        );
    }
}
