//! Les fichiers ouverts dans l'éditeur, vus par `ideuh_core::refactor` : leurs modifications y sont
//! faites sur place (annulables, à enregistrer), et ils suivent les renommages et suppressions.

use std::path::Path;

use gpui::{App, Entity, Window};
use ideuh_core::error::{Error, Result};
use ideuh_core::refactor::Buffers;

use crate::editor::EditorView;
use crate::ui::i18n::t_with;

pub struct EditorBuffers<'a> {
    pub editor: &'a Entity<EditorView>,
    pub window: &'a mut Window,
    pub cx: &'a mut App,
}

/// Texte du fichier `path` s'il est dans un onglet et déjà lu, éventuellement non enregistré.
pub fn open_text(editor: &Entity<EditorView>, path: &Path, cx: &App) -> Option<String> {
    let state = editor.read(cx).state(path)?;
    Some(state.read(cx).value().to_string())
}

impl Buffers for EditorBuffers<'_> {
    fn text(&self, path: &Path) -> Option<String> {
        open_text(self.editor, path, self.cx)
    }

    fn set_text(&mut self, path: &Path, text: &str) -> Result<()> {
        let window = &mut *self.window;
        let replaced = self.editor.update(self.cx, |editor, cx| {
            editor.replace_text(path, text, window, cx)
        });
        if replaced {
            return Ok(());
        }
        let message = t_with("refactor.notOpen", &[("path", &path.display().to_string())]);
        Err(Error::msg(message.to_string()))
    }

    fn renamed(&mut self, from: &Path, to: &Path) {
        let window = &mut *self.window;
        self.editor
            .update(self.cx, |editor, cx| editor.renamed(from, to, window, cx));
    }

    fn closed(&mut self, path: &Path) {
        let window = &mut *self.window;
        self.editor
            .update(self.cx, |editor, cx| editor.removed(path, window, cx));
    }
}
