//! The workspaces kept on this device that the app doesn't have open: they
//! answer the sync from a thread of their own, where each is opened (a
//! [`Workspace`] can't move from one thread to another).

use std::collections::HashMap;
use std::sync::mpsc;
use std::thread::JoinHandle;

use atelier_core::{DevicePeerId, KeptWorkspace, StoreError, Workspace, WorkspaceId};

use crate::service::{Answered, SyncRequest, Wake};

/// What the app's side hears of the background.
#[derive(Debug)]
pub(crate) enum BackgroundEvent {
    /// The workspace has pages: those it was kept with, or the first that
    /// arrived.
    HasPages(WorkspaceId),
    /// Another device's changes were merged into it.
    Changed(WorkspaceId),
    /// One couldn't be opened, or couldn't answer.
    Failed(StoreError),
}

enum Command {
    /// The workspaces to keep, in place of those before.
    Keep(Vec<KeptWorkspace>),
    Answer(WorkspaceId, SyncRequest),
    /// Answered once every command before it is done.
    Wait(mpsc::Sender<()>),
}

/// The thread, until it is dropped: it closes its workspaces first.
pub(crate) struct Background {
    /// `None` only while it is dropped.
    commands: Option<mpsc::Sender<Command>>,
    events: mpsc::Receiver<BackgroundEvent>,
    thread: Option<JoinHandle<()>>,
}

impl Background {
    /// Starts the thread, with nothing to keep. It writes under `peer_id`,
    /// and calls `wake` after each event.
    pub(crate) fn start(peer_id: DevicePeerId, wake: Wake) -> std::io::Result<Self> {
        let (commands, command_receiver) = mpsc::channel();
        let (event_sender, events) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("atelier-background".to_string())
            .spawn(move || {
                let tell = |event| {
                    let _ = event_sender.send(event);
                    wake();
                };
                run(peer_id, &command_receiver, &tell);
            })?;
        Ok(Background {
            commands: Some(commands),
            events,
            thread: Some(thread),
        })
    }

    fn send(&self, command: Command) {
        if let Some(commands) = &self.commands {
            let _ = commands.send(command);
        }
    }

    /// Keeps `workspaces` from now on: opens the new ones, closes the
    /// others.
    pub(crate) fn keep(&self, workspaces: Vec<KeptWorkspace>) {
        self.send(Command::Keep(workspaces));
    }

    /// Answers `request` with the workspace `id`; not kept, it is dropped.
    pub(crate) fn answer(&self, id: WorkspaceId, request: SyncRequest) {
        self.send(Command::Answer(id, request));
    }

    /// Returns once everything asked before is done.
    pub(crate) fn wait(&self) {
        let (done, waiting) = mpsc::channel();
        self.send(Command::Wait(done));
        let _ = waiting.recv();
    }

    pub(crate) fn next_event(&self) -> Option<BackgroundEvent> {
        self.events.try_recv().ok()
    }
}

impl Drop for Background {
    fn drop(&mut self) {
        // The thread ends when nobody can command it any more.
        self.commands = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A workspace open in the background.
struct Open {
    workspace: Workspace,
    /// Whether [`BackgroundEvent::HasPages`] was told.
    has_pages: bool,
}

fn run(peer_id: DevicePeerId, commands: &mpsc::Receiver<Command>, tell: &impl Fn(BackgroundEvent)) {
    let mut open: HashMap<WorkspaceId, Open> = HashMap::new();
    while let Ok(command) = commands.recv() {
        match command {
            Command::Keep(workspaces) => {
                open.retain(|id, _| workspaces.iter().any(|kept| kept.id() == *id));
                for kept in workspaces {
                    let id = kept.id();
                    if open.contains_key(&id) {
                        continue;
                    }
                    match kept.open(peer_id) {
                        Ok(Some(workspace)) => {
                            let mut opened = Open {
                                workspace,
                                has_pages: false,
                            };
                            tell_pages(id, &mut opened, tell);
                            open.insert(id, opened);
                        }
                        // It waits for its upgrade: the app opens it first.
                        Ok(None) => {}
                        Err(error) => tell(BackgroundEvent::Failed(error)),
                    }
                }
            }
            Command::Answer(id, request) => {
                let Some(opened) = open.get_mut(&id) else {
                    continue;
                };
                match request.answer(&mut opened.workspace) {
                    Ok(Answered::Changes(received)) if !received.is_empty() => {
                        if !tell_pages(id, opened, tell) {
                            tell(BackgroundEvent::Changed(id));
                        }
                    }
                    Ok(_) => {}
                    Err(error) => tell(BackgroundEvent::Failed(error)),
                }
            }
            Command::Wait(done) => {
                let _ = done.send(());
            }
        }
    }
}

/// Tells the workspace has pages, the first time it does. Returns whether
/// it told.
fn tell_pages(id: WorkspaceId, opened: &mut Open, tell: &impl Fn(BackgroundEvent)) -> bool {
    let has_pages = !opened.workspace.is_waiting_for_its_pages().unwrap_or(true);
    let first = has_pages && !opened.has_pages;
    if first {
        opened.has_pages = true;
        tell(BackgroundEvent::HasPages(id));
    }
    first
}
