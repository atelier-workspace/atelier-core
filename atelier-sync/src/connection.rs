//! One connection with another device (ADR 0083 §5 and §6).
//!
//! 1. **Hello**: each sends the version of the exchange and a challenge,
//!    a number drawn for this connection only.
//! 2. **Proof**: each answers the other's challenge with its proof that it
//!    holds the workspace key ([`SyncKeys::proof`]). A device that can't
//!    is refused: a stranger on the same network learns that an Atelier
//!    device is there, and nothing more. When the recovery phrase was
//!    changed (ADR 0110), a proof follows for each key the atelier had
//!    before: a device that has only one of those is given the new key
//!    ([`SyncMessage::NewKey`]), if it was of the atelier at the time, and
//!    nothing else.
//! 3. **About**: a device of the workspace tells which workspace it is
//!    ([`SyncMessage::About`]). A device joining with the recovery phrase
//!    ([`SyncRole::Joining`]) only waits for it, then hangs up (ADR 0086).
//! 4. **Removed?** A device removed from the workspace (ADR 0087) is told
//!    so ([`SyncMessage::Removed`]) and refused; one removed while
//!    connected too.
//! 5. **The keyring's exchange**, in sealed packets: each sends its versions; each
//!    answers versions with the changes the other lacks, and merges the
//!    changes it receives. Then each asks for the assets (images, files)
//!    its documents use and it lacks ([`SyncMessage::WantAssets`]), and
//!    gets them one by one ([`SyncMessage::Asset`]), read off the app's
//!    thread. After every save, this device tells the other
//!    ([`SyncMessage::ChangesSaved`]), which sends its versions again, and
//!    gets what it lacks.
//! 6. **The workspaces** (ADR 0110): each device tells which ones it holds
//!    ([`SyncMessage::Holds`]). The device that dialed opens a stream for
//!    each one both hold, whose first packet says which
//!    ([`SyncMessage::About`], sealed with the atelier's keys); the same
//!    exchange then runs there, sealed with the workspace's own keys. One
//!    workspace refused or not answered for stops nothing else.

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use atelier_core::{
    AssetId, NewKey, PROOF_LENGTH, SyncChanges, SyncKeys, SyncMessage, WorkspaceId,
};
use iroh::endpoint::{Connection, RecvStream, SendStream};
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};

use crate::frames::{read_frame, read_frame_up_to, write_frame};
use crate::service::{
    DeviceId, Direction, HeldWorkspace, Refusal, Reply, Shared, SyncEvent, SyncRequest, SyncRole,
    Transfer, Transferred,
};

/// The version of the exchange, in the hello.
const EXCHANGE_VERSION: u16 = 3;

/// The first bytes of a hello.
const HELLO_MAGIC: &[u8; 4] = b"ATSH";

/// How long after an exchange of a workspace ended it is tried again,
/// while both devices still hold it.
const TRY_AGAIN_AFTER: Duration = Duration::from_secs(10);

/// How often a device is asked again whether it holds all of a workspace
/// being offloaded: it may still be receiving it.
const ASK_AGAIN_AFTER: Duration = Duration::from_secs(1);

/// How long a stream just opened is given to say which workspace it is of.
const SAY_WHICH_WITHIN: Duration = Duration::from_secs(10);

/// How long a removed device is given to read that it was removed.
const SAY_REMOVED_FOR: Duration = Duration::from_secs(2);

/// How many keys a device can prove: far more than anyone changes a phrase.
const MAX_PROOFS: usize = 1000;

/// How long the other device is given to send, or to read, the new key.
const GIVE_KEY_FOR: Duration = Duration::from_secs(5);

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

/// What one stream exchanges: the keyring, or a workspace.
struct Space<'a> {
    shared: &'a Shared,
    device: DeviceId,
    /// The workspace, or the atelier for its keyring.
    id: WorkspaceId,
    keys: SyncKeys,
    /// The saves of the changes sent that the other device didn't say it
    /// merged yet, in order ([`SyncRequest::Shared`]).
    sent: Mutex<VecDeque<u64>>,
}

impl Space<'_> {
    fn sent(&self) -> MutexGuard<'_, VecDeque<u64>> {
        self.sent.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Asks the app something about this workspace.
    fn ask(&self, request: SyncRequest) {
        self.shared.tell(SyncEvent::Request {
            workspace: self.id,
            request,
        });
    }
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
    let mut proofs = Vec::with_capacity(PROOF_LENGTH * (1 + shared.former.len()));
    for keys in std::iter::once(&shared.keys).chain(shared.former.iter().map(|(keys, _)| keys)) {
        proofs.extend_from_slice(&keys.proof(
            this_device.as_bytes(),
            other_device.as_bytes(),
            &their_challenge,
        ));
    }
    if write_frame(&mut send, &proofs).await.is_err() {
        return Ended::Lost;
    }
    let their_proofs = match read_frame_up_to(&mut recv, MAX_PROOFS * PROOF_LENGTH).await {
        Ok(proofs) => proofs,
        // A device that can't prove it often just hangs up.
        Err(_) => return Ended::Refused(Refusal::NotThisWorkspace),
    };
    // Which of their keys is this one of ours: 0 for the one they use.
    let proved = |keys: &SyncKeys| {
        their_proofs.chunks(PROOF_LENGTH).position(|proof| {
            keys.is_proof(
                proof,
                other_device.as_bytes(),
                this_device.as_bytes(),
                &challenge,
            )
        })
    };
    match (proved(&shared.keys), shared.role) {
        (Some(0), _) => {}
        (Some(_), SyncRole::Member(_)) => {
            return match take_new_key(shared, &mut recv).await {
                Ok(new_key) => {
                    shared.tell(SyncEvent::NewKey { device, new_key });
                    Ended::Lost
                }
                Err(ended) => ended,
            };
        }
        (None, SyncRole::Member(id)) => {
            // The one they use, if it is among them; else one both left.
            let known = shared
                .former
                .iter()
                .filter_map(|(keys, devices)| {
                    let both_changed = proved(keys)? != 0;
                    Some((both_changed, !devices.contains(&device.sync_id()), keys))
                })
                .min_by_key(|(both_changed, is_unknown, _)| (*both_changed, *is_unknown));
            let Some((both_changed, is_unknown, keys)) = known else {
                return Ended::Refused(Refusal::NotThisWorkspace);
            };
            let former = Space {
                shared,
                device,
                id,
                keys: keys.clone(),
                sent: Mutex::default(),
            };
            return give_new_key(&former, connection, send, recv, !is_unknown, both_changed).await;
        }
        // The phrase typed was the atelier's before.
        (_, SyncRole::Joining) => return Ended::Refused(Refusal::NotThisWorkspace),
    }
    let SyncRole::Member(workspace_id) = shared.role else {
        return wait_for_about(shared, device, &mut recv).await;
    };
    let keyring = Space {
        shared,
        device,
        id: workspace_id,
        keys: shared.keys.clone(),
        sent: Mutex::default(),
    };
    match is_removed(&keyring).await {
        Ok(false) => {}
        Ok(true) => return say_removed(&keyring, connection, &mut send).await,
        Err(ended) => return ended,
    }
    *connected = true;
    shared.tell(SyncEvent::Connected(device));
    if let Err(ended) = send_message(&keyring, &mut send, &SyncMessage::About(workspace_id)).await {
        return ended;
    }
    let (their_workspaces, held_there) = watch::channel(HashSet::new());
    tokio::select! {
        ended = exchange_keyring(&keyring, connection, send, recv, their_workspaces) => ended,
        () = exchange_workspaces(shared, connection, dialed, held_there) => Ended::Lost,
    }
}

/// Gives the atelier's new key to a device that has a former one, `former`'s,
/// if it `is_known`: it was of the atelier when that key was replaced.
///
/// If `both_changed` the phrase without hearing of each other, each gives
/// its own: one of the two wins ([`NewKey::wins_over`]), and the device with
/// the other takes it.
async fn give_new_key(
    former: &Space<'_>,
    connection: &Connection,
    mut send: SendStream,
    mut recv: RecvStream,
    is_known: bool,
    both_changed: bool,
) -> Ended {
    match is_removed(former).await {
        Ok(true) => return say_removed(former, connection, &mut send).await,
        Ok(false) if !is_known => return Ended::Refused(Refusal::NotThisWorkspace),
        Ok(false) => {}
        Err(ended) => return ended,
    }
    // Known by its proofs: there is one as soon as there are former keys.
    let Some(ours) = &former.shared.new_key else {
        return Ended::Lost;
    };
    if let Err(ended) = send_message(former, &mut send, &SyncMessage::NewKey(ours.clone())).await {
        return ended;
    }
    if both_changed {
        match take_new_key(former.shared, &mut recv).await {
            Ok(theirs) if theirs.wins_over(ours) => {
                former.shared.tell(SyncEvent::NewKey {
                    device: former.device,
                    new_key: theirs,
                });
                return Ended::Lost;
            }
            Ok(_) => {}
            Err(ended) => return ended,
        }
    }
    // Hanging up first would lose the key on the way.
    let _ = tokio::time::timeout(GIVE_KEY_FOR, connection.closed()).await;
    Ended::Lost
}

/// Reads the new key the other device gives, sealed with whichever key both
/// have.
async fn take_new_key(shared: &Shared, recv: &mut RecvStream) -> Result<NewKey, Ended> {
    let Ok(Ok(packet)) = tokio::time::timeout(GIVE_KEY_FOR, read_frame(recv)).await else {
        return Err(Ended::Lost);
    };
    let mut opened = SyncMessage::open(&packet, &shared.keys);
    for (keys, _) in &shared.former {
        if opened.is_ok() {
            break;
        }
        opened = SyncMessage::open(&packet, keys);
    }
    match opened {
        Ok(SyncMessage::NewKey(new_key)) => Ok(new_key),
        Ok(SyncMessage::Removed) => {
            shared.tell(SyncEvent::ThisDeviceRemoved);
            Err(Ended::ThisDeviceRemoved)
        }
        Ok(_) => Err(Ended::Refused(Refusal::NotThisWorkspace)),
        Err(error) => Err(Ended::Refused(Refusal::Packet(error))),
    }
}

/// The frames of a stream, read on a task of their own: reading one can't
/// be stopped halfway, and the exchange waits for saves meanwhile. The task
/// ends with this.
struct Frames {
    frames: mpsc::Receiver<Vec<u8>>,
    reader: JoinHandle<()>,
}

impl Frames {
    fn of(mut recv: RecvStream) -> Self {
        let (sender, frames) = mpsc::channel(4);
        let reader = tokio::spawn(async move {
            while let Ok(frame) = read_frame(&mut recv).await {
                if sender.send(frame).await.is_err() {
                    return;
                }
            }
        });
        Frames { frames, reader }
    }

    async fn next(&mut self) -> Option<Vec<u8>> {
        self.frames.recv().await
    }
}

impl Drop for Frames {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

/// The exchange of the keyring, on the connection's first stream, with what
/// is said of the devices themselves: which workspaces each holds (the
/// other's go to `their_workspaces`), and that one was removed.
async fn exchange_keyring(
    keyring: &Space<'_>,
    connection: &Connection,
    mut send: SendStream,
    recv: RecvStream,
    their_workspaces: watch::Sender<HashSet<WorkspaceId>>,
) -> Ended {
    let shared = keyring.shared;
    let mut frames = Frames::of(recv);
    let mut rounds = shared.rounds.subscribe();
    let mut removals = shared.removals.subscribe();
    let mut held = shared.held.subscribe();
    // The assets asked for on this connection: not asked for twice.
    let mut asked = HashSet::new();
    let ended: Result<(), Ended> = async {
        send_versions(keyring, &mut send).await?;
        send_held(keyring, &mut send, &mut held).await?;
        loop {
            tokio::select! {
                frame = frames.next() => {
                    let packet = frame.ok_or(Ended::Lost)?;
                    match opened(keyring, &packet)? {
                        SyncMessage::Holds(workspaces) => {
                            their_workspaces.send_replace(workspaces.into_iter().collect());
                        }
                        SyncMessage::Removed => {
                            shared.tell(SyncEvent::ThisDeviceRemoved);
                            return Err(Ended::ThisDeviceRemoved);
                        }
                        SyncMessage::About(atelier) if atelier != keyring.id => {
                            return Err(Ended::Refused(Refusal::NotThisWorkspace));
                        }
                        message => answer(keyring, &mut send, message, &mut asked).await?,
                    }
                }
                round = rounds.recv() => tell_of_save(keyring, &mut send, round).await?,
                changed = held.changed() => {
                    changed.map_err(|_| Ended::Lost)?;
                    send_held(keyring, &mut send, &mut held).await?;
                }
                removed = removals.recv() => {
                    if removed.is_ok_and(|removed| removed == keyring.device.0) {
                        return Err(say_removed(keyring, connection, &mut send).await);
                    }
                }
            }
        }
    }
    .await;
    ended.err().unwrap_or(Ended::Lost)
}

/// Tells the other device which workspaces this one holds.
async fn send_held(
    keyring: &Space<'_>,
    send: &mut SendStream,
    held: &mut watch::Receiver<Vec<HeldWorkspace>>,
) -> Result<(), Ended> {
    let ids = held
        .borrow_and_update()
        .iter()
        .map(|held| held.id)
        .collect();
    send_message(keyring, send, &SyncMessage::Holds(ids)).await
}

/// Exchanges each workspace both devices hold, on a stream of its own, as
/// long as they do. Goes on until the connection ends.
async fn exchange_workspaces(
    shared: &Arc<Shared>,
    connection: &Connection,
    dialed: bool,
    mut held_there: watch::Receiver<HashSet<WorkspaceId>>,
) {
    let mut held_here = shared.held.subscribe();
    // Dropped with this, it stops the exchanges still running.
    let mut streams: JoinSet<(Option<WorkspaceId>, bool)> = JoinSet::new();
    // The workspaces not to open a stream for: they have one, theirs ended
    // and waits for the next try, or their packets were refused.
    let mut running: HashSet<WorkspaceId> = HashSet::new();
    let mut waiting: HashSet<WorkspaceId> = HashSet::new();
    let mut refused: HashSet<WorkspaceId> = HashSet::new();
    let mut try_again = tokio::time::interval(TRY_AGAIN_AFTER);
    loop {
        if dialed {
            let there = held_there.borrow_and_update().clone();
            let here = held_here.borrow_and_update().clone();
            for workspace in here {
                if there.contains(&workspace.id)
                    && !waiting.contains(&workspace.id)
                    && !refused.contains(&workspace.id)
                    && running.insert(workspace.id)
                {
                    let (shared, connection) = (shared.clone(), connection.clone());
                    streams.spawn(async move {
                        let id = workspace.id;
                        let was_refused = open_workspace(&shared, &connection, workspace).await;
                        (Some(id), was_refused)
                    });
                }
            }
        }
        tokio::select! {
            changed = held_there.changed(), if dialed => {
                if changed.is_err() {
                    return;
                }
                waiting.clear();
            }
            changed = held_here.changed(), if dialed => {
                if changed.is_err() {
                    return;
                }
                waiting.clear();
            }
            accepted = connection.accept_bi(), if !dialed => {
                let Ok((send, recv)) = accepted else {
                    return;
                };
                let (shared, connection) = (shared.clone(), connection.clone());
                streams.spawn(async move {
                    accept_workspace(&shared, &connection, send, recv).await;
                    (None, false)
                });
            }
            Some(ended) = streams.join_next() => {
                if let Ok((Some(id), was_refused)) = ended {
                    running.remove(&id);
                    if was_refused { &mut refused } else { &mut waiting }.insert(id);
                }
            }
            _ = try_again.tick(), if dialed => waiting.clear(),
        }
    }
}

/// Opens the stream of `workspace` and exchanges it. Returns whether the
/// other device's packets were refused.
async fn open_workspace(
    shared: &Shared,
    connection: &Connection,
    workspace: HeldWorkspace,
) -> bool {
    let Ok((mut send, recv)) = connection.open_bi().await else {
        return false;
    };
    let Ok(packet) = SyncMessage::About(workspace.id).seal(&shared.keys) else {
        return false;
    };
    if write_frame(&mut send, &packet).await.is_err() {
        return false;
    }
    exchange_workspace(shared, connection, workspace, send, recv).await
}

/// Reads which workspace the other device opened a stream for, and
/// exchanges it if this one holds it too.
async fn accept_workspace(
    shared: &Shared,
    connection: &Connection,
    send: SendStream,
    mut recv: RecvStream,
) {
    let Ok(Ok(packet)) = tokio::time::timeout(SAY_WHICH_WITHIN, read_frame(&mut recv)).await else {
        return;
    };
    let Ok(SyncMessage::About(id)) = SyncMessage::open(&packet, &shared.keys) else {
        return;
    };
    let workspace = shared
        .held
        .borrow()
        .iter()
        .find(|held| held.id == id)
        .cloned();
    if let Some(workspace) = workspace {
        exchange_workspace(shared, connection, workspace, send, recv).await;
    }
}

/// The exchange of one workspace, until this device no longer holds it, or
/// its stream ends. Returns whether the other device's packets were
/// refused.
async fn exchange_workspace(
    shared: &Shared,
    connection: &Connection,
    workspace: HeldWorkspace,
    mut send: SendStream,
    recv: RecvStream,
) -> bool {
    let space = Space {
        shared,
        device: DeviceId(connection.remote_id()),
        id: workspace.id,
        keys: workspace.keys,
        sent: Mutex::default(),
    };
    let mut frames = Frames::of(recv);
    let mut rounds = shared.rounds.subscribe();
    let mut held = shared.held.subscribe();
    let mut ask_again = tokio::time::interval(ASK_AGAIN_AFTER);
    let mut asked = HashSet::new();
    let ended: Result<(), Ended> = async {
        send_versions(&space, &mut send).await?;
        // Assets that didn't come last time (a connection lost).
        ask_for_missing_assets(&space, &mut send, &mut asked).await?;
        loop {
            tokio::select! {
                frame = frames.next() => {
                    let packet = frame.ok_or(Ended::Lost)?;
                    let message = opened(&space, &packet)?;
                    answer(&space, &mut send, message, &mut asked).await?;
                }
                round = rounds.recv() => tell_of_save(&space, &mut send, round).await?,
                _ = ask_again.tick() => {
                    let is_offloading = shared.offloading.borrow().contains(&space.id);
                    if is_offloading {
                        send_message(&space, &mut send, &SyncMessage::MayIForget).await?;
                    }
                }
                () = let_go(&mut held, space.id) => return Ok(()),
            }
        }
    }
    .await;
    if let Err(Ended::Refused(refusal)) = ended {
        shared.tell(SyncEvent::Refused {
            device: space.device,
            refusal,
        });
        return true;
    }
    false
}

/// Returns once this device no longer holds the workspace `id`.
async fn let_go(held: &mut watch::Receiver<Vec<HeldWorkspace>>, id: WorkspaceId) {
    // An error is the service stopping: nothing is held any more.
    let _ = held
        .wait_for(|held| held.iter().all(|held| held.id != id))
        .await;
}

/// After a save, tells the other device if it was of this workspace. Missed
/// saves are caught up by one exchange.
async fn tell_of_save(
    space: &Space<'_>,
    send: &mut SendStream,
    round: Result<WorkspaceId, broadcast::error::RecvError>,
) -> Result<(), Ended> {
    match round {
        Ok(saved) if saved != space.id => Ok(()),
        Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {
            send_message(space, send, &SyncMessage::ChangesSaved).await
        }
        Err(broadcast::error::RecvError::Closed) => Err(Ended::Lost),
    }
}

/// Whether the app says the other device was removed from the atelier.
async fn is_removed(keyring: &Space<'_>) -> Result<bool, Ended> {
    let (reply, removed) = Reply::new();
    keyring.ask(SyncRequest::IsRemoved {
        device: keyring.device,
        reply,
    });
    removed.await.map_err(|_| Ended::Lost)
}

/// Tells the other device it was removed from the atelier, and waits for it
/// to hang up (closing first would lose the packet on the way),
/// [`SAY_REMOVED_FOR`] at most.
async fn say_removed(keyring: &Space<'_>, connection: &Connection, send: &mut SendStream) -> Ended {
    if send_message(keyring, send, &SyncMessage::Removed)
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
async fn send_versions(space: &Space<'_>, send: &mut SendStream) -> Result<(), Ended> {
    let (reply, versions) = Reply::new();
    space.ask(SyncRequest::Versions(reply));
    let versions = versions.await.map_err(|_| Ended::Lost)?;
    send_message(space, send, &SyncMessage::Versions(versions)).await
}

/// Asks the other device for the assets this one lacks and didn't ask
/// for yet on this connection.
async fn ask_for_missing_assets(
    space: &Space<'_>,
    send: &mut SendStream,
    asked: &mut HashSet<AssetId>,
) -> Result<(), Ended> {
    let (reply, missing) = Reply::new();
    space.ask(SyncRequest::MissingAssets(reply));
    let missing = missing.await.map_err(|_| Ended::Lost)?;
    let wanted: Vec<AssetId> = missing
        .into_iter()
        .filter(|asset_id| asked.insert(*asset_id))
        .collect();
    if wanted.is_empty() {
        return Ok(());
    }
    send_message(space, send, &SyncMessage::WantAssets(wanted)).await
}

/// Sends the assets the other device asked for, one packet each, read on
/// a thread of their own (a photo takes about 20 ms to read).
async fn send_assets(
    space: &Space<'_>,
    send: &mut SendStream,
    wanted: Vec<AssetId>,
) -> Result<(), Ended> {
    let (reply, pending) = Reply::new();
    space.ask(SyncRequest::AssetsFor { wanted, reply });
    for asset in pending.await.map_err(|_| Ended::Lost)? {
        let asset_id = asset.asset_id();
        let read = tokio::task::spawn_blocking(move || asset.read())
            .await
            .map_err(|_| Ended::Lost)?;
        // One that can't be read is left out: it is asked for again at the
        // next connection.
        if let Ok(Some(bytes)) = read {
            let transfer = Transfer {
                workspace: space.id,
                direction: Direction::Sent,
                what: Transferred::Asset {
                    asset_id,
                    bytes: bytes.len(),
                },
            };
            let message = SyncMessage::Asset(asset_id, bytes.to_vec());
            transferring(space, transfer, send_message(space, send, &message)).await?;
        }
    }
    Ok(())
}

/// Runs `work`, the transfer of `transfer` with `device`, between
/// [`SyncEvent::Transferring`] and [`SyncEvent::Transferred`] (only
/// told if it went through).
async fn transferring<T>(
    space: &Space<'_>,
    transfer: Transfer,
    work: impl Future<Output = Result<T, Ended>>,
) -> Result<T, Ended> {
    let device = space.device;
    space.shared.tell(SyncEvent::Transferring {
        device,
        transfer: transfer.clone(),
    });
    let done = work.await?;
    space
        .shared
        .tell(SyncEvent::Transferred { device, transfer });
    Ok(done)
}

/// What sending or receiving `changes` is, for the app.
fn changes_transfer(space: &Space<'_>, direction: Direction, changes: &SyncChanges) -> Transfer {
    Transfer {
        workspace: space.id,
        direction,
        what: Transferred::Changes {
            documents: changes.document_ids(),
            bytes: changes.byte_count(),
        },
    }
}

/// The message of a packet of the other device.
fn opened(space: &Space<'_>, packet: &[u8]) -> Result<SyncMessage, Ended> {
    SyncMessage::open(packet, &space.keys).map_err(|error| Ended::Refused(Refusal::Packet(error)))
}

/// Answers a message of the exchange. What is said of the devices, on the
/// keyring's stream only, is ignored.
async fn answer(
    space: &Space<'_>,
    send: &mut SendStream,
    message: SyncMessage,
    asked: &mut HashSet<AssetId>,
) -> Result<(), Ended> {
    match message {
        SyncMessage::Versions(known) => {
            let (reply, changes) = Reply::new();
            space.ask(SyncRequest::ChangesFor { known, reply });
            let (changes, own_saves) = changes.await.map_err(|_| Ended::Lost)?;
            if changes.is_empty() {
                // It holds them already.
                space.ask(SyncRequest::Shared(own_saves));
                return Ok(());
            }
            space.sent().push_back(own_saves);
            let transfer = changes_transfer(space, Direction::Sent, &changes);
            let message = SyncMessage::Changes(changes);
            transferring(space, transfer, send_message(space, send, &message)).await
        }
        SyncMessage::Changes(changes) => {
            let transfer = changes_transfer(space, Direction::Received, &changes);
            let (reply, merged) = Reply::new();
            space.ask(SyncRequest::Receive {
                from: space.device,
                changes,
                reply,
            });
            transferring(space, transfer, async {
                merged.await.map_err(|_| Ended::Lost)
            })
            .await?;
            send_message(space, send, &SyncMessage::Merged).await?;
            ask_for_missing_assets(space, send, asked).await
        }
        SyncMessage::WantAssets(wanted) => send_assets(space, send, wanted).await,
        SyncMessage::Asset(asset_id, bytes) => {
            let transfer = Transfer {
                workspace: space.id,
                direction: Direction::Received,
                what: Transferred::Asset {
                    asset_id,
                    bytes: bytes.len(),
                },
            };
            let (reply, kept) = Reply::new();
            space.ask(SyncRequest::ReceiveAsset {
                asset_id,
                bytes,
                reply,
            });
            transferring(space, transfer, async {
                kept.await.map_err(|_| Ended::Lost)
            })
            .await
        }
        SyncMessage::ChangesSaved => send_versions(space, send).await,
        SyncMessage::Merged => {
            // Taken out first: the lock is not held while asking.
            let own_saves = space.sent().pop_front();
            if let Some(own_saves) = own_saves {
                space.ask(SyncRequest::Shared(own_saves));
            }
            Ok(())
        }
        SyncMessage::MayIForget => {
            let is_offloading = space.shared.offloading.borrow().contains(&space.id);
            let keeps = if is_offloading {
                None
            } else {
                let (reply, versions) = Reply::new();
                space.ask(SyncRequest::Versions(reply));
                let versions = versions.await.map_err(|_| Ended::Lost)?;
                // After the versions: what arrives in between only makes
                // the answer more careful.
                let (reply, missing) = Reply::new();
                space.ask(SyncRequest::MissingAssets(reply));
                Some((versions, missing.await.map_err(|_| Ended::Lost)?))
            };
            send_message(space, send, &SyncMessage::Keeps(keeps)).await
        }
        SyncMessage::Keeps(None) => Ok(()),
        SyncMessage::Keeps(Some((known, missing))) => {
            let (reply, is_held) = Reply::new();
            space.ask(SyncRequest::IsHeldBy {
                known,
                missing,
                reply,
            });
            if is_held.await.map_err(|_| Ended::Lost)?
                && space.shared.offloading.borrow().contains(&space.id)
            {
                space.shared.tell(SyncEvent::KeptElsewhere {
                    device: space.device,
                    workspace: space.id,
                });
            }
            Ok(())
        }
        SyncMessage::About(_)
        | SyncMessage::Removed
        | SyncMessage::Holds(_)
        | SyncMessage::NewKey(_) => Ok(()),
    }
}

async fn send_message(
    space: &Space<'_>,
    send: &mut SendStream,
    message: &SyncMessage,
) -> Result<(), Ended> {
    let packet = message.seal(&space.keys).map_err(|_| Ended::Lost)?;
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
