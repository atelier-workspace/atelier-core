//! Addresses on the web that another app showed on their own line: an image
//! shown from the web becomes a linked image (ADR 0080), a bookmark or an
//! embed a URL block. Shared by every reader, so each app's web content
//! comes in the same way.

use crate::block::{Block, BlockKind};
use crate::page::check_image_address;

/// The block for `address`, shown by the other app on its own line as an
/// image (`is_image`) or as a link: a linked image for an image at an
/// `https` address, a URL block for any other `http(s)` address. `None` for
/// anything else (a file, a mail address): the reader keeps its own way.
pub(crate) fn web_block(address: &str, is_image: bool, depth: usize) -> Option<Block> {
    let address = address.trim();
    if is_image && let Ok(checked) = check_image_address(address) {
        let mut block = Block::new(
            BlockKind::LinkedImage {
                preview: None,
                full: None,
            },
            "",
        )
        .at_depth(depth);
        block.text = checked;
        return Some(block);
    }
    let lowercase = address.to_ascii_lowercase();
    let is_web = lowercase.starts_with("https://") || lowercase.starts_with("http://");
    (is_web && !address.contains(char::is_whitespace))
        .then(|| Block::new(BlockKind::Url, address).at_depth(depth))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_web_image_is_linked_and_a_web_page_is_a_url_block() {
        let image = web_block("https://example.com/a.png", true, 1).unwrap();
        assert!(matches!(image.kind, BlockKind::LinkedImage { .. }));
        assert_eq!(
            (image.text.as_str(), image.depth),
            ("https://example.com/a.png", 1)
        );
        let page = web_block(" https://example.com/article ", false, 0).unwrap();
        assert_eq!(page.kind, BlockKind::Url);
        assert_eq!(page.text, "https://example.com/article");
        // An image at an http address can't be linked: its address is kept.
        let insecure = web_block("http://example.com/a.png", true, 0).unwrap();
        assert_eq!(insecure.kind, BlockKind::Url);
    }

    #[test]
    fn anything_but_a_web_address_is_left_to_the_reader() {
        for address in [
            "mailto:someone@example.com",
            "file:///tmp/a.png",
            "notes/a.png",
            "",
        ] {
            assert!(web_block(address, true, 0).is_none(), "{address}");
        }
    }
}
