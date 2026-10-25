//! Stable identifiers of the objects of a workspace.

use uuid::Uuid;

/// Stable identifier of a block.
///
/// It is a UUIDv7: its first bits are a timestamp, so ids sort by creation
/// time, and any device can create one offline without ever colliding with
/// another device. Sync relies on this: two devices can add blocks at the same
/// time without coordinating.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BlockId(pub Uuid);

impl BlockId {
    /// Creates a new, unique identifier.
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }
}

impl Default for BlockId {
    /// Same as [`BlockId::new`]: a default id is a fresh, unique one.
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_ids_are_unique() {
        let first = BlockId::new();
        let second = BlockId::new();
        assert_ne!(first, second);
    }

    #[test]
    fn ids_sort_by_creation_time() {
        let earlier = BlockId::new();
        let later = BlockId::new();
        assert!(earlier.0 < later.0);
    }
}
