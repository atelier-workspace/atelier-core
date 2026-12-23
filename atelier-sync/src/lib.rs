//! Atelier's sync over the local network (ADR 0083): finds the other
//! devices of the atelier, proves to each that this device holds the
//! atelier's key, and exchanges with it the changes the other lacks, in the
//! keyring and in each workspace both hold (ADR 0106).
//!
//! The core makes and applies the changes and seals them into packets;
//! this crate only carries them. It runs on a thread of its own, with
//! [iroh](https://iroh.computer) (encrypted connections between devices
//! known by a key pair, relays off) and mDNS (finding the devices on the
//! network). The [`Workspace`](atelier_core::Workspace) stays on the
//! app's thread: the service asks the app for what it needs through
//! [`SyncEvent::Request`], and the app answers between two frames with
//! [`SyncRequest::answer`].
//!
//! Main types:
//!
//! - [`AtelierSync`]: the sync of a whole atelier, what the apps use;
//! - [`SyncService`]: the exchanges alone, started with a [`SyncConfig`], stopped when dropped;
//! - [`SyncEvent`]: what the app hears from it;
//! - [`SyncRequest`]: what it asks the workspace for.
//!
//! Modules:
//!
//! - `atelier_sync`: which workspaces are exchanged, and who answers;
//! - `background`: the workspaces the app doesn't have open;
//! - `service`: the service, its thread and what it tells the app;
//! - `connection`: one connection with another device: the proof, then
//!   the exchange;
//! - `local_network`: announces this device and finds the others by mDNS;
//! - `pairing` and `pairing_search`: giving the workspace to a new device
//!   without the recovery phrase ([`PairingRequest`], [`PairingSearch`]);
//! - `names`: a device's id as the name it announces;
//! - `frames`: the bytes on a connection, cut into frames.

#![warn(missing_docs)]

mod atelier_sync;
mod background;
mod connection;
mod frames;
mod local_network;
mod names;
mod pairing;
mod pairing_search;
mod service;

pub use atelier_sync::{AtelierEvent, AtelierSync};
pub use pairing::PairingRequest;
pub use pairing_search::{PairingEvent, PairingGrant, PairingSearch};
pub use service::{
    Announcement, Answered, DeviceAddress, DeviceId, Direction, HeldWorkspace, Refusal, Reply,
    SyncConfig, SyncError, SyncEvent, SyncRequest, SyncRole, SyncService, Transfer, Transferred,
};

/// The protocol two devices speak, named when they connect: a device that
/// speaks another (a newer version) is not connected to.
pub const SYNC_PROTOCOL: &[u8] = b"atelier/sync/5";

/// The name the devices announce themselves under on the local network.
/// Nothing in the announcement names the workspace or the user (ADR 0083
/// §5).
pub const SERVICE_NAME: &str = "atelier-sync";
