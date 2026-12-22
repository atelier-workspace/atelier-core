//! The core of Atelier for the iPad app (ADR 0093): a UniFFI layer over
//! `atelier-core`'s public API, from which the Swift bindings are
//! generated.
//!
//! ```text
//! atelier-ipad (Swift)  ──generated bindings──▶  atelier-ffi  ──public API──▶  atelier-core
//! ```
//!
//! The core never depends on UniFFI: only this crate does. It turns the
//! core's values into plain records the generated Swift code copies across
//! the boundary, and back. `scripts/build-ios.sh` builds it for the iPad
//! and the simulator, wraps both in an XCFramework and writes the Swift
//! side.
//!
//! Main types:
//!
//! - [`AtelierWorkspace`]: one opened workspace and the whiteboard shown.
//!   The core's `Workspace` is not `Send`, so it lives on a thread of its
//!   own and every call is a job sent to that thread (`core_thread`).
//! - [`SecretStore`]: the iOS Keychain, implemented in Swift and handed to
//!   the core as its key vault ([`vault`]).
//! - [`SyncListener`]: what Swift hears of the sync with the workspace's
//!   other devices, and [`WorkspaceJoin`]: taking a workspace another
//!   device holds, with its recovery phrase ([`sync`], [`join`]).
//! - [`stroke_bytes`]: strokes cross the boundary as bytes in a versioned
//!   layout, never as records; Swift turns them into PencilKit strokes,
//!   each keeping its Atelier id as its `PKStroke.id`.
//! - [`PairingJoin`]: getting a workspace from a device that allows it,
//!   without its recovery phrase ([`pairing`]).
//! - [`WorkspaceDraft`] and [`WorkspaceOnDevice`]: the workspaces kept on
//!   the iPad ([`library`]).
//! - [`PageContent`]: a page, ready to draw, read-only ([`page`]).
//! - [`BoardElement`]: an element, ready to draw (an arrow with the path
//!   the core routes), and the other records ([`records`]).
//! - [`sample`]: the sample workspace of the first prototype.

#![warn(missing_docs)]

uniffi::setup_scaffolding!();

mod core_thread;
pub mod error;
pub mod join;
pub mod library;
pub mod page;
pub mod pairing;
pub mod records;
mod refine;
pub mod sample;
mod sample_image;
mod sample_page;
pub mod shapes;
pub mod stroke_bytes;
pub mod sync;
pub mod vault;
pub mod workspace;

pub use error::FfiError;
pub use join::{JoinListener, WorkspaceJoin, phrase_words};
pub use library::{
    WorkspaceDraft, WorkspaceOnDevice, remove_workspace, workspace_at, workspaces_under,
};
pub use page::{
    BlockAlign, BlockContent, BlockTarget, CoverImage, DocumentIcon, PageBlock, PageContent,
    PageFont, RunKind, TableRow, TargetKind, TextRun,
};
pub use pairing::{PairingJoin, PairingUpdate};
pub use records::{
    ArrowTarget, ArrowTip, BoardElement, BoardReport, BoardSummary, ChangeReport, ColourReport,
    ConnectionPoint, DocumentTag, ElementTag, HeldArrow, MoveCarry, MoveReport, NewElement,
    NewElementKind, SceneInfo, Side, TreeEntry, UndoState,
};
pub use refine::{RefinedDrawing, RefinedKind, WaveMeasures, refine_stroke, wave_line};
pub use shapes::{
    DraggedFrame, FormOutline, GrabbedFrame, RecognisedShape, drag_frame, form_outline,
    recognise_shape,
};
pub use sync::{
    ReceivedDocuments, SyncAnnouncement, SyncDeviceInfo, SyncListener, SyncState, SyncStatus,
};
pub use vault::SecretStore;
pub use workspace::AtelierWorkspace;
