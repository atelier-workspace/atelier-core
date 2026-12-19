//! The thread that owns the workspace.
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

use atelier_core::{DocumentId, ElementId, Workspace};

use crate::FfiError;

/// What the core thread holds.
pub(crate) struct CoreState {
    /// The opened workspace.
    pub(crate) workspace: Workspace,
    /// The whiteboard the board calls work on, once one is opened.
    pub(crate) board_id: Option<DocumentId>,
    /// What a drag moves, from its start to its end: the moves of one drag
    /// are one undo step.
    pub(crate) moving: Option<Vec<ElementId>>,
    /// The recovery phrase of a workspace made by this opening, to show
    /// the user once.
    pub(crate) new_phrase: Option<String>,
}

/// A job for the core thread.
type Job = Box<dyn FnOnce(&mut CoreState) + Send>;

/// The core thread, and the way to send it jobs.
pub(crate) struct CoreThread {
    /// Taken when the thread is stopped: the thread ends when it goes.
    jobs: Option<mpsc::Sender<Job>>,
    handle: Option<thread::JoinHandle<()>>,
}

impl CoreThread {
    /// Starts the thread, which runs `open` first. Returns once the
    /// workspace is open, or with the error `open` gave (the thread has
    /// ended then).
    pub(crate) fn start(
        open: impl FnOnce() -> Result<CoreState, FfiError> + Send + 'static,
    ) -> Result<Self, FfiError> {
        let (jobs, job_receiver) = mpsc::channel::<Job>();
        let (opened_sender, opened_receiver) = mpsc::sync_channel(1);
        let handle = thread::Builder::new()
            .name("atelier-core".to_string())
            .spawn(move || match open() {
                Ok(mut state) => {
                    let _ = opened_sender.send(Ok(()));
                    // Runs until the sender goes (see `Drop`).
                    for job in job_receiver {
                        job(&mut state);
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
            jobs: Some(jobs),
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
        self.jobs
            .as_ref()
            .ok_or(FfiError::CoreThreadStopped)?
            .send(Box::new(move |state| {
                let _ = answer_sender.send(job(state));
            }))
            .map_err(|_| FfiError::CoreThreadStopped)?;
        answer_receiver
            .recv()
            .map_err(|_| FfiError::CoreThreadStopped)
    }
}

impl Drop for CoreThread {
    /// Ends the thread and waits for it, so the workspace is closed (its
    /// folder unlocked) when the last Swift reference goes.
    fn drop(&mut self) {
        drop(self.jobs.take());
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}
