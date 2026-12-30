//! Panneau d'un nœud dans sa propre fenêtre : il suit la sélection du graphe, ou reste sur son
//! nœud. Fermer la fenêtre remet le panneau dans le graphe ; elle ne survit ni au graphe ni à la
//! fenêtre du projet.

use gpui::{
    AnyWindowHandle, AppContext, Context, Entity, IntoElement, ParentElement, Render, SharedString,
    Styled, Subscription, WeakEntity, Window, div,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};

use super::{NodePanel, Place};
use crate::app::Workspace;
use crate::ui::graph::GraphView;
use crate::ui::i18n::{t, t_with};
use crate::ui::icons::IconName;
use crate::ui::motion;

pub struct NodeWindow {
    workspace: Entity<Workspace>,
    view: WeakEntity<GraphView>,
    follow: bool,
    panel: Option<Entity<NodePanel>>,
    /// Titre donné à la fenêtre.
    title: SharedString,
    _subscriptions: [Subscription; 5],
}

impl NodeWindow {
    /// `main` : la fenêtre du projet.
    pub fn new(
        workspace: Entity<Workspace>,
        view: &Entity<GraphView>,
        main: AnyWindowHandle,
        node: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (own, id) = (window.window_handle(), cx.entity_id());
        // Différé : ces annonces arrivent pendant la fermeture d'une autre fenêtre ou vue.
        let close = move |cx: &mut gpui::App| {
            cx.defer(move |cx| {
                // Déjà fermée : c'est ce qu'on voulait.
                let _ = own.update(cx, |_, window, _| window.remove_window());
            });
        };
        motion::window_changed(own.window_id(), window.is_window_active(), cx);
        let subscriptions = [
            cx.observe_window_activation(window, move |_, window, cx| {
                motion::window_changed(own.window_id(), window.is_window_active(), cx);
            }),
            cx.observe_in(view, window, |this, _, window, cx| {
                this.follow_selection(window, cx);
                cx.notify();
            }),
            cx.observe_release(view, move |_, _, cx| close(cx)),
            // L'application ne s'arrête qu'une fois toutes ses fenêtres fermées.
            cx.on_window_closed(move |cx, closed| {
                if closed == main.window_id() {
                    close(cx);
                }
            }),
            cx.on_release(move |this, cx| {
                let view = this.view.clone();
                let draft = this.panel.as_ref().map(|panel| panel.read(cx).draft(cx));
                cx.defer(move |cx| {
                    let _ = view.update(cx, |view, cx| view.window_closed(id, draft, cx));
                });
            }),
        ];
        let mut this = Self {
            workspace,
            view: view.downgrade(),
            follow: true,
            panel: None,
            title: SharedString::default(),
            _subscriptions: subscriptions,
        };
        this.show(node, window, cx);
        this
    }

    pub fn panel(&self) -> Option<&Entity<NodePanel>> {
        self.panel.as_ref()
    }

    pub fn set_follow(&mut self, follow: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.follow = follow;
        self.follow_selection(window, cx);
        cx.notify();
    }

    fn show(&mut self, node: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.view.upgrade() else {
            return;
        };
        let (graph, data) = {
            let view = view.read(cx);
            (view.id(), view.node_data(&node))
        };
        let Some(data) = data else { return };
        let (workspace, kind) = (self.workspace.clone(), data.node.kind);
        let draft = view.update(cx, |view, _| view.take_draft(&node));
        self.panel = Some(cx.new(|cx| {
            let mut panel = NodePanel::new(workspace, &view, graph, node, kind, window, cx);
            panel.set_place(Place::Window, cx);
            if let Some(draft) = draft {
                panel.restore(draft, window, cx);
            }
            panel
        }));
    }

    /// Montre le nœud sélectionné. Sans nœud, ou avec plusieurs, le dernier reste.
    fn follow_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.view.upgrade().filter(|_| self.follow) else {
            return;
        };
        let selected = {
            let board = view.read(cx).board();
            let board = board.filter(|board| board.gesture().is_none());
            board.map(|board| board.selected_nodes())
        };
        let Some([id]) = selected.as_deref() else {
            return;
        };
        let shown = self.panel.as_ref().map(|panel| panel.read(cx).node_id());
        if shown != Some(id) {
            self.show(id.clone(), window, cx);
        }
    }
}

impl Render for NodeWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.view.upgrade();
        // Nœud supprimé depuis : il n'y a plus rien à en montrer.
        let node = self.panel.as_ref().and_then(|panel| {
            let view = view.as_ref()?.read(cx);
            view.node_data(panel.read(cx).node_id())
        });
        if node.is_none() {
            self.panel = None;
        }
        let graph = view.and_then(|view| {
            let board = view.read(cx).board()?;
            Some(SharedString::from(board.graph().title.clone()))
        });
        let name = node.map(|data| {
            let title = data.node.title.trim();
            if title.is_empty() {
                data.node.id.clone()
            } else {
                title.to_string()
            }
        });
        let title = match name {
            Some(name) => t_with("orchestrator.panel.window", &[("title", &name)]),
            None => graph.clone().unwrap_or_default(),
        };
        if title != self.title {
            window.set_window_title(&title);
            self.title = title;
        }
        let theme = cx.theme();
        let bar = h_flex()
            .flex_none()
            .gap_2()
            .px_3()
            .py_1()
            .border_b_1()
            .border_color(theme.border)
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(div().flex_1().min_w_0().truncate().children(graph))
            .child(
                Checkbox::new("suivre-selection")
                    .small()
                    .label(t("orchestrator.panel.follow"))
                    .tooltip(t("orchestrator.panel.followHint"))
                    .checked(self.follow)
                    .on_click(cx.listener(|this, follow: &bool, window, cx| {
                        this.set_follow(*follow, window, cx);
                    })),
            );
        let empty = self.panel.is_none().then(|| {
            div()
                .p_4()
                .text_color(theme.muted_foreground)
                .child(t("orchestrator.panel.noNode"))
        });
        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_sm()
            .child(bar)
            .children(empty)
            .children(self.panel.clone().map(|panel| {
                let body = div().flex_1().min_h_0();
                body.child(panel)
            }))
    }
}

/// Boutons qui changent le panneau de place, et le ferment.
pub(super) fn place_buttons(place: Place, view: &WeakEntity<GraphView>, node: &str) -> Vec<Button> {
    let button = |id: &'static str, icon: IconName, tip: &str| {
        Button::new(id).ghost().xsmall().icon(icon).tooltip(t(tip))
    };
    if place == Place::Window {
        let (view, node) = (view.clone(), node.to_string());
        let attach = button(
            "remettre-panneau",
            IconName::PanelRight,
            "orchestrator.panel.attach",
        );
        return vec![attach.on_click(move |_, _, cx| {
            let _ = view.update(cx, |view, cx| view.attach(node.clone(), cx));
        })];
    }
    let floats = place == Place::Docked;
    let (icon, tip) = if floats {
        (IconName::PictureInPicture2, "orchestrator.panel.float")
    } else {
        (IconName::PanelRight, "native.node.dock")
    };
    let (moved, detached, closed) = (view.clone(), view.clone(), view.clone());
    let node = node.to_string();
    vec![
        button("deplacer-panneau", icon, tip).on_click(move |_, _, cx| {
            let _ = moved.update(cx, |view, cx| view.set_floating(floats, cx));
        }),
        button(
            "detacher-panneau",
            IconName::AppWindow,
            "orchestrator.panel.detach",
        )
        .on_click(move |_, _, cx| {
            let _ = detached.update(cx, |view, cx| view.detach(node.clone(), cx));
        }),
        button("fermer-noeud", IconName::X, "common.actions.close").on_click(move |_, _, cx| {
            let _ = closed.update(cx, |view, cx| view.deselect(cx));
        }),
    ]
}
