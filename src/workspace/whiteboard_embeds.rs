//! Whiteboard previews in pages (`BlockKind::WhiteboardEmbed`, ADR 0078):
//! the workspace places them, checking that the board and its scene exist,
//! and changes their source and their frame.
//!
//! A preview is not the board's link: deleting the block never touches the
//! board. The board counts the page among its backlinks, because the
//! preview counts as a mention (`Page::mentioned_pages`).

use super::{DocumentKind, Workspace};
use crate::block::EmbedFrame;
use crate::ids::{BlockId, DocumentId, SceneId};

impl Workspace {
    /// Whether `scene` (or the whole board, for `None`) of `whiteboard` can
    /// be shown: the document is a whiteboard out of the Bin, and has the
    /// scene.
    pub fn can_embed(&self, whiteboard: DocumentId, scene: Option<SceneId>) -> bool {
        let Some(info) = self.info(whiteboard) else {
            return false;
        };
        info.kind == DocumentKind::Whiteboard
            && !self.is_in_trash(whiteboard)
            && scene.is_none_or(|wanted| info.scenes.iter().any(|known| known.id == wanted))
    }

    /// Puts a preview of `whiteboard` (framing `scene`, or the whole board
    /// for `None`) in the page `page_id` at `block_index`, and returns the
    /// index where it landed: an empty paragraph there is replaced, any
    /// other block is kept and the preview goes right below it.
    ///
    /// Returns `None`, and changes nothing, if the workspace is read-only,
    /// if `page_id` isn't a page, or if [`can_embed`](Self::can_embed) says
    /// no.
    ///
    /// # Panics
    ///
    /// If `block_index` is past the last block of the page.
    ///
    /// ```
    /// use atelier_core::Workspace;
    ///
    /// let mut workspace = Workspace::new();
    /// let notes = workspace.create_page("Notes");
    /// let sketch = workspace.create_whiteboard("Sketch");
    /// assert_eq!(workspace.place_whiteboard_embed(notes, 1, sketch, None), Some(1));
    /// assert_eq!(workspace.backlinks(sketch), [notes]);
    /// ```
    pub fn place_whiteboard_embed(
        &mut self,
        page_id: DocumentId,
        block_index: usize,
        whiteboard: DocumentId,
        scene: Option<SceneId>,
    ) -> Option<usize> {
        if self.is_read_only()
            || self.kind_of(page_id)? != DocumentKind::Page
            || !self.can_embed(whiteboard, scene)
        {
            return None;
        }
        self.edit_page(page_id, |page| {
            page.place_whiteboard_embed(block_index, whiteboard, scene)
        })
    }

    /// Makes the preview `block_id` of `page_id` show another whiteboard,
    /// or another scene of it, keeping its frame. `false`, and nothing
    /// changes, if the block isn't a preview or if
    /// [`can_embed`](Self::can_embed) says no.
    pub fn change_embed_source(
        &mut self,
        page_id: DocumentId,
        block_id: BlockId,
        whiteboard: DocumentId,
        scene: Option<SceneId>,
    ) -> bool {
        if !self.can_embed(whiteboard, scene) {
            return false;
        }
        self.edit_page(page_id, |page| {
            page.change_embed_source(block_id, whiteboard, scene)
        })
        .unwrap_or(false)
    }

    /// Gives the preview `block_id` of `page_id` a new frame, brought
    /// inside the limits. `false` if the block isn't a preview.
    pub fn set_embed_frame(
        &mut self,
        page_id: DocumentId,
        block_id: BlockId,
        frame: EmbedFrame,
    ) -> bool {
        self.edit_page(page_id, |page| page.set_embed_frame(block_id, frame))
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::{BlockKind, EmbedAlign};
    use crate::caret::Caret;
    use crate::whiteboard::CanvasPoint;
    use crate::workspace::{EditKind, PageCaret, PagePlace};

    /// A page "Notes", and a whiteboard "Sketch" with one scene.
    fn notes_and_a_sketch_with_a_scene() -> (Workspace, DocumentId, DocumentId, SceneId) {
        let mut workspace = Workspace::new();
        let notes = workspace.create_page("Notes");
        let sketch = workspace.create_whiteboard("Sketch");
        workspace
            .create_on_whiteboard(sketch, DocumentKind::Page, "Kyoto", CanvasPoint::default())
            .unwrap();
        let scene = workspace
            .edit_whiteboard(sketch, |board| {
                let card = board.elements[0].id;
                board.create_scene(&[card])
            })
            .flatten()
            .unwrap();
        (workspace, notes, sketch, scene)
    }

    fn embed_blocks(workspace: &Workspace, page: DocumentId) -> Vec<BlockKind> {
        workspace
            .page(page)
            .unwrap()
            .blocks
            .iter()
            .map(|block| block.kind)
            .filter(|kind| matches!(kind, BlockKind::WhiteboardEmbed { .. }))
            .collect()
    }

    #[test]
    fn a_page_shows_a_scene_of_a_board_and_the_board_lists_it_as_a_backlink() {
        let (mut workspace, notes, sketch, scene) = notes_and_a_sketch_with_a_scene();
        assert_eq!(
            workspace.place_whiteboard_embed(notes, 1, sketch, Some(scene)),
            Some(1)
        );
        assert_eq!(workspace.backlinks(sketch), [notes]);
        assert_eq!(workspace.info(notes).unwrap().mentions, [sketch]);
        assert_eq!(embed_blocks(&workspace, notes).len(), 1);
    }

    #[test]
    fn only_a_whiteboard_with_that_scene_can_be_shown() {
        let (mut workspace, notes, sketch, scene) = notes_and_a_sketch_with_a_scene();
        let other_page = workspace.create_page("Other");
        assert!(workspace.can_embed(sketch, None));
        assert!(workspace.can_embed(sketch, Some(scene)));
        assert!(!workspace.can_embed(sketch, Some(SceneId::new())));
        assert!(!workspace.can_embed(other_page, None));
        assert!(!workspace.can_embed(DocumentId::new(), None));
        assert_eq!(
            workspace.place_whiteboard_embed(notes, 1, other_page, None),
            None
        );
        assert!(embed_blocks(&workspace, notes).is_empty());
    }

    #[test]
    fn a_board_in_the_bin_cannot_be_shown() {
        let (mut workspace, notes, sketch, _) = notes_and_a_sketch_with_a_scene();
        workspace.move_to_trash(sketch).unwrap();
        assert_eq!(
            workspace.place_whiteboard_embed(notes, 1, sketch, None),
            None
        );
    }

    #[test]
    fn a_preview_goes_only_in_a_page() {
        let (mut workspace, _, sketch, _) = notes_and_a_sketch_with_a_scene();
        let other_board = workspace.create_whiteboard("Other");
        assert_eq!(
            workspace.place_whiteboard_embed(other_board, 0, sketch, None),
            None
        );
    }

    #[test]
    fn changing_the_source_keeps_the_frame_and_refuses_a_missing_scene() {
        let (mut workspace, notes, sketch, scene) = notes_and_a_sketch_with_a_scene();
        let plan = workspace.create_whiteboard("Plan");
        workspace.place_whiteboard_embed(notes, 1, sketch, None);
        let block_id = workspace.page(notes).unwrap().blocks[1].id;
        let frame = EmbedFrame {
            align: EmbedAlign::Right,
            width: 300,
            height: 200,
        };
        assert!(workspace.set_embed_frame(notes, block_id, frame));
        assert!(!workspace.change_embed_source(notes, block_id, sketch, Some(SceneId::new())));
        assert!(workspace.change_embed_source(notes, block_id, plan, None));
        assert!(workspace.change_embed_source(notes, block_id, sketch, Some(scene)));
        assert_eq!(
            embed_blocks(&workspace, notes),
            [BlockKind::WhiteboardEmbed {
                whiteboard: sketch,
                scene: Some(scene),
                frame
            }]
        );
        assert!(workspace.backlinks(plan).is_empty());
    }

    #[test]
    fn deleting_a_board_for_good_removes_its_previews_and_undo_brings_them_back() {
        let (mut workspace, notes, sketch, _) = notes_and_a_sketch_with_a_scene();
        workspace.place_whiteboard_embed(notes, 1, sketch, None);
        let caret = PageCaret {
            page: notes,
            caret: Caret::new(1, 0),
        };
        workspace.start_undo_step(caret, EditKind::Other);
        workspace.delete_page(sketch).unwrap();
        assert!(embed_blocks(&workspace, notes).is_empty());
        assert!(workspace.undo(caret).is_some());
        assert_eq!(embed_blocks(&workspace, notes).len(), 1);
    }

    #[test]
    fn a_page_copied_with_its_board_shows_the_copy() {
        let mut workspace = Workspace::new();
        let trip = workspace.create_page("Trip");
        let board = workspace.create_whiteboard("Map");
        assert!(workspace.move_page(board, PagePlace::Inside(trip)));
        workspace.place_whiteboard_embed(trip, 1, board, None);
        let copy = workspace.copy_page(trip, PagePlace::After(trip)).unwrap();
        let copied_board = workspace.info(copy).unwrap().children[0];
        assert_ne!(copied_board, board);
        assert_eq!(workspace.info(copy).unwrap().mentions, [copied_board]);
    }
}
