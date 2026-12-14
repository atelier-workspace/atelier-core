//! Stable identifiers of the objects of a workspace.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Stable identifier of a block.
///
/// It is a UUIDv7: its first bits are a timestamp, so ids sort by creation
/// time, and any device can create one offline without ever colliding with
/// another device. Sync relies on this: two devices can add blocks at the same
/// time without coordinating.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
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

/// Stable identifier of a database property (a column).
///
/// Values are attached to this id, not to the property's name, so renaming a
/// property keeps every value. Ordered by creation time, like every UUIDv7.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PropertyId(pub Uuid);

impl PropertyId {
    /// Creates a new, unique identifier.
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }
}

impl Default for PropertyId {
    /// Same as [`PropertyId::new`]: a default id is a fresh, unique one.
    fn default() -> Self {
        Self::new()
    }
}

/// Stable identifier of an option of a select, multi-select or status
/// property.
///
/// Values point to this id, so renaming an option or changing its color
/// keeps every page that uses it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SelectOptionId(pub Uuid);

impl SelectOptionId {
    /// Creates a new, unique identifier.
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }
}

impl Default for SelectOptionId {
    /// Same as [`SelectOptionId::new`]: a default id is a fresh, unique one.
    fn default() -> Self {
        Self::new()
    }
}

/// Stable identifier of a view of a database (a tab above its table).
///
/// The app remembers which view is shown by this id, so renaming or moving
/// a view keeps it selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ViewId(pub Uuid);

impl ViewId {
    /// Creates a new, unique identifier.
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }
}

impl Default for ViewId {
    /// Same as [`ViewId::new`]: a default id is a fresh, unique one.
    fn default() -> Self {
        Self::new()
    }
}

/// Stable identifier of a binary file of a workspace, such as a page's
/// cover image. Kept apart from pages, so a page stays small to load.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AssetId(pub Uuid);

impl AssetId {
    /// Creates a new, unique identifier.
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }
}

impl Default for AssetId {
    /// Same as [`AssetId::new`]: a default id is a fresh, unique one.
    fn default() -> Self {
        Self::new()
    }
}

/// Stable identifier of something placed on a whiteboard: an element (a
/// shape, a card, an arrow…) or a stroke.
///
/// A UUIDv7, like a block's: two devices can draw on the same board offline.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ElementId(pub Uuid);

impl ElementId {
    /// Creates a new, unique identifier.
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }
}

impl Default for ElementId {
    /// Same as [`ElementId::new`]: a default id is a fresh, unique one.
    fn default() -> Self {
        Self::new()
    }
}

/// Stable identifier of a scene of a whiteboard, so renaming it keeps it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SceneId(pub Uuid);

impl SceneId {
    /// Creates a new, unique identifier.
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }
}

impl Default for SceneId {
    /// Same as [`SceneId::new`]: a default id is a fresh, unique one.
    fn default() -> Self {
        Self::new()
    }
}

/// Stable identifier of a document: a page, a whiteboard or a database.
///
/// Same format as [`BlockId`] (a UUIDv7), but a separate type so a block id
/// can never be passed where a document id is expected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct DocumentId(pub Uuid);

impl DocumentId {
    /// Creates a new, unique identifier.
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }
}

impl std::str::FromStr for DocumentId {
    type Err = uuid::Error;

    /// Reads back an id written as its UUID (`id.0.to_string()`).
    fn from_str(written: &str) -> Result<Self, Self::Err> {
        Uuid::parse_str(written).map(Self)
    }
}

impl Default for DocumentId {
    /// Same as [`DocumentId::new`]: a default id is a fresh, unique one.
    fn default() -> Self {
        Self::new()
    }
}

/// Stable identifier of a workspace: names its folder on disk and its key
/// in the OS keychain. Kept in its keys file, so a copied workspace keeps
/// its id (ADR 0007).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WorkspaceId(pub Uuid);

impl WorkspaceId {
    /// Creates a new, unique identifier.
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }
}

impl Default for WorkspaceId {
    /// Same as [`WorkspaceId::new`]: a default id is a fresh, unique one.
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_block_ids_are_unique() {
        let first = BlockId::new();
        let second = BlockId::new();
        assert_ne!(first, second);
    }

    #[test]
    fn block_ids_sort_by_creation_time() {
        let earlier = BlockId::new();
        let later = BlockId::new();
        assert!(earlier.0 < later.0);
    }

    #[test]
    fn new_property_and_option_ids_are_unique() {
        assert_ne!(PropertyId::new(), PropertyId::new());
        assert_ne!(SelectOptionId::new(), SelectOptionId::new());
        assert_ne!(ViewId::new(), ViewId::new());
    }

    #[test]
    fn property_ids_sort_by_creation_time() {
        let earlier = PropertyId::new();
        let later = PropertyId::new();
        assert!(earlier < later);
    }

    #[test]
    fn new_document_ids_are_unique() {
        let first = DocumentId::new();
        let second = DocumentId::new();
        assert_ne!(first, second);
    }

    #[test]
    fn document_ids_sort_by_creation_time() {
        let earlier = DocumentId::new();
        let later = DocumentId::new();
        assert!(earlier.0 < later.0);
    }
}
