//! Mentions of pages in the text (`@Page`, ADR 0013 step 3).
//!
//! A mention is an inline object (see `inline_objects`): one
//! [`INLINE_OBJECT_CHARACTER`] in a block's text, with a
//! `TextStyle::Mention` mark on it naming the page. The cursor, deleting,
//! Enter and merges treat it as one character, so a mention is never cut;
//! the app draws it as the page's current title, so renaming the page
//! renames every mention of it. Which pages a page mentions is kept in the
//! workspace's index ([`Page::mentioned_pages`]), for the backlinks.

use super::Page;
use crate::block::{BlockKind, TextStyle};
use crate::caret::Caret;
use crate::ids::{DocumentId, SceneId};

impl Page {
    /// Puts a mention of `page` at the cursor (the `@` menu), and returns
    /// the cursor right after it. Returns `None`, and changes nothing, in a
    /// block whose text can't have styles (the title, code).
    pub fn insert_mention(&mut self, caret: Caret, page: DocumentId) -> Option<Caret> {
        self.insert_inline_object(caret, TextStyle::Mention { page })
    }

    /// Puts a scene of a whiteboard at the cursor (`/scene`), and returns
    /// the cursor right after it. Returns `None`, and changes nothing, in a
    /// block whose text can't have styles (the title, code).
    pub fn insert_scene(
        &mut self,
        caret: Caret,
        whiteboard: DocumentId,
        scene: SceneId,
    ) -> Option<Caret> {
        self.insert_inline_object(caret, TextStyle::Scene { whiteboard, scene })
    }

    /// Removes every mention of the `deleted` pages from the text: the
    /// workspace calls it when pages are deleted for good. The text around
    /// each mention stays as it was. The previews of the deleted whiteboards
    /// go too.
    pub fn remove_mentions_of(&mut self, deleted: &[DocumentId]) {
        self.remove_embeds_of(deleted);
        for block_index in 0..self.blocks.len() {
            let removed: Vec<_> = self.blocks[block_index]
                .marks
                .iter()
                .filter(|mark| {
                    mark.style
                        .mentioned_page()
                        .is_some_and(|page| deleted.contains(&page))
                })
                .map(|mark| mark.range.clone())
                .collect();
            // From the end, so the ranges still to remove don't move.
            for range in removed.into_iter().rev() {
                self.replace_text(block_index, range, "");
            }
        }
    }

    /// Every page mentioned in this page, once each, in reading order: what
    /// the workspace keeps for the backlinks.
    pub fn mentioned_pages(&self) -> Vec<DocumentId> {
        let mut mentioned = Vec::new();
        for block in &self.blocks {
            // A whiteboard preview counts as a mention of its board.
            if let BlockKind::WhiteboardEmbed { whiteboard, .. } = block.kind
                && !mentioned.contains(&whiteboard)
            {
                mentioned.push(whiteboard);
            }
            for mark in &block.marks {
                if let Some(page) = mark.style.mentioned_page()
                    && !mentioned.contains(&page)
                {
                    mentioned.push(page);
                }
            }
        }
        mentioned
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::{Block, BlockKind, INLINE_OBJECT_CHARACTER, TextMark};

    fn page_with_text(text: &str) -> Page {
        Page::from_blocks(vec![
            Block::new(BlockKind::Title, "T"),
            Block::new(BlockKind::Paragraph, text),
        ])
    }

    fn mention(at: usize, page: DocumentId) -> TextMark {
        TextMark::new(
            at..at + INLINE_OBJECT_CHARACTER.len_utf8(),
            TextStyle::Mention { page },
        )
    }

    #[test]
    fn a_mention_is_one_character_with_its_mark() {
        let kyoto = DocumentId::new();
        let mut page = page_with_text("see  now");
        let caret = page.insert_mention(Caret::new(1, 4), kyoto).unwrap();
        assert_eq!(
            page.blocks[1].text,
            format!("see {INLINE_OBJECT_CHARACTER} now")
        );
        assert_eq!(page.blocks[1].marks, [mention(4, kyoto)]);
        assert_eq!(caret, Caret::new(1, 7));
        assert_eq!(page.mentioned_pages(), [kyoto]);
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn backspace_after_a_mention_deletes_all_of_it() {
        let kyoto = DocumentId::new();
        let mut page = page_with_text("ab");
        let caret = page.insert_mention(Caret::new(1, 1), kyoto).unwrap();
        let start = crate::text::previous_boundary(&page.blocks[1].text, caret.offset);
        page.replace_text(1, start..caret.offset, "");
        assert_eq!(page.blocks[1].text, "ab");
        assert!(page.blocks[1].marks.is_empty());
        assert!(page.mentioned_pages().is_empty());
    }

    #[test]
    fn a_scene_mentions_its_board_and_goes_with_it() {
        let (board, scene) = (DocumentId::new(), SceneId::new());
        let mut page = page_with_text("see ");
        page.insert_scene(Caret::new(1, 4), board, scene).unwrap();
        assert_eq!(
            page.blocks[1].marks[0].style,
            TextStyle::Scene {
                whiteboard: board,
                scene
            }
        );
        assert_eq!(page.mentioned_pages(), [board]);
        assert_eq!(page.validate(), Ok(()));
        page.remove_mentions_of(&[board]);
        assert_eq!(page.blocks[1].text, "see ");
    }

    #[test]
    fn typing_right_after_a_mention_is_plain_text() {
        let kyoto = DocumentId::new();
        let mut page = page_with_text("");
        let caret = page.insert_mention(Caret::new(1, 0), kyoto).unwrap();
        page.replace_text(1, caret.offset..caret.offset, "!");
        assert_eq!(page.blocks[1].marks, [mention(0, kyoto)]);
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn two_mentions_of_a_page_side_by_side_stay_two() {
        let kyoto = DocumentId::new();
        let mut page = page_with_text("");
        let caret = page.insert_mention(Caret::new(1, 0), kyoto).unwrap();
        page.insert_mention(caret, kyoto);
        assert_eq!(page.blocks[1].marks, [mention(0, kyoto), mention(3, kyoto)]);
        assert_eq!(page.mentioned_pages(), [kyoto], "listed once");
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn typed_or_pasted_mention_characters_are_removed() {
        let mut page = page_with_text("");
        page.replace_text(1, 0..0, &format!("a{INLINE_OBJECT_CHARACTER}b"));
        assert_eq!(page.blocks[1].text, "ab");
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn mentions_go_with_their_text_through_enter_and_merges() {
        let (kyoto, osaka) = (DocumentId::new(), DocumentId::new());
        let mut page = page_with_text("ab");
        let caret = page.insert_mention(Caret::new(1, 1), kyoto).unwrap();
        page.insert_mention(Caret::new(1, caret.offset + 1), osaka);
        // "a" Kyoto "b" Osaka: Enter after "b".
        page.split(Caret::new(1, caret.offset + 1));
        assert_eq!(page.blocks[1].marks, [mention(1, kyoto)]);
        assert_eq!(page.blocks[2].marks, [mention(0, osaka)]);
        assert_eq!(page.validate(), Ok(()));
        page.backspace_at_start(2);
        assert_eq!(page.mentioned_pages(), [kyoto, osaka]);
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn no_mention_in_a_title_or_code() {
        let mut page = Page::from_blocks(vec![
            Block::new(BlockKind::Title, "T"),
            Block::new(BlockKind::Code, "x"),
        ]);
        assert_eq!(
            page.insert_mention(Caret::new(0, 0), DocumentId::new()),
            None
        );
        assert_eq!(
            page.insert_mention(Caret::new(1, 0), DocumentId::new()),
            None
        );
    }

    #[test]
    fn a_mention_merged_into_the_title_is_dropped() {
        let mut page = page_with_text("ab");
        page.insert_mention(Caret::new(1, 1), DocumentId::new());
        page.delete_at_end(0);
        assert_eq!(page.blocks[0].text, "Tab");
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn a_mention_turned_into_code_is_dropped() {
        let mut page = page_with_text("ab");
        page.insert_mention(Caret::new(1, 1), DocumentId::new());
        let mut other = page.clone();
        page.turn_into(1, BlockKind::Code);
        assert_eq!(page.blocks[1].text, "ab");
        assert_eq!(page.validate(), Ok(()));
        let group = other.group_between(1, 1);
        other.turn_blocks_into(group, BlockKind::Code);
        assert_eq!(other.blocks[1].text, "ab");
        assert_eq!(other.validate(), Ok(()));
    }

    #[test]
    fn a_mention_turned_into_code_by_its_shortcut_is_dropped() {
        let mut page = page_with_text("``");
        page.insert_mention(Caret::new(1, 2), DocumentId::new());
        let caret = page.replace_text(1, 2..2, "`").unwrap();
        page.apply_markdown_shortcut(caret);
        assert_eq!(page.blocks[1].kind, BlockKind::Code);
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn mentions_of_deleted_pages_are_removed_and_the_others_stay() {
        let (kyoto, osaka) = (DocumentId::new(), DocumentId::new());
        let mut page = page_with_text("ab");
        let caret = page.insert_mention(Caret::new(1, 1), kyoto).unwrap();
        let caret = page.insert_mention(caret, osaka).unwrap();
        page.insert_mention(caret, kyoto);
        page.remove_mentions_of(&[kyoto]);
        assert_eq!(page.blocks[1].text, format!("a{INLINE_OBJECT_CHARACTER}b"));
        assert_eq!(page.blocks[1].marks, [mention(1, osaka)]);
        assert_eq!(page.validate(), Ok(()));
    }

    #[test]
    fn a_mention_character_without_its_mark_is_refused() {
        let mut page = page_with_text("");
        page.blocks[1].text = INLINE_OBJECT_CHARACTER.to_string();
        assert_eq!(
            page.validate(),
            Err(crate::page::InvariantError::InvalidStyles(1))
        );
    }
}
