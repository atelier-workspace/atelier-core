//! Addresses leading to a document of the workspace (ADR 0062).
//!
//! A link inside Atelier is an ordinary link style whose address starts
//! with `atelier://`: `atelier://page/<document id>`. The app opens the
//! document instead of the web, and the exports, where the address would
//! lead nowhere, keep its text alone. No saved format knows about them.
//! Saved pages hold these addresses, so they must stay readable.
//!
//! `/block/<block id>` after it leads to one of the document's blocks.

use uuid::Uuid;

use crate::ids::{BlockId, DocumentId};

/// What every internal address starts with.
const SCHEME: &str = "atelier://";

/// The part of the address that comes before a document's id.
const DOCUMENT_PREFIX: &str = "atelier://page/";

/// The address of a link leading to `document`.
pub fn document_address(document: DocumentId) -> String {
    format!("{DOCUMENT_PREFIX}{}", document.0)
}

/// What separates the document from the block in an address.
const BLOCK_SEPARATOR: &str = "/block/";

/// The address of a link leading to `block` of `document`.
pub fn block_address(document: DocumentId, block: BlockId) -> String {
    let document = document_address(document);
    format!("{document}{BLOCK_SEPARATOR}{}", block.0)
}

/// Whether `address` is one of Atelier's own, understood or not.
pub fn is_internal_address(address: &str) -> bool {
    address.starts_with(SCHEME)
}

/// The document `address` leads to; `None` for any other address.
pub fn linked_document(address: &str) -> Option<DocumentId> {
    let path = address.strip_prefix(DOCUMENT_PREFIX)?;
    path.split(BLOCK_SEPARATOR).next()?.parse().ok()
}

/// The block `address` leads to, if it names one.
pub fn linked_block(address: &str) -> Option<BlockId> {
    let path = address.strip_prefix(DOCUMENT_PREFIX)?;
    let (_, block) = path.split_once(BLOCK_SEPARATOR)?;
    Uuid::parse_str(block).ok().map(BlockId)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_document_address_is_read_back() {
        let document = DocumentId::new();
        let address = document_address(document);
        assert!(is_internal_address(&address));
        assert_eq!(linked_document(&address), Some(document));
    }

    #[test]
    fn a_block_address_is_read_back_with_its_document() {
        let (document, block) = (DocumentId::new(), BlockId::new());
        let address = block_address(document, block);
        assert_eq!(linked_document(&address), Some(document));
        assert_eq!(linked_block(&address), Some(block));
        assert_eq!(linked_block(&document_address(document)), None);
    }

    #[test]
    fn other_addresses_lead_to_no_document() {
        for address in [
            "https://a.org",
            "atelier://page/nonsense",
            "atelier://other",
        ] {
            assert_eq!(linked_document(address), None, "{address}");
        }
    }
}
