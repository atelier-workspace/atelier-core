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
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use std::time::SystemTime;

use atelier_core::{
    AssetId, BackupFolder, BlockFont, BoardSvgText, BoardText, BoardTextSize, CalendarDate,
    CanvasOffset, CanvasPoint, CanvasRect, CanvasSize, Caret, Connector, ConnectorEnd,
    ConnectorRoute, DOCUMENT_CARD_SIZE, DocumentCard, DocumentId, DocumentKind, EditKind,
    ElementId, ElementKind, ElementSide, OpenedFolder, OpenedWorkspace, OptionColor, PageCaret,
    PagePlace, PendingUpgrade, RecoveryPhrase, Scene, SceneId, Shape, ShapeForm, TEXT_SIZE,
    Whiteboard, WhiteboardElement, Workspace, WorkspaceId, board_svg, open_workspace_folder,
};
use uuid::Uuid;

use crate::FfiError;
use crate::core_thread::{CoreState, CoreThread};
use crate::page::{PageContent, PageFont, page_content};
use crate::records::{
    ArrowRoute, ArrowTarget, ArrowTip, BoardElement, BoardReport, BoardSummary, ChangeReport,
    ColourReport, ConnectionPoint, DocumentDetails, HeldArrow, MoveCarry, MoveReport, NewElement,
    NewElementKind, PlacedText, SceneInfo, Side, TreeEntry, UndoState, option_color, rect_values,
};
use crate::sample::fill_sample_workspace;
use crate::stroke_bytes::{FRONT_LAYER, read_strokes, write_strokes};
use crate::vault::{ForeignKeyVault, SecretStore};

/// An opened workspace. Every method may be called from any thread (the
/// app calls it from its `CoreClient` actor); it blocks until the core
/// thread has answered.
#[derive(uniffi::Object)]
pub struct AtelierWorkspace {
    pub(crate) core: CoreThread,
}

#[uniffi::export]
impl AtelierWorkspace {
    /// Opens the workspace in `folder`, keeping its key in `secrets`. An
    /// empty folder gets a new, empty workspace: its recovery phrase is
    /// then in [`new_recovery_phrase`](Self::new_recovery_phrase).
    ///
    /// A workspace saved by an older Atelier is backed up (in `Backups`,
    /// next to `folder`) and upgraded first (ADR 0037): it can take a
    /// moment for a large workspace.
    ///
    /// Fails with [`FfiError::Locked`] if the key is not in `secrets`, and
    /// with [`FfiError::Unsupported`] for a folder this version can't open
    /// (saved by a newer Atelier, or its database missing).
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

    /// Opens the workspace in `folder` whose key `secrets` lost
    /// ([`FfiError::Locked`]), with its recovery `phrase`, and keeps the key
    /// again.
    ///
    /// Fails with [`FfiError::Phrase`] if it isn't this workspace's.
    #[uniffi::constructor]
    pub fn unlock(
        folder: String,
        phrase: String,
        secrets: Arc<dyn SecretStore>,
    ) -> Result<Arc<Self>, FfiError> {
        let phrase = RecoveryPhrase::parse(&phrase)?;
        let core = CoreThread::start(move || {
            open_folder(PathBuf::from(folder), secrets, false, Some(phrase))
        })?;
        Ok(Arc::new(Self { core }))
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

    /// The page `id` as the app draws it (see [`page`](crate::page)).
    /// Reading it changes nothing.
    ///
    /// Fails with [`FfiError::Unsupported`] for a database or a
    /// whiteboard, and with [`FfiError::Store`] for a page that is gone, in
    /// the Bin, or can't be read.
    pub fn page(&self, id: String) -> Result<PageContent, FfiError> {
        let page_id = DocumentId(parse_id(&id)?);
        self.core.run(move |state| {
            let workspace = &mut state.workspace;
            let kind = workspace.info(page_id).map(|info| info.kind);
            if kind.is_none() || workspace.is_in_trash(page_id) {
                return Err(page_gone());
            }
            if kind != Some(DocumentKind::Page) {
                return Err(FfiError::Unsupported {
                    message: "this document is not a page".to_string(),
                });
            }
            workspace.open_page(page_id).ok_or_else(page_gone)?;
            let page = workspace.page(page_id).ok_or_else(page_gone)?;
            Ok(page_content(workspace, page, CalendarDate::today()))
        })?
    }

    /// The bytes of an image or a file of the workspace, `None` if it has
    /// no such asset. A large one takes a moment: it is read on the calling
    /// thread, so the other calls don't wait for it.
    pub fn asset(&self, id: String) -> Result<Option<Vec<u8>>, FfiError> {
        let asset_id = AssetId(parse_id(&id)?);
        let pending = self
            .core
            .run(move |state| state.workspace.pending_asset(asset_id))?;
        Ok(pending.read()?.map(|bytes| bytes.to_vec()))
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
                .map(|scene| scene_info(board, scene))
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
    ///
    /// An arrow held by a stroke that is replaced holds the new one; the
    /// arrows of a stroke that goes follow the rule of
    /// [`remove`](Self::remove). An id both put and removed is replaced.
    pub fn apply_change(
        &self,
        put: Vec<u8>,
        removed: Vec<String>,
    ) -> Result<ChangeReport, FfiError> {
        let strokes =
            read_strokes(&put).map_err(|error| FfiError::Unsupported { message: error.0 })?;
        let put_ids: Vec<ElementId> = strokes.iter().map(|stroke| stroke.id).collect();
        let mut removed_ids = parse_ids(&removed)?;
        removed_ids.retain(|id| !put_ids.contains(id));
        self.core.run(move |state| {
            let started = Instant::now();
            let board_id = state.board_id.ok_or_else(board_gone)?;
            state.workspace.start_whiteboard_undo_step(board_id);
            let removed_count = removed_ids.len() as u64;
            let (added, replaced, layers, arrows_changed) = state
                .workspace
                .edit_whiteboard(board_id, |board| {
                    let changed: HashSet<ElementId> =
                        put_ids.iter().chain(&removed_ids).copied().collect();
                    let arrows_changed = board
                        .elements
                        .iter()
                        .filter_map(WhiteboardElement::connector)
                        .flat_map(|arrow| [arrow.start.element(), arrow.end.element()])
                        .flatten()
                        .any(|holder| changed.contains(&holder));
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
                    (added, replaced, layers, arrows_changed)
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
                arrows_changed,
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
            let changed_ids: Vec<ElementId> = board
                .elements
                .iter()
                .filter(|element| {
                    moved.contains(&element.id)
                        || element.connector().is_some_and(|arrow| {
                            [arrow.start, arrow.end]
                                .iter()
                                .filter_map(|end| end.element())
                                .any(|holder| moved.contains(&holder))
                        })
                })
                .map(|element| element.id)
                .collect();
            let changed = board
                .element_records_among(&changed_ids, |document| title_of(workspace, document))
                .into_iter()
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

    /// Adds an element, or a new document and its card, centred on a
    /// board point and in front of everything, as one undo step, and
    /// saves. Returns it as drawn.
    pub fn add_element(&self, new: NewElement) -> Result<BoardElement, FfiError> {
        let linked = if new.document_id.is_empty() {
            None
        } else {
            Some(DocumentId(parse_id(&new.document_id)?))
        };
        if new.kind == NewElementKind::Link && linked.is_none() {
            return Err(FfiError::Unsupported {
                message: "a link card needs a document".to_string(),
            });
        }
        self.core.run(move |state| {
            let board_id = state.board_id.ok_or_else(board_gone)?;
            state.workspace.start_whiteboard_undo_step(board_id);
            let id = add_new_element(&mut state.workspace, board_id, &new, linked)?;
            state.workspace.save_changes()?;
            drawn_element(&state.workspace, board_id, id)
        })?
    }

    /// Joins `from` and `to`, elements or strokes, with an arrow (curved,
    /// an arrowhead at `to`), as one undo step, and saves. Returns the
    /// arrow. Fails with [`FfiError::Unsupported`] for a section, an arrow
    /// or something that isn't on the board. To move the end of an arrow
    /// that exists, see [`rebind_connector_end`](Self::rebind_connector_end).
    ///
    /// Two shapes can have several arrows, by other sides. If one already
    /// joins the same two sides, either way round, no second one is added
    /// over it: nothing changes, and it is the one returned.
    ///
    /// `from_side` holds its start on that side of `from` (the handle it
    /// was pulled from), wherever `to` is; `None` lets the core pick the
    /// side facing `to`. `to_side` does the same for its end on `to` (the
    /// connection point it snapped to); `None` faces `from`.
    pub fn connect(
        &self,
        from: String,
        to: String,
        from_side: Option<Side>,
        to_side: Option<Side>,
    ) -> Result<BoardElement, FfiError> {
        let from = ElementId(parse_id(&from)?);
        let to = ElementId(parse_id(&to)?);
        self.core.run(move |state| {
            let board_id = state.board_id.ok_or_else(board_gone)?;
            state.workspace.start_whiteboard_undo_step(board_id);
            let start = ConnectorEnd::Attached {
                element: from,
                side: from_side.map(ElementSide::from),
            };
            let end = ConnectorEnd::Attached {
                element: to,
                side: to_side.map(ElementSide::from),
            };
            let id = state
                .workspace
                .edit_whiteboard(board_id, |board| {
                    let arrow = Connector::new(start, end, ConnectorRoute::Curved, true);
                    board.add_connector(arrow)
                })
                .ok_or_else(board_gone)?
                .ok_or_else(|| FfiError::Unsupported {
                    message: "an arrow joins two elements or strokes of the board, no section and no arrow".to_string(),
                })?;
            state.workspace.save_changes()?;
            drawn_element(&state.workspace, board_id, id)
        })?
    }

    /// Moves the end `tip` of the arrow `connector` to `target`, as one
    /// undo step, and saves: what pulling again on an arrow's end does. The
    /// arrow stays the same one (id, label, colour, route, other end).
    /// Returns it as drawn, or `None`, with nothing changed, if it is no
    /// arrow of the board, if `target` can't hold one (something missing, a
    /// section, an arrow, no point of the board), or if an arrow with
    /// another label already joins the same two sides. One without a label,
    /// or with the same one, goes instead: read the elements again.
    pub fn rebind_connector_end(
        &self,
        connector: String,
        tip: ArrowTip,
        target: ArrowTarget,
    ) -> Result<Option<BoardElement>, FfiError> {
        let connector = ElementId(parse_id(&connector)?);
        let target = match target {
            ArrowTarget::Held { id, side } => ConnectorEnd::Attached {
                element: ElementId(parse_id(&id)?),
                side: side.map(ElementSide::from),
            },
            ArrowTarget::Point { x, y } => ConnectorEnd::Free(CanvasPoint::new(x, y)),
        };
        self.core.run(move |state| {
            let board_id = state.board_id.ok_or_else(board_gone)?;
            state.workspace.start_whiteboard_undo_step(board_id);
            let is_rebound = state
                .workspace
                .edit_whiteboard(board_id, |board| {
                    board.rebind_connector_end(connector, tip.into(), target)
                })
                .ok_or_else(board_gone)?;
            if !is_rebound {
                return Ok(None);
            }
            state.workspace.save_changes()?;
            drawn_element(&state.workspace, board_id, connector).map(Some)
        })?
    }

    /// The arrow's end held on `side` of the element or stroke `holder`
    /// now, chosen or worked out by the core; the one in front when several
    /// arrows share the place. `None` when no arrow holds there. A pull
    /// that starts on it moves that end
    /// ([`rebind_connector_end`](Self::rebind_connector_end)); a pull from
    /// a free place makes an arrow ([`connect`](Self::connect)).
    pub fn connector_end_at(
        &self,
        holder: String,
        side: Side,
    ) -> Result<Option<HeldArrow>, FfiError> {
        let holder = ElementId(parse_id(&holder)?);
        self.with_board(move |_, board| {
            board
                .connector_end_at(holder, side.into())
                .map(|held| HeldArrow {
                    connector: held.connector.0.to_string(),
                    tip: held.tip.into(),
                })
        })
    }

    /// The places within `reach` board units of `(x, y)` where an arrow can
    /// hold, the closest first: the middles of the sides of the elements
    /// (sections and arrows left out) and of the rectangle each stroke
    /// covers. `without` (what holds the arrow's other end) offers none.
    pub fn anchors_near(
        &self,
        x: f32,
        y: f32,
        reach: f32,
        without: Option<String>,
    ) -> Result<Vec<ConnectionPoint>, FfiError> {
        let without = without.map(|id| parse_id(&id)).transpose()?.map(ElementId);
        self.with_board(move |_, board| {
            board
                .anchors_near(CanvasPoint::new(x, y), reach, without)
                .into_iter()
                .map(|anchor| ConnectionPoint {
                    holder: anchor.element.0.to_string(),
                    side: anchor.side.into(),
                    x: anchor.place.x,
                    y: anchor.place.y,
                })
                .collect()
        })
    }

    /// Sets the text of the element `id` (a shape's or a free text's text,
    /// a section's title, an arrow's label: titles and labels stay on one
    /// line) as one undo step, and saves. Returns the element as drawn, or
    /// `None` if it holds no text of its own (a card shows its document's
    /// title).
    pub fn set_text(&self, id: String, text: String) -> Result<Option<BoardElement>, FfiError> {
        let id = ElementId(parse_id(&id)?);
        self.core.run(move |state| {
            let board_id = state.board_id.ok_or_else(board_gone)?;
            state.workspace.start_whiteboard_undo_step(board_id);
            let changed = state
                .workspace
                .edit_whiteboard(board_id, |board| {
                    board
                        .change_element(id, |element| element.set_text(&text))
                        .unwrap_or(false)
                })
                .ok_or_else(board_gone)?;
            if !changed {
                return Ok(None);
            }
            state.workspace.save_changes()?;
            drawn_element(&state.workspace, board_id, id).map(Some)
        })?
    }

    /// Gives the shapes among `ids` the form `form` (the index of the
    /// core's `ShapeForm::ALL`), as one undo step, and saves. What is no
    /// shape (an arrow, a text, a card, ink) and sticky notes are left
    /// alone; the arrows a shape holds keep following it. Returns the
    /// shapes that changed, as drawn (their outline is new); empty when
    /// none did, and then nothing is saved. An unknown form fails with
    /// [`FfiError::Unsupported`].
    pub fn set_shape_form(
        &self,
        ids: Vec<String>,
        form: u8,
    ) -> Result<Vec<BoardElement>, FfiError> {
        let ids = parse_ids(&ids)?;
        let form = ShapeForm::ALL
            .get(usize::from(form))
            .copied()
            .ok_or_else(|| FfiError::Unsupported {
                message: "unknown shape form".to_string(),
            })?;
        self.change_shapes(ids, move |board, ids| board.set_shape_form(ids, form))
    }

    /// Tints the inside of the shapes among `ids` (`filled`) or lets the
    /// board show through, as one undo step, and saves. Same rules as
    /// [`set_shape_form`](Self::set_shape_form); a sticky note takes it
    /// too.
    pub fn set_shape_filled(
        &self,
        ids: Vec<String>,
        filled: bool,
    ) -> Result<Vec<BoardElement>, FfiError> {
        let ids = parse_ids(&ids)?;
        self.change_shapes(ids, move |board, ids| board.set_shape_filled(ids, filled))
    }

    /// Makes the arrows among `ids` go `route`'s way, as one undo step, and
    /// saves. Returns the arrows that changed, as drawn; empty when none
    /// did, and then nothing is saved.
    pub fn set_arrow_route(
        &self,
        ids: Vec<String>,
        route: ArrowRoute,
    ) -> Result<Vec<BoardElement>, FfiError> {
        let ids = parse_ids(&ids)?;
        self.change_shapes(ids, move |board, ids| board.set_route(ids, route.into()))
    }

    /// Writes the text of the arrows among `ids` in `font`, as one undo
    /// step, and saves. Returns the arrows that changed, as drawn; empty
    /// when none did (no arrow, or none with text), and then nothing is
    /// saved.
    pub fn set_arrow_font(
        &self,
        ids: Vec<String>,
        font: PageFont,
    ) -> Result<Vec<BoardElement>, FfiError> {
        let ids = parse_ids(&ids)?;
        self.change_shapes(ids, move |board, ids| {
            board.set_arrow_font(ids, font.into())
        })
    }

    /// The elements and strokes `ids` as a picture in SVG, their text where
    /// `texts` places it. `None` when none of them is on the board.
    pub fn board_svg(
        &self,
        ids: Vec<String>,
        texts: Vec<PlacedText>,
    ) -> Result<Option<String>, FfiError> {
        let ids = parse_ids(&ids)?;
        let texts = texts
            .into_iter()
            .map(|line| {
                Ok(BoardSvgText {
                    element: ElementId(parse_id(&line.element)?),
                    text: line.text,
                    start: CanvasPoint::new(line.x, line.baseline),
                    font_size: line.font_size,
                })
            })
            .collect::<Result<Vec<_>, FfiError>>()?;
        self.with_board(move |_, board| board_svg(board, &ids, &texts))
    }

    /// When the document `id` was last saved and how much it weighs, `None`
    /// if it isn't in the workspace.
    pub fn document_details(&self, id: String) -> Result<Option<DocumentDetails>, FfiError> {
        let document = DocumentId(parse_id(&id)?);
        self.core.run(move |state| {
            let facts = state.workspace.document_facts(document)?;
            Ok(facts.map(|facts| DocumentDetails {
                saved_at: facts.saved_at,
                size_in_bytes: facts.size_in_bytes,
            }))
        })?
    }

    /// Where the document `id` can move: the documents it can go into, in
    /// the sidebar's order. Not the one it is in, nor itself or what it
    /// holds, nor a database.
    pub fn move_destinations(&self, id: String) -> Result<Vec<String>, FfiError> {
        let document = DocumentId(parse_id(&id)?);
        let tree = self.tree()?;
        self.core.run(move |state| {
            tree.into_iter()
                .map(|entry| entry.id)
                .filter(|target| {
                    parse_id(target).is_ok_and(|target| {
                        let place = PagePlace::Inside(DocumentId(target));
                        state.workspace.can_move_page(document, place)
                    })
                })
                .collect()
        })
    }

    /// Moves the document `id`, with what it holds, into `parent`, or last
    /// at the top of the workspace without one, as one undo step, and
    /// saves. Returns whether it moved: a refused move changes nothing (see
    /// [`move_destinations`](Self::move_destinations)).
    pub fn move_document(&self, id: String, parent: Option<String>) -> Result<bool, FfiError> {
        let document = DocumentId(parse_id(&id)?);
        let parent = parent.map(|parent| parse_id(&parent)).transpose()?;
        self.core.run(move |state| {
            let workspace = &mut state.workspace;
            let place = match parent {
                Some(parent) => PagePlace::Inside(DocumentId(parent)),
                None => match workspace.root_documents().last() {
                    Some(&last) => PagePlace::After(last),
                    None => return Ok(false),
                },
            };
            if !workspace.can_move_page(document, place) {
                return Ok(false);
            }
            start_document_step(workspace, document);
            let moved = workspace.move_page(document, place);
            workspace.save_changes()?;
            Ok(moved)
        })?
    }

    /// Sends the document `id`, with what it holds, to the Bin, as one undo
    /// step, and saves. Returns whether it went (`false` for one already
    /// there). The open whiteboard is closed when it goes: open another one
    /// before the next board call.
    pub fn move_to_bin(&self, id: String) -> Result<bool, FfiError> {
        let document = DocumentId(parse_id(&id)?);
        self.core.run(move |state| {
            start_document_step(&mut state.workspace, document);
            let went = state.workspace.move_to_trash(document).is_some();
            if state
                .board_id
                .is_some_and(|board| state.workspace.is_in_trash(board))
            {
                state.board_id = None;
                state.moving = None;
            }
            state.workspace.save_changes()?;
            Ok(went)
        })?
    }

    /// Gives the elements and strokes `ids` a colour (the index of the
    /// ten option colours), as one undo step, and saves. An element
    /// without a colour (a card, an image) is left alone. The report
    /// holds the elements as drawn and the strokes the app reads again.
    pub fn set_color(&self, ids: Vec<String>, color: u8) -> Result<ColourReport, FfiError> {
        let ids = parse_ids(&ids)?;
        let color = option_color(color);
        self.core.run(move |state| {
            let board_id = state.board_id.ok_or_else(board_gone)?;
            state.workspace.start_whiteboard_undo_step(board_id);
            let (element_ids, stroke_ids) = state
                .workspace
                .edit_whiteboard(board_id, |board| {
                    let element_ids: Vec<ElementId> = board
                        .elements
                        .iter()
                        .filter(|element| ids.contains(&element.id) && element.color().is_some())
                        .map(|element| element.id)
                        .collect();
                    let stroke_ids: Vec<ElementId> = ids
                        .iter()
                        .copied()
                        .filter(|id| board.strokes.get(*id).is_some())
                        .collect();
                    if !element_ids.is_empty() || !stroke_ids.is_empty() {
                        board.set_color(&ids, color);
                    }
                    (element_ids, stroke_ids)
                })
                .ok_or_else(board_gone)?;
            if element_ids.is_empty() && stroke_ids.is_empty() {
                return Ok(ColourReport {
                    elements: Vec::new(),
                    stroke_ids: Vec::new(),
                });
            }
            state.workspace.save_changes()?;
            let elements = element_ids
                .iter()
                .map(|id| drawn_element(&state.workspace, board_id, *id))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(ColourReport {
                elements,
                stroke_ids: id_strings(&stroke_ids),
            })
        })?
    }

    /// Gives the element `id` a new frame (`x`, `y` its top-left corner),
    /// as one undo step, and saves: what resizes a shape, a note, a text
    /// or a card. The arrows it holds follow (read the elements again).
    /// Returns the element as drawn, or `None` if it has no frame of its
    /// own (an arrow) or the frame can't be drawn (a negative or endless size).
    pub fn set_frame(
        &self,
        id: String,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    ) -> Result<Option<BoardElement>, FfiError> {
        let id = ElementId(parse_id(&id)?);
        let frame = CanvasRect::new(CanvasPoint::new(x, y), CanvasSize::new(width, height));
        self.core.run(move |state| {
            let board_id = state.board_id.ok_or_else(board_gone)?;
            state.workspace.start_whiteboard_undo_step(board_id);
            let changed = state
                .workspace
                .edit_whiteboard(board_id, |board| board.set_frame(id, frame))
                .ok_or_else(board_gone)?;
            if !changed {
                return Ok(None);
            }
            state.workspace.save_changes()?;
            drawn_element(&state.workspace, board_id, id).map(Some)
        })?
    }

    /// Makes a scene of the elements and strokes `ids`, last in the list
    /// and named "Scene 1", "Scene 2"…, as one undo step, and saves.
    /// `None` if none of them is on the board.
    pub fn create_scene(&self, ids: Vec<String>) -> Result<Option<SceneInfo>, FfiError> {
        let ids = parse_ids(&ids)?;
        self.core.run(move |state| {
            let board_id = state.board_id.ok_or_else(board_gone)?;
            state.workspace.start_whiteboard_undo_step(board_id);
            let made = state
                .workspace
                .edit_whiteboard(board_id, |board| {
                    let id = board.create_scene(&ids)?;
                    board.scene(id).map(|scene| scene_info(board, scene))
                })
                .ok_or_else(board_gone)?;
            if made.is_some() {
                state.workspace.save_changes()?;
            }
            Ok(made)
        })?
    }

    /// Renames the scene `id`, on one line, as one undo step, and saves.
    /// An empty name keeps the one it has. Returns the scene, or `None` if
    /// the board has no such scene.
    pub fn rename_scene(&self, id: String, name: String) -> Result<Option<SceneInfo>, FfiError> {
        let id = SceneId(parse_id(&id)?);
        self.core.run(move |state| {
            let board_id = state.board_id.ok_or_else(board_gone)?;
            state.workspace.start_whiteboard_undo_step(board_id);
            let renamed = state
                .workspace
                .edit_whiteboard(board_id, |board| {
                    board.rename_scene(id, &name);
                    board.scene(id).map(|scene| scene_info(board, scene))
                })
                .ok_or_else(board_gone)?;
            if renamed.is_some() {
                state.workspace.save_changes()?;
            }
            Ok(renamed)
        })?
    }

    /// Trades the stroke `stroke_id` for a shape of the form `form` (the
    /// index of the core's `ShapeForm::ALL`) in the frame `x`, `y`,
    /// `width`, `height`, as one undo step, and saves: what a shape drawn
    /// by hand becomes ([`recognise_shape`](crate::recognise_shape)). The
    /// shape is an outline only, in the colour `color` (an index as
    /// `BoardElement.color`). The arrows the stroke held hold the shape, by
    /// the same side: read the elements again. Returns the shape, or `None`
    /// if the board has no such stroke or the frame can't be drawn.
    #[allow(clippy::too_many_arguments)]
    pub fn replace_stroke_with_shape(
        &self,
        stroke_id: String,
        form: u8,
        color: u8,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    ) -> Result<Option<BoardElement>, FfiError> {
        let stroke = ElementId(parse_id(&stroke_id)?);
        let form = ShapeForm::ALL
            .get(usize::from(form))
            .copied()
            .unwrap_or(ShapeForm::Rectangle);
        let frame = CanvasRect::new(CanvasPoint::new(x, y), CanvasSize::new(width, height));
        self.core.run(move |state| {
            let board_id = state.board_id.ok_or_else(board_gone)?;
            let board = state
                .workspace
                .whiteboard(board_id)
                .ok_or_else(board_gone)?;
            if board.strokes.get(stroke).is_none() || !frame.is_drawable() {
                return Ok(None);
            }
            state.workspace.start_whiteboard_undo_step(board_id);
            let id = state
                .workspace
                .edit_whiteboard(board_id, |board| {
                    let mut shape = Shape::new(form);
                    shape.color = option_color(color);
                    shape.filled = false;
                    let shape = WhiteboardElement::new(ElementKind::Shape(shape), frame);
                    board.replace_stroke_with_element(stroke, shape)
                })
                .ok_or_else(board_gone)?;
            state.workspace.save_changes()?;
            id.map(|id| drawn_element(&state.workspace, board_id, id))
                .transpose()
        })?
    }

    /// Takes the elements and strokes `ids` off the board, as one undo
    /// step, and saves. An arrow they held goes too, unless it has a label
    /// (more than spaces): it then stays, its end free where it was; a
    /// labelled arrow that loses what held both its ends goes. A
    /// sub-document's card sends its document to the Bin; a link leaves its
    /// document alone. Read the elements again: more than `ids` may have
    /// changed.
    pub fn remove(&self, ids: Vec<String>) -> Result<(), FfiError> {
        let ids = parse_ids(&ids)?;
        self.core.run(move |state| {
            let board_id = state.board_id.ok_or_else(board_gone)?;
            state.workspace.start_whiteboard_undo_step(board_id);
            state.workspace.remove_from_whiteboard(board_id, &ids);
            state.workspace.save_changes().map_err(FfiError::from)
        })?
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
        let core = CoreThread::start(move || {
            open_folder(PathBuf::from(folder), secrets, with_sample, None)
        })?;
        Ok(Arc::new(Self { core }))
    }

    /// Runs `change` on the open board as one undo step, saves when it
    /// returned ids, and returns those elements as drawn.
    fn change_shapes(
        &self,
        ids: Vec<ElementId>,
        change: impl FnOnce(&mut Whiteboard, &[ElementId]) -> Vec<ElementId> + Send + 'static,
    ) -> Result<Vec<BoardElement>, FfiError> {
        self.core.run(move |state| {
            let board_id = state.board_id.ok_or_else(board_gone)?;
            state.workspace.start_whiteboard_undo_step(board_id);
            let changed = state
                .workspace
                .edit_whiteboard(board_id, |board| change(board, &ids))
                .ok_or_else(board_gone)?;
            if changed.is_empty() {
                return Ok(Vec::new());
            }
            state.workspace.save_changes()?;
            changed
                .iter()
                .map(|id| drawn_element(&state.workspace, board_id, *id))
                .collect()
        })?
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

/// Starts the undo step of something done to a whole document.
fn start_document_step(workspace: &mut Workspace, document: DocumentId) {
    if workspace.info(document).map(|info| info.kind) == Some(DocumentKind::Whiteboard) {
        workspace.start_whiteboard_undo_step(document);
    } else {
        workspace.start_undo_step(
            PageCaret {
                page: document,
                caret: Caret::new(0, 0),
            },
            EditKind::Other,
        );
    }
}

/// `scene` of `board`, for the app.
fn scene_info(board: &Whiteboard, scene: &Scene) -> SceneInfo {
    SceneInfo {
        id: scene.id.0.to_string(),
        name: scene.name.clone(),
        bounds: board
            .bounds_of_all(&scene.elements)
            .map(rect_values)
            .unwrap_or_default(),
        element_ids: id_strings(&scene.elements),
    }
}

/// Adds the element `new` asks for to the board `board_id` (a document
/// kind makes the document and its card), and returns its id.
fn add_new_element(
    workspace: &mut Workspace,
    board_id: DocumentId,
    new: &NewElement,
    linked: Option<DocumentId>,
) -> Result<ElementId, FfiError> {
    let form = ShapeForm::ALL
        .get(usize::from(new.form))
        .copied()
        .unwrap_or(ShapeForm::Rectangle);
    let default_size = match new.kind {
        NewElementKind::Shape => form.default_size(),
        NewElementKind::StickyNote => ShapeForm::StickyNote.default_size(),
        NewElementKind::Text => TEXT_SIZE,
        _ => DOCUMENT_CARD_SIZE,
    };
    let takes_a_size = matches!(
        new.kind,
        NewElementKind::Shape | NewElementKind::StickyNote | NewElementKind::Text
    );
    let size = if takes_a_size && new.width > 0.0 && new.height > 0.0 {
        CanvasSize::new(new.width, new.height)
    } else {
        default_size
    };
    let origin = CanvasPoint::new(
        new.centre_x - size.width / 2.0,
        new.centre_y - size.height / 2.0,
    );
    let color = option_color(new.color);
    let document_kind = match new.kind {
        NewElementKind::Page => Some(DocumentKind::Page),
        NewElementKind::Database => Some(DocumentKind::Database),
        NewElementKind::Whiteboard => Some(DocumentKind::Whiteboard),
        _ => None,
    };
    if let Some(kind) = document_kind {
        let document = workspace
            .create_on_whiteboard(board_id, kind, new.text.clone(), origin)
            .ok_or_else(board_gone)?;
        let board = workspace.whiteboard(board_id).ok_or_else(board_gone)?;
        let card = board.card_of(document).ok_or_else(board_gone)?;
        return Ok(board.elements[card].id);
    }
    let kind = match new.kind {
        NewElementKind::StickyNote => {
            let mut note = Shape::new(ShapeForm::StickyNote);
            note.color = if color == OptionColor::Default {
                OptionColor::Yellow
            } else {
                color
            };
            note.text = new.text.clone();
            ElementKind::Shape(note)
        }
        NewElementKind::Text => ElementKind::Text(BoardText {
            text: new.text.clone(),
            size: BoardTextSize::Medium,
            color,
            font: BlockFont::Sans,
        }),
        NewElementKind::Link => {
            ElementKind::Link(DocumentCard::new(linked.ok_or_else(board_gone)?))
        }
        _ => {
            let mut shape = Shape::new(form);
            shape.color = color;
            shape.text = new.text.clone();
            ElementKind::Shape(shape)
        }
    };
    let frame = CanvasRect::new(origin, size);
    workspace
        .edit_whiteboard(board_id, |board| {
            board.add_element(WhiteboardElement::new(kind, frame))
        })
        .ok_or_else(board_gone)
}

/// The element `id` of the board `board_id`, as drawn.
fn drawn_element(
    workspace: &Workspace,
    board_id: DocumentId,
    id: ElementId,
) -> Result<BoardElement, FfiError> {
    let board = workspace.whiteboard(board_id).ok_or_else(board_gone)?;
    board
        .element_record(id, |document| title_of(workspace, document))
        .map(BoardElement::from)
        .ok_or_else(board_gone)
}

/// Opens (or makes) the workspace in `folder`, on the core thread; with
/// its recovery `phrase` if its key is lost.
fn open_folder(
    folder: PathBuf,
    secrets: Arc<dyn SecretStore>,
    with_sample: bool,
    phrase: Option<RecoveryPhrase>,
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
        OpenedFolder::Locked(mut locked) => {
            let phrase = phrase.ok_or(FfiError::Locked)?;
            match locked.unlock(&phrase, &mut vault)? {
                OpenedWorkspace::Ready(workspace) => (*workspace, None),
                OpenedWorkspace::NeedsUpgrade(pending) => (upgrade(&folder, pending)?, None),
                OpenedWorkspace::Newer(_) => return Err(saved_by_a_newer_atelier()),
            }
        }
        OpenedFolder::DatabaseMissing(_) => {
            return Err(FfiError::Unsupported {
                message: "the workspace's database is missing".to_string(),
            });
        }
        OpenedFolder::NeedsUpgrade(pending) => (upgrade(&folder, pending)?, None),
        OpenedFolder::Newer(_) => return Err(saved_by_a_newer_atelier()),
    };
    Ok(opened_state(workspace, new_phrase, &mut vault))
}

/// What the core thread holds of a workspace just opened. The workspace
/// writes its sync copies as this device from now on; if `vault` can't say
/// which it is, as a device drawn for this opening, which is as safe (ADR
/// 0083 §3).
pub(crate) fn opened_state(
    mut workspace: Workspace,
    new_phrase: Option<String>,
    vault: &mut ForeignKeyVault,
) -> CoreState {
    let _ = workspace.use_this_device_peer_id(vault);
    CoreState {
        workspace,
        board_id: None,
        moving: None,
        new_phrase,
        sync: None,
    }
}

/// Upgrades a workspace saved by an older Atelier (ADR 0037): backed up,
/// upgraded in one transaction, then opened.
fn upgrade(folder: &Path, pending: PendingUpgrade) -> Result<Workspace, FfiError> {
    let backups = backups_of(folder, pending.workspace_id());
    let upgraded = pending
        .upgrade(&backups, SystemTime::now())
        .map_err(|failed| FfiError::Store {
            message: format!("the workspace could not be upgraded: {}", failed.error),
        })?;
    Ok(upgraded.open()?)
}

fn saved_by_a_newer_atelier() -> FfiError {
    FfiError::Unsupported {
        message: "the workspace was saved by a newer version of Atelier".to_string(),
    }
}

/// Where the backups of the workspace `workspace_id` in `folder` go:
/// `Backups/<id>` next to the workspace folder (in the app's own data, as
/// the desktop keeps them in its data folder).
fn backups_of(folder: &Path, workspace_id: WorkspaceId) -> BackupFolder {
    BackupFolder::new(
        folder
            .parent()
            .unwrap_or(folder)
            .join("Backups")
            .join(workspace_id.0.to_string()),
    )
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

/// The error when a page is gone, in the Bin, or can't be read.
fn page_gone() -> FfiError {
    FfiError::Store {
        message: "this page is gone, or in the Bin".to_string(),
    }
}

/// The error when no board is open, or it is gone.
fn board_gone() -> FfiError {
    FfiError::Store {
        message: "no whiteboard is open, or it is gone".to_string(),
    }
}
