//! Éditeur de code.
//!
//! La saisie, l'annulation, la sélection, le presse-papier, les numéros de ligne et la recherche
//! viennent du composant `Editor` de gpui-component ; l'état des tampons (modifié, rechargement,
//! conflit), de `ideuh_core::documents`. Ce module y ajoute :
//!
//! - [`EditorView`] : les fichiers ouverts d'un projet, en onglets (`area.rs`, dessin dans
//!   `panel.rs`, modèle des onglets dans `tabs.rs`, session dans `session.rs`) ;
//! - les marges et décorations de lignes, posées par les autres fonctions (`gutter.rs`,
//!   `sliding.rs`) ;
//! - les langages, leur coloration et leurs plis (`languages.rs`, `syntax.rs`, `lines.rs`) ;
//! - l'aperçu des fichiers Markdown (`markdown.rs`, rendu par `ui::markdown`) ;
//! - les serveurs de langage (`lsp.rs`, `providers.rs`), dont l'état est à `ui::lsp`.
//!
//! L'API pour les autres volets est décrite dans le README, section « Éditeur ». Le reste (`proto`,
//! `file`, `options`, `bench`) est le prototype et ses mesures : `results/editor.md`.

mod area;
mod bench;
mod columns;
mod file;
mod gutter;
mod header;
mod languages;
mod large;
mod lines;
pub(crate) mod linked;
mod lsp;
mod markdown;
mod options;
mod panel;
mod proto;
mod providers;
mod session;
mod sliding;
mod syntax;
mod tabs;
#[cfg(test)]
mod tests;
mod text;

use gpui::{App, AppContext, Focusable, Window};

use crate::shell::Pane;
pub use area::{EditorEvent, EditorView, Notice, Requested, SideText, Target};
pub use columns::position as core_position;
pub use gutter::{Annotation, GutterArea, Layer, LineMark};
pub use languages::of as language_of;
pub use markdown::mode_buttons;
pub use options::owns_arg;

/// Construit le volet du prototype. Signature stable : la coquille n'appelle que cette fonction.
pub fn build(window: &mut Window, cx: &mut App) -> Pane {
    proto::bind_keys(cx);
    let options = options::Options::from_env();
    let view = cx.new(|cx| proto::ProtoView::new(window, cx));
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
