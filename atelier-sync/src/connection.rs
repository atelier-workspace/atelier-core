//! One connection with another device (ADR 0083 §5 and §6).
//!
//! 1. **Hello**: each sends the version of the exchange and a challenge,
//!    a number drawn for this connection only.
//! 2. **Proof**: each answers the other's challenge with its proof that it
//!    holds the workspace key ([`SyncKeys::proof`]). A device that can't
//!    is refused: a stranger on the same network learns that an Atelier
//!    device is there, and nothing more.
//! 3. **About**: a device of the workspace tells which workspace it is
//!    ([`SyncMessage::About`]). A device joining with the recovery phrase
//!    ([`SyncRole::Joining`]) only waits for it, then hangs up (ADR 0086).
//! 4. **Removed?** A device removed from the workspace (ADR 0087) is told
//!    so ([`SyncMessage::Removed`]) and refused; one removed while
//!    connected too.
//! 5. **Exchange**, in sealed packets: each sends its versions; each
//!    answers versions with the changes the other lacks, and merges the
//!    changes it receives. Then each asks for the assets (images, files)
//!    its documents use and it lacks ([`SyncMessage::WantAssets`]), and
//!    gets them one by one ([`SyncMessage::Asset`]), read off the app's
//!    thread. After every save, this device tells the other
//!    ([`SyncMessage::ChangesSaved`]), which sends its versions again, and
//!    gets what it lacks.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use atelier_core::{AssetId, PROOF_LENGTH, SyncChanges, SyncKeys, SyncMessage};
use iroh::endpoint::{Connection, RecvStream, SendStream};
use tokio::sync::{broadcast, mpsc};

use crate::frames::{read_frame, write_frame};
use crate::service::{
    DeviceId, Direction, Refusal, Reply, Shared, SyncEvent, SyncRequest, SyncRole, Transfer,
    Transferred,
};

/// The version of the exchange, in the hello.
const EXCHANGE_VERSION: u16 = 1;

/// The first bytes of a hello.
const HELLO_MAGIC: &[u8; 4] = b"ATSH";

/// How long a removed device is given to read that it was removed.
const SAY_REMOVED_FOR: Duration = Duration::from_secs(2);

/// The code a connection is closed with when the other device is refused.
const REFUSED: u32 = 1;

/// Why a connection ended.
enum Ended {
    /// The other device was refused.
    Refused(Refusal),
    /// The connection was lost, or the app stopped answering.
    Lost,
    /// The other device said this one was removed from the workspace.
    ThisDeviceRemoved,
}

/// Runs a connection until it ends, and tells the app how.
pub(crate) async fn run_connection(shared: &Arc<Shared>, connection: Connection, dialed: bool) {
    let device = DeviceId(connection.remote_id());
    let mut connected = false;
    let ended = exchange(shared, &connection, dialed, &mut connected).await;
    if let Ended::Refused(refusal) = ended {
        shared.refuse(device.0);
        connection.close(REFUSED.into(), b"refused");
        shared.tell(SyncEvent::Refused { device, refusal });
    } else {
        connection.close(0u32.into(), b"done");
    }
    if connected {
        shared.tell(SyncEvent::Disconnected(device));
    }
}

/// The hello, the proof, then the exchange, until the connection ends.
async fn exchange(
    shared: &Arc<Shared>,
    connection: &Connection,
    dialed: bool,
    connected: &mut bool,
) -> Ended {
    let device = DeviceId(connection.remote_id());
    let streams = if dialed {
        connection.open_bi().await
    } else {
        connection.accept_bi().await
    };
    let Ok((mut send, mut recv)) = streams else {
        return Ended::Lost;
    };

    // Hello.
    let Ok(challenge) = SyncKeys::new_challenge() else {
        return Ended::Lost;
    };
    if write_frame(&mut send, &hello(&challenge)).await.is_err() {
        return Ended::Lost;
    }
    let their_challenge = match read_frame(&mut recv).await.map(|frame| read_hello(&frame)) {
        Ok(Some(challenge)) => challenge,
        Ok(None) => return Ended::Refused(Refusal::OtherProtocol),
        Err(_) => return Ended::Lost,
    };

    // Proof.
    let this_device = shared.endpoint.id();
    let other_device = connection.remote_id();
    let proof = shared.keys.proof(
        this_device.as_bytes(),
        other_device.as_bytes(),
        &their_challenge,
    );
    if write_frame(&mut send, &proof).await.is_err() {
        return Ended::Lost;
    }
    let their_proof = match read_frame(&mut recv).await {
        Ok(proof) => proof,
        // A device that can't prove it often just hangs up.
        Err(_) => return Ended::Refused(Refusal::NotThisWorkspace),
    };
    if !shared.keys.is_proof(
        &their_proof,
        other_device.as_bytes(),
        this_device.as_bytes(),
        &challenge,
    ) {
        return Ended::Refused(Refusal::NotThisWorkspace);
    }
    let SyncRole::Member(workspace_id) = shared.role else {
        return wait_for_about(shared, device, &mut recv).await;
    };
    match is_removed(shared, device).await {
        Ok(false) => {}
        Ok(true) => return say_removed(shared, connection, &mut send).await,
        Err(ended) => return ended,
    }
    *connected = true;
    shared.tell(SyncEvent::Connected(device));
    if let Err(ended) = send_message(shared, &mut send, &SyncMessage::About(workspace_id)).await {
        return ended;
    }

    // The frames are read on a task of their own: reading one can't be
    // stopped halfway, and this task waits for saves meanwhile.
    let (frame_sender, mut frames) = mpsc::channel(4);
    let reader = tokio::spawn(async move {
        while let Ok(frame) = read_frame(&mut recv).await {
            if frame_sender.send(frame).await.is_err() {
                return;
            }
        }
    });
    let mut rounds = shared.rounds.subscribe();
    let mut removals = shared.removals.subscribe();
    // The assets asked for on this connection: not asked for twice.
    let mut asked = HashSet::new();
    let ended = async {
        send_versions(shared, &mut send).await?;
        // Assets that didn't come last time (a connection lost).
        ask_for_missing_assets(shared, &mut send, &mut asked).await?;
        loop {
            tokio::select! {
                frame = frames.recv() => match frame {
                    Some(packet) => answer(shared, device, &mut send, &packet, &mut asked).await?,
                    None => return Err(Ended::Lost),
                },
                round = rounds.recv() => match round {
                    // Missed saves are caught up by one exchange.
                    Ok(()) | Err(broadcast::error::RecvError::Lagged(_)) => {
                        send_message(shared, &mut send, &SyncMessage::ChangesSaved).await?;
                    }
                    Err(broadcast::error::RecvError::Closed) => return Err(Ended::Lost),
                },
                removed = removals.recv() => {
                    if removed.is_ok_and(|removed| removed == device.0) {
                        return Err(say_removed(shared, connection, &mut send).await);
                    }
                }
            }
        }
    }
    .await;
    reader.abort();
    match ended {
        Ok(()) => Ended::Lost,
        Err(ended) => ended,
    }
}

/// Whether the app says `device` was removed from the workspace.
async fn is_removed(shared: &Shared, device: DeviceId) -> Result<bool, Ended> {
    let (reply, removed) = Reply::new();
    shared.tell(SyncEvent::Request(SyncRequest::IsRemoved { device, reply }));
    removed.await.map_err(|_| Ended::Lost)
}

/// Tells the other device it was removed from the workspace, and waits
/// for it to hang up (closing first would lose the packet on the way),
/// [`SAY_REMOVED_FOR`] at most.
async fn say_removed(shared: &Shared, connection: &Connection, send: &mut SendStream) -> Ended {
    if send_message(shared, send, &SyncMessage::Removed)
        .await
        .is_ok()
    {
        let _ = tokio::time::timeout(SAY_REMOVED_FOR, connection.closed()).await;
    }
    Ended::Refused(Refusal::Removed)
}

/// A joining device: reads the other's packets until it says which
/// workspace it holds, tells the app, and hangs up.
async fn wait_for_about(shared: &Shared, device: DeviceId, recv: &mut RecvStream) -> Ended {
    loop {
        let Ok(packet) = read_frame(recv).await else {
            return Ended::Lost;
        };
        match SyncMessage::open(&packet, &shared.keys) {
            Ok(SyncMessage::About(workspace_id)) => {
                shared.tell(SyncEvent::WorkspaceFound {
                    device,
                    workspace_id,
                });
                return Ended::Lost;
            }
            // Its versions, sent right after: nothing to answer yet.
            Ok(_) => {}
            Err(error) => return Ended::Refused(Refusal::Packet(error)),
        }
    }
}

/// Sends this device's versions: the other answers with what this one
/// lacks.
async fn send_versions(shared: &Shared, send: &mut SendStream) -> Result<(), Ended> {
    let (reply, versions) = Reply::new();
    shared.tell(SyncEvent::Request(SyncRequest::Versions(reply)));
    let versions = versions.await.map_err(|_| Ended::Lost)?;
    send_message(shared, send, &SyncMessage::Versions(versions)).await
}

/// Asks the other device for the assets this one lacks and didn't ask
/// for yet on this connection.
async fn ask_for_missing_assets(
    shared: &Shared,
    send: &mut SendStream,
    asked: &mut HashSet<AssetId>,
) -> Result<(), Ended> {
    let (reply, missing) = Reply::new();
    shared.tell(SyncEvent::Request(SyncRequest::MissingAssets(reply)));
    let missing = missing.await.map_err(|_| Ended::Lost)?;
    let wanted: Vec<AssetId> = missing
        .into_iter()
        .filter(|asset_id| asked.insert(*asset_id))
        .collect();
    if wanted.is_empty() {
        return Ok(());
    }
    send_message(shared, send, &SyncMessage::WantAssets(wanted)).await
}

/// Sends the assets the other device asked for, one packet each, read on
/// a thread of their own (a photo takes about 20 ms to read).
async fn send_assets(
    shared: &Shared,
    device: DeviceId,
    send: &mut SendStream,
    wanted: Vec<AssetId>,
) -> Result<(), Ended> {
    let (reply, pending) = Reply::new();
    shared.tell(SyncEvent::Request(SyncRequest::AssetsFor { wanted, reply }));
    for asset in pending.await.map_err(|_| Ended::Lost)? {
        let asset_id = asset.asset_id();
        let read = tokio::task::spawn_blocking(move || asset.read())
            .await
            .map_err(|_| Ended::Lost)?;
        // One that can't be read is left out: it is asked for again at the
        // next connection.
        if let Ok(Some(bytes)) = read {
            let transfer = Transfer {
                direction: Direction::Sent,
                what: Transferred::Asset {
                    asset_id,
                    bytes: bytes.len(),
                },
            };
            let message = SyncMessage::Asset(asset_id, bytes.to_vec());
            transferring(
                shared,
                device,
                transfer,
                send_message(shared, send, &message),
            )
            .await?;
        }
    }
    Ok(())
}

/// Runs `work`, the transfer of `transfer` with `device`, between
/// [`SyncEvent::Transferring`] and [`SyncEvent::Transferred`] (only
/// told if it went through).
async fn transferring<T>(
    shared: &Shared,
    device: DeviceId,
    transfer: Transfer,
    work: impl Future<Output = Result<T, Ended>>,
) -> Result<T, Ended> {
    shared.tell(SyncEvent::Transferring {
        device,
        transfer: transfer.clone(),
    });
    let done = work.await?;
    shared.tell(SyncEvent::Transferred { device, transfer });
    Ok(done)
}

/// What sending or receiving `changes` is, for the app.
fn changes_transfer(direction: Direction, changes: &SyncChanges) -> Transfer {
    Transfer {
        direction,
        what: Transferred::Changes {
            documents: changes.document_ids(),
            bytes: changes.byte_count(),
        },
    }
}

/// Answers a packet of the other device.
async fn answer(
    shared: &Shared,
    device: DeviceId,
    send: &mut SendStream,
    packet: &[u8],
    asked: &mut HashSet<AssetId>,
) -> Result<(), Ended> {
    let message = SyncMessage::open(packet, &shared.keys)
        .map_err(|error| Ended::Refused(Refusal::Packet(error)))?;
    match message {
        SyncMessage::Versions(known) => {
            let (reply, changes) = Reply::new();
            shared.tell(SyncEvent::Request(SyncRequest::ChangesFor { known, reply }));
            let changes = changes.await.map_err(|_| Ended::Lost)?;
            if changes.is_empty() {
                return Ok(());
            }
            let transfer = changes_transfer(Direction::Sent, &changes);
            let message = SyncMessage::Changes(changes);
            transferring(
                shared,
                device,
                transfer,
                send_message(shared, send, &message),
            )
            .await
        }
        SyncMessage::Changes(changes) => {
            let transfer = changes_transfer(Direction::Received, &changes);
            let (reply, merged) = Reply::new();
            shared.tell(SyncEvent::Request(SyncRequest::Receive {
                from: device,
                changes,
                reply,
            }));
            transferring(shared, device, transfer, async {
                merged.await.map_err(|_| Ended::Lost)
            })
            .await?;
            ask_for_missing_assets(shared, send, asked).await
        }
        SyncMessage::WantAssets(wanted) => send_assets(shared, device, send, wanted).await,
        SyncMessage::Asset(asset_id, bytes) => {
            let transfer = Transfer {
                direction: Direction::Received,
                what: Transferred::Asset {
                    asset_id,
                    bytes: bytes.len(),
                },
            };
            let (reply, kept) = Reply::new();
            shared.tell(SyncEvent::Request(SyncRequest::ReceiveAsset {
                asset_id,
                bytes,
                reply,
            }));
            transferring(shared, device, transfer, async {
                kept.await.map_err(|_| Ended::Lost)
            })
            .await
        }
        SyncMessage::ChangesSaved => send_versions(shared, send).await,
        SyncMessage::Removed => {
            shared.tell(SyncEvent::ThisDeviceRemoved);
            Err(Ended::ThisDeviceRemoved)
        }
        SyncMessage::About(workspace_id) => match shared.role {
            SyncRole::Member(this_workspace) if workspace_id != this_workspace => {
                Err(Ended::Refused(Refusal::NotThisWorkspace))
            }
            _ => Ok(()),
        },
    }
}

async fn send_message(
    shared: &Shared,
    send: &mut SendStream,
    message: &SyncMessage,
) -> Result<(), Ended> {
    let packet = message.seal(&shared.keys).map_err(|_| Ended::Lost)?;
    write_frame(send, &packet).await.map_err(|_| Ended::Lost)
}

/// A hello: its magic bytes, the version of the exchange, the challenge.
fn hello(challenge: &[u8; PROOF_LENGTH]) -> Vec<u8> {
    let mut hello = Vec::with_capacity(6 + PROOF_LENGTH);
    hello.extend_from_slice(HELLO_MAGIC);
    hello.extend_from_slice(&EXCHANGE_VERSION.to_be_bytes());
    hello.extend_from_slice(challenge);
    hello
}

/// The challenge of a hello, `None` if it isn't one of this version.
fn read_hello(hello: &[u8]) -> Option<[u8; PROOF_LENGTH]> {
    let rest = hello.strip_prefix(HELLO_MAGIC)?;
    let (version, challenge) = rest.split_at_checked(2)?;
    if version != EXCHANGE_VERSION.to_be_bytes() {
        return None;
    }
    challenge.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hello_gives_back_its_challenge() {
        assert_eq!(
            read_hello(&hello(&[7; PROOF_LENGTH])),
            Some([7; PROOF_LENGTH])
        );
    }

    #[test]
    fn a_hello_of_another_version_or_cut_short_is_refused() {
        let mut other_version = hello(&[7; PROOF_LENGTH]);
        other_version[5] += 1;
        assert_eq!(read_hello(&other_version), None);
        assert_eq!(read_hello(&hello(&[7; PROOF_LENGTH])[..20]), None);
        assert_eq!(read_hello(b"hello"), None);
    }
}
