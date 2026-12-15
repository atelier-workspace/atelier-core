//! Whiteboard previews inside a page (`BlockKind::WhiteboardEmbed`,
//! ADR 0078): placing one, and changing its source or its frame.
//!
//! Only the workspace calls these, as it checks that the whiteboard and
//! its scene exist before a block points to them.

use super::Page;
use crate::block::{BlockKind, EmbedFrame};
use crate::ids::{BlockId, DocumentId, SceneId};

impl Page {
    /// Puts a whiteboard preview at `block_index` and returns where it
    /// landed: an empty paragraph there is replaced, any other block is
    /// kept and the preview goes right below it (like `/page`). It starts
    /// with the default frame.
    ///
    /// # Panics
    ///
    /// If `block_index` is past the last block.
    pub(crate) fn place_whiteboard_embed(
        &mut self,
        block_index: usize,
        whiteboard: DocumentId,
        scene: Option<SceneId>,
    ) -> usize {
        self.place_block(
            block_index,
            BlockKind::WhiteboardEmbed {
                whiteboard,
                scene,
                frame: EmbedFrame::default(),
            },
        )
    }

    /// Makes the preview `block_id` show another whiteboard, or another
    /// scene of it, keeping its frame. `false` if the block isn't a
    /// whiteboard preview.
    pub(crate) fn change_embed_source(
        &mut self,
        block_id: BlockId,
        new_whiteboard: DocumentId,
        new_scene: Option<SceneId>,
    ) -> bool {
        self.edit_embed(block_id, |whiteboard, scene, _| {
            *whiteboard = new_whiteboard;
            *scene = new_scene;
        })
    }

    /// Gives the preview `block_id` a new frame, brought inside the limits
    /// ([`EmbedFrame::clamped`]). `false` if the block isn't a whiteboard
    /// preview.
    pub(crate) fn set_embed_frame(&mut self, block_id: BlockId, new_frame: EmbedFrame) -> bool {
        self.edit_embed(block_id, |_, _, frame| *frame = new_frame.clamped())
    }

    /// Runs `edit` on the fields of the whiteboard preview `block_id`.
    fn edit_embed(
        &mut self,
        block_id: BlockId,
        edit: impl FnOnce(&mut DocumentId, &mut Option<SceneId>, &mut EmbedFrame),
    ) -> bool {
        let Some(block) = self.blocks.iter_mut().find(|block| block.id == block_id) else {
            return false;
        };
        let BlockKind::WhiteboardEmbed {
            whiteboard,
            scene,
            frame,
        } = &mut block.kind
        else {
            return false;
        };
        edit(whiteboard, scene, frame);
        true
    }

    /// Removes every whiteboard preview of the `deleted` documents: the
    /// workspace calls it when documents are deleted for good, as a
    /// preview of nothing has nothing to show.
    pub(crate) fn remove_embeds_of(&mut self, deleted: &[DocumentId]) {
        // Children follow their block's depth rules, so a removed block
        // must not leave a deeper block under one that can't hold it: a
        // preview has no children, and its own depth stays valid.
        self.blocks.retain(|block| {
            !matches!(
                block.kind,
                BlockKind::WhiteboardEmbed { whiteboard, .. } if deleted.contains(&whiteboard)
            )
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::{Block, EmbedAlign};

    fn page_with_an_empty_paragraph() -> Page {
        Page::from_blocks(vec![
            Block::new(BlockKind::Title, "Notes"),
            Block::new(BlockKind::Paragraph, ""),
        ])
    }

    fn embed_of(board: DocumentId, scene: Option<SceneId>) -> BlockKind {
        BlockKind::WhiteboardEmbed {
            whiteboard: board,
            scene,
            frame: EmbedFrame::default(),
        }
    }

    #[test]
    fn a_preview_replaces_an_empty_paragraph() {
        let board = DocumentId::new();
        let mut page = page_with_an_empty_paragraph();
        assert_eq!(page.place_whiteboard_embed(1, board, None), 1);
        assert_eq!(page.blocks.len(), 2);
        assert_eq!(page.blocks[1].kind, embed_of(board, None));
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn a_preview_goes_below_a_block_with_text() {
        let board = DocumentId::new();
        let scene = SceneId::new();
        let mut page = Page::from_blocks(vec![
            Block::new(BlockKind::Title, "Notes"),
            Block::new(BlockKind::Paragraph, "Sketch"),
        ]);
        assert_eq!(page.place_whiteboard_embed(1, board, Some(scene)), 2);
        assert_eq!(page.blocks[1].text, "Sketch");
        assert_eq!(page.blocks[2].kind, embed_of(board, Some(scene)));
        assert!(!page.blocks[2].kind.has_text());
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn previews_count_as_one_mention_of_their_board_and_one_of_each_other() {
        let (board, other) = (DocumentId::new(), DocumentId::new());
        let mut page = page_with_an_empty_paragraph();
        let first = page.place_whiteboard_embed(1, board, None);
        let second = page.place_whiteboard_embed(first, board, Some(SceneId::new()));
        page.place_whiteboard_embed(second, other, None);
        assert_eq!(page.mentioned_pages(), [board, other]);
    }

    #[test]
    fn changing_the_source_keeps_the_frame() {
        let (first, second) = (DocumentId::new(), DocumentId::new());
        let scene = SceneId::new();
        let mut page = page_with_an_empty_paragraph();
        page.place_whiteboard_embed(1, first, None);
        let block_id = page.blocks[1].id;
        let frame = EmbedFrame {
            align: EmbedAlign::Centre,
            width: 400,
            height: 250,
        };
        assert!(page.set_embed_frame(block_id, frame));
        assert!(page.change_embed_source(block_id, second, Some(scene)));
        assert_eq!(
            page.blocks[1].kind,
            BlockKind::WhiteboardEmbed {
                whiteboard: second,
                scene: Some(scene),
                frame
            }
        );
    }

    #[test]
    fn a_frame_is_brought_inside_the_limits() {
        let mut page = page_with_an_empty_paragraph();
        page.place_whiteboard_embed(1, DocumentId::new(), None);
        let block_id = page.blocks[1].id;
        let tiny = EmbedFrame {
            align: EmbedAlign::Left,
            width: 1,
            height: 1,
        };
        assert!(page.set_embed_frame(block_id, tiny));
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn only_a_preview_can_change_its_source_or_frame() {
        let mut page = page_with_an_empty_paragraph();
        let paragraph = page.blocks[1].id;
        assert!(!page.change_embed_source(paragraph, DocumentId::new(), None));
        assert!(!page.set_embed_frame(paragraph, EmbedFrame::default()));
        assert!(!page.set_embed_frame(BlockId::new(), EmbedFrame::default()));
    }

    #[test]
    fn previews_of_deleted_boards_go_and_the_others_stay() {
        let (gone, kept) = (DocumentId::new(), DocumentId::new());
        let mut page = page_with_an_empty_paragraph();
        let first = page.place_whiteboard_embed(1, gone, None);
        let second = page.place_whiteboard_embed(first, kept, None);
        assert_eq!((first, second), (1, 2));
        page.remove_embeds_of(&[gone]);
        assert_eq!(page.blocks.len(), 2);
        assert_eq!(page.blocks[1].kind, embed_of(kept, None));
        assert_eq!(page.validate(), Ok(()));
    }
}
