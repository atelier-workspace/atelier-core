//! The workspace as a Loro document: the tree of its documents, what the
//! sidebar shows of each, its name, settings and favourites (ADR 0082).
//!
//! The tree is a Loro movable tree: one node per document, under its
//! parent, in its place among its siblings. Two devices moving documents
//! at the same time can't make a loop (Loro refuses the move that would,
//! the same on every device), and a document moved into one deleted
//! elsewhere goes with it, as its sub-documents do when a document is
//! deleted for good.
//!
//! Each node holds the document's id and one value per field (kind,
//! title, icon, cover, date in the Bin), so a title changed on one device
//! and an icon on another both stay. A document in the Bin keeps its node
//! where it was: the orders the workspace saves leave it out, and reading
//! leaves it out of its parent's order too.
//!
//! These fields are also in the document's own copy (its title block, its
//! fields). The workspace's copy is the one that counts: once the app
//! reads the copies, it will give a document the title its node holds.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use loro::{LoroMap, LoroTree, LoroValue, TreeID, TreeParentId, ValueOrContainer};
use serde::Serialize;
use serde::de::DeserializeOwned;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::crypto::{KEY_LENGTH, RecoveryPhrase, WorkspaceKey};
use crate::ids::{AssetId, DocumentId, WorkspaceId};
use crate::page::{Page, PageCover, PageIcon};
use crate::whiteboard::Whiteboard;
use crate::workspace::{
    DocumentKind, FormerKey, KeyringChange, KeyringContents, KeyringWorkspace, StoredDocument,
    SyncDevice, SyncDeviceChange, SyncDeviceId, WorkspaceSettings,
};

use super::shared::{
    CrdtError, SyncDocument, binary_value, decode_versioned, encode_versioned, longest_kept_run,
    loro_error, order_of, write_order, write_value,
};

/// The Loro tree of the documents.
const TREE: &str = "tree";
/// The Loro list of the favourite documents' ids, in order.
const FAVOURITES: &str = "favourites";
/// The Loro map of the workspace's own fields.
const WORKSPACE: &str = "workspace";
/// The key of the workspace's name in [`WORKSPACE`].
const NAME: &str = "name";
/// The key of the workspace's settings in [`WORKSPACE`].
const SETTINGS: &str = "settings";
/// The Loro map of the workspace's devices (ADR 0087): for each, by its
/// id in hexadecimal, `<id>/name` and `<id>/removed`. Two keys, so a name
/// changed on one device and a removal on another both stay.
const DEVICES: &str = "devices";
/// The suffixes of a device's keys in [`DEVICES`].
const DEVICE_NAME: &str = "/name";
const DEVICE_REMOVED: &str = "/removed";

/// The Loro map of an atelier's keyring (ADR 0106): its phrase, and for
/// each workspace, by its id, `<id>/key`, `<id>/name`, `<id>/deleted_at`,
/// and `<id>/held/<device>` for each device that said whether it holds it.
const KEYRING: &str = "keyring";
const KEYRING_PHRASE: &str = "phrase";
/// Before the id of a former key of the atelier.
const KEYRING_FORMER: &str = "former";

/// The key of a node's document id, as text (not versioned: it never
/// changes shape).
const NODE_ID: &str = "id";
/// The keys of a node's fields.
const NODE_KIND: &str = "kind";
const NODE_TITLE: &str = "title";
const NODE_ICON: &str = "icon";
const NODE_COVER: &str = "cover";
const NODE_TRASHED_AT: &str = "trashed_at";

/// The version written in front of every field of a node, and of the
/// workspace's name and settings.
const FIELD_FORMAT_VERSION: u16 = 1;

/// What the workspace's copy holds of one document.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TreeDocument {
    pub(crate) id: DocumentId,
    pub(crate) kind: DocumentKind,
    /// The document that contains it, `None` at the top level.
    pub(crate) parent: Option<DocumentId>,
    pub(crate) title: String,
    pub(crate) icon: Option<PageIcon>,
    pub(crate) cover: Option<AssetId>,
    /// When it went to the Bin; `None` if it isn't there.
    pub(crate) trashed_at: Option<u64>,
}

impl TreeDocument {
    /// What the workspace's copy holds of `page`.
    pub(crate) fn of_page(page: &Page) -> Self {
        TreeDocument {
            id: page.id,
            kind: DocumentKind::of_page(page),
            parent: page.parent,
            title: page.title().to_string(),
            icon: page.icon.clone(),
            cover: page.cover.and_then(PageCover::image),
            trashed_at: page.trashed_at,
        }
    }

    /// What the workspace's copy holds of `whiteboard`.
    pub(crate) fn of_whiteboard(whiteboard: &Whiteboard) -> Self {
        TreeDocument {
            id: whiteboard.id,
            kind: DocumentKind::Whiteboard,
            parent: whiteboard.parent,
            title: whiteboard.title.clone(),
            icon: whiteboard.icon.clone(),
            cover: None,
            trashed_at: whiteboard.trashed_at,
        }
    }
}

impl From<&StoredDocument> for TreeDocument {
    fn from(stored: &StoredDocument) -> Self {
        TreeDocument {
            id: stored.id,
            kind: stored.kind,
            parent: stored.parent,
            title: stored.title.clone(),
            icon: stored.icon.clone(),
            cover: stored.cover,
            trashed_at: stored.trashed_at,
        }
    }
}

/// The changes of one save to write into the workspace's copy, as the
/// store receives them: the documents saved, those deleted for good, the
/// new orders under some parents, and what else changed.
#[derive(Debug, Default)]
pub(crate) struct WorkspaceChanges<'a> {
    /// The documents created or saved.
    pub(crate) documents: Vec<TreeDocument>,
    /// The documents deleted for good.
    pub(crate) removed: &'a [DocumentId],
    /// The documents under a parent (`None`: the top level), in order,
    /// leaving out those in the Bin.
    pub(crate) orders: &'a [(Option<DocumentId>, &'a [DocumentId])],
    pub(crate) name: Option<&'a str>,
    pub(crate) settings: Option<&'a WorkspaceSettings>,
    pub(crate) favourites: Option<&'a [DocumentId]>,
    /// Changes of the list of devices.
    pub(crate) devices: &'a [SyncDeviceChange],
    /// Changes of the keyring.
    pub(crate) keyring: &'a [KeyringChange],
}

/// What the workspace's copy holds, read back.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct WorkspaceTree {
    /// Every document once, siblings in order (those in the Bin among
    /// them, where they were).
    pub(crate) documents: Vec<TreeDocument>,
    /// The workspace's name, if it was ever written.
    pub(crate) name: Option<String>,
    /// The workspace's settings, if they were ever written.
    pub(crate) settings: Option<WorkspaceSettings>,
    /// The favourite documents, in order.
    pub(crate) favourites: Vec<DocumentId>,
    /// The workspace's devices, in the order of their ids.
    pub(crate) devices: Vec<SyncDevice>,
}

impl WorkspaceTree {
    /// The documents under `parent` (`None`: the top level), in order,
    /// leaving out those in the Bin: what the sidebar lists.
    pub(crate) fn listed_under(&self, parent: Option<DocumentId>) -> Vec<DocumentId> {
        self.documents
            .iter()
            .filter(|document| document.parent == parent && document.trashed_at.is_none())
            .map(|document| document.id)
            .collect()
    }
}

/// One device's copy of the workspace's own document, as a Loro document.
pub(crate) struct WorkspaceCrdt {
    sync: SyncDocument,
    /// The tree node of each document (by its id as text).
    nodes: HashMap<String, TreeID>,
    /// Whether changes came in since `nodes` was found: they are found
    /// again before the next write, once however many changes came in
    /// (opening a copy merges each of its rows of changes).
    nodes_are_stale: bool,
}

impl WorkspaceCrdt {
    /// An empty document, written on the device `device_peer_id`.
    pub(crate) fn new(device_peer_id: u64) -> Result<Self, CrdtError> {
        Self::opened(SyncDocument::new(device_peer_id)?)
    }

    /// The document saved by [`WorkspaceCrdt::snapshot`], opened on the
    /// device `device_peer_id`.
    pub(crate) fn from_snapshot(snapshot: &[u8], device_peer_id: u64) -> Result<Self, CrdtError> {
        Self::opened(SyncDocument::from_snapshot(snapshot, device_peer_id)?)
    }

    fn opened(sync: SyncDocument) -> Result<Self, CrdtError> {
        Ok(WorkspaceCrdt {
            sync,
            nodes: HashMap::new(),
            nodes_are_stale: true,
        })
    }

    /// The whole document, with its history.
    pub(crate) fn snapshot(&self) -> Result<Vec<u8>, CrdtError> {
        self.sync.snapshot()
    }

    /// Adds the changes of another device's snapshot (or update).
    pub(crate) fn merge(&mut self, changes: &[u8]) -> Result<(), CrdtError> {
        self.sync.merge(changes)?;
        self.nodes_are_stale = true;
        Ok(())
    }

    /// The tree, with sibling order kept by Loro's fractional index (what
    /// lets a node be placed among its siblings).
    fn tree(&self) -> LoroTree {
        let tree = self.sync.document.get_tree(TREE);
        tree.enable_fractional_index(0);
        tree
    }

    /// Finds the node of every document. Should two nodes hold the same
    /// document (two devices that both wrote it before they first synced),
    /// the one with the lowest id is used, the same on every device.
    fn find_nodes(&self) -> Result<HashMap<String, TreeID>, CrdtError> {
        let tree = self.tree();
        let mut nodes: HashMap<String, TreeID> = HashMap::new();
        for node in tree.nodes() {
            if tree.is_node_deleted(&node).map_err(loro_error)? {
                continue;
            }
            let Some(key) = node_key(&tree, node)? else {
                continue;
            };
            nodes
                .entry(key)
                .and_modify(|kept| *kept = (*kept).min(node))
                .or_insert(node);
        }
        Ok(nodes)
    }

    /// Writes one save's `changes` into the document. Returns the Loro
    /// changes made, or `None` if the document already held them all.
    pub(crate) fn write_changes(
        &mut self,
        changes: &WorkspaceChanges<'_>,
    ) -> Result<Option<Vec<u8>>, CrdtError> {
        if self.nodes_are_stale {
            self.nodes = self.find_nodes()?;
            self.nodes_are_stale = false;
        }
        let version_before = self.sync.version();
        let tree = self.tree();

        // Every saved document gets its node first, so a parent saved in
        // the same go is there when its children are placed.
        for document in &changes.documents {
            let key = key_of(document.id);
            if let Entry::Vacant(missing) = self.nodes.entry(key) {
                let node = tree.create(TreeParentId::Root).map_err(loro_error)?;
                tree.get_meta(node)
                    .map_err(loro_error)?
                    .insert(NODE_ID, missing.key().as_str())
                    .map_err(loro_error)?;
                missing.insert(node);
            }
        }
        for document in &changes.documents {
            let node = self.nodes[&key_of(document.id)];
            write_fields(&tree.get_meta(node).map_err(loro_error)?, document)?;
        }
        self.place_under_parents(&tree, &changes.documents)?;

        for removed_id in changes.removed {
            if let Some(node) = self.nodes.remove(&key_of(*removed_id))
                && !tree.is_node_deleted(&node).map_err(loro_error)?
            {
                tree.delete(node).map_err(loro_error)?;
            }
        }
        for (parent, order) in changes.orders {
            self.write_children_order(&tree, *parent, order)?;
        }

        let workspace = self.sync.document.get_map(WORKSPACE);
        if let Some(name) = changes.name {
            write_value(&workspace, NAME, encode_field(&name))?;
        }
        if let Some(settings) = changes.settings {
            write_value(&workspace, SETTINGS, encode_field(settings))?;
        }
        if let Some(favourites) = changes.favourites {
            let keys: Vec<String> = favourites.iter().map(|id| key_of(*id)).collect();
            write_order(&self.sync.document.get_movable_list(FAVOURITES), &keys)?;
        }
        let devices = self.sync.document.get_map(DEVICES);
        for change in changes.devices {
            match change {
                SyncDeviceChange::Named(id, name) => {
                    write_value(
                        &devices,
                        &format!("{}{DEVICE_NAME}", id.to_hex()),
                        encode_field(name),
                    )?;
                }
                SyncDeviceChange::Removed(id) => {
                    write_value(
                        &devices,
                        &format!("{}{DEVICE_REMOVED}", id.to_hex()),
                        encode_field(&true),
                    )?;
                }
            }
        }
        write_keyring(&self.sync.document.get_map(KEYRING), changes.keyring)?;
        self.sync.changes_since(&version_before)
    }

    /// What the document holds of an atelier's keyring.
    pub(crate) fn read_keyring(&self) -> Result<KeyringContents, CrdtError> {
        read_keyring(&self.sync.document.get_map(KEYRING))
    }

    /// Moves each document whose parent changed under its new parent.
    ///
    /// Moves made in one save can depend on each other (a page moved out
    /// of another before that one moves under it): a move Loro refuses
    /// because it would make a loop for now is tried again after the
    /// others.
    fn place_under_parents(
        &self,
        tree: &LoroTree,
        documents: &[TreeDocument],
    ) -> Result<(), CrdtError> {
        let mut waiting: Vec<(TreeID, TreeParentId)> = Vec::new();
        for document in documents {
            let node = self.nodes[&key_of(document.id)];
            // A parent the copy doesn't hold (the saved index is damaged):
            // at the top, rather than failing the save; the check of the
            // copies reports it.
            let parent = self
                .parent_node(document.parent)
                .unwrap_or(TreeParentId::Root);
            if tree.parent(node) != Some(parent) {
                waiting.push((node, parent));
            }
        }
        while !waiting.is_empty() {
            let tried = waiting.len();
            let mut refused = Vec::new();
            let mut last_error = None;
            for (node, parent) in waiting {
                if let Err(error) = tree.mov(node, parent) {
                    last_error = Some(error);
                    refused.push((node, parent));
                }
            }
            if refused.len() == tried
                && let Some(error) = last_error
            {
                // Nothing moved in this round: the moves really make a
                // loop.
                return Err(loro_error(error));
            }
            waiting = refused;
        }
        Ok(())
    }

    /// Puts the documents under `parent` in `order`, with as few moves as
    /// it can (like the blocks of a page). Documents in the Bin, not in
    /// `order`, stay where they are among them.
    fn write_children_order(
        &self,
        tree: &LoroTree,
        parent: Option<DocumentId>,
        order: &[DocumentId],
    ) -> Result<(), CrdtError> {
        let Some(parent_node) = self.parent_node(parent) else {
            // Its documents went to the top (see `place_under_parents`).
            return Ok(());
        };
        // A document the copy doesn't hold (the saved index is damaged)
        // is left out, rather than failing the save.
        let target: Vec<String> = order
            .iter()
            .map(|id| key_of(*id))
            .filter(|key| self.nodes.contains_key(key))
            .collect();
        let wanted: HashSet<&String> = target.iter().collect();
        let current: Vec<String> = self
            .children_keys(tree, parent_node)?
            .into_iter()
            .filter(|key| wanted.contains(key))
            .collect();
        if current == target {
            return Ok(());
        }
        let current_index: HashMap<&String, usize> = current
            .iter()
            .enumerate()
            .map(|(index, key)| (key, index))
            .collect();
        let staying = longest_kept_run(&target, &current_index);

        let mut previous: Option<TreeID> = None;
        for key in &target {
            let node = self.nodes[key];
            if !staying.contains(key) {
                match previous {
                    Some(previous_node) => tree.mov_after(node, previous_node),
                    None => tree.mov_to(node, parent_node, 0),
                }
                .map_err(loro_error)?;
            }
            previous = Some(node);
        }
        Ok(())
    }

    /// The node to put a document under: the tree's root at the top
    /// level; `None` if the copy holds no such parent.
    fn parent_node(&self, parent: Option<DocumentId>) -> Option<TreeParentId> {
        match parent {
            None => Some(TreeParentId::Root),
            Some(parent_id) => self
                .nodes
                .get(&key_of(parent_id))
                .map(|node| TreeParentId::Node(*node)),
        }
    }

    /// The ids of the documents under `parent`, in order.
    fn children_keys(
        &self,
        tree: &LoroTree,
        parent: TreeParentId,
    ) -> Result<Vec<String>, CrdtError> {
        let mut keys = Vec::new();
        for node in tree.children(parent).unwrap_or_default() {
            if let Some(key) = node_key(tree, node)? {
                keys.push(key);
            }
        }
        Ok(keys)
    }

    /// The workspace the document holds, after merging every change it
    /// has.
    ///
    /// A merge can leave what no single device wrote; reading repairs it,
    /// without writing the repair (ADR 0082):
    ///
    /// - a document with two nodes is read from the one the device writes
    ///   into (see [`WorkspaceCrdt`]'s nodes); what is under the other one
    ///   stays under that document;
    /// - a favourite whose document was deleted elsewhere, or a document
    ///   made a favourite twice, is listed once, at its first place.
    pub(crate) fn read_workspace(&self) -> Result<WorkspaceTree, CrdtError> {
        let tree = self.tree();
        let found_now;
        let nodes = if self.nodes_are_stale {
            found_now = self.find_nodes()?;
            &found_now
        } else {
            &self.nodes
        };
        let mut workspace = WorkspaceTree::default();
        let mut seen: HashSet<DocumentId> = HashSet::new();
        let mut to_visit: Vec<(TreeParentId, Option<DocumentId>)> =
            vec![(TreeParentId::Root, None)];
        while let Some((parent_node, parent_id)) = to_visit.pop() {
            for node in tree.children(parent_node).unwrap_or_default() {
                let document = read_node(&tree, node, parent_id)?;
                to_visit.push((TreeParentId::Node(node), Some(document.id)));
                if nodes.get(&key_of(document.id)) == Some(&node) {
                    seen.insert(document.id);
                    workspace.documents.push(document);
                }
            }
        }

        let fields = self.sync.document.get_map(WORKSPACE);
        workspace.name = read_field(&fields, NAME)?;
        workspace.settings = read_field(&fields, SETTINGS)?;
        let mut favourites_seen = HashSet::new();
        for key in order_of(&self.sync.document.get_movable_list(FAVOURITES)) {
            let document_id = id_from_key(&key)?;
            if seen.contains(&document_id) && favourites_seen.insert(document_id) {
                workspace.favourites.push(document_id);
            }
        }
        workspace.devices = read_devices(&self.sync.document.get_map(DEVICES))?;
        Ok(workspace)
    }
}

/// The devices of the [`DEVICES`] map. A key that isn't a device's is
/// skipped: a newer Atelier may keep more there.
fn read_devices(map: &LoroMap) -> Result<Vec<SyncDevice>, CrdtError> {
    let mut devices: std::collections::BTreeMap<SyncDeviceId, SyncDevice> =
        std::collections::BTreeMap::new();
    for key in map.keys() {
        let Some((hex, field)) = key.split_once('/') else {
            continue;
        };
        let Some(id) = SyncDeviceId::from_hex(hex) else {
            continue;
        };
        let device = devices.entry(id).or_insert_with(|| SyncDevice {
            id,
            name: String::new(),
            removed: false,
            last_seen: None,
        });
        match field {
            "name" => device.name = read_field(map, &key)?.unwrap_or_default(),
            "removed" => device.removed = read_field(map, &key)?.unwrap_or(false),
            _ => {}
        }
    }
    Ok(devices.into_values().collect())
}

/// Writes `changes` into the [`KEYRING`] map.
fn write_keyring(map: &LoroMap, changes: &[KeyringChange]) -> Result<(), CrdtError> {
    for change in changes {
        let (key, value) = match change {
            KeyringChange::Key(id, key) => (format!("{}/key", id.0), encode_field(key.as_bytes())),
            KeyringChange::Named(id, name) => (format!("{}/name", id.0), encode_field(name)),
            KeyringChange::Deleted(id, deleted_at) => {
                (format!("{}/deleted_at", id.0), encode_field(deleted_at))
            }
            KeyringChange::Held(id, device, held) => (
                format!("{}/held/{}", id.0, device.to_hex()),
                encode_field(held),
            ),
            KeyringChange::Phrase(phrase) => (
                KEYRING_PHRASE.to_string(),
                encode_field(&phrase.secret().as_slice()),
            ),
            KeyringChange::Former(former) => (
                format!("{KEYRING_FORMER}/{}", Uuid::now_v7()),
                encode_field(&(former.key.as_bytes(), &former.devices)),
            ),
        };
        write_value(map, &key, value)?;
    }
    Ok(())
}

/// What the [`KEYRING`] map holds. A key this version doesn't know is
/// skipped: a newer Atelier may keep more there.
fn read_keyring(map: &LoroMap) -> Result<KeyringContents, CrdtError> {
    let damaged = |error: crate::crypto::KeyError| CrdtError::Damaged(error.to_string());
    // Ids sort by creation time: the oldest first.
    let mut workspaces: BTreeMap<Uuid, KeyringWorkspace> = BTreeMap::new();
    let mut former_keys: Vec<FormerKey> = Vec::new();
    for key in map.keys() {
        let Some((id, field)) = key.split_once('/') else {
            continue;
        };
        if id == KEYRING_FORMER {
            let former = read_field::<([u8; KEY_LENGTH], BTreeSet<SyncDeviceId>)>(map, &key)?;
            if let Some((bytes, devices)) = former {
                let bytes = Zeroizing::new(bytes);
                let key = WorkspaceKey::from_bytes(bytes.as_ref()).map_err(damaged)?;
                // Two devices may each have kept it.
                let same = former_keys
                    .iter_mut()
                    .find(|former| former.key.as_bytes() == key.as_bytes());
                match same {
                    Some(former) => former.devices.extend(devices),
                    None => former_keys.push(FormerKey { key, devices }),
                }
            }
            continue;
        }
        let Ok(id) = Uuid::parse_str(id) else {
            continue;
        };
        let workspace = workspaces.entry(id).or_insert_with(|| KeyringWorkspace {
            id: WorkspaceId(id),
            key: None,
            name: String::new(),
            deleted_at: None,
            devices: BTreeMap::new(),
        });
        match field.split_once('/') {
            None if field == "key" => {
                let bytes = read_field::<[u8; KEY_LENGTH]>(map, &key)?.map(Zeroizing::new);
                workspace.key = bytes
                    .map(|bytes| WorkspaceKey::from_bytes(bytes.as_ref()))
                    .transpose()
                    .map_err(damaged)?;
            }
            None if field == "name" => {
                workspace.name = read_field(map, &key)?.unwrap_or_default();
            }
            None if field == "deleted_at" => {
                workspace.deleted_at = read_field(map, &key)?.flatten();
            }
            Some(("held", device)) => {
                if let (Some(device), Some(held)) = (
                    SyncDeviceId::from_hex(device),
                    read_field(map, &key)?.flatten(),
                ) {
                    workspace.devices.insert(device, held);
                }
            }
            _ => {}
        }
    }
    let phrase = read_field::<Vec<u8>>(map, KEYRING_PHRASE)?
        .map(Zeroizing::new)
        .map(|secret| RecoveryPhrase::from_secret(&secret))
        .transpose()
        .map_err(damaged)?;
    Ok(KeyringContents {
        workspaces: workspaces.into_values().collect(),
        phrase,
        former_keys,
    })
}

/// The key of a document in the Loro document: its id, as text.
fn key_of(document_id: DocumentId) -> String {
    document_id.0.to_string()
}

fn id_from_key(key: &str) -> Result<DocumentId, CrdtError> {
    Uuid::parse_str(key)
        .map(DocumentId)
        .map_err(|_| CrdtError::Damaged(format!("{key} is not a document id")))
}

/// The document id a node holds, `None` for a node without one (created
/// by a device that stopped before writing it: it holds nothing).
fn node_key(tree: &LoroTree, node: TreeID) -> Result<Option<String>, CrdtError> {
    let meta = tree.get_meta(node).map_err(loro_error)?;
    match meta.get(NODE_ID) {
        Some(ValueOrContainer::Value(LoroValue::String(key))) => Ok(Some(key.to_string())),
        _ => Ok(None),
    }
}

/// Writes the fields of `document` into its node, each only if it
/// changed.
fn write_fields(meta: &LoroMap, document: &TreeDocument) -> Result<(), CrdtError> {
    write_value(meta, NODE_KIND, encode_field(&document.kind))?;
    write_value(meta, NODE_TITLE, encode_field(&document.title))?;
    write_value(meta, NODE_ICON, encode_field(&document.icon))?;
    write_value(meta, NODE_COVER, encode_field(&document.cover))?;
    write_value(meta, NODE_TRASHED_AT, encode_field(&document.trashed_at))?;
    Ok(())
}

/// One field, as written in the document.
fn encode_field(value: &impl Serialize) -> Vec<u8> {
    encode_versioned(FIELD_FORMAT_VERSION, value)
}

/// The document a node holds, under `parent`.
fn read_node(
    tree: &LoroTree,
    node: TreeID,
    parent: Option<DocumentId>,
) -> Result<TreeDocument, CrdtError> {
    let key = node_key(tree, node)?
        .ok_or_else(|| CrdtError::Damaged("a document has no id".to_string()))?;
    let meta = tree.get_meta(node).map_err(loro_error)?;
    let required = |field: &str| CrdtError::Damaged(format!("the document {key} has no {field}"));
    Ok(TreeDocument {
        id: id_from_key(&key)?,
        kind: read_field(&meta, NODE_KIND)?.ok_or_else(|| required(NODE_KIND))?,
        parent,
        title: read_field(&meta, NODE_TITLE)?.ok_or_else(|| required(NODE_TITLE))?,
        icon: read_field(&meta, NODE_ICON)?.flatten(),
        cover: read_field(&meta, NODE_COVER)?.flatten(),
        trashed_at: read_field(&meta, NODE_TRASHED_AT)?.flatten(),
    })
}

/// The value of `key` in `map`, `None` if it was never written.
fn read_field<T: DeserializeOwned>(map: &LoroMap, key: &str) -> Result<Option<T>, CrdtError> {
    binary_value(map.get(key))
        .map(|bytes| decode_versioned(&bytes, FIELD_FORMAT_VERSION))
        .transpose()
}

#[cfg(test)]
mod tests;
