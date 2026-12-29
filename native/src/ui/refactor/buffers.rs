//! Le document ouvert dans l'éditeur, vu par `ideuh_core::refactor` : ses modifications y sont
//! faites sur place (annulables, à enregistrer), et il suit les renommages et suppressions.

use std::path::Path;

use gpui::{App, Entity, Window};
use ideuh_core::error::{Error, Result};
use ideuh_core::refactor::Buffers;

use crate::editor::EditorView;

pub struct EditorBuffers<'a> {
    pub editor: &'a Entity<EditorView>,
    pub window: &'a mut Window,
    pub cx: &'a mut App,
}

/// Texte du document ouvert sur `path`, éventuellement non enregistré.
pub fn open_text(editor: &Entity<EditorView>, path: &Path, cx: &App) -> Option<String> {
    let editor = editor.read(cx);
    (editor.path() == Some(path)).then(|| editor.state().read(cx).value().to_string())
}

impl Buffers for EditorBuffers<'_> {
    fn text(&self, path: &Path) -> Option<String> {
        open_text(self.editor, path, self.cx)
    }

    fn set_text(&mut self, path: &Path, text: &str) -> Result<()> {
        if self.editor.read(self.cx).path() != Some(path) {
            let message = format!("« {} » n'est pas ouvert", path.display());
            return Err(Error::msg(message));
        }
        let state = self.editor.read(self.cx).state().clone();
        let text = text.to_string();
        let window = &mut *self.window;
        state.update(self.cx, |state, cx| {
            let position = state.cursor_position();
            state.replace_all(text, window, cx);
            state.set_cursor_position(position, window, cx);
        });
        Ok(())
    }

    fn renamed(&mut self, from: &Path, to: &Path) {
        self.editor
            .update(self.cx, |editor, cx| editor.renamed(from, to, cx));
    }

    fn closed(&mut self, path: &Path) {
        let window = &mut *self.window;
        self.editor
            .update(self.cx, |editor, cx| editor.removed(path, window, cx));
    }
}
