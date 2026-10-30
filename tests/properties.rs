//! Property-based tests for the page model: rules that must hold for any page
//! and any sequence of edits, checked on random inputs (see the "How we test"
//! page `guide/testing.md` in the docs repository).
//!
//! When a property finds a bug, the minimal failing case also becomes a named
//! unit test next to the fixed code (for example
//! `replace_text_refuses_dividers` in `src/page/editing.rs`).
//!
//! For a deeper search: `PROPTEST_CASES=10000 cargo test --release --test properties`.

use atelier_core::{
    Block, BlockKind, Caret, Page, next_boundary, next_word_end, previous_boundary,
    previous_word_start,
};
use proptest::prelude::*;
use proptest::sample::Index;

// --- Generators -------------------------------------------------------------

/// Short random text that mixes plain letters, accents, emoji (a thumbs-up and
/// a skin-tone modifier, which form one grapheme together), spaces, line
/// breaks, and the characters used by Markdown shortcuts and the `/` menu.
fn text() -> impl Strategy<Value = String> {
    "[abé👍🏽 \n#*\\-\\[\\]x>/1.]{0,12}"
}

/// Any block type, including `Title`: some properties check that the model
/// refuses to create a second title.
fn any_kind() -> impl Strategy<Value = BlockKind> {
    prop_oneof![
        Just(BlockKind::Title),
        Just(BlockKind::Paragraph),
        Just(BlockKind::Heading1),
        Just(BlockKind::Heading2),
        Just(BlockKind::Heading3),
        Just(BlockKind::Heading4),
        Just(BlockKind::Bulleted),
        Just(BlockKind::Numbered),
        any::<bool>().prop_map(|checked| BlockKind::Todo { checked }),
        Just(BlockKind::Toggle),
        Just(BlockKind::Quote),
        Just(BlockKind::Callout),
        Just(BlockKind::Divider),
    ]
}

/// A random but *valid* page: a title, then up to 8 blocks of any type except
/// `Title`. Line breaks are removed and dividers are empty, so the page
/// respects every invariant before we start editing it.
fn page() -> impl Strategy<Value = Page> {
    let content_kind = any_kind().prop_filter("only one title", |kind| *kind != BlockKind::Title);
    (text(), prop::collection::vec((content_kind, text()), 0..8)).prop_map(|(title, blocks)| {
        let mut page = Page::new(title.replace('\n', " "));
        page.blocks.pop();
        for (kind, text) in blocks {
            let text = if kind.has_text() {
                text.replace('\n', " ")
            } else {
                String::new()
            };
            page.blocks.push(Block::new(kind, text));
        }
        page
    })
}

/// One editing action, as the editor would perform it.
#[derive(Clone, Debug)]
enum Op {
    /// Type (or paste) text at the cursor, then check Markdown shortcuts,
    /// like the editor does.
    Type(String),
    /// Replace a range of text (typing over a selection).
    ReplaceSelection(String),
    /// Backspace at the cursor (one grapheme, or the block-start behavior).
    Backspace,
    /// Delete at the cursor (one grapheme, or merge the next block).
    Delete,
    Enter,
    TurnInto(BlockKind),
    InsertAfter(BlockKind),
    ToggleTodo,
    /// Type at the start of *any* block, dividers included. The editor never
    /// does this, but the core must not break if another app does.
    TypeAnywhere(String),
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        3 => text().prop_map(Op::Type),
        1 => text().prop_map(Op::ReplaceSelection),
        2 => Just(Op::Backspace),
        1 => Just(Op::Delete),
        2 => Just(Op::Enter),
        1 => any_kind().prop_map(Op::TurnInto),
        1 => any_kind().prop_map(Op::InsertAfter),
        1 => Just(Op::ToggleTodo),
        1 => text().prop_map(Op::TypeAnywhere),
    ]
}

/// An action plus where it happens. The positions are random indexes mapped
/// onto the page as it is at that moment, so a step stays valid whatever the
/// previous steps did.
#[derive(Clone, Debug)]
struct Step {
    op: Op,
    block: Index,
    offset: Index,
    selection_end: Index,
}

fn step() -> impl Strategy<Value = Step> {
    (op(), any::<Index>(), any::<Index>(), any::<Index>()).prop_map(
        |(op, block, offset, selection_end)| Step {
            op,
            block,
            offset,
            selection_end,
        },
    )
}

// --- Helpers ----------------------------------------------------------------

/// Every valid cursor offset in `text`: the start of each character, plus the
/// end of the text.
fn boundaries(text: &str) -> Vec<usize> {
    text.char_indices()
        .map(|(index, _)| index)
        .chain([text.len()])
        .collect()
}

/// Picks a cursor position in a block that can hold text, as the editor
/// would. Every page has at least its title, so there is always one.
fn pick_caret(page: &Page, block: Index, offset: Index) -> Caret {
    let text_blocks: Vec<usize> = (0..page.blocks.len())
        .filter(|&index| page.blocks[index].kind.has_text())
        .collect();
    let block_index = *block.get(&text_blocks);
    let offset = *offset.get(&boundaries(&page.blocks[block_index].text));
    Caret::new(block_index, offset)
}

/// Applies one step to the page. Returns the cursor position reported by the
/// model, when the operation returns one.
fn apply(page: &mut Page, step: &Step) -> Option<Caret> {
    let caret = pick_caret(page, step.block, step.offset);
    let text = &page.blocks[caret.block].text;
    match &step.op {
        Op::Type(typed) => {
            let after_typing = page.replace_text(caret.block, caret.offset..caret.offset, typed)?;
            Some(
                page.apply_markdown_shortcut(after_typing)
                    .unwrap_or(after_typing),
            )
        }
        Op::ReplaceSelection(typed) => {
            let selection_end = *step.selection_end.get(&boundaries(text));
            let range = caret.offset.min(selection_end)..caret.offset.max(selection_end);
            page.replace_text(caret.block, range, typed)
        }
        Op::Backspace if caret.offset == 0 => page.backspace_at_start(caret.block),
        Op::Backspace => {
            let start = previous_boundary(text, caret.offset);
            page.replace_text(caret.block, start..caret.offset, "")
        }
        Op::Delete if caret.offset == text.len() => page.delete_at_end(caret.block),
        Op::Delete => {
            let end = next_boundary(text, caret.offset);
            page.replace_text(caret.block, caret.offset..end, "")
        }
        Op::Enter => Some(page.split(caret)),
        Op::TurnInto(kind) => page.turn_into(caret.block, *kind),
        Op::InsertAfter(kind) => page.insert_block_after(caret.block, *kind),
        Op::ToggleTodo => {
            page.toggle_todo(caret.block);
            None
        }
        Op::TypeAnywhere(typed) => {
            let any_block_index = step.block.index(page.blocks.len());
            page.replace_text(any_block_index, 0..0, typed)
        }
    }
}

/// All the text of a page, concatenated: used to check that an operation
/// neither loses nor invents text.
fn all_text(page: &Page) -> String {
    page.blocks
        .iter()
        .map(|block| block.text.as_str())
        .collect()
}

// --- Properties -------------------------------------------------------------

proptest! {
    /// The core property: whatever the user does, the page stays valid and
    /// the cursor position returned by the model is usable.
    #[test]
    fn any_edit_sequence_keeps_the_page_valid(
        mut page in page(),
        steps in prop::collection::vec(step(), 0..30),
    ) {
        for step in &steps {
            let caret = apply(&mut page, step);
            prop_assert_eq!(page.validate(), Ok(()), "after {:?}", step.op);
            if let Some(caret) = caret {
                prop_assert!(
                    page.is_valid_caret(caret),
                    "invalid caret {:?} after {:?}", caret, step.op
                );
            }
        }
    }

    /// Enter never loses or duplicates text: the text of all blocks, read in
    /// order, is the same before and after a split.
    #[test]
    fn split_preserves_all_text(mut page in page(), block in any::<Index>(), offset in any::<Index>()) {
        let caret = pick_caret(&page, block, offset);
        let text_before = all_text(&page);
        page.split(caret);
        prop_assert_eq!(all_text(&page), text_before);
    }

    /// Enter then Backspace in a paragraph is a perfect round trip: same
    /// blocks, same text, cursor back where it was.
    #[test]
    fn split_then_backspace_restores_a_paragraph(text in "[abé👍🏽 ]{0,12}", offset in any::<Index>()) {
        let mut page = Page::new("T");
        page.blocks[1].text = text.clone();
        let offset = *offset.get(&boundaries(&text));

        let caret_after_enter = page.split(Caret::new(1, offset));
        let caret_after_backspace = page.backspace_at_start(caret_after_enter.block);

        prop_assert_eq!(page.blocks.len(), 2);
        prop_assert_eq!(&page.blocks[1].text, &text);
        prop_assert_eq!(caret_after_backspace, Some(Caret::new(1, offset)));
    }

    /// `replace_text` does exactly what it says: before + inserted + after,
    /// with line breaks turned into spaces, and the cursor after the insert.
    #[test]
    fn replace_text_splices_and_flattens(
        original in "[abé👍🏽 ]{0,12}",
        inserted in text(),
        selection_start in any::<Index>(),
        selection_end in any::<Index>(),
    ) {
        let mut page = Page::new("T");
        page.blocks[1].text = original.clone();
        let original_boundaries = boundaries(&original);
        let start = *selection_start.get(&original_boundaries);
        let end = *selection_end.get(&original_boundaries);
        let range = start.min(end)..start.max(end);

        let caret = page.replace_text(1, range.clone(), &inserted);

        let single_line = inserted.replace(['\n', '\r'], " ");
        let expected = format!("{}{}{}", &original[..range.start], single_line, &original[range.end..]);
        prop_assert_eq!(&page.blocks[1].text, &expected);
        prop_assert_eq!(caret, Some(Caret::new(1, range.start + single_line.len())));
    }

    /// The navigation helpers always move in the right direction and always
    /// land on a character boundary, so slicing the text there is safe.
    #[test]
    fn navigation_moves_to_char_boundaries(text in "[abé👍🏽 .,]{0,16}", offset in any::<Index>()) {
        let offset = *offset.get(&boundaries(&text));

        let previous = previous_boundary(&text, offset);
        let next = next_boundary(&text, offset);
        let word_start = previous_word_start(&text, offset);
        let word_end = next_word_end(&text, offset);

        for position in [previous, next, word_start, word_end] {
            prop_assert!(text.is_char_boundary(position), "{position} is not a boundary of {text:?}");
        }
        prop_assert!(previous < offset || offset == 0);
        prop_assert!(next > offset || offset == text.len());
        prop_assert!(word_start <= offset);
        prop_assert!(word_end >= offset);
    }

    /// Numbering starts at 1 and counts up through consecutive numbered items.
    #[test]
    fn list_numbers_count_consecutive_items(page in page()) {
        for index in 1..page.blocks.len() {
            let number = page.list_number(index);
            let previous_is_numbered = page.blocks[index - 1].kind == BlockKind::Numbered;
            if previous_is_numbered {
                prop_assert_eq!(number, page.list_number(index - 1) + 1);
            } else {
                prop_assert_eq!(number, 1);
            }
        }
    }
}
