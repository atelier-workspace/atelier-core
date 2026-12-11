//! Addresses leading to a document of the workspace (ADR 0062).
//!
//! A link inside Atelier is an ordinary link style whose address starts
//! with `atelier://`: `atelier://page/<document id>`. The app opens the
//! document instead of the web, and the exports, where the address would
//! lead nowhere, keep its text alone. No saved format knows about them.
//! Saved pages hold these addresses, so they must stay readable.

use crate::ids::DocumentId;

/// What every internal address starts with.
const SCHEME: &str = "atelier://";

/// The part of the address that comes before a document's id.
const DOCUMENT_PREFIX: &str = "atelier://page/";

/// The address of a link leading to `document`.
pub fn document_address(document: DocumentId) -> String {
    format!("{DOCUMENT_PREFIX}{}", document.0)
}

/// Whether `address` is one of Atelier's own, understood or not.
pub fn is_internal_address(address: &str) -> bool {
    address.starts_with(SCHEME)
}

/// The document `address` leads to; `None` for any other address.
pub fn linked_document(address: &str) -> Option<DocumentId> {
    address.strip_prefix(DOCUMENT_PREFIX)?.parse().ok()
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
