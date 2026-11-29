//! Integration tests: realistic editing sessions, played through the public
//! API exactly as the desktop app does.
//!
//! Unit tests (next to the code, in `src/`) check one operation at a time. These tests
//! chain many operations together, the way a person writes: one character at
//! a time, with Enter and Backspace. They catch problems that only appear when
//! operations are combined.
//!
//! Each test reads like a story: "type this, press that, the page should look
//! like this".

use atelier_core::{BlockKind, Caret, Page, previous_boundary};

/// A tiny simulated user. It holds a page and a cursor, and offers the same
/// actions as the keyboard. Keeping this logic in one place makes each test
/// short and readable.
struct Session {
    page: Page,
    caret: Caret,
}

impl Session {
    /// A new page, with the cursor in the empty paragraph under the title.
    fn new(title: &str) -> Self {
        Self {
            page: Page::new(title),
            caret: Caret::new(1, 0),
        }
    }

    /// Types `text` one character at a time, like a keyboard. After each
    /// character, Markdown shortcuts are checked, as the editor does.
    fn type_text(&mut self, text: &str) -> &mut Self {
        for character in text.chars() {
            let caret = self.caret;
            let mut utf8_buffer = [0u8; 4];
            self.caret = self
                .page
                .replace_text(
                    caret.block,
                    caret.offset..caret.offset,
                    character.encode_utf8(&mut utf8_buffer),
                )
                .expect("the cursor is always in a block that holds text");
            self.caret = self
                .page
                .apply_markdown_shortcut(self.caret)
                .unwrap_or(self.caret);
        }
        self.check()
    }

    /// Presses Enter.
    fn enter(&mut self) -> &mut Self {
        self.caret = self.page.split(self.caret);
        self.check()
    }

    /// Presses Backspace once.
    fn backspace(&mut self) -> &mut Self {
        let caret = self.caret;
        if caret.offset == 0 {
            if let Some(new_caret) = self.page.backspace_at_start(caret.block) {
                self.caret = new_caret;
            }
        } else {
            let start = previous_boundary(&self.page.blocks[caret.block].text, caret.offset);
            self.caret = self
                .page
                .replace_text(caret.block, start..caret.offset, "")
                .expect("the cursor is always in a block that holds text");
        }
        self.check()
    }

    /// After every action: the page must be valid and the cursor usable.
    fn check(&mut self) -> &mut Self {
        assert_eq!(self.page.validate(), Ok(()));
        assert!(self.page.is_valid_caret(self.caret), "{:?}", self.caret);
        self
    }

    /// The page as `(kind, text)` pairs, easy to compare in assertions.
    fn blocks(&self) -> Vec<(BlockKind, &str)> {
        self.page
            .blocks
            .iter()
            .map(|block| (block.kind, block.text.as_str()))
            .collect()
    }
}

#[test]
fn writing_a_heading_and_a_paragraph() {
    let mut session = Session::new("Journal");
    session
        .type_text("# Lundi")
        .enter()
        .type_text("Il fait beau.");

    assert_eq!(
        session.blocks(),
        [
            (BlockKind::Title, "Journal"),
            (BlockKind::Heading1, "Lundi"),
            (BlockKind::Paragraph, "Il fait beau."),
        ]
    );
}

#[test]
fn writing_a_todo_list_and_ending_it() {
    let mut session = Session::new("Courses");
    session
        .type_text("[] Pain")
        .enter()
        .type_text("Lait")
        .enter()
        // Enter on an empty item ends the list.
        .enter()
        .type_text("Fin.");

    assert_eq!(
        session.blocks(),
        [
            (BlockKind::Title, "Courses"),
            (BlockKind::Todo { checked: false }, "Pain"),
            (BlockKind::Todo { checked: false }, "Lait"),
            (BlockKind::Paragraph, "Fin."),
        ]
    );
}

#[test]
fn numbered_list_counts_its_items() {
    let mut session = Session::new("Étapes");
    session
        .type_text("1. Préparer")
        .enter()
        .type_text("Cuire")
        .enter()
        .type_text("Servir");

    let numbers: Vec<usize> = (1..=3)
        .map(|index| session.page.list_number(index))
        .collect();
    assert_eq!(numbers, [1, 2, 3]);
}

#[test]
fn backspace_undoes_a_list_item_step_by_step() {
    let mut session = Session::new("T");
    session.type_text("Avant").enter().type_text("- x");
    assert_eq!(session.page.blocks[2].kind, BlockKind::Bulleted);

    // Delete "x", then the bullet becomes text, then it merges upward.
    session.backspace().backspace().backspace();

    assert_eq!(
        session.blocks(),
        [(BlockKind::Title, "T"), (BlockKind::Paragraph, "Avant")]
    );
    assert_eq!(session.caret, Caret::new(1, 5));
}

#[test]
fn emoji_and_accents_are_deleted_whole() {
    let mut session = Session::new("T");
    session.type_text("Café 👍🏽");

    // The skin-toned thumbs-up is two Unicode characters but one grapheme:
    // a single Backspace removes it entirely, never half of it.
    session.backspace();
    assert_eq!(session.page.blocks[1].text, "Café ");
    session.backspace().backspace();
    assert_eq!(session.page.blocks[1].text, "Caf");
}

#[test]
fn writing_headings_of_every_level() {
    let mut session = Session::new("Plan");
    session
        .type_text("# Un")
        .enter()
        .type_text("## Deux")
        .enter()
        .type_text("### Trois")
        .enter()
        .type_text("#### Quatre");

    assert_eq!(
        session.blocks(),
        [
            (BlockKind::Title, "Plan"),
            (BlockKind::Heading1, "Un"),
            (BlockKind::Heading2, "Deux"),
            (BlockKind::Heading3, "Trois"),
            (BlockKind::Heading4, "Quatre"),
        ]
    );
}

#[test]
fn typing_three_dashes_creates_a_divider() {
    let mut session = Session::new("Divider Test");
    session.type_text("---");

    // The divider appears on the third dash, with no space or Enter needed,
    // and the cursor moves to a new empty paragraph below it.
    assert_eq!(
        session.blocks(),
        [
            (BlockKind::Title, "Divider Test"),
            (BlockKind::Divider, ""),
            (BlockKind::Paragraph, ""),
        ]
    );
    assert_eq!(session.caret, Caret::new(2, 0));
}

#[test]
fn shortcuts_only_apply_at_the_start_of_a_paragraph() {
    let mut session = Session::new("T");
    session.type_text("Prix : 1. Cher # vraiment");

    assert_eq!(
        session.blocks(),
        [
            (BlockKind::Title, "T"),
            (BlockKind::Paragraph, "Prix : 1. Cher # vraiment"),
        ]
    );
}

#[test]
fn typing_in_the_title_then_enter_starts_the_body() {
    let mut session = Session::new("");
    session.caret = Caret::new(0, 0);
    session
        .type_text("Ma page")
        .enter()
        .type_text("Premier paragraphe");

    assert_eq!(session.page.title(), "Ma page");
    assert_eq!(
        session.blocks(),
        [
            (BlockKind::Title, "Ma page"),
            (BlockKind::Paragraph, "Premier paragraphe"),
            (BlockKind::Paragraph, ""),
        ]
    );
}

#[test]
fn a_long_session_keeps_the_page_valid() {
    // Many mixed actions in a row; `check()` runs after each one.
    let mut session = Session::new("Brouillon");
    for part in 0..50 {
        session
            .type_text(&format!("## Partie {part}"))
            .enter()
            .type_text("- point")
            .enter()
            .enter()
            .type_text("texte");
        if part % 3 == 0 {
            session.backspace().backspace();
        }
        session.enter();
    }
    assert!(session.page.blocks.len() > 100);
}
