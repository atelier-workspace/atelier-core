//! Property-based tests for the page model.
//!
//! A unit test checks one example chosen by hand. A **property test** states a
//! rule that must hold for *every* input, and lets `proptest` generate
//! hundreds of random inputs to try to break it. When it finds a failing
//! input, it *shrinks* it: it simplifies the input step by step until it finds
//! the smallest one that still fails, and prints it. That minimal example is
//! usually enough to understand the bug.
//!
//! When a property finds a bug, we fix it and also add the minimal failing
//! case as a named unit test in `src/lib.rs` (for example
//! `replace_text_refuses_dividers`), so that this exact bug is checked forever
//! with a readable name.
//!
//! The number of random cases per property defaults to 256. For a deeper
//! search, run: `PROPTEST_CASES=10000 cargo test --release`.
//!
//! This file lives in `tests/`, so it is an *integration test*: it only sees
//! the public API of `atelier_core`, exactly like the app.

use atelier_core::{
    BlockKind, Caret, Page, next_boundary, next_word_end, previous_boundary, previous_word_start,
};
use proptest::prelude::*;
use proptest::sample::Index;

// --- Generators -------------------------------------------------------------
//
// A *strategy* describes how to generate random values of a type. proptest
// composes small strategies into bigger ones: `prop_oneof!` picks one of
// several, `prop_map` transforms a generated value, `vec(…)` builds lists.

/// Short random text that mixes plain letters, accents, emoji (a thumbs-up and
/// a skin-tone modifier, which form one grapheme together), spaces, line
/// breaks, and the characters used by Markdown shortcuts and the `/` menu.
/// A string literal used as a strategy is a regular expression.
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
        Just(BlockKind::Bulleted),
        Just(BlockKind::Numbered),
        any::<bool>().prop_map(|checked| BlockKind::Todo { checked }),
        Just(BlockKind::Quote),
        Just(BlockKind::Divider),
    ]
}

/// A random but *valid* page: a title, then up to 8 blocks of any type except
/// `Title`. Line breaks are removed and dividers are empty, so the page
/// respects every invariant before we start editing it.
fn page() -> impl Strategy<Value = Page> {
    let content_kind = any_kind().prop_filter("only one title", |k| *k != BlockKind::Title);
    (text(), prop::collection::vec((content_kind, text()), 0..8)).prop_map(|(title, blocks)| {
        let mut page = Page::new(title.replace('\n', " "));
        page.blocks.pop();
        for (kind, text) in blocks {
            let text = if kind.has_text() {
                text.replace('\n', " ")
            } else {
                String::new()
            };
            page.blocks.push(atelier_core::Block::new(kind, text));
        }
        page
    })
}

/// One editing action, as the editor would perform it.
#[derive(Clone, Debug)]
enum Op {
    /// Type (or paste) text at the cursor, then check Markdown shortcuts if
    /// it was a space, like the editor does.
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

/// An action plus where it happens. `Index` is a random position that
/// proptest lets us map onto any list size, so the same step works whatever
/// the page looks like at that moment.
#[derive(Clone, Debug)]
struct Step {
    op: Op,
    block: Index,
    offset: Index,
    other_offset: Index,
}

fn step() -> impl Strategy<Value = Step> {
    (op(), any::<Index>(), any::<Index>(), any::<Index>()).prop_map(
        |(op, block, offset, other_offset)| Step {
            op,
            block,
            offset,
            other_offset,
        },
    )
}

// --- Helpers ----------------------------------------------------------------

/// Every valid cursor offset in `text`: the start of each character, plus the
/// end of the text.
fn boundaries(text: &str) -> Vec<usize> {
    text.char_indices()
        .map(|(i, _)| i)
        .chain([text.len()])
        .collect()
}

/// Picks a cursor position in a block that can hold text, as the editor
/// would. Every page has at least its title, so there is always one.
fn pick_caret(page: &Page, block: Index, offset: Index) -> Caret {
    let text_blocks: Vec<usize> = (0..page.blocks.len())
        .filter(|&i| page.blocks[i].kind.has_text())
        .collect();
    let block = *block.get(&text_blocks);
    let offset = *offset.get(&boundaries(&page.blocks[block].text));
    Caret::new(block, offset)
}

/// Applies one step to the page. Returns the cursor position reported by the
/// model, when the operation returns one.
fn apply(page: &mut Page, step: &Step) -> Option<Caret> {
    let at = pick_caret(page, step.block, step.offset);
    let text = &page.blocks[at.block].text;
    match &step.op {
        Op::Type(s) => {
            let caret = page.replace_text(at.block, at.offset..at.offset, s)?;
            if s == " " {
                return page.apply_markdown_shortcut(caret).or(Some(caret));
            }
            Some(caret)
        }
        Op::ReplaceSelection(s) => {
            let other = *step.other_offset.get(&boundaries(text));
            let range = at.offset.min(other)..at.offset.max(other);
            page.replace_text(at.block, range, s)
        }
        Op::Backspace if at.offset == 0 => page.backspace_at_start(at.block),
        Op::Backspace => {
            let start = previous_boundary(text, at.offset);
            page.replace_text(at.block, start..at.offset, "")
        }
        Op::Delete if at.offset == text.len() => page.delete_at_end(at.block),
        Op::Delete => {
            let end = next_boundary(text, at.offset);
            page.replace_text(at.block, at.offset..end, "")
        }
        Op::Enter => Some(page.split(at)),
        Op::TurnInto(kind) => page.turn_into(at.block, *kind),
        Op::InsertAfter(kind) => page.insert_block_after(at.block, *kind),
        Op::ToggleTodo => {
            page.toggle_todo(at.block);
            None
        }
        Op::TypeAnywhere(s) => {
            let block = step.block.index(page.blocks.len());
            page.replace_text(block, 0..0, s)
        }
    }
}

/// All the text of a page, concatenated: used to check that an operation
/// neither loses nor invents text.
fn all_text(page: &Page) -> String {
    page.blocks.iter().map(|b| b.text.as_str()).collect()
}

// --- Properties -------------------------------------------------------------
//
// `proptest!` turns each function into a test that runs 256 times with fresh
// random inputs. `prop_assert!` is like `assert!`, but lets proptest shrink
// the failing input before reporting it.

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
        let at = pick_caret(&page, block, offset);
        let before = all_text(&page);
        page.split(at);
        prop_assert_eq!(all_text(&page), before);
    }

    /// Enter then Backspace in a paragraph is a perfect round trip: same
    /// blocks, same text, cursor back where it was.
    #[test]
    fn split_then_backspace_restores_a_paragraph(text in "[abé👍🏽 ]{0,12}", offset in any::<Index>()) {
        let mut page = Page::new("T");
        page.blocks[1].text = text.clone();
        let offset = *offset.get(&boundaries(&text));

        let new_caret = page.split(Caret::new(1, offset));
        let back = page.backspace_at_start(new_caret.block);

        prop_assert_eq!(page.blocks.len(), 2);
        prop_assert_eq!(&page.blocks[1].text, &text);
        prop_assert_eq!(back, Some(Caret::new(1, offset)));
    }

    /// `replace_text` does exactly what it says: before + inserted + after,
    /// with line breaks turned into spaces, and the cursor after the insert.
    #[test]
    fn replace_text_splices_and_flattens(
        original in "[abé👍🏽 ]{0,12}",
        inserted in text(),
        a in any::<Index>(),
        b in any::<Index>(),
    ) {
        let mut page = Page::new("T");
        page.blocks[1].text = original.clone();
        let bounds = boundaries(&original);
        let (a, b) = (*a.get(&bounds), *b.get(&bounds));
        let range = a.min(b)..a.max(b);

        let caret = page.replace_text(1, range.clone(), &inserted);

        let clean = inserted.replace(['\n', '\r'], " ");
        let expected = format!("{}{}{}", &original[..range.start], clean, &original[range.end..]);
        prop_assert_eq!(&page.blocks[1].text, &expected);
        prop_assert_eq!(caret, Some(Caret::new(1, range.start + clean.len())));
    }

    /// The navigation helpers always move in the right direction and always
    /// land on a character boundary, so slicing the text there is safe.
    #[test]
    fn navigation_moves_to_char_boundaries(s in "[abé👍🏽 .,]{0,16}", offset in any::<Index>()) {
        let o = *offset.get(&boundaries(&s));

        let prev = previous_boundary(&s, o);
        let next = next_boundary(&s, o);
        let word_start = previous_word_start(&s, o);
        let word_end = next_word_end(&s, o);

        for p in [prev, next, word_start, word_end] {
            prop_assert!(s.is_char_boundary(p), "{p} is not a boundary of {s:?}");
        }
        prop_assert!(prev < o || o == 0);
        prop_assert!(next > o || o == s.len());
        prop_assert!(word_start <= o);
        prop_assert!(word_end >= o);
    }

    /// Numbering starts at 1 and counts up through consecutive numbered items.
    #[test]
    fn list_numbers_count_consecutive_items(page in page()) {
        for i in 1..page.blocks.len() {
            let n = page.list_number(i);
            let previous_is_numbered = page.blocks[i - 1].kind == BlockKind::Numbered;
            if previous_is_numbered {
                prop_assert_eq!(n, page.list_number(i - 1) + 1);
            } else {
                prop_assert_eq!(n, 1);
            }
        }
    }
}
