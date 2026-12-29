//! Onglets des graphes ouverts, à côté de l'éditeur dans le volet central.
//!
//! Un graphe s'ouvre par [`OpenGraph`], émis sur le [`Workspace`] du projet (le panneau Tâches), ou
//! à la demande du cœur (`GraphOpen` : un graphe créé par le MCP).

use gpui::{
    AnyView, App, AppContext, Context, Entity, EventEmitter, Focusable, InteractiveElement,
    IntoElement, MouseButton, ParentElement, Render, SharedString, Styled, Subscription, Window,
    div,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::notification::Notification;
use gpui_component::tab::{Tab, TabBar};
use gpui_component::{Icon, Sizable, WindowExt, h_flex, v_flex};
use ideuh_core::core::{CoreEvent, ProjectEvent};

use super::GraphView;
use super::header::tab_icon;
use super::paint::tone_color;
use crate::app::Workspace;
use crate::editor::{EditorView, Requested};
use crate::ui::i18n::t;
use crate::ui::icons::IconName;

/// Demande d'ouvrir un graphe du projet dans l'éditeur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenGraph(pub i64);

impl EventEmitter<OpenGraph> for Workspace {}

struct Opened {
    view: Entity<GraphView>,
    /// L'onglet suit l'état et le titre de son graphe.
    _changes: Subscription,
}

/// Contenu du volet central : l'éditeur, et un onglet par graphe ouvert.
pub struct CenterTabs {
    workspace: Entity<Workspace>,
    editor: Entity<EditorView>,
    graphs: Vec<Opened>,
    /// Onglets fermés avec des modifications non appliquées : rouvrir le graphe les retrouve, comme
    /// dans la version Tauri.
    kept: Vec<Opened>,
    /// Graphe affiché ; `None` : l'éditeur.
    active: Option<usize>,
    _subscriptions: [Subscription; 3],
}

impl CenterTabs {
    pub fn new(
        workspace: Entity<Workspace>,
        editor: Entity<EditorView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = [
            cx.subscribe_in(
                &workspace,
                window,
                |this, _, open: &OpenGraph, window, cx| {
                    this.open(open.0, window, cx);
                },
            ),
            cx.subscribe_in(
                &workspace,
                window,
                |this, _, event: &CoreEvent, window, cx| {
                    if let CoreEvent::Project {
                        event: ProjectEvent::GraphOpen { graph_id },
                        ..
                    } = event
                    {
                        this.open(*graph_id, window, cx);
                    }
                },
            ),
            // Un fichier demandé, même déjà ouvert, ramène à l'éditeur.
            cx.subscribe(&editor, |this, _, _: &Requested, cx| {
                this.active = None;
                cx.notify();
            }),
        ];
        Self {
            workspace,
            editor,
            graphs: Vec::new(),
            kept: Vec::new(),
            active: None,
            _subscriptions: subscriptions,
        }
    }

    /// Graphe affiché ; `None` quand c'est l'éditeur.
    pub fn active(&self) -> Option<&Entity<GraphView>> {
        self.graphs.get(self.active?).map(|graph| &graph.view)
    }

    /// Affiche un graphe, dans son onglet s'il est déjà ouvert.
    pub fn open(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let known = |graph: &Opened| graph.view.read(cx).id() == id;
        let index = match self.graphs.iter().position(known) {
            Some(index) => index,
            None => {
                let opened = match self.kept.iter().position(known) {
                    Some(index) => self.kept.remove(index),
                    None => {
                        let workspace = self.workspace.clone();
                        let view = cx.new(|cx| GraphView::new(workspace, id, window, cx));
                        let changes = cx.observe(&view, |_, _, cx| cx.notify());
                        Opened {
                            view,
                            _changes: changes,
                        }
                    }
                };
                self.graphs.push(opened);
                self.graphs.len() - 1
            }
        };
        self.show(Some(index), window, cx);
    }

    /// Ferme l'onglet du graphe affiché ; faux quand c'est l'éditeur.
    pub fn close_active(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(index) = self.active else {
            return false;
        };
        self.close(index, window, cx);
        true
    }

    /// Ferme l'onglet d'un graphe supprimé.
    pub fn close_graph(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let known = |graph: &Opened| graph.view.read(cx).id() == id;
        if let Some(index) = self.graphs.iter().position(known) {
            self.close(index, window, cx);
        }
        // Supprimé : plus rien à retrouver.
        self.kept.retain(|graph| graph.view.read(cx).id() != id);
    }

    fn close(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.graphs.len() {
            return;
        }
        let closed = self.graphs.remove(index);
        // Ce qui attendait d'être enregistré part maintenant. Sans projet prêt, ça ne peut pas
        // partir : c'est dit, plutôt que de le perdre en silence.
        let saved = closed.view.update(cx, |view, cx| view.flush(cx));
        let view = closed.view.read(cx);
        // Gardée aussi quand le cœur peut encore retenir ce qui part (graphe repris entre-temps).
        let held = saved && view.sync.may_hold();
        if held || view.board().is_some_and(|board| board.unapplied()) {
            self.kept.push(closed);
        } else if !saved {
            let note = Notification::warning(t("orchestrator.unsavedOnClose"));
            window.push_notification(note, cx);
        }
        let next = match self.active {
            Some(active) if active > index => Some(active - 1),
            // Le voisin de gauche, puis l'éditeur.
            Some(active) if active == index => active.checked_sub(1),
            active => active,
        };
        self.show(next, window, cx);
    }

    fn show(&mut self, active: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.active = active;
        let focus = match self.active() {
            Some(view) => view.focus_handle(cx),
            None => self.editor.read(cx).state().focus_handle(cx),
        };
        focus.focus(window, cx);
        cx.notify();
    }

    fn bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let editor = Tab::new().label(t("native.dock.editor"));
        let tabs = self.graphs.iter().enumerate().map(|(index, graph)| {
            let view = graph.view.read(cx);
            let board = view.board();
            let title = match board.map(|board| board.graph().title.trim()) {
                Some(title) if !title.is_empty() => SharedString::from(title.to_string()),
                _ => format!("#{}", view.id()).into(),
            };
            let icon = match board.and_then(|board| tab_icon(board.tab_state())) {
                Some((icon, tone, _)) => Icon::new(icon).text_color(tone_color(tone, cx)),
                None => Icon::new(IconName::Workflow),
            };
            Tab::new()
                .prefix(h_flex().pl_2().child(icon.small()))
                .label(title)
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |this, _, window, cx| this.close(index, window, cx)),
                )
                .suffix(
                    h_flex().pr_1().child(
                        Button::new(("fermer-graphe", index))
                            .ghost()
                            .xsmall()
                            .icon(IconName::X)
                            .tooltip(t("native.tab.close"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                // Sans cela, le clic activerait aussi l'onglet qu'il ferme.
                                cx.stop_propagation();
                                this.close(index, window, cx);
                            })),
                    ),
                )
        });
        let tabs: Vec<Tab> = std::iter::once(editor).chain(tabs).collect();
        TabBar::new("onglets-graphes")
            .selected_index(self.active.map_or(0, |index| index + 1))
            .children(tabs)
            .on_click(cx.listener(|this, index: &usize, window, cx| {
                this.show(index.checked_sub(1), window, cx);
            }))
    }
}

impl Render for CenterTabs {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content: AnyView = match self.active() {
            Some(view) => view.clone().into(),
            None => self.editor.clone().into(),
        };
        let body = v_flex().size_full();
        // Sans graphe ouvert, l'éditeur garde toute la place.
        let body = if self.graphs.is_empty() {
            body
        } else {
            body.child(self.bar(cx))
        };
        body.child(div().flex_1().min_h_0().child(content))
    }
}

/// Demande d'ouvrir un graphe, depuis une autre vue du projet.
pub fn open_graph(workspace: &Entity<Workspace>, id: i64, cx: &mut App) {
    workspace.update(cx, |_, cx| cx.emit(OpenGraph(id)));
}
