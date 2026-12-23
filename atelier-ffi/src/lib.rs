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
//! - [`AtelierWorkspace`]: this iPad's atelier (ADR 0110), the workspace
//!   open and the whiteboard shown.
//!   The core's `Workspace` is not `Send`, so it lives on a thread of its
//!   own and every call is a job sent to that thread (`core_thread`).
//! - [`SecretStore`]: the iOS Keychain, implemented in Swift and handed to
//!   the core as its key vault ([`vault`]).
//! - [`SyncListener`]: what Swift hears of the sync with the atelier's
//!   other devices ([`sync`]).
//! - [`AtelierDraft`], [`AtelierJoin`] and [`PairingJoin`]: a new atelier,
//!   or the one another device has, with its recovery phrase or without
//!   ([`atelier`], [`pairing`]).
//! - [`stroke_bytes`]: strokes cross the boundary as bytes in a versioned
//!   layout, never as records; Swift turns them into PencilKit strokes,
//!   each keeping its Atelier id as its `PKStroke.id`.
//! - [`PageContent`]: a page, ready to draw, read-only ([`page`]).
//! - [`BoardElement`]: an element, ready to draw (an arrow with the path
//!   the core routes), and the other records ([`records`]).
//! - [`sample`]: the sample workspace of the first prototype.

#![warn(missing_docs)]

uniffi::setup_scaffolding!();

pub mod atelier;
mod core_thread;
pub mod error;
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

pub use atelier::{
    AtelierDraft, AtelierGrant, AtelierJoin, JoinListener, ListedWorkspace, PlaceTag,
    new_recovery_phrase, phrase_words,
};
pub use error::FfiError;
pub use page::{
    BlockAlign, BlockContent, BlockTarget, CoverImage, DocumentIcon, PageBlock, PageContent,
    PageFont, RunKind, TableRow, TargetKind, TextRun,
};
pub use pairing::{PairingJoin, PairingUpdate};
pub use records::{
    ArrowRoute, ArrowTarget, ArrowTip, BoardElement, BoardReport, BoardSummary, ChangeReport,
    ColourReport, ConnectionPoint, DocumentDetails, DocumentTag, ElementTag, HeldArrow, MoveCarry,
    MoveReport, NewElement, NewElementKind, PlacedText, SceneInfo, Side, TreeEntry, UndoState,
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
