//! Undo and redo (Cmd+Z, Cmd+Shift+Z).
//!
//! Each user action opens an **undo step** with
//! [`Workspace::start_undo_step`]. The first time the step changes a
//! document, the workspace keeps a copy of that document as it was before
//! (or remembers that it didn't exist yet). Undoing puts those copies back,
//! and keeps the current versions in a redo step, so the action can be
//! redone.
//!
//! Every step knows who made it, an [`Actor`] (ADR 0063): the user by
//! default, the import, or a named agent. Nothing is saved with it, and
//! nothing yet acts on it beyond keeping two actors out of the same step.
//!
//! Typing and deleting are grouped, as in macOS text fields:
//! typing a word is one step, and so is holding Backspace. See
//! [`EditKind`].
//!
//! Copying whole pages is simple and can't get out of sync with the editing
//! rules. It costs one copy of the page per step; once blocks are a tree
//! (ADR 0004, section 4), steps can copy only the blocks they change.

use std::collections::HashSet;

use super::{DocumentKind, Workspace};
use crate::caret::Caret;
use crate::ids::DocumentId;
use crate::page::Page;
use crate::whiteboard::Whiteboard;

/// How many steps can be undone. Older steps are forgotten, so a long
/// session doesn't keep every version of its pages in memory.
const UNDO_STEP_LIMIT: usize = 100;

/// A cursor position in a given page: where the user was when an action
/// started, so undo can bring them back there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageCaret {
    /// The page holding the cursor.
    pub page: DocumentId,
    /// The cursor in that page.
    pub caret: Caret,
}

impl PageCaret {
    /// Where an undo step on the whiteboard `board` takes the app back to:
    /// the board itself (a whiteboard has no text cursor; the caret is at
    /// its start).
    pub fn on_whiteboard(board: DocumentId) -> Self {
        Self {
            page: board,
            caret: Caret::new(0, 0),
        }
    }
}

/// Who made a change: the person at the keyboard, an import, or an agent
/// (an assistant or an outside tool). It decides whose work an undo step
/// holds, so the work of an agent can later be reviewed and undone apart from
/// the user's own (ADR 0063).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Actor {
    /// The person using the app: what every step is until said otherwise.
    #[default]
    User,
    /// An import of notes from another app.
    Import,
    /// An agent, named so the app can say whose work it is.
    Agent {
        /// How the app shows the agent ("Helper").
        name: String,
    },
}

/// What a user action does, which decides whether it joins the previous
/// undo step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditKind {
    /// Typing text. Typing on in the same block joins the step, one word at
    /// a time: the first letter typed after a space starts a new step.
    Typing,
    /// Deleting text with Backspace or Delete. Deleting on in the same block
    /// joins the step.
    Deleting,
    /// Anything else (Enter, "Turn into…", a new page…): always a step of
    /// its own.
    Other,
}

/// A document as an undo step keeps it: a page (or a database) or a
/// whiteboard, whole.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum DocumentVersion {
    /// A page or a database.
    Page(Page),
    /// A whiteboard.
    Whiteboard(Whiteboard),
}

/// One action that can be undone (or redone): what to put back.
#[derive(Debug)]
struct UndoStep {
    /// Who made the changes of this step.
    actor: Actor,
    kind: EditKind,
    /// Where the cursor goes when this step is put back.
    caret_to_restore: PageCaret,
    /// The cursor when the latest action of this step started, to decide
    /// whether the next action joins it.
    latest_caret: PageCaret,
    /// Each document this step changes, as it was before (`None`: it didn't
    /// exist yet).
    documents: Vec<(DocumentId, Option<DocumentVersion>)>,
    /// The list of top-level documents as it was before, if this step
    /// changes it.
    root_documents: Option<Vec<DocumentId>>,
}

impl UndoStep {
    fn new(actor: Actor, kind: EditKind, caret: PageCaret) -> Self {
        Self {
            actor,
            kind,
            caret_to_restore: caret,
            latest_caret: caret,
            documents: Vec::new(),
            root_documents: None,
        }
    }

    fn changes_nothing(&self) -> bool {
        self.documents.is_empty() && self.root_documents.is_none()
    }
}

/// The undo and redo steps of a workspace.
#[derive(Debug, Default)]
pub(super) struct UndoHistory {
    /// Steps that can be undone, the most recent last.
    undo_steps: Vec<UndoStep>,
    /// Steps that were undone and can be redone, the next one last.
    redo_steps: Vec<UndoStep>,
    /// The step of the current user action: it still collects changes. It
    /// joins the undo steps when the next action starts, or on undo.
    open_step: Option<UndoStep>,
}

impl UndoHistory {
    /// Whether there is a step to undo.
    pub(super) fn can_undo(&self) -> bool {
        !self.undo_steps.is_empty()
    }

    /// Whether there is a step to redo.
    pub(super) fn can_redo(&self) -> bool {
        !self.redo_steps.is_empty()
    }

    /// Forgets the steps that would put back one of `documents`, or the
    /// list of top-level documents if `top_level_changed`: another device
    /// changed them, and undoing would undo its changes too. The steps
    /// before a forgotten one go with it: undoing them would skip it.
    pub(super) fn forget_steps_touching(
        &mut self,
        documents: &HashSet<DocumentId>,
        top_level_changed: bool,
    ) {
        let touches = |step: &UndoStep| {
            (top_level_changed && step.root_documents.is_some())
                || step
                    .documents
                    .iter()
                    .any(|(document_id, _)| documents.contains(document_id))
        };
        if self.open_step.as_ref().is_some_and(touches) {
            // The latest step: every one before it goes.
            self.open_step = None;
            self.undo_steps.clear();
        } else if let Some(last_touching) = self.undo_steps.iter().rposition(touches) {
            self.undo_steps.drain(..=last_touching);
        }
        if self.redo_steps.iter().any(touches) {
            self.redo_steps.clear();
        }
    }
}

impl Workspace {
    /// Starts the undo step of a user action, before it changes anything.
    /// `caret` is where the cursor is now: undo brings it back there.
    ///
    /// Typing and deleting may join the step already open instead (see
    /// [`EditKind`]). Changes made while no step was ever started (building
    /// the demo pages, for example) can't be undone.
    ///
    /// ```
    /// use atelier_core::{Caret, EditKind, PageCaret, Workspace};
    ///
    /// let mut workspace = Workspace::new();
    /// let page_id = workspace.create_page("Notes");
    /// let caret = PageCaret { page: page_id, caret: Caret::new(1, 0) };
    ///
    /// workspace.start_undo_step(caret, EditKind::Typing);
    /// workspace.edit_page(page_id, |page| page.replace_text(1, 0..0, "Hi"));
    ///
    /// assert_eq!(workspace.undo(caret), Some(caret));
    /// assert_eq!(workspace.page(page_id).unwrap().blocks[1].text, "");
    /// ```
    pub fn start_undo_step(&mut self, caret: PageCaret, kind: EditKind) {
        self.start_undo_step_as(Actor::User, caret, kind);
    }

    /// Starts the undo step of an action on the whiteboard `board`: undo
    /// and redo then bring the app back to that board
    /// ([`PageCaret::on_whiteboard`]). Each call is a step of its own; the
    /// changes made until the next step starts (the moves of one drag, for
    /// example) are undone together, ink and elements alike (ADR 0093).
    ///
    /// ```
    /// use atelier_core::{CanvasOffset, CanvasPoint, PageCaret, Workspace};
    ///
    /// let mut workspace = Workspace::new();
    /// let board = workspace.create_whiteboard("Plan");
    /// let caret = PageCaret::on_whiteboard(board);
    ///
    /// workspace.start_whiteboard_undo_step(board);
    /// workspace.edit_whiteboard(board, |board| board.title = "Ideas".into());
    ///
    /// assert!(workspace.can_undo());
    /// assert_eq!(workspace.undo(caret), Some(caret));
    /// assert_eq!(workspace.whiteboard(board).unwrap().title, "Plan");
    /// assert!(workspace.can_redo());
    /// ```
    pub fn start_whiteboard_undo_step(&mut self, board: DocumentId) {
        self.start_undo_step(PageCaret::on_whiteboard(board), EditKind::Other);
    }

    /// Whether [`Workspace::undo`] would undo something now: for an undo
    /// button.
    pub fn can_undo(&self) -> bool {
        self.undo_actor().is_some()
    }

    /// Whether [`Workspace::redo`] would redo something now: for a redo
    /// button. A change made since the last undo makes redo impossible.
    pub fn can_redo(&self) -> bool {
        let open_step_changed = self
            .history
            .open_step
            .as_ref()
            .is_some_and(|step| !step.changes_nothing());
        self.history.can_redo() && !open_step_changed
    }

    /// Starts the undo step of an action made by `actor` (see
    /// [`Workspace::start_undo_step`], which is this for [`Actor::User`]).
    ///
    /// An action never joins the open step of another actor, even for
    /// typing in the same block: each actor's work stays in steps of its own.
    pub fn start_undo_step_as(&mut self, actor: Actor, caret: PageCaret, kind: EditKind) {
        if self.joins_open_step(&actor, caret, kind) {
            if let Some(open_step) = &mut self.history.open_step {
                open_step.latest_caret = caret;
            }
            return;
        }
        self.close_undo_step();
        self.history.open_step = Some(UndoStep::new(actor, kind, caret));
    }

    /// Who made the step that undo would undo now: the open step once it has
    /// changed something, else the latest closed one. `None` if there is
    /// nothing to undo.
    pub fn undo_actor(&self) -> Option<&Actor> {
        let open_step = self
            .history
            .open_step
            .as_ref()
            .filter(|step| !step.changes_nothing());
        open_step
            .or_else(|| self.history.undo_steps.last())
            .map(|step| &step.actor)
    }

    /// Undoes the latest step and returns where to put the cursor, or `None`
    /// if there is nothing to undo. `current_caret` is where the cursor is
    /// now: redo brings it back there.
    pub fn undo(&mut self, current_caret: PageCaret) -> Option<PageCaret> {
        if self.is_read_only() {
            return None;
        }
        self.close_undo_step();
        let step = self.history.undo_steps.pop()?;
        let caret_to_restore = step.caret_to_restore;
        let redo_step = self.put_back(step, current_caret);
        self.history.redo_steps.push(redo_step);
        Some(caret_to_restore)
    }

    /// Redoes the latest undone step and returns where to put the cursor, or
    /// `None` if there is nothing to redo. Any new change since the undo
    /// makes redo impossible, as in every editor.
    pub fn redo(&mut self, current_caret: PageCaret) -> Option<PageCaret> {
        if self.is_read_only() {
            return None;
        }
        self.close_undo_step();
        let step = self.history.redo_steps.pop()?;
        let caret_to_restore = step.caret_to_restore;
        let undo_step = self.put_back(step, current_caret);
        self.history.undo_steps.push(undo_step);
        Some(caret_to_restore)
    }

    /// Called by every operation that changes a document, before the
    /// change: keeps the document as it was, the first time the open step
    /// changes it. Does nothing if no step is open.
    pub(super) fn remember_before_change(&mut self, document_id: DocumentId) {
        let already_remembered = match &self.history.open_step {
            None => return,
            Some(open_step) => open_step.documents.iter().any(|(id, _)| *id == document_id),
        };
        if already_remembered {
            return;
        }
        // A document that isn't in the index yet is being created.
        let version_before = if self.load(document_id) {
            self.loaded_version(document_id)
        } else {
            None
        };
        if let Some(open_step) = &mut self.history.open_step {
            open_step.documents.push((document_id, version_before));
        }
    }

    /// Called before the list of top-level documents changes: keeps it as
    /// it was, the first time the open step changes it.
    pub(super) fn remember_root_documents_before_change(&mut self) {
        if let Some(open_step) = &mut self.history.open_step
            && open_step.root_documents.is_none()
        {
            open_step.root_documents = Some(self.root_documents.clone());
        }
    }

    /// Whether an action joins the open step instead of starting its own
    /// (the grouping rules of [`EditKind`], and the same actor).
    fn joins_open_step(&self, actor: &Actor, caret: PageCaret, kind: EditKind) -> bool {
        let Some(open_step) = &self.history.open_step else {
            return false;
        };
        let latest = open_step.latest_caret;
        let same_block = open_step.actor == *actor
            && open_step.kind == kind
            && latest.page == caret.page
            && latest.caret.block == caret.caret.block;
        if !same_block {
            return false;
        }
        match kind {
            EditKind::Typing => {
                caret.caret.offset >= latest.caret.offset && !self.caret_follows_a_space(caret)
            }
            EditKind::Deleting => caret.caret.offset <= latest.caret.offset,
            EditKind::Other => false,
        }
    }

    /// Whether the character right before the cursor is a space (or a tab):
    /// typing there starts a new word.
    fn caret_follows_a_space(&self, caret: PageCaret) -> bool {
        self.page(caret.page)
            .and_then(|page| page.blocks.get(caret.caret.block))
            .and_then(|block| block.text.get(..caret.caret.offset))
            .and_then(|text_before| text_before.chars().next_back())
            .is_some_and(char::is_whitespace)
    }

    /// Moves the open step to the undo steps, unless it changed nothing in
    /// the end (Backspace at the start of the title, for example). A step
    /// that changed something makes the undone steps impossible to redo.
    fn close_undo_step(&mut self) {
        let Some(mut step) = self.history.open_step.take() else {
            return;
        };
        step.documents
            .retain(|(document_id, version_before)| !self.is_current(*document_id, version_before));
        if step.root_documents.as_ref() == Some(&self.root_documents) {
            step.root_documents = None;
        }
        if step.changes_nothing() {
            return;
        }
        self.history.redo_steps.clear();
        self.history.undo_steps.push(step);
        if self.history.undo_steps.len() > UNDO_STEP_LIMIT {
            self.history.undo_steps.remove(0);
        }
    }

    /// The loaded version of a document, `None` if it isn't loaded.
    pub(super) fn loaded_version(&self, document_id: DocumentId) -> Option<DocumentVersion> {
        if let Some(page) = self.loaded_pages.get(&document_id) {
            return Some(DocumentVersion::Page(page.clone()));
        }
        self.loaded_whiteboards
            .get(&document_id)
            .cloned()
            .map(DocumentVersion::Whiteboard)
    }

    /// The saved version of a document, read from the store: what a
    /// document that isn't loaded holds (not loaded means saved and
    /// unchanged).
    fn stored_version(&self, document_id: DocumentId) -> Option<DocumentVersion> {
        match self.index.get(&document_id)?.kind {
            DocumentKind::Page | DocumentKind::Database => self
                .store
                .load_page(document_id)
                .ok()
                .flatten()
                .map(DocumentVersion::Page),
            DocumentKind::Whiteboard => self
                .store
                .load_whiteboard(document_id)
                .ok()
                .flatten()
                .map(DocumentVersion::Whiteboard),
        }
    }

    /// Whether `version` (`None`: no such document) is what the workspace
    /// holds right now for this document.
    fn is_current(&self, document_id: DocumentId, version: &Option<DocumentVersion>) -> bool {
        let exists = self.index.contains_key(&document_id);
        match version {
            None => !exists,
            Some(version) => {
                exists
                    && self
                        .loaded_version(document_id)
                        .or_else(|| self.stored_version(document_id))
                        .as_ref()
                        == Some(version)
            }
        }
    }

    /// Puts back the versions kept in `step`, and returns the opposite step:
    /// the versions they replaced, with `current_caret`. Undo and redo are
    /// the same operation in opposite directions.
    fn put_back(&mut self, step: UndoStep, current_caret: PageCaret) -> UndoStep {
        // Redoing is still the work of whoever made the step.
        let mut opposite_step = UndoStep::new(step.actor.clone(), EditKind::Other, current_caret);
        if let Some(root_documents) = step.root_documents {
            opposite_step.root_documents =
                Some(std::mem::replace(&mut self.root_documents, root_documents));
            self.root_order_changed = true;
        }
        for (document_id, version) in step.documents {
            let replaced_version = self.take_document(document_id);
            opposite_step
                .documents
                .push((document_id, replaced_version));
            match version {
                Some(DocumentVersion::Page(page)) => self.add_loaded_page(page),
                Some(DocumentVersion::Whiteboard(whiteboard)) => {
                    self.add_loaded_whiteboard(whiteboard);
                }
                None => {}
            }
        }
        opposite_step
    }

    /// Removes a document from the workspace (index and loaded contents)
    /// and returns it, `None` if there was no such document. The store
    /// forgets it at the next save.
    pub(super) fn take_document(&mut self, document_id: DocumentId) -> Option<DocumentVersion> {
        // Read before the index entry goes: the store is asked by kind.
        let version = self
            .loaded_version(document_id)
            .or_else(|| self.stored_version(document_id));
        self.index.remove(&document_id)?;
        self.recently_used.retain(|&used_id| used_id != document_id);
        self.unloaded_property_values.remove(&document_id);
        self.loaded_pages.remove(&document_id);
        self.loaded_whiteboards.remove(&document_id);
        self.saved_strokes.remove(&document_id);
        self.mark_deleted(document_id);
        version
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::BlockKind;

    /// A workspace with one page ("Notes", empty paragraph at index 1).
    fn workspace_with_page() -> (Workspace, DocumentId) {
        let mut workspace = Workspace::new();
        let page_id = workspace.create_page("Notes");
        (workspace, page_id)
    }

    fn caret_at(page: DocumentId, block: usize, offset: usize) -> PageCaret {
        PageCaret {
            page,
            caret: Caret::new(block, offset),
        }
    }

    /// Types `text` one character at a time in block 1, as the app does.
    fn type_text(workspace: &mut Workspace, page_id: DocumentId, text: &str) {
        for character in text.chars() {
            let offset = workspace.page(page_id).unwrap().blocks[1].text.len();
            workspace.start_undo_step(caret_at(page_id, 1, offset), EditKind::Typing);
            workspace.edit_page(page_id, |page| {
                page.replace_text(1, offset..offset, &character.to_string())
            });
        }
    }

    fn block_text(workspace: &Workspace, page_id: DocumentId) -> &str {
        &workspace.page(page_id).unwrap().blocks[1].text
    }

    #[test]
    fn typing_is_undone_one_word_at_a_time() {
        let (mut workspace, page_id) = workspace_with_page();
        type_text(&mut workspace, page_id, "hello big world");
        let end = caret_at(page_id, 1, 15);

        assert_eq!(workspace.undo(end), Some(caret_at(page_id, 1, 10)));
        assert_eq!(block_text(&workspace, page_id), "hello big ");
        workspace.undo(end);
        assert_eq!(block_text(&workspace, page_id), "hello ");
        workspace.undo(end);
        assert_eq!(block_text(&workspace, page_id), "");
        assert_eq!(workspace.undo(end), None);
    }

    #[test]
    fn redo_puts_back_what_undo_removed() {
        let (mut workspace, page_id) = workspace_with_page();
        type_text(&mut workspace, page_id, "hello");
        let end = caret_at(page_id, 1, 5);

        workspace.undo(end);
        assert_eq!(workspace.redo(caret_at(page_id, 1, 0)), Some(end));
        assert_eq!(block_text(&workspace, page_id), "hello");
        assert_eq!(workspace.redo(end), None);
    }

    #[test]
    fn a_new_change_after_undo_clears_redo() {
        let (mut workspace, page_id) = workspace_with_page();
        type_text(&mut workspace, page_id, "first");
        workspace.undo(caret_at(page_id, 1, 5));
        type_text(&mut workspace, page_id, "second");

        assert_eq!(workspace.redo(caret_at(page_id, 1, 6)), None);
        assert_eq!(block_text(&workspace, page_id), "second");
    }

    #[test]
    fn holding_backspace_is_one_step() {
        let (mut workspace, page_id) = workspace_with_page();
        workspace.edit_page(page_id, |page| page.blocks[1].text = "abc".to_string());
        for offset in (1..=3).rev() {
            workspace.start_undo_step(caret_at(page_id, 1, offset), EditKind::Deleting);
            workspace.edit_page(page_id, |page| page.replace_text(1, offset - 1..offset, ""));
        }

        assert_eq!(
            workspace.undo(caret_at(page_id, 1, 0)),
            Some(caret_at(page_id, 1, 3))
        );
        assert_eq!(block_text(&workspace, page_id), "abc");
    }

    #[test]
    fn typing_in_another_block_starts_a_new_step() {
        let (mut workspace, page_id) = workspace_with_page();
        type_text(&mut workspace, page_id, "body");
        workspace.start_undo_step(caret_at(page_id, 0, 5), EditKind::Typing);
        workspace.edit_page(page_id, |page| page.replace_text(0, 5..5, "!"));

        workspace.undo(caret_at(page_id, 0, 6));
        assert_eq!(workspace.page(page_id).unwrap().title(), "Notes");
        assert_eq!(block_text(&workspace, page_id), "body");
    }

    #[test]
    fn an_action_that_changes_nothing_is_not_a_step() {
        let (mut workspace, page_id) = workspace_with_page();
        type_text(&mut workspace, page_id, "kept");
        // Backspace at the start of the title: the core refuses it.
        workspace.start_undo_step(caret_at(page_id, 0, 0), EditKind::Other);
        workspace.edit_page(page_id, |page| page.backspace_at_start(0));

        workspace.undo(caret_at(page_id, 0, 0));
        assert_eq!(block_text(&workspace, page_id), "", "undid the typing");
    }

    #[test]
    fn changes_without_a_step_cannot_be_undone() {
        let (mut workspace, page_id) = workspace_with_page();
        workspace.edit_page(page_id, |page| page.blocks[1].text = "demo".to_string());
        assert_eq!(workspace.undo(caret_at(page_id, 1, 0)), None);
        assert_eq!(block_text(&workspace, page_id), "demo");
    }

    #[test]
    fn undoing_a_new_sub_page_removes_it_and_redo_brings_it_back() {
        let (mut workspace, parent) = workspace_with_page();
        let before = caret_at(parent, 1, 0);
        workspace.start_undo_step(before, EditKind::Other);
        let child = workspace.create_sub_page(parent, 1, "Child").unwrap();
        let in_child = caret_at(child, 0, 5);

        assert_eq!(workspace.undo(in_child), Some(before));
        assert_eq!(workspace.info(child), None);
        assert_eq!(workspace.info(parent).unwrap().children, []);
        assert_eq!(
            workspace.page(parent).unwrap().blocks[1].kind,
            BlockKind::Paragraph
        );
        assert_eq!(workspace.validate(), Ok(()));

        assert_eq!(workspace.redo(before), Some(in_child));
        assert_eq!(workspace.info(parent).unwrap().children, [child]);
        assert_eq!(workspace.info(child).unwrap().title, "Child");
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn undoing_a_deletion_brings_back_the_whole_branch() {
        let (mut workspace, top) = workspace_with_page();
        let middle = workspace.create_sub_page(top, 1, "Middle").unwrap();
        let bottom = workspace.create_sub_page(middle, 1, "Bottom").unwrap();
        workspace.edit_page(bottom, |page| page.blocks[1].text = "kept".to_string());
        let before = caret_at(middle, 0, 6);

        workspace.start_undo_step(before, EditKind::Other);
        workspace.delete_page(middle);
        assert_eq!(workspace.undo(caret_at(top, 0, 0)), Some(before));

        assert_eq!(workspace.info(top).unwrap().children, [middle]);
        assert_eq!(workspace.info(middle).unwrap().children, [bottom]);
        assert_eq!(workspace.open_page(bottom).unwrap().blocks[1].text, "kept");
        assert_eq!(workspace.validate(), Ok(()));
    }

    #[test]
    fn undoing_a_new_top_level_page_removes_it_from_the_sidebar() {
        let (mut workspace, first) = workspace_with_page();
        workspace.start_undo_step(caret_at(first, 0, 0), EditKind::Other);
        let second = workspace.create_page("Second");

        workspace.undo(caret_at(second, 0, 0));
        assert_eq!(workspace.root_documents(), [first]);
        assert_eq!(workspace.document_count(), 1);
        assert_eq!(workspace.validate(), Ok(()));
    }

    // --- Who made the change (ADR 0063) ---

    fn an_agent() -> Actor {
        Actor::Agent {
            name: "Helper".to_string(),
        }
    }

    #[test]
    fn a_step_started_without_an_actor_belongs_to_the_user() {
        let (mut workspace, page_id) = workspace_with_page();
        assert_eq!(workspace.undo_actor(), None);

        workspace.start_undo_step(caret_at(page_id, 1, 0), EditKind::Other);
        workspace.edit_page(page_id, |page| page.replace_text(1, 0..0, "Hi"));

        assert_eq!(workspace.undo_actor(), Some(&Actor::User));
    }

    #[test]
    fn a_step_remembers_the_actor_that_started_it() {
        let (mut workspace, page_id) = workspace_with_page();

        workspace.start_undo_step_as(an_agent(), caret_at(page_id, 1, 0), EditKind::Other);
        workspace.edit_page(page_id, |page| page.replace_text(1, 0..0, "Hi"));

        assert_eq!(workspace.undo_actor(), Some(&an_agent()));
    }

    #[test]
    fn undo_and_redo_keep_the_actor_of_the_step() {
        let (mut workspace, page_id) = workspace_with_page();
        workspace.start_undo_step_as(an_agent(), caret_at(page_id, 1, 0), EditKind::Other);
        workspace.edit_page(page_id, |page| page.replace_text(1, 0..0, "Hi"));
        let caret = caret_at(page_id, 1, 2);

        workspace.undo(caret);
        assert_eq!(workspace.undo_actor(), None);
        workspace.redo(caret);
        assert_eq!(workspace.undo_actor(), Some(&an_agent()));
    }

    #[test]
    fn typing_by_two_actors_never_shares_a_step() {
        let (mut workspace, page_id) = workspace_with_page();
        workspace.start_undo_step(caret_at(page_id, 1, 0), EditKind::Typing);
        workspace.edit_page(page_id, |page| page.replace_text(1, 0..0, "a"));
        // Same block, same kind, the cursor moved on: for the same actor this
        // would join the step.
        workspace.start_undo_step_as(an_agent(), caret_at(page_id, 1, 1), EditKind::Typing);
        workspace.edit_page(page_id, |page| page.replace_text(1, 1..1, "b"));

        workspace.undo(caret_at(page_id, 1, 2));
        assert_eq!(block_text(&workspace, page_id), "a");
        assert_eq!(workspace.undo_actor(), Some(&Actor::User));
    }

    #[test]
    fn typing_by_the_same_agent_still_joins_its_step() {
        let (mut workspace, page_id) = workspace_with_page();
        workspace.start_undo_step_as(an_agent(), caret_at(page_id, 1, 0), EditKind::Typing);
        workspace.edit_page(page_id, |page| page.replace_text(1, 0..0, "a"));
        workspace.start_undo_step_as(an_agent(), caret_at(page_id, 1, 1), EditKind::Typing);
        workspace.edit_page(page_id, |page| page.replace_text(1, 1..1, "b"));

        workspace.undo(caret_at(page_id, 1, 2));
        assert_eq!(block_text(&workspace, page_id), "");
    }

    #[test]
    fn a_whiteboard_step_undoes_ink_and_elements_together_and_a_drag_at_once() {
        use crate::whiteboard::{
            CanvasOffset, CanvasPoint, CanvasRect, CanvasSize, ElementKind, Shape, ShapeForm,
            WhiteboardElement,
        };
        let mut workspace = Workspace::new();
        let board = workspace.create_whiteboard("Plan");
        let caret = PageCaret::on_whiteboard(board);
        assert!(!workspace.can_undo());

        workspace.start_whiteboard_undo_step(board);
        let shape = workspace
            .edit_whiteboard(board, |board| {
                let shape = board.add_element(WhiteboardElement::new(
                    ElementKind::Shape(Shape::new(ShapeForm::Rectangle)),
                    CanvasRect::new(CanvasPoint::new(0.0, 0.0), CanvasSize::new(100.0, 100.0)),
                ));
                board.add_stroke(crate::whiteboard::stroke_through(&[
                    (10.0, 50.0),
                    (90.0, 50.0),
                ]));
                shape
            })
            .unwrap();
        // A drag: one step, many moves.
        workspace.start_whiteboard_undo_step(board);
        for _ in 0..5 {
            workspace.edit_whiteboard(board, |board| {
                board.move_carrying_ink(&[shape], CanvasOffset::new(10.0, 0.0))
            });
        }
        let moved_board = workspace.whiteboard(board).unwrap().clone();
        assert_eq!(moved_board.element(shape).unwrap().frame.origin.x, 50.0);
        assert!(!workspace.can_redo());

        assert_eq!(workspace.undo(caret), Some(caret));
        let back = workspace.whiteboard(board).unwrap();
        assert_eq!(back.element(shape).unwrap().frame.origin.x, 0.0);
        let ink = back.strokes.iter().next().unwrap();
        assert_eq!(ink.bounds().centre().x, 50.0, "the ink came back with it");
        assert!(workspace.can_undo() && workspace.can_redo());

        workspace.undo(caret);
        let emptied = workspace.whiteboard(board).unwrap();
        assert!(emptied.elements.is_empty() && emptied.strokes.is_empty());
        assert!(!workspace.can_undo());

        workspace.redo(caret);
        workspace.redo(caret);
        assert_eq!(workspace.whiteboard(board).unwrap(), &moved_board);
        assert!(!workspace.can_redo());
    }
}
