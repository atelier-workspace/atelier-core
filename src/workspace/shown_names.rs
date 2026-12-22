//! What a document or a scene is called where a page refers to it: in a
//! mention, a page block or a preview. Every app words these the same way.

use super::Workspace;
use crate::ids::{DocumentId, SceneId};

impl Workspace {
    /// The title to show for `document_id` where something refers to it:
    /// its own, or "Untitled" when it has none. `None` when there is
    /// nothing to show: the document is gone, or in the Bin.
    pub fn shown_title(&self, document_id: DocumentId) -> Option<&str> {
        let info = self.info(document_id)?;
        if self.is_in_trash(document_id) {
            return None;
        }
        Some(if info.title.is_empty() {
            "Untitled"
        } else {
            &info.title
        })
    }

    /// The name a mention of `page_id` shows: its
    /// [`shown_title`](Self::shown_title), or "Deleted page" while it is in
    /// the Bin (restoring it brings its name back).
    ///
    /// ```
    /// use atelier_core::Workspace;
    ///
    /// let mut workspace = Workspace::new();
    /// let page = workspace.create_page("Ideas");
    /// assert_eq!(workspace.mention_title(page), "Ideas");
    /// workspace.move_to_trash(page);
    /// assert_eq!(workspace.mention_title(page), "Deleted page");
    /// ```
    pub fn mention_title(&self, page_id: DocumentId) -> &str {
        self.shown_title(page_id).unwrap_or("Deleted page")
    }

    /// The name of the scene `scene_id` of a whiteboard, read without
    /// loading the board. `None` when the board no longer has it.
    pub fn scene_name(&self, whiteboard_id: DocumentId, scene_id: SceneId) -> Option<&str> {
        self.info(whiteboard_id)?
            .scenes
            .iter()
            .find(|scene| scene.id == scene_id)
            .map(|scene| scene.name.as_str())
    }

    /// How a scene is written in a page: the board's title and the scene's
    /// name. A scene removed from its board leaves the board's title; a
    /// board in the Bin is said to be deleted, as a page is.
    pub fn scene_title(&self, whiteboard_id: DocumentId, scene_id: SceneId) -> String {
        let Some(title) = self.shown_title(whiteboard_id) else {
            return "Deleted whiteboard".to_string();
        };
        match self.scene_name(whiteboard_id, scene_id) {
            Some(name) => format!("{title} - {name}"),
            None => title.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::whiteboard::{
        CanvasPoint, CanvasRect, CanvasSize, ElementKind, Shape, ShapeForm, WhiteboardElement,
    };

    #[test]
    fn a_document_without_a_title_is_shown_as_untitled() {
        let mut workspace = Workspace::new();
        let page = workspace.create_page("");
        assert_eq!(workspace.shown_title(page), Some("Untitled"));
        assert_eq!(workspace.mention_title(page), "Untitled");
    }

    #[test]
    fn a_document_that_is_gone_or_in_the_bin_has_no_title_to_show() {
        let mut workspace = Workspace::new();
        let page = workspace.create_page("Ideas");
        workspace.move_to_trash(page);
        assert_eq!(workspace.shown_title(page), None);
        assert_eq!(workspace.shown_title(DocumentId::new()), None);
        assert_eq!(workspace.mention_title(DocumentId::new()), "Deleted page");
    }

    #[test]
    fn a_scene_is_written_after_its_board_until_one_of_them_goes() {
        let mut workspace = Workspace::new();
        let board = workspace.create_whiteboard("Plan");
        let scene = workspace
            .edit_whiteboard(board, |board| {
                let shape = board.add_element(WhiteboardElement::new(
                    ElementKind::Shape(Shape::new(ShapeForm::Rectangle)),
                    CanvasRect::new(CanvasPoint::new(0.0, 0.0), CanvasSize::new(100.0, 100.0)),
                ));
                board.create_scene(&[shape]).unwrap()
            })
            .unwrap();

        assert_eq!(workspace.scene_title(board, scene), "Plan - Scene 1");
        assert_eq!(workspace.scene_title(board, SceneId::new()), "Plan");
        workspace.move_to_trash(board);
        assert_eq!(workspace.scene_title(board, scene), "Deleted whiteboard");
    }
}
