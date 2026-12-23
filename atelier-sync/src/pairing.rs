//! Pairing: a device gets a workspace from another that holds it, after a
//! user compared the same six digits on both (see
//! [`PairingMessage`](atelier_core::PairingMessage)). It has a protocol of
//! its own beside the sync's, on the same encrypted connections.
//!
//! - The member's side is part of its [`SyncService`](crate::SyncService),
//!   once told its name with
//!   [`accept_pairing`](crate::SyncService::accept_pairing): it answers who
//!   it is, and asks its user about each request ([`PairingRequest`]).
//! - The joining side is a [`PairingSearch`](crate::PairingSearch).
//!
//! Anyone on the network can speak this protocol: every message is small,
//! waited for a limited time, and one request is handled at a time.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use atelier_core::{
    MAX_DEVICE_NAME_CHARS, PairingMessage, PairingNonce, StoreError, Workspace, WorkspaceId,
    WorkspaceKey, new_pairing_nonce, pairing_code, pairing_commitment,
};
use iroh::endpoint::{Connection, RecvStream, SendStream};
use tokio::sync::oneshot;

use crate::frames::{read_frame_up_to, write_frame};
use crate::service::{DeviceId, Shared, SyncEvent};

/// The protocol of pairing, named when two devices connect.
pub(crate) const PAIRING_PROTOCOL: &[u8] = b"atelier/pair/1";

/// The largest message: a name and two numbers fit many times.
const MAX_MESSAGE_BYTES: usize = 4096;

/// How long the other device is waited for between two of its messages.
pub(crate) const ANSWER_WITHIN: Duration = Duration::from_secs(10);

/// How long a user is given to answer a request.
pub(crate) const DECIDE_WITHIN: Duration = Duration::from_secs(120);

/// A device asks for the workspace. Show its name and the code, then
/// [`allow`](Self::allow) or [`refuse`](Self::refuse); dropped, it is
/// refused.
#[derive(Debug)]
pub struct PairingRequest {
    /// The asking device, as [`SyncEvent::PairingEnded`] names it.
    pub device: DeviceId,
    /// The name it gives itself: whoever it is chose it.
    pub device_name: String,
    /// The digits it shows: allow only if they are the same.
    pub code: String,
    answer: oneshot::Sender<(WorkspaceId, WorkspaceKey)>,
}

impl PairingRequest {
    /// Gives `workspace` to the asking device.
    ///
    /// # Errors
    ///
    /// [`StoreError::Database`] for a workspace that doesn't sync, or like
    /// the store if its database can't be read. The device is then refused.
    pub fn allow(self, workspace: &Workspace) -> Result<(), StoreError> {
        let Some(given) = workspace.key_to_give()? else {
            return Err(StoreError::Database(
                "this workspace doesn't sync".to_string(),
            ));
        };
        // The device may have left meanwhile: `PairingEnded` says so.
        let _ = self.answer.send(given);
        Ok(())
    }

    /// Says no.
    pub fn refuse(self) {}
}

/// A name as another device gave it, cut to what a device's name may be.
pub(crate) fn tidy(name: &str) -> String {
    name.trim().chars().take(MAX_DEVICE_NAME_CHARS).collect()
}

/// Sends one message.
pub(crate) async fn say(send: &mut SendStream, message: &PairingMessage) -> Option<()> {
    write_frame(send, &message.encode()).await.ok()
}

/// The next message, waited for up to `patience`.
pub(crate) async fn hear(recv: &mut RecvStream, patience: Duration) -> Option<PairingMessage> {
    let frame = tokio::time::timeout(patience, read_frame_up_to(recv, MAX_MESSAGE_BYTES))
        .await
        .ok()?
        .ok()?;
    PairingMessage::decode(&zeroize_on_drop(frame))
}

/// A frame read may hold the key: wiped once read.
fn zeroize_on_drop(frame: Vec<u8>) -> atelier_core::Zeroizing<Vec<u8>> {
    atelier_core::Zeroizing::new(frame)
}

/// The member's side of one connection.
pub(crate) async fn answer_pairing(shared: Arc<Shared>, connection: Connection) {
    let _ = serve(&shared, &connection).await;
    connection.close(0u32.into(), b"done");
}

/// `None` as soon as the other device stops following the protocol, or this
/// one doesn't accept pairing.
async fn serve(shared: &Arc<Shared>, connection: &Connection) -> Option<()> {
    let device_name = shared.pairing_name()?;
    let (mut send, mut recv) = tokio::time::timeout(ANSWER_WITHIN, connection.accept_bi())
        .await
        .ok()?
        .ok()?;
    match hear(&mut recv, ANSWER_WITHIN).await? {
        PairingMessage::Describe => {
            say(&mut send, &PairingMessage::About { device_name }).await?;
        }
        PairingMessage::Ask {
            device_name,
            commitment,
        } => {
            if shared.pairing_busy.swap(true, Ordering::SeqCst) {
                say(&mut send, &PairingMessage::Refused).await?;
            } else {
                let asked = decide(
                    shared,
                    connection,
                    &mut send,
                    &mut recv,
                    tidy(&device_name),
                    commitment,
                )
                .await;
                shared.pairing_busy.store(false, Ordering::SeqCst);
                asked?;
            }
        }
        _ => return None,
    }
    // Closing first would lose the answer on the way.
    let _ = tokio::time::timeout(ANSWER_WITHIN, connection.closed()).await;
    Some(())
}

/// Exchanges the numbers, asks the user, and answers the device.
async fn decide(
    shared: &Arc<Shared>,
    connection: &Connection,
    send: &mut SendStream,
    recv: &mut RecvStream,
    device_name: String,
    commitment: [u8; 32],
) -> Option<()> {
    let nonce: PairingNonce = new_pairing_nonce().ok()?;
    say(send, &PairingMessage::Nonce(nonce)).await?;
    let PairingMessage::Reveal(their_nonce) = hear(recv, ANSWER_WITHIN).await? else {
        return None;
    };
    if pairing_commitment(&their_nonce) != commitment {
        return None;
    }
    let code = pairing_code(
        connection.remote_id().as_bytes(),
        shared.endpoint.id().as_bytes(),
        &their_nonce,
        &nonce,
    );
    let device = DeviceId(connection.remote_id());
    let (answer, decision) = oneshot::channel();
    shared.tell(SyncEvent::PairingRequest(PairingRequest {
        device,
        device_name,
        code,
        answer,
    }));
    let decision = tokio::select! {
        decision = tokio::time::timeout(DECIDE_WITHIN, decision) => {
            decision.ok().and_then(Result::ok)
        }
        _ = connection.closed() => None,
    };
    let message = match &decision {
        Some((workspace_id, key)) => PairingMessage::Grant {
            workspace_id: *workspace_id,
            key: *key.as_bytes(),
        },
        None => PairingMessage::Refused,
    };
    let told = say(send, &message).await;
    shared.tell(SyncEvent::PairingEnded(device));
    told
}
