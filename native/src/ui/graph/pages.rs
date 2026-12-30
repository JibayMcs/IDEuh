//! Pages du volet central qui ne sont ni un fichier ni un graphe (diff, conflits de fusion) : une
//! vue quelconque dans un onglet, demandée par [`OpenPage`] sur le [`Workspace`] du projet.

use std::rc::Rc;

use gpui::{AnyView, App, EventEmitter, FocusHandle, SharedString, Window};

use crate::app::Workspace;
use crate::ui::icons::IconName;

type Build = Rc<dyn Fn(&mut Window, &mut App) -> (AnyView, FocusHandle)>;
type Again = Rc<dyn Fn(&AnyView, &mut Window, &mut App)>;

/// Demande d'afficher une page ; déjà ouverte, son onglet est repris.
#[derive(Clone)]
pub struct OpenPage {
    /// Identifie la page dans le projet.
    pub key: String,
    pub title: SharedString,
    pub icon: IconName,
    /// Construit la vue, et donne le focus qu'elle suit. Pas appelé si la page est déjà ouverte.
    pub build: Build,
    /// Appelé à la place quand elle l'est : lui dit ce qui est demandé cette fois.
    pub again: Again,
}

impl EventEmitter<OpenPage> for Workspace {}

/// Ce que montre une page ouverte a changé : son onglet prend ce titre.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenamePage {
    pub key: String,
    pub title: SharedString,
}

impl EventEmitter<RenamePage> for Workspace {}

/// La page n'a plus lieu d'être : son onglet se ferme, sans rien demander. À n'émettre que si rien
/// n'y est à perdre.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosePage {
    pub key: String,
}

impl EventEmitter<ClosePage> for Workspace {}

/// Clé de la page désormais affichée au centre ; `None` : un fichier ou un graphe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageShown(pub Option<String>);

impl EventEmitter<PageShown> for Workspace {}

pub(super) struct Page {
    pub key: String,
    pub title: SharedString,
    pub icon: IconName,
    pub view: AnyView,
    pub focus: FocusHandle,
}

impl Page {
    pub fn build(request: &OpenPage, window: &mut Window, cx: &mut App) -> Self {
        let (view, focus) = (request.build)(window, cx);
        Self {
            key: request.key.clone(),
            title: request.title.clone(),
            icon: request.icon,
            view,
            focus,
        }
    }
}
