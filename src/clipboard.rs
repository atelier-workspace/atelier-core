//! Blocks and whiteboard elements on the clipboard: copied blocks travel as Markdown for other apps
//! (see the `markdown` module) and, next to it, as the blocks themselves,
//! so that pasting them in Atelier gives them back exactly (types, nesting,
//! ticked to-dos, closed toggles).
//!
//! The blocks are written as text, since a clipboard entry carries text:
//! a version, then the blocks encoded with postcard (like a saved page),
//! in hexadecimal.
//!
//! ```text
//! atelier-blocks/3:0302…
//! ```
//!
//! A clipboard only lives while the app runs, so an unknown version is
//! simply not read (the Markdown is pasted instead): no conversion is ever
//! needed.

use serde::{Serialize, de::DeserializeOwned};

use crate::block::Block;
use crate::whiteboard::BoardClip;

/// What starts the text of copied blocks, with the version of their
/// encoding.
/// Version 2: blocks gained their views (ADR 0023). Version 3: blocks
/// gained their table (ADR 0074).
const PREFIX: &str = "atelier-blocks/3:";

/// What starts the text of copied whiteboard elements, the same way.
/// Version 2: an arrow gained the font of its text (ADR 0108).
const BOARD_PREFIX: &str = "atelier-board/2:";

/// Writes blocks as clipboard text (see the module documentation).
pub fn encode_blocks(blocks: &[Block]) -> String {
    encode(PREFIX, blocks)
}

/// Reads back blocks written by [`encode_blocks`]. `None` for any other
/// text (another app's data, another version, damage): the caller then
/// pastes the text itself.
///
/// The blocks keep their ids: give them new ones before putting them in a
/// page ([`Page::paste_blocks`](crate::Page::paste_blocks) does).
pub fn decode_blocks(text: &str) -> Option<Vec<Block>> {
    decode(PREFIX, text)
}

/// Writes what was copied from a whiteboard as clipboard text, the way
/// [`encode_blocks`] does for blocks.
pub fn encode_board_clip(clip: &BoardClip) -> String {
    encode(BOARD_PREFIX, clip)
}

/// Reads back what [`encode_board_clip`] wrote, `None` for any other text.
/// [`Workspace::paste_on_whiteboard`](crate::Workspace::paste_on_whiteboard)
/// gives it new ids.
pub fn decode_board_clip(text: &str) -> Option<BoardClip> {
    decode(BOARD_PREFIX, text)
}

/// `content` as clipboard text: `prefix`, then its bytes in hexadecimal.
fn encode<Content: Serialize + ?Sized>(prefix: &str, content: &Content) -> String {
    // Postcard only fails on types it can't represent, and what is copied
    // holds none: strings, numbers, ids and enums.
    let bytes = postcard::to_allocvec(content).expect("everything copied can be encoded");
    let mut text = String::with_capacity(prefix.len() + bytes.len() * 2);
    text.push_str(prefix);
    for byte in bytes {
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

/// What [`encode`] wrote after `prefix`, `None` for any other text.
fn decode<Content: DeserializeOwned>(prefix: &str, text: &str) -> Option<Content> {
    let hex = text.strip_prefix(prefix)?;
    if hex.len() % 2 != 0 {
        return None;
    }
    let bytes: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(hex.get(index..index + 2)?, 16).ok())
        .collect::<Option<_>>()?;
    let (content, rest) = postcard::take_from_bytes::<Content>(&bytes).ok()?;
    rest.is_empty().then_some(content)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::BlockKind;

    #[test]
    fn copied_blocks_come_back_identical() {
        let blocks = vec![
            Block::new(BlockKind::Toggle { open: false }, "Toggle 👍🏽"),
            Block::new(BlockKind::Todo { checked: true }, "done").at_depth(1),
            Block::new(BlockKind::Callout, "note"),
        ];
        let text = encode_blocks(&blocks);
        assert!(text.starts_with("atelier-blocks/3:"));
        assert_eq!(decode_blocks(&text), Some(blocks));
    }

    #[test]
    fn other_text_is_not_read_as_blocks() {
        assert_eq!(decode_blocks("- a Markdown list"), None);
        assert_eq!(
            decode_blocks("atelier-blocks/1:00"),
            None,
            "another version"
        );
        assert_eq!(
            decode_blocks("atelier-blocks/2:0"),
            None,
            "cut in half a byte"
        );
        assert_eq!(
            decode_blocks("atelier-blocks/2:zz"),
            None,
            "not hexadecimal"
        );
        let mut damaged = encode_blocks(&[Block::new(BlockKind::Paragraph, "a")]);
        damaged.push_str("00");
        assert_eq!(decode_blocks(&damaged), None, "bytes left over");
    }

    #[test]
    fn a_copied_table_keeps_its_cells() {
        let mut block = Block::new(BlockKind::Table, "");
        block.table.as_mut().unwrap().set_cell(1, 1, "Kyoto");
        let blocks = vec![block];
        assert_eq!(decode_blocks(&encode_blocks(&blocks)), Some(blocks));
    }
}
