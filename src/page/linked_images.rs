//! Images shown from a web address (`BlockKind::LinkedImage`, ADR 0079):
//! the rules for the address, placing the block, and recording its copies.
//!
//! The core never goes to the network: the app fetches the image, makes
//! the light copy, and tells the page where they are kept
//! ([`Page::set_linked_image_preview`], [`Page::set_linked_image_full`]).
//! What the core does own is the rule of which addresses are acceptable,
//! so that every app applies the same one.

use std::fmt;

use super::Page;
use crate::block::BlockKind;
use crate::ids::AssetId;

/// The longest address accepted, in bytes. Longer ones are tracking
/// payloads or mistakes, never images people paste.
pub const MAX_IMAGE_ADDRESS_BYTES: usize = 2048;

/// Why an address can't be used for a linked image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageAddressError {
    /// It doesn't start with `https://`: plain `http://` and other
    /// schemes (`file:`, `data:`…) are refused.
    NotHttps,
    /// It isn't a usable address: empty server name, spaces or control
    /// characters, a name and password (`user:secret@server`), a port that
    /// isn't a number, or longer than [`MAX_IMAGE_ADDRESS_BYTES`].
    Malformed,
    /// It points at the computer itself or at a private network
    /// (`localhost`, `192.168.x.x`, a name without a dot…): a page must
    /// never make the app talk to those.
    PrivateServer,
}

impl fmt::Display for ImageAddressError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::NotHttps => "the address must start with https://",
            Self::Malformed => "this isn't a usable web address",
            Self::PrivateServer => "addresses on this computer or a private network are refused",
        })
    }
}

impl std::error::Error for ImageAddressError {}

/// Checks `address` for a linked image and returns it cleaned (spaces
/// around it removed). The server's real network address is not known
/// here: an app must check it again where it connects, after redirects
/// (ADR 0079).
///
/// ```
/// use atelier_core::check_image_address;
///
/// assert!(check_image_address(" https://example.com/cat.jpg ").is_ok());
/// assert!(check_image_address("http://example.com/cat.jpg").is_err());
/// assert!(check_image_address("https://192.168.1.2/cat.jpg").is_err());
/// ```
pub fn check_image_address(address: &str) -> Result<String, ImageAddressError> {
    let address = address.trim();
    let after_scheme = match address.get(..8) {
        Some(start) if start.eq_ignore_ascii_case("https://") => &address[8..],
        _ => return Err(ImageAddressError::NotHttps),
    };
    if address.len() > MAX_IMAGE_ADDRESS_BYTES
        || address
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
        || address.contains(['<', '>', '"'])
    {
        return Err(ImageAddressError::Malformed);
    }
    let authority_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    if authority.contains('@') || authority.starts_with('[') {
        // A name and password, or a numeric IPv6 address: never a photo
        // host, and the usual way to hide where a link really goes.
        return Err(if authority.contains('@') {
            ImageAddressError::Malformed
        } else {
            ImageAddressError::PrivateServer
        });
    }
    let (host, port) = match authority.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    if host.is_empty() || port.is_some_and(|port| port.parse::<u16>().is_err()) {
        return Err(ImageAddressError::Malformed);
    }
    if is_private_server(&host.to_ascii_lowercase()) {
        return Err(ImageAddressError::PrivateServer);
    }
    Ok(address.to_string())
}

/// The endings of the path of an address that is an image's.
const IMAGE_ENDINGS: [&str; 5] = [".png", ".jpg", ".jpeg", ".gif", ".webp"];

/// The address in `pasted`, cleaned, when the whole text is one acceptable
/// address of an image (it ends in `.png`, `.jpg`, `.jpeg`, `.gif` or
/// `.webp`, before any `?` or `#`). Pasting it then shows the image
/// instead of the address.
///
/// ```
/// use atelier_core::image_address_in_text;
///
/// assert!(image_address_in_text("https://example.com/cat.JPG?w=800").is_some());
/// assert!(image_address_in_text("https://example.com/cats").is_none());
/// assert!(image_address_in_text("look: https://example.com/cat.png").is_none());
/// ```
pub fn image_address_in_text(pasted: &str) -> Option<String> {
    let address = check_image_address(pasted).ok()?;
    let path = address.split(['?', '#']).next()?.to_ascii_lowercase();
    IMAGE_ENDINGS
        .iter()
        .any(|ending| path.ends_with(ending))
        .then_some(address)
}

/// Whether `host` (lower case) is this computer or a private network.
fn is_private_server(host: &str) -> bool {
    let host = host.trim_end_matches('.');
    if let Some(octets) = ipv4_octets(host) {
        return match octets {
            [0 | 10 | 127, ..] => true,
            [169, 254, ..] => true,
            [172, second, ..] => (16..=31).contains(&second),
            [192, 168, ..] => true,
            // Shared address space of providers (100.64.0.0/10).
            [100, second, ..] => (64..=127).contains(&second),
            _ => false,
        };
    }
    // A name without a dot is a machine of a private network.
    !host.contains('.')
        || host == "localhost"
        || [".localhost", ".local", ".internal", ".lan", ".home.arpa"]
            .iter()
            .any(|suffix| host.ends_with(suffix))
}

/// The four numbers of an IPv4 address written in dots, if `host` is one.
fn ipv4_octets(host: &str) -> Option<[u8; 4]> {
    let mut octets = [0u8; 4];
    let mut parts = host.split('.');
    for octet in &mut octets {
        *octet = parts.next()?.parse().ok()?;
    }
    parts.next().is_none().then_some(octets)
}

impl Page {
    /// Puts a linked image block for `address` at `block_index`, placed
    /// like an image (see [`Page::place_image_block`]), and returns where
    /// it landed. The block has no copy yet: the app makes them once the
    /// image is loaded.
    ///
    /// # Errors
    ///
    /// The address isn't acceptable ([`check_image_address`]); the page is
    /// left as it was.
    ///
    /// # Panics
    ///
    /// If `block_index` is past the last block.
    pub fn place_linked_image_block(
        &mut self,
        block_index: usize,
        address: &str,
    ) -> Result<usize, ImageAddressError> {
        let address = check_image_address(address)?;
        let index = self.place_block(
            block_index,
            BlockKind::LinkedImage {
                preview: None,
                full: None,
            },
        );
        self.blocks[index].text = address;
        Ok(index)
    }

    /// Records the light copy of the linked image at `block_index`.
    /// Returns `false`, changing nothing, if that block isn't a linked
    /// image. The copy must already be in the workspace
    /// ([`Workspace::add_image`](crate::Workspace::add_image)).
    pub fn set_linked_image_preview(&mut self, block_index: usize, copy: AssetId) -> bool {
        match self
            .blocks
            .get_mut(block_index)
            .map(|block| &mut block.kind)
        {
            Some(BlockKind::LinkedImage { preview, .. }) => {
                *preview = Some(copy);
                true
            }
            _ => false,
        }
    }

    /// Records, or with `None` forgets, the full-size copy of the linked
    /// image at `block_index`: while there is one, the block shows it and
    /// never goes to the web. Returns `false`, changing nothing, if that
    /// block isn't a linked image.
    pub fn set_linked_image_full(&mut self, block_index: usize, copy: Option<AssetId>) -> bool {
        match self
            .blocks
            .get_mut(block_index)
            .map(|block| &mut block.kind)
        {
            Some(BlockKind::LinkedImage { full, .. }) => {
                *full = copy;
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::Block;

    #[test]
    fn a_plain_https_address_is_accepted_and_trimmed() {
        assert_eq!(
            check_image_address("  https://images.example.com/a/cat.jpg?size=big#top\n"),
            Ok("https://images.example.com/a/cat.jpg?size=big#top".to_string())
        );
        assert!(check_image_address("HTTPS://Example.com:8443/cat.png").is_ok());
        assert!(check_image_address("https://example.com/wiki/Cat_(animal).jpg").is_ok());
    }

    #[test]
    fn only_https_is_accepted() {
        for address in [
            "http://example.com/cat.jpg",
            "ftp://example.com/cat.jpg",
            "file:///etc/passwd",
            "data:image/png;base64,AAAA",
            "example.com/cat.jpg",
            "",
        ] {
            assert_eq!(
                check_image_address(address),
                Err(ImageAddressError::NotHttps),
                "{address}"
            );
        }
    }

    #[test]
    fn malformed_addresses_are_refused() {
        for address in [
            "https://",
            "https:///cat.jpg",
            "https://exa mple.com/cat.jpg",
            "https://example.com/cat.jpg\nhttps://other.com",
            "https://user:secret@example.com/cat.jpg",
            "https://example.com:port/cat.jpg",
            "https://example.com/\"onload=",
        ] {
            assert_eq!(
                check_image_address(address),
                Err(ImageAddressError::Malformed),
                "{address:?}"
            );
        }
        let long = format!(
            "https://example.com/{}",
            "a".repeat(MAX_IMAGE_ADDRESS_BYTES)
        );
        assert_eq!(
            check_image_address(&long),
            Err(ImageAddressError::Malformed)
        );
    }

    #[test]
    fn this_computer_and_private_networks_are_refused() {
        for address in [
            "https://localhost/a.png",
            "https://LOCALHOST:8080/a.png",
            "https://app.localhost/a.png",
            "https://printer.local/a.png",
            "https://nas.internal/a.png",
            "https://intranet/a.png",
            "https://127.0.0.1/a.png",
            "https://0.0.0.0/a.png",
            "https://10.1.2.3/a.png",
            "https://172.16.0.1/a.png",
            "https://172.31.255.255/a.png",
            "https://192.168.1.20/a.png",
            "https://169.254.169.254/latest/meta-data",
            "https://100.64.0.1/a.png",
            "https://[::1]/a.png",
            "https://localhost./a.png",
        ] {
            assert_eq!(
                check_image_address(address),
                Err(ImageAddressError::PrivateServer),
                "{address}"
            );
        }
        // Just outside the private ranges.
        for address in [
            "https://172.15.0.1/a.png",
            "https://172.32.0.1/a.png",
            "https://8.8.8.8/a.png",
            "https://100.63.0.1/a.png",
        ] {
            assert!(check_image_address(address).is_ok(), "{address}");
        }
    }

    #[test]
    fn only_a_lone_address_ending_like_an_image_is_one_in_a_text() {
        assert_eq!(
            image_address_in_text(" https://example.com/a/Cat.JPEG?w=800#top \n"),
            Some("https://example.com/a/Cat.JPEG?w=800#top".to_string())
        );
        for text in [
            "https://example.com/cats",
            "https://example.com/cat.png/page",
            "https://example.com/page?file=cat.png",
            "see https://example.com/cat.png",
            "http://example.com/cat.png",
            "https://localhost/cat.png",
            "cat.png",
            "",
        ] {
            assert_eq!(image_address_in_text(text), None, "{text:?}");
        }
    }

    #[test]
    fn a_linked_image_takes_the_place_of_an_empty_paragraph() {
        let mut page = Page::new("Trip");
        page.blocks.truncate(1);
        page.blocks.push(Block::new(BlockKind::Paragraph, ""));
        let index = page
            .place_linked_image_block(1, "https://example.com/cat.jpg")
            .unwrap();
        assert_eq!(index, 1);
        assert_eq!(
            page.blocks[1].kind,
            BlockKind::LinkedImage {
                preview: None,
                full: None
            }
        );
        assert_eq!(page.blocks[1].text, "https://example.com/cat.jpg");
        assert!(!page.blocks[1].kind.has_text());
        assert!(page.blocks[1].kind.holds_address());
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn a_refused_address_leaves_the_page_as_it_was() {
        let mut page = Page::new("Trip");
        let before = page.clone();
        assert_eq!(
            page.place_linked_image_block(0, "http://example.com/cat.jpg"),
            Err(ImageAddressError::NotHttps)
        );
        assert_eq!(page, before);
    }

    #[test]
    fn the_copies_are_recorded_and_listed_with_the_page_assets() {
        let mut page = Page::new("Trip");
        let index = page
            .place_linked_image_block(0, "https://example.com/cat.jpg")
            .unwrap();
        assert!(page.block_assets().is_empty());

        let [light, original] = [AssetId::new(), AssetId::new()];
        assert!(page.set_linked_image_preview(index, light));
        assert_eq!(page.block_assets(), [light]);
        assert!(page.set_linked_image_full(index, Some(original)));
        assert_eq!(page.block_assets(), [light, original]);
        assert_eq!(page.images(), [light, original]);

        // Forgetting the full-size copy frees it for the workspace's tidying.
        assert!(page.set_linked_image_full(index, None));
        assert_eq!(page.block_assets(), [light]);
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn copies_are_only_recorded_on_a_linked_image() {
        let mut page = Page::new("Trip");
        assert!(!page.set_linked_image_preview(0, AssetId::new()));
        assert!(!page.set_linked_image_full(0, Some(AssetId::new())));
        assert!(!page.set_linked_image_preview(99, AssetId::new()));
    }
}
