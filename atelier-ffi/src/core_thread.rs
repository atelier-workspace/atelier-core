//! The thread that owns the atelier and its open workspace.
//!
//! The core's `Workspace` holds its store as a `Box<dyn PageStore>` with
//! no `Send` bound, so it can't move between threads; UniFFI objects, on
//! the other hand, must be `Send + Sync`, because Swift may call them from
//! any thread. The workspace therefore lives on **one thread of its own**,
//! made when it opens, and every call sends that thread a job and waits
//! for its answer (about 25 µs a call). SQLite never runs on the app's
//! main thread (ADR 0093).

use std::sync::mpsc;
use std::thread;

use atelier_core::{Atelier, DocumentId, ElementId, Workspace, WorkspaceId};

use crate::FfiError;
use crate::sync::SyncRun;
use crate::vault::ForeignKeyVault;

/// What the core thread holds.
pub(crate) struct CoreState {
    /// The workspace open; an empty one, never saved, while `open` is
    /// `None`.
    pub(crate) workspace: Workspace,
    /// Which one it is.
    pub(crate) open: Option<WorkspaceId>,
    /// This iPad's atelier. `None` only once joining another failed badly.
    pub(crate) atelier: Option<Atelier>,
    /// The Keychain.
    pub(crate) vault: ForeignKeyVault,
    /// The whiteboard the board calls work on, once one is opened.
    pub(crate) board_id: Option<DocumentId>,
    /// What a drag moves, from its start to its end: the moves of one drag
    /// are one undo step.
    pub(crate) moving: Option<Vec<ElementId>>,
    /// The sync with the atelier's other devices, while it is on.
    pub(crate) sync: Option<SyncRun>,
}

/// A job for the core thread.
type Job = Box<dyn FnOnce(&mut CoreState) + Send>;

/// What the core thread is sent.
enum Message {
    Run(Job),
    /// Nothing to run: something of the sync's waits to be read.
    SyncEvents,
    /// The app let the workspace go. The channel closing would not say so:
    /// the sync service, which the thread owns, holds a [`Waker`].
    Stop,
}

/// Tells the core thread that the sync service has something to say.
#[derive(Clone)]
pub(crate) struct Waker(mpsc::Sender<Message>);

impl Waker {
    /// Wakes the thread, if it still runs. Returns at once.
    pub(crate) fn wake(&self) {
        let _ = self.0.send(Message::SyncEvents);
    }
}

/// The core thread, and the way to send it jobs.
pub(crate) struct CoreThread {
    messages: mpsc::Sender<Message>,
    handle: Option<thread::JoinHandle<()>>,
}

impl CoreThread {
    /// Starts the thread, which runs `open` first. Returns once the
    /// workspace is open, or with the error `open` gave (the thread has
    /// ended then).
    pub(crate) fn start(
        open: impl FnOnce() -> Result<CoreState, FfiError> + Send + 'static,
    ) -> Result<Self, FfiError> {
        let (messages, received) = mpsc::channel::<Message>();
        let (opened_sender, opened_receiver) = mpsc::sync_channel(1);
        let handle = thread::Builder::new()
            .name("atelier-core".to_string())
            .spawn(move || match open() {
                Ok(mut state) => {
                    let _ = opened_sender.send(Ok(()));
                    for message in received {
                        match message {
                            Message::Run(job) => job(&mut state),
                            Message::SyncEvents => {}
                            Message::Stop => break,
                        }
                        // After a job too: it may have saved something the
                        // other devices lack, or ended a drag.
                        SyncRun::catch_up(&mut state);
                    }
                }
                Err(error) => {
                    let _ = opened_sender.send(Err(error));
                }
            })
            .map_err(|error| FfiError::Store {
                message: error.to_string(),
            })?;
        opened_receiver
            .recv()
            .map_err(|_| FfiError::CoreThreadStopped)??;
        Ok(Self {
            messages,
            handle: Some(handle),
        })
    }

    /// Runs `job` on the core thread and waits for its result. Fails only
    /// if the thread has stopped (a job panicked).
    pub(crate) fn run<R: Send + 'static>(
        &self,
        job: impl FnOnce(&mut CoreState) -> R + Send + 'static,
    ) -> Result<R, FfiError> {
        let (answer_sender, answer_receiver) = mpsc::sync_channel(1);
        self.messages
            .send(Message::Run(Box::new(move |state| {
                let _ = answer_sender.send(job(state));
            })))
            .map_err(|_| FfiError::CoreThreadStopped)?;
        answer_receiver
            .recv()
            .map_err(|_| FfiError::CoreThreadStopped)
    }

    /// What wakes this thread when the sync has something to say.
    pub(crate) fn waker(&self) -> Waker {
        Waker(self.messages.clone())
    }
}

impl Drop for CoreThread {
    /// Ends the thread and waits for it, so the workspace is closed (its
    /// folder unlocked) when the last Swift reference goes.
    fn drop(&mut self) {
        let _ = self.messages.send(Message::Stop);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}
