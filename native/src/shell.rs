//! Coquille du prototype : la barre d'onglets et le volet affiché.
//!
//! Contrat avec les volets (`editor`, `terminal`, `graph`) : chacun expose
//! `build(window, cx) -> Pane`. Ce qu'il y a derrière (vues, entités, sous-modules) lui
//! appartient, la coquille n'a pas à changer.

use std::time::Duration;

use gpui::{
    AnyView, App, Context, FocusHandle, IntoElement, ParentElement, Render, Styled, Window, div,
};
use gpui_component::ActiveTheme;
use gpui_component::tab::{Tab, TabBar};

use crate::{editor, graph, terminal};

/// Mesure de la mémoire : affiche une fois chaque volet (voir `scripts/measure.sh`).
pub const LOAD_ALL_PANES: &str = "--load-all-panes";

/// Un volet prêt à afficher.
pub struct Pane {
    /// Vue racine du volet : elle occupe toute la place sous les onglets.
    pub view: AnyView,
    /// Reçoit le focus clavier quand le volet devient actif. La vue doit le suivre
    /// (`track_focus`) pour recevoir les touches.
    pub focus: FocusHandle,
}

/// Volet affiché à l'ouverture (mesure de la mémoire d'un volet seul) : `--pane=graphe`.
pub const PANE_OPTION: &str = "--pane=";

/// Numéro du volet nommé, si le nom existe.
pub fn pane_index(name: &str) -> Option<usize> {
    ["editeur", "terminal", "graphe"]
        .iter()
        .position(|&pane| pane == name)
}

pub struct Shell {
    panes: [(&'static str, Pane); 3],
    active: usize,
}

impl Shell {
    pub fn new(window: &mut Window, cx: &mut App) -> Self {
        let panes = [
            ("Éditeur", editor::build(window, cx)),
            ("Terminal", terminal::build(window, cx)),
            ("Graphe", graph::build(window, cx)),
        ];
        // `--term-cmd` et `--bench-terminal` ouvrent directement le terminal, `--bench-graph`
        // le graphe.
        let chosen = std::env::args()
            .skip(1)
            .find_map(|arg| arg.strip_prefix(PANE_OPTION).and_then(pane_index));
        let active = chosen.unwrap_or(if graph::requested() {
            2
        } else {
            usize::from(terminal::requested())
        });
        panes[active].1.focus.focus(window, cx);
        Self { panes, active }
    }

    /// Graphe, terminal puis éditeur, une seconde chacun : tout ce qui se charge au premier
    /// affichage l'est ensuite.
    pub fn load_all_panes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            for index in [2, 1, 0] {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                // La fenêtre a pu être fermée entre-temps : il n'y a alors plus rien à charger.
                if this
                    .update_in(cx, |this, window, cx| this.select(index, window, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn select(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, pane)) = self.panes.get(index) else {
            return;
        };
        pane.focus.focus(window, cx);
        self.active = index;
        cx.notify();
    }
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tabs = TabBar::new("volets")
            .selected_index(self.active)
            .on_click(cx.listener(|this, index: &usize, window, cx| {
                this.select(*index, window, cx);
            }))
            .children(self.panes.iter().map(|(label, _)| Tab::new().label(*label)));

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(tabs)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(self.panes[self.active].1.view.clone()),
            )
    }
}
