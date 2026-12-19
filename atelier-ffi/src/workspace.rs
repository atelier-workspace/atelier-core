//! [`AtelierWorkspace`]: one opened workspace, and the whiteboard the app
//! shows. Every method runs on the core thread ([`crate::core_thread`]).
//!
//! The board calls are coarse commands (ADR 0093): "put these strokes",
//! "move these elements", never one call per field. Each command that
//! changes the board opens its own undo step, so undo goes back one
//! command, ink and elements alike; a drag (from [`begin_move`] to
//! [`end_move`]) is one step.
//!
//! [`begin_move`]: AtelierWorkspace::begin_move
//! [`end_move`]: AtelierWorkspace::end_move

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use atelier_core::{
    CanvasOffset, CanvasPoint, CanvasRect, CanvasSize, DocumentId, DocumentKind, ElementId,
    OpenedFolder, PageCaret, Whiteboard, Workspace, open_workspace_folder,
};
use uuid::Uuid;

use crate::FfiError;
use crate::core_thread::{CoreState, CoreThread};
use crate::records::{
    BoardElement, BoardReport, BoardSummary, ChangeReport, MoveCarry, MoveReport, SceneInfo,
    TreeEntry, UndoState, rect_values,
};
use crate::sample::fill_sample_workspace;
use crate::stroke_bytes::{FRONT_LAYER, read_strokes, write_strokes};
use crate::vault::{ForeignKeyVault, SecretStore};

/// An opened workspace. Every method may be called from any thread (the
/// app calls it from its `CoreClient` actor); it blocks until the core
/// thread has answered.
#[derive(uniffi::Object)]
pub struct AtelierWorkspace {
    core: CoreThread,
}

#[uniffi::export]
impl AtelierWorkspace {
    /// Opens the workspace in `folder`, keeping its key in `secrets`. An
    /// empty folder gets a new, empty workspace: its recovery phrase is
    /// then in [`new_recovery_phrase`](Self::new_recovery_phrase).
    ///
    /// Fails with [`FfiError::Locked`] if the key is not in `secrets`, and
    /// with [`FfiError::Unsupported`] for a folder this version can't open
    /// as it is (saved by another version, or its database missing).
    #[uniffi::constructor]
    pub fn open(folder: String, secrets: Arc<dyn SecretStore>) -> Result<Arc<Self>, FfiError> {
        Self::start(folder, secrets, false)
    }

    /// [`open`](Self::open), filling a new workspace with the sample
    /// content of the first prototype (see `sample`). A workspace that
    /// already exists opens as it is.
    #[uniffi::constructor]
    pub fn open_sample(
        folder: String,
        secrets: Arc<dyn SecretStore>,
    ) -> Result<Arc<Self>, FfiError> {
        Self::start(folder, secrets, true)
    }

    /// The recovery phrase of the workspace this opening made, its words
    /// apart by spaces; `None` for a workspace that existed. Show it to the
    /// user once: it is kept nowhere else.
    pub fn new_recovery_phrase(&self) -> Result<Option<String>, FfiError> {
        self.core.run(|state| state.new_phrase.clone())
    }

    /// Every document of the tree, depth first, in the sidebar's order
    /// (the Bin left out).
    pub fn tree(&self) -> Result<Vec<TreeEntry>, FfiError> {
        self.core.run(|state| {
            let workspace = &state.workspace;
            let mut entries = Vec::new();
            let mut stack: Vec<(DocumentId, u32)> = workspace
                .root_documents()
                .iter()
                .rev()
                .map(|id| (*id, 0))
                .collect();
            while let Some((id, depth)) = stack.pop() {
                let Some(info) = workspace.info(id) else {
                    continue;
                };
                if info.trashed_at.is_some() {
                    continue;
                }
                entries.push(TreeEntry {
                    id: id.0.to_string(),
                    parent: info.parent.map(|parent| parent.0.to_string()),
                    depth,
                    kind: info.kind.into(),
                    title: info.title.clone(),
                });
                stack.extend(info.children.iter().rev().map(|child| (*child, depth + 1)));
            }
            entries
        })
    }

    /// The whiteboards at the top of the workspace, in the sidebar's order.
    pub fn boards(&self) -> Result<Vec<BoardSummary>, FfiError> {
        self.core.run(|state| {
            state
                .workspace
                .root_documents()
                .iter()
                .filter_map(|id| state.workspace.info(*id))
                .filter(|info| info.kind == DocumentKind::Whiteboard)
                .map(|info| BoardSummary {
                    id: info.id.0.to_string(),
                    title: info.title.clone(),
                })
                .collect()
        })
    }

    /// Opens the whiteboard `id` and makes it the one every board call
    /// works on.
    pub fn open_whiteboard(&self, id: String) -> Result<BoardReport, FfiError> {
        let board_id = DocumentId(parse_id(&id)?);
        self.core.run(move |state| {
            let started = Instant::now();
            let board = state
                .workspace
                .open_whiteboard(board_id)
                .ok_or_else(board_gone)?;
            let report = BoardReport {
                id: board_id.0.to_string(),
                title: board.title.clone(),
                element_count: board.elements.len() as u64,
                stroke_count: board.strokes.len() as u64,
                open_ms: started.elapsed().as_secs_f64() * 1000.0,
                content_bounds: board.content_bounds().map(rect_values).unwrap_or_default(),
            };
            state.board_id = Some(board_id);
            state.moving = None;
            Ok(report)
        })?
    }

    /// Every element of the board, in drawing order (sections first, then
    /// by layer), ready to draw.
    pub fn elements(&self) -> Result<Vec<BoardElement>, FfiError> {
        self.with_board(|workspace, board| {
            board
                .element_records(|document| title_of(workspace, document))
                .into_iter()
                .map(BoardElement::from)
                .collect()
        })
    }

    /// The scenes of the board, with what each frames.
    pub fn scenes(&self) -> Result<Vec<SceneInfo>, FfiError> {
        self.with_board(|_, board| {
            board
                .scenes
                .iter()
                .map(|scene| SceneInfo {
                    name: scene.name.clone(),
                    bounds: board
                        .bounds_of_all(&scene.elements)
                        .map(rect_values)
                        .unwrap_or_default(),
                })
                .collect()
        })
    }

    /// Every stroke of the board, back to front, as bytes
    /// ([`stroke_bytes`](crate::stroke_bytes)).
    pub fn load_strokes(&self) -> Result<Vec<u8>, FfiError> {
        self.with_board(|_, board| {
            write_strokes(
                board
                    .strokes_back_to_front()
                    .iter()
                    .map(|stroke| stroke.as_ref()),
            )
        })
    }

    /// The strokes touching the rectangle `[x, y, width, height]` (an ink
    /// window), back to front, as bytes.
    pub fn strokes_in(&self, x: f32, y: f32, width: f32, height: f32) -> Result<Vec<u8>, FfiError> {
        let area = rect(x, y, width, height);
        self.with_board(move |_, board| {
            write_strokes(
                board
                    .strokes_touching(area)
                    .iter()
                    .map(|stroke| stroke.as_ref()),
            )
        })
    }

    /// Applies one change of the drawing, as Swift found it by comparing
    /// stroke ids, as one undo step, and saves it: `put` (strokes as bytes)
    /// are added or replace the stroke of their id, `removed` (ids) go. A
    /// stroke sent with the layer "in front" gets the front layer.
    pub fn apply_change(
        &self,
        put: Vec<u8>,
        removed: Vec<String>,
    ) -> Result<ChangeReport, FfiError> {
        let strokes =
            read_strokes(&put).map_err(|error| FfiError::Unsupported { message: error.0 })?;
        let removed_ids = parse_ids(&removed)?;
        self.core.run(move |state| {
            let started = Instant::now();
            let board_id = state.board_id.ok_or_else(board_gone)?;
            state.workspace.start_whiteboard_undo_step(board_id);
            let removed_count = removed_ids.len() as u64;
            let (added, replaced, layers) = state
                .workspace
                .edit_whiteboard(board_id, |board| {
                    board.remove(&removed_ids);
                    let (mut added, mut replaced, mut layers) = (0, 0, Vec::new());
                    for mut stroke in strokes {
                        if stroke.layer == FRONT_LAYER {
                            stroke.layer = board.front_layer() + 1;
                        }
                        layers.push(stroke.layer);
                        if board.put_stroke(stroke) {
                            replaced += 1;
                        } else {
                            added += 1;
                        }
                    }
                    (added, replaced, layers)
                })
                .ok_or_else(board_gone)?;
            let edit_micros = started.elapsed().as_micros() as u64;
            let save_started = Instant::now();
            state.workspace.save_changes()?;
            Ok(ChangeReport {
                added,
                replaced,
                removed: removed_count,
                layers,
                edit_micros,
                save_micros: save_started.elapsed().as_micros() as u64,
            })
        })?
    }

    /// Starts dragging `ids`: opens the drag's undo step, and says what the
    /// drag moves (what sections hold, the ink written on elements), so
    /// the app moves the ink live.
    pub fn begin_move(&self, ids: Vec<String>) -> Result<MoveCarry, FfiError> {
        let ids = parse_ids(&ids)?;
        self.core.run(move |state| {
            let board_id = state.board_id.ok_or_else(board_gone)?;
            state.workspace.start_whiteboard_undo_step(board_id);
            state.moving = Some(ids.clone());
            let board = open_board(&mut state.workspace, board_id)?;
            let carried = board.carried_by_move(&ids);
            let (strokes, elements): (Vec<ElementId>, Vec<ElementId>) = carried
                .into_iter()
                .partition(|id| board.strokes.get(*id).is_some());
            Ok(MoveCarry {
                element_ids: id_strings(&elements),
                stroke_ids: id_strings(&strokes),
            })
        })?
    }

    /// Moves `ids` by `(dx, dy)` board units with everything they carry,
    /// **without saving**: called at each step of a drag, then
    /// [`end_move`](Self::end_move) once. Without a
    /// [`begin_move`](Self::begin_move), the move is an undo step of its
    /// own. Returns the elements moved and every arrow held by one of them,
    /// with the path the core routes again.
    pub fn move_elements(
        &self,
        ids: Vec<String>,
        dx: f32,
        dy: f32,
    ) -> Result<MoveReport, FfiError> {
        let ids = parse_ids(&ids)?;
        self.core.run(move |state| {
            let started = Instant::now();
            let board_id = state.board_id.ok_or_else(board_gone)?;
            if state.moving.is_none() {
                state.workspace.start_whiteboard_undo_step(board_id);
            }
            state
                .workspace
                .edit_whiteboard(board_id, |board| {
                    board.move_carrying_ink(&ids, CanvasOffset::new(dx, dy))
                })
                .ok_or_else(board_gone)?;
            let workspace = &state.workspace;
            let board = workspace.whiteboard(board_id).ok_or_else(board_gone)?;
            let moved: HashSet<ElementId> = board.carried_by_move(&ids).into_iter().collect();
            let moved_stroke_ids = moved
                .iter()
                .filter(|id| board.strokes.get(**id).is_some())
                .map(|id| id.0.to_string())
                .collect();
            let changed = board
                .elements
                .iter()
                .filter(|element| {
                    moved.contains(&element.id)
                        || element
                            .connector()
                            .is_some_and(|arrow| moved.iter().any(|id| arrow.is_attached_to(*id)))
                })
                .filter_map(|element| {
                    board.element_record(element.id, |document| title_of(workspace, document))
                })
                .map(BoardElement::from)
                .collect();
            Ok(MoveReport {
                changed,
                moved_stroke_ids,
                micros: started.elapsed().as_micros() as u64,
            })
        })?
    }

    /// Ends a drag: saves once.
    pub fn end_move(&self) -> Result<(), FfiError> {
        self.core.run(|state| {
            state.moving = None;
            state.workspace.save_changes().map_err(FfiError::from)
        })?
    }

    /// What a lasso drawn along `points` (`x, y` pairs) takes: the
    /// elements and strokes wholly inside it.
    pub fn inside_lasso(&self, points: Vec<f32>) -> Result<Vec<String>, FfiError> {
        let lasso: Vec<CanvasPoint> = points
            .as_chunks::<2>()
            .0
            .iter()
            .map(|[x, y]| CanvasPoint::new(*x, *y))
            .collect();
        self.with_board(move |_, board| id_strings(&board.inside_lasso(&lasso)))
    }

    /// What a finger touches at `(x, y)`: the ink first (drawn above
    /// everything), then the frontmost element; a line is touched from
    /// `margin` away. `None` for empty board.
    pub fn touched_at(&self, x: f32, y: f32, margin: f32) -> Result<Option<String>, FfiError> {
        self.with_board(move |_, board| {
            board
                .touched_at(CanvasPoint::new(x, y), margin)
                .map(|id| id.0.to_string())
        })
    }

    /// The elements and strokes a rectangle `[x, y, width, height]` drawn
    /// on the board selects.
    pub fn elements_touching(
        &self,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    ) -> Result<Vec<String>, FfiError> {
        let area = rect(x, y, width, height);
        self.with_board(move |_, board| id_strings(&board.elements_touching(area)))
    }

    /// Undoes the latest step, ink and elements alike, and saves. Returns
    /// whether something was undone: the app then reads the elements and
    /// strokes again.
    pub fn undo(&self) -> Result<bool, FfiError> {
        self.core.run(|state| {
            let board_id = state.board_id.ok_or_else(board_gone)?;
            state.moving = None;
            let undone = state
                .workspace
                .undo(PageCaret::on_whiteboard(board_id))
                .is_some();
            state.workspace.save_changes()?;
            Ok(undone)
        })?
    }

    /// Redoes the latest undone step, and saves. Returns whether something
    /// was redone.
    pub fn redo(&self) -> Result<bool, FfiError> {
        self.core.run(|state| {
            let board_id = state.board_id.ok_or_else(board_gone)?;
            state.moving = None;
            let redone = state
                .workspace
                .redo(PageCaret::on_whiteboard(board_id))
                .is_some();
            state.workspace.save_changes()?;
            Ok(redone)
        })?
    }

    /// What can be undone and redone now, for the buttons.
    pub fn undo_state(&self) -> Result<UndoState, FfiError> {
        self.core.run(|state| UndoState {
            can_undo: state.workspace.can_undo(),
            can_redo: state.workspace.can_redo(),
        })
    }

    /// Saves what changed since the last save.
    pub fn save(&self) -> Result<(), FfiError> {
        self.core
            .run(|state| state.workspace.save_changes().map_err(FfiError::from))?
    }
}

impl AtelierWorkspace {
    /// Starts the core thread, which opens (or makes) the workspace.
    fn start(
        folder: String,
        secrets: Arc<dyn SecretStore>,
        with_sample: bool,
    ) -> Result<Arc<Self>, FfiError> {
        let core =
            CoreThread::start(move || open_folder(PathBuf::from(folder), secrets, with_sample))?;
        Ok(Arc::new(Self { core }))
    }

    /// Runs `read` on the open board, on the core thread.
    fn with_board<R: Send + 'static>(
        &self,
        read: impl FnOnce(&Workspace, &Whiteboard) -> R + Send + 'static,
    ) -> Result<R, FfiError> {
        self.core.run(move |state| {
            let board_id = state.board_id.ok_or_else(board_gone)?;
            open_board(&mut state.workspace, board_id)?;
            let workspace = &state.workspace;
            let board = workspace.whiteboard(board_id).ok_or_else(board_gone)?;
            Ok(read(workspace, board))
        })?
    }
}

/// Opens (or makes) the workspace in `folder`, on the core thread.
fn open_folder(
    folder: PathBuf,
    secrets: Arc<dyn SecretStore>,
    with_sample: bool,
) -> Result<CoreState, FfiError> {
    let mut vault = ForeignKeyVault::new(secrets);
    let (workspace, new_phrase) = match open_workspace_folder(&folder, &mut vault)? {
        OpenedFolder::Unlocked(workspace) => (workspace, None),
        OpenedFolder::New(mut new_workspace) => {
            let phrase = new_workspace.phrase().words().join(" ");
            let mut workspace = new_workspace.create(&mut vault)?;
            if with_sample {
                fill_sample_workspace(&mut workspace)?;
            }
            (workspace, Some(phrase))
        }
        OpenedFolder::Locked(_) => return Err(FfiError::Locked),
        OpenedFolder::DatabaseMissing(_) => {
            return Err(FfiError::Unsupported {
                message: "the workspace's database is missing".to_string(),
            });
        }
        OpenedFolder::NeedsUpgrade(_) | OpenedFolder::Newer(_) => {
            return Err(FfiError::Unsupported {
                message: "the workspace was saved by another version of Atelier".to_string(),
            });
        }
    };
    Ok(CoreState {
        workspace,
        board_id: None,
        moving: None,
        new_phrase,
    })
}

/// Loads the board `board_id` if needed, and returns it.
fn open_board(workspace: &mut Workspace, board_id: DocumentId) -> Result<&Whiteboard, FfiError> {
    workspace.open_whiteboard(board_id).ok_or_else(board_gone)
}

/// The title of `document`, for a card.
fn title_of(workspace: &Workspace, document: DocumentId) -> Option<String> {
    workspace.info(document).map(|info| info.title.clone())
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> CanvasRect {
    CanvasRect::new(CanvasPoint::new(x, y), CanvasSize::new(width, height))
}

fn id_strings(ids: &[ElementId]) -> Vec<String> {
    ids.iter().map(|id| id.0.to_string()).collect()
}

fn parse_id(id: &str) -> Result<Uuid, FfiError> {
    Uuid::parse_str(id).map_err(|error| FfiError::Unsupported {
        message: format!("{id} is not an id: {error}"),
    })
}

fn parse_ids(ids: &[String]) -> Result<Vec<ElementId>, FfiError> {
    ids.iter().map(|id| parse_id(id).map(ElementId)).collect()
}

/// The error when no board is open, or it is gone.
fn board_gone() -> FfiError {
    FfiError::Store {
        message: "no whiteboard is open, or it is gone".to_string(),
    }
}
