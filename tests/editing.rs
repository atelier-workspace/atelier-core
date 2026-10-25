//! Integration tests: realistic editing sessions, played through the public
//! API exactly as the desktop app does.
//!
//! Unit tests (in `src/lib.rs`) check one operation at a time. These tests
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
    /// space, Markdown shortcuts are checked, as the editor does.
    fn type_text(&mut self, text: &str) -> &mut Self {
        for ch in text.chars() {
            let at = self.caret;
            let mut buf = [0u8; 4];
            self.caret = self
                .page
                .replace_text(at.block, at.offset..at.offset, ch.encode_utf8(&mut buf))
                .expect("the cursor is always in a block that holds text");
            if ch == ' '
                && let Some(caret) = self.page.apply_markdown_shortcut(self.caret)
            {
                self.caret = caret;
            }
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
        let at = self.caret;
        if at.offset == 0 {
            if let Some(caret) = self.page.backspace_at_start(at.block) {
                self.caret = caret;
            }
        } else {
            let start = previous_boundary(&self.page.blocks[at.block].text, at.offset);
            self.caret = self
                .page
                .replace_text(at.block, start..at.offset, "")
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
            .map(|b| (b.kind, b.text.as_str()))
            .collect()
    }
}

#[test]
fn writing_a_heading_and_a_paragraph() {
    let mut s = Session::new("Journal");
    s.type_text("# Lundi").enter().type_text("Il fait beau.");

    assert_eq!(
        s.blocks(),
        [
            (BlockKind::Title, "Journal"),
            (BlockKind::Heading1, "Lundi"),
            (BlockKind::Paragraph, "Il fait beau."),
        ]
    );
}

#[test]
fn writing_a_todo_list_and_ending_it() {
    let mut s = Session::new("Courses");
    s.type_text("[] Pain")
        .enter()
        .type_text("Lait")
        .enter()
        // Enter on an empty item ends the list.
        .enter()
        .type_text("Fin.");

    assert_eq!(
        s.blocks(),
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
    let mut s = Session::new("Étapes");
    s.type_text("1. Préparer")
        .enter()
        .type_text("Cuire")
        .enter()
        .type_text("Servir");

    let numbers: Vec<usize> = (1..=3).map(|i| s.page.list_number(i)).collect();
    assert_eq!(numbers, [1, 2, 3]);
}

#[test]
fn backspace_undoes_a_list_item_step_by_step() {
    let mut s = Session::new("T");
    s.type_text("Avant").enter().type_text("- x");
    assert_eq!(s.page.blocks[2].kind, BlockKind::Bulleted);

    // Delete "x", then the bullet becomes text, then it merges upward.
    s.backspace().backspace().backspace();

    assert_eq!(
        s.blocks(),
        [(BlockKind::Title, "T"), (BlockKind::Paragraph, "Avant")]
    );
    assert_eq!(s.caret, Caret::new(1, 5));
}

#[test]
fn emoji_and_accents_are_deleted_whole() {
    let mut s = Session::new("T");
    s.type_text("Café 👍🏽");

    // The skin-toned thumbs-up is two Unicode characters but one grapheme:
    // a single Backspace removes it entirely, never half of it.
    s.backspace();
    assert_eq!(s.page.blocks[1].text, "Café ");
    s.backspace().backspace();
    assert_eq!(s.page.blocks[1].text, "Caf");
}

#[test]
fn shortcuts_only_apply_at_the_start_of_a_paragraph() {
    let mut s = Session::new("T");
    s.type_text("Prix : 1. Cher # vraiment");

    assert_eq!(
        s.blocks(),
        [
            (BlockKind::Title, "T"),
            (BlockKind::Paragraph, "Prix : 1. Cher # vraiment"),
        ]
    );
}

#[test]
fn typing_in_the_title_then_enter_starts_the_body() {
    let mut s = Session::new("");
    s.caret = Caret::new(0, 0);
    s.type_text("Ma page")
        .enter()
        .type_text("Premier paragraphe");

    assert_eq!(s.page.title(), "Ma page");
    assert_eq!(
        s.blocks(),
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
    let mut s = Session::new("Brouillon");
    for i in 0..50 {
        s.type_text(&format!("## Partie {i}"))
            .enter()
            .type_text("- point")
            .enter()
            .enter()
            .type_text("texte");
        if i % 3 == 0 {
            s.backspace().backspace();
        }
        s.enter();
    }
    assert!(s.page.blocks.len() > 100);
}
