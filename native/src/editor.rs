//! Volet Éditeur : édition de code avec coloration tree-sitter.
//!
//! L'édition (saisie, annulation, sélection, presse-papier, numéros de ligne, recherche) vient du
//! composant `Editor` de gpui-component. Ce module y ajoute les fichiers et la mesure.
//! Résultats et limites : `results/editor.md`.

mod bench;
mod file;
mod options;
mod view;

use gpui::{App, AppContext, Focusable, Window};

use crate::shell::Pane;
pub use options::owns_arg;
pub use view::{EditorView, Requested, bind_keys};

/// Construit le volet. Signature stable : la coquille n'appelle que cette fonction.
pub fn build(window: &mut Window, cx: &mut App) -> Pane {
    view::bind_keys(cx);
    let options = options::Options::from_env();
    let view = cx.new(|cx| view::EditorView::new(window, cx));
    let focus = view.read(cx).state().focus_handle(cx);

    if options.bench {
        bench::start(view.clone(), options.open, window, cx);
    } else if let Some(path) = options.open {
        view.update(cx, |view, cx| view.open(&path, window, cx));
    }

    Pane {
        view: view.into(),
        focus,
    }
}
