//! The packets two devices exchange (ADR 0083 §4): a
//! [`SyncMessage`] encrypted with the workspace's [`SyncKeys`].
//!
//! A packet is a short header in clear, then the message, encrypted:
//!
//! | Bytes | What |
//! |---|---|
//! | 4 | `ATSY`, so that other bytes are told apart at once |
//! | 2 | the packet format ([`SYNC_PACKET_FORMAT_VERSION`]) |
//! | 4 | the sender's workspace layout ([`SCHEMA_VERSION`]) |
//! | rest | the message, encrypted and authenticated with the header |
//!
//! The same packets go over every transport: the connection between two
//! devices is already encrypted, but a cloud folder, later, carries them
//! too, and what they hold must never depend on the transport being safe.

use std::fmt;

use serde::{Deserialize, Serialize};

use super::{NewKey, SyncChanges, SyncVersions};
use crate::crypto::{KeyError, SyncKeys};
use crate::ids::{AssetId, WorkspaceId};
use crate::storage::SCHEMA_VERSION;

/// The version of the packets' format, raised whenever their header or
/// the shape of a [`SyncMessage`] changes.
pub const SYNC_PACKET_FORMAT_VERSION: u16 = 5;

/// The first bytes of every packet.
const PACKET_MAGIC: &[u8; 4] = b"ATSY";

/// Length of the header in clear.
const HEADER_LENGTH: usize = 10;

/// What one device sends another, before it is sealed into a packet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncMessage {
    /// Which changes the sender holds: the other device answers with the
    /// changes the sender lacks.
    Versions(SyncVersions),
    /// Changes the receiver lacks, to merge.
    Changes(SyncChanges),
    /// The sender saved changes: the receiver answers with its versions,
    /// and gets the changes it lacks in return.
    ChangesSaved,
    /// The workspace the sender holds: the first message of a device of
    /// the workspace, so that a device joining with the recovery phrase
    /// learns which workspace to make (ADR 0086).
    About(WorkspaceId),
    /// The assets (images, files) the sender lacks: the receiver sends
    /// those it holds, one [`SyncMessage::Asset`] each.
    WantAssets(Vec<AssetId>),
    /// An asset the receiver asked for, with its bytes.
    Asset(AssetId, Vec<u8>),
    /// The receiver was removed from the workspace (ADR 0087): the sender
    /// hangs up, and so will every device that knows it.
    Removed,
    /// The workspaces of the atelier the sender holds now (ADR 0110): each
    /// one both devices hold is exchanged on a stream of its own.
    Holds(Vec<WorkspaceId>),
    /// The sender merged the changes received: it holds them from now on.
    Merged,
    /// The sender is about to offload this workspace, and asks whether the
    /// receiver holds all of it.
    MayIForget,
    /// The answer to [`SyncMessage::MayIForget`]: the versions the sender
    /// holds, and the assets it lacks. `None` if it is offloading the
    /// workspace too: neither may count on the other.
    Keeps(Option<(SyncVersions, Vec<AssetId>)>),
    /// The atelier's recovery phrase was changed: the receiver, which has
    /// only a former key, takes this one. Sealed with that former key.
    NewKey(NewKey),
}

/// Why a packet was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncPacketError {
    /// The bytes are not a packet of Atelier's sync.
    NotAPacket,
    /// Sealed by a newer Atelier, in a packet format this one can't read:
    /// this device must be updated.
    NewerFormat(u16),
    /// Sealed with another workspace's keys, or damaged on the way.
    NotThisWorkspace,
    /// The sender's workspace has a newer layout: this device must be
    /// updated to sync with it (ADR 0037).
    NewerLayout(u32),
    /// The sender's workspace has an older layout: the sender must be
    /// updated to sync with this device.
    OlderLayout(u32),
    /// Opened, but its message can't be read.
    Damaged(String),
}

impl fmt::Display for SyncPacketError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SyncPacketError::NotAPacket => formatter.write_str("not a sync packet"),
            SyncPacketError::NewerFormat(version) => write!(
                formatter,
                "a packet of format {version}, newer than this Atelier's"
            ),
            SyncPacketError::NotThisWorkspace => {
                formatter.write_str("a packet of another workspace, or damaged")
            }
            SyncPacketError::NewerLayout(layout) => write!(
                formatter,
                "a packet of a workspace at layout {layout}, newer than this Atelier's"
            ),
            SyncPacketError::OlderLayout(layout) => write!(
                formatter,
                "a packet of a workspace at layout {layout}, older than this Atelier's"
            ),
            SyncPacketError::Damaged(reason) => write!(formatter, "a damaged packet: {reason}"),
        }
    }
}

impl std::error::Error for SyncPacketError {}

impl SyncMessage {
    /// The message sealed into a packet with `keys`.
    ///
    /// Fails only if the system can't give random bytes.
    pub fn seal(&self, keys: &SyncKeys) -> Result<Vec<u8>, KeyError> {
        let header = header(SYNC_PACKET_FORMAT_VERSION, SCHEMA_VERSION);
        let content =
            postcard::to_allocvec(self).expect("a sync message is plain data and always encodes");
        let sealed = keys.seal(&header, &content)?;
        let mut packet = Vec::with_capacity(HEADER_LENGTH + sealed.len());
        packet.extend_from_slice(&header);
        packet.extend_from_slice(&sealed);
        Ok(packet)
    }

    /// The message of a packet sealed by [`SyncMessage::seal`].
    ///
    /// # Errors
    ///
    /// See [`SyncPacketError`]. The layout is compared only once the
    /// packet is opened: a forged header can't make this device believe
    /// it must be updated.
    pub fn open(packet: &[u8], keys: &SyncKeys) -> Result<Self, SyncPacketError> {
        if packet.len() < HEADER_LENGTH || &packet[..4] != PACKET_MAGIC {
            return Err(SyncPacketError::NotAPacket);
        }
        let (header, sealed) = packet.split_at(HEADER_LENGTH);
        let format = u16::from_be_bytes([header[4], header[5]]);
        if format > SYNC_PACKET_FORMAT_VERSION {
            return Err(SyncPacketError::NewerFormat(format));
        }
        if format != SYNC_PACKET_FORMAT_VERSION {
            return Err(SyncPacketError::NotAPacket);
        }
        let content = keys
            .open(header, sealed)
            .map_err(|_| SyncPacketError::NotThisWorkspace)?;
        let layout = u32::from_be_bytes([header[6], header[7], header[8], header[9]]);
        if layout > SCHEMA_VERSION {
            return Err(SyncPacketError::NewerLayout(layout));
        }
        if layout < SCHEMA_VERSION {
            return Err(SyncPacketError::OlderLayout(layout));
        }
        postcard::from_bytes(&content).map_err(|error| SyncPacketError::Damaged(error.to_string()))
    }
}

/// The header in clear of a packet.
fn header(format: u16, layout: u32) -> [u8; HEADER_LENGTH] {
    let mut header = [0; HEADER_LENGTH];
    header[..4].copy_from_slice(PACKET_MAGIC);
    header[4..6].copy_from_slice(&format.to_be_bytes());
    header[6..].copy_from_slice(&layout.to_be_bytes());
    header
}

#[cfg(test)]
mod tests;
