//! Markdown : aperçu d'un document (`preview.rs`), messages d'agent, mode d'affichage retenu.
//!
//! Le rendu vient du module `text` de gpui-component. Le HTML brut y est désactivé : il s'affiche
//! comme du texte. Une adresse web ne s'ouvre que par l'hôte, dans le navigateur du système.

pub mod blocks;
pub mod images;
pub mod links;
mod mode;
pub mod preview;
#[cfg(test)]
mod tests;

use std::path::Path;
use std::sync::OnceLock;

use gpui::{App, ElementId, Entity, ImageSource, IntoElement, RenderOnce, SharedString, Window};
use gpui_component::WindowExt;
use gpui_component::notification::Notification;
use gpui_component::text::{MarkdownExtensions, TextView};
use ideuh_core::core::Core;
use ideuh_core::guard;

use crate::app::Workspace;
use crate::app::commands::OpenFile;
use crate::ui::web;
use links::{Link, Place};
pub use mode::{Mode, ModeState, load_mode, mode, set_mode};
pub use preview::{Followed, Preview};

/// Fichier que l'éditeur sait montrer en aperçu.
pub fn is_markdown(path: &Path) -> bool {
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    ["md", "markdown", "mdx"]
        .iter()
        .any(|known| extension.eq_ignore_ascii_case(known))
}

/// Texte mis en forme, sélectionnable, sans HTML.
fn text_view(id: impl Into<ElementId>, text: SharedString) -> TextView {
    // Une seule instance : une autre ferait relire tous les textes.
    static EXTENSIONS: OnceLock<MarkdownExtensions> = OnceLock::new();
    let extensions = EXTENSIONS.get_or_init(|| MarkdownExtensions::default().raw_html(false));
    TextView::markdown(id, text)
        .markdown_extensions(extensions.clone())
        .selectable(true)
}

/// Notes de version, venues du serveur de mises à jour : seules les adresses web s'ouvrent, et
/// aucune image n'est chargée.
pub fn notes(id: impl Into<ElementId>, text: SharedString, core: Core) -> TextView {
    text_view(id, text)
        .image_source(|_| ImageSource::from(|_: &mut Window, _: &mut App| None))
        .on_link_click(move |url: &SharedString, event, window, cx| {
            let secure = url.starts_with("https://") || url.starts_with("http://");
            if secure && !event.is_right_click() {
                web::open(core.clone(), url.to_string(), window, cx);
            }
        })
}

/// Message d'un agent, préparé par [`blocks::hard_breaks`]. Ses liens relatifs partent de la racine
/// du projet ; ses images ne sont cherchées nulle part ailleurs que sur le disque, dans le projet.
pub fn message(
    id: impl Into<ElementId>,
    text: SharedString,
    workspace: &Entity<Workspace>,
    cx: &App,
) -> Message {
    let root = workspace.read(cx).root().map(Path::to_path_buf);
    Message {
        id: id.into(),
        text,
        place: Place {
            dir: root.clone().unwrap_or_default(),
            root,
        },
        workspace: workspace.clone(),
    }
}

/// Voir [`message`].
#[derive(IntoElement)]
pub struct Message {
    id: ElementId,
    text: SharedString,
    place: Place,
    workspace: Entity<Workspace>,
}

impl RenderOnce for Message {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let images = images::shared(self.id.clone(), &self.workspace, window, cx);
        let (place, workspace) = (self.place.clone(), self.workspace.downgrade());
        text_view(self.id, self.text)
            .image_source(move |uri| images::source(&images, &self.place, uri))
            .on_link_click(move |url: &SharedString, event, window, cx| {
                if event.is_right_click() {
                    return;
                }
                if let (Some(link), Some(workspace)) = (place.link(url), workspace.upgrade()) {
                    open(&link, &workspace, window, cx);
                }
            })
    }
}

/// Ouvre un lien : le web dans le navigateur du système, un fichier du projet dans un onglet.
pub fn open(link: &Link, workspace: &Entity<Workspace>, window: &mut Window, cx: &mut App) {
    let core = workspace.read(cx).core().clone();
    match link {
        Link::Web(url) => web::open(core, url.clone(), window, cx),
        // Un document ne fait pas sortir du projet : le cœur en juge.
        Link::File(path, line) => match guard::check(&core, path) {
            Ok(_) => {
                let file = OpenFile {
                    path: path.clone(),
                    position: line.map(|line| (line, 1)),
                };
                workspace.update(cx, |_, cx| cx.emit(file));
            }
            Err(e) => window.push_notification(Notification::error(e.to_string()), cx),
        },
        Link::Anchor(_) => {}
    }
}
