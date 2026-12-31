//! Onglets du volet central, sur une seule barre : graphes, pages, puis fichiers de l'éditeur. Rien
//! n'y est affiché qui ne soit une vraie destination.
//!
//! Un graphe s'ouvre par [`OpenGraph`], émis sur le [`Workspace`] du projet (le panneau Tâches), ou
//! à la demande du cœur (`GraphOpen` : un graphe créé par le MCP) ; une page, par [`OpenPage`].

use gpui::{
    AnyView, App, AppContext, Context, Entity, EntityId, EventEmitter, FocusHandle, Focusable,
    InteractiveElement, IntoElement, MouseButton, ParentElement, Render, SharedString, Styled,
    Subscription, Window, div, prelude::FluentBuilder, relative, rems,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::dock::DockArea;
use gpui_component::notification::Notification;
use gpui_component::tab::{Tab, TabBar};
use gpui_component::{ActiveTheme, Icon, Sizable, WindowExt, h_flex, v_flex};
use ideuh_core::core::{CoreEvent, ProjectEvent};

use super::GraphView;
use super::pages::{ClosePage, OpenPage, Page, PageShown, RenamePage};
use super::session::Session;
use crate::app::Workspace;
use crate::editor::{EditorView, Requested};
use crate::ui::git::Question;
use crate::ui::git::conflicts::ConflictsPage;
use crate::ui::i18n::t;
use crate::ui::icons::IconName;
use crate::ui::orchestrate::planner::Planner;
use crate::ui::skills::{self, OpenSkills, SkillsPage};
use crate::ui::state_style;
use crate::ui::style::{SPACE_SM, SPACE_XS};
use crate::ui::titlebar::icon_button;

/// Demande d'ouvrir un graphe du projet dans l'éditeur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenGraph(pub i64);

impl EventEmitter<OpenGraph> for Workspace {}

/// Une page ouverte depuis un nœud a fini : elle se ferme, et son nœud revient à l'écran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeavePage {
    pub key: String,
    pub graph: i64,
    pub node: String,
}

impl EventEmitter<LeavePage> for Workspace {}

struct Opened {
    view: Entity<GraphView>,
    /// L'onglet suit l'état et le titre de son graphe.
    _changes: Subscription,
}

/// Onglet affiché, par sa place parmi ceux de son genre.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shown {
    Editor,
    Graph(usize),
    Page(usize),
}

impl Shown {
    /// Ce qui est affiché une fois `closed` fermé : son voisin de gauche s'il l'était.
    fn after_closing(self, closed: Self, graphs: usize) -> Self {
        let left = |index: usize| index.checked_sub(1);
        match (self, closed) {
            (Self::Graph(shown), Self::Graph(gone)) if shown > gone => Self::Graph(shown - 1),
            (Self::Page(shown), Self::Page(gone)) if shown > gone => Self::Page(shown - 1),
            (Self::Graph(shown), Self::Graph(gone)) if shown == gone => {
                left(shown).map_or(Self::Editor, Self::Graph)
            }
            (Self::Page(shown), Self::Page(gone)) if shown == gone => left(shown)
                .map(Self::Page)
                .or(left(graphs).map(Self::Graph))
                .unwrap_or(Self::Editor),
            (shown, _) => shown,
        }
    }
}

/// Onglet d'une session précédente, prêt à rouvrir.
pub(super) enum Reopened {
    Graph(i64),
    Page(OpenPage),
}

/// Contenu du volet central : l'éditeur, puis un onglet par graphe et par page ouverts.
pub struct CenterTabs {
    workspace: Entity<Workspace>,
    editor: Entity<EditorView>,
    /// Planner du projet, commun à la boîte « Orchestrer » et aux graphes.
    planner: Entity<Planner>,
    /// Dernière page annoncée par [`PageShown`].
    announced: Option<String>,
    graphs: Vec<Opened>,
    /// Onglets fermés avec des modifications non appliquées : rouvrir le graphe les retrouve, comme
    /// dans la version Tauri.
    kept: Vec<Opened>,
    pages: Vec<Page>,
    shown: Shown,
    /// Graphes et pages consultés, du plus ancien au plus récent.
    seen: Vec<EntityId>,
    /// Le volet central : ses onglets et son contenu.
    focus: FocusHandle,
    /// Le volet a toute la place du projet.
    zoomed: bool,
    /// L'éditeur avait un fichier ouvert à son dernier changement.
    had_files: bool,
    /// Un onglet a été demandé : la session retrouvée ne change plus ce qui est affiché.
    asked: bool,
    /// Onglets gardés d'une session à l'autre.
    pub(super) session: Session,
    _subscriptions: [Subscription; 6],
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
            cx.subscribe_in(
                &workspace,
                window,
                |this, _, page: &OpenPage, window, cx| this.open_page(page, window, cx),
            ),
            cx.subscribe_in(
                &workspace,
                window,
                |this, _, leave: &LeavePage, window, cx| this.leave_page(leave, window, cx),
            ),
            // Un fichier demandé, même déjà ouvert, ramène à l'éditeur.
            cx.subscribe(&editor, |this, _, _: &Requested, cx| {
                this.shown = Shown::Editor;
                this.asked = true;
                cx.notify();
            }),
            // Ses onglets sont dessinés ici.
            cx.observe_in(&editor, window, |this, editor, window, cx| {
                let has_files = editor.read(cx).has_files();
                let emptied = std::mem::replace(&mut this.had_files, has_files) && !has_files;
                // Dernier fichier fermé : un graphe ou une page encore ouverts prennent la place.
                if emptied && this.shown == Shown::Editor && this.has_tabs() {
                    // Il a pu se fermer tout seul, supprimé du disque : la frappe en cours ailleurs
                    // (un terminal) ne part pas dans le graphe.
                    let here = this.focus.contains_focused(window, cx);
                    this.shown = this.fallback(cx);
                    if here {
                        this.focus_shown(window, cx);
                    }
                }
                cx.notify();
            }),
        ];
        let planner = cx.new(|_| Planner::new(workspace.clone(), window.window_handle()));
        cx.subscribe(&workspace, |this, _, renamed: &RenamePage, cx| {
            let mut pages = this.pages.iter_mut();
            if let Some(page) = pages.find(|page| page.key == renamed.key) {
                page.title = renamed.title.clone();
                cx.notify();
            }
        })
        .detach();
        cx.subscribe_in(
            &workspace,
            window,
            |this, _, over: &ClosePage, window, cx| {
                if let Some(index) = this.pages.iter().position(|page| page.key == over.key) {
                    this.drop_page(index, window, cx);
                }
            },
        )
        .detach();
        // Les réglages demandent la page sans connaître l'éditeur du projet.
        cx.subscribe(&workspace, |this, _, _: &OpenSkills, cx| {
            skills::open(&this.workspace, &this.editor, cx);
        })
        .detach();
        cx.observe_self(Self::announce).detach();
        Self {
            workspace,
            editor,
            planner,
            announced: None,
            graphs: Vec::new(),
            kept: Vec::new(),
            pages: Vec::new(),
            shown: Shown::Editor,
            seen: Vec::new(),
            focus: cx.focus_handle(),
            zoomed: false,
            had_files: false,
            asked: false,
            session: Session::default(),
            _subscriptions: subscriptions,
        }
    }

    pub fn focus(&self) -> &FocusHandle {
        &self.focus
    }

    /// Suit l'agrandissement du volet, que son bouton montre.
    pub fn follow_zoom(&mut self, dock: &Entity<DockArea>, cx: &mut Context<Self>) {
        cx.observe(dock, |this, dock, cx| {
            // Un autre volet agrandi cache celui-ci : seul le sien compte ici.
            let zoomed = dock.read(cx).is_zoomed();
            if this.zoomed != zoomed {
                this.zoomed = zoomed;
                cx.notify();
            }
        })
        .detach();
    }

    /// Ce qui est montré quand l'éditeur le serait : lui s'il a un fichier, sinon le dernier graphe
    /// ou la dernière page consultés.
    fn fallback(&self, cx: &App) -> Shown {
        if self.editor.read(cx).has_files() {
            return Shown::Editor;
        }
        let last = self.seen.iter().rev().find_map(|id| self.tab_of(*id));
        last.unwrap_or(Shown::Editor)
    }

    /// Onglet d'un graphe ou d'une page, par sa vue ; `None` s'il est fermé.
    fn tab_of(&self, view: EntityId) -> Option<Shown> {
        let graph = self.graphs.iter().position(|g| g.view.entity_id() == view);
        let page = || self.pages.iter().position(|p| p.view.entity_id() == view);
        graph.map(Shown::Graph).or_else(|| page().map(Shown::Page))
    }

    pub fn planner(&self) -> &Entity<Planner> {
        &self.planner
    }

    /// Graphe affiché ; `None` quand c'est l'éditeur ou une page.
    pub fn active(&self) -> Option<&Entity<GraphView>> {
        match self.shown {
            Shown::Graph(index) => self.graphs.get(index).map(|graph| &graph.view),
            _ => None,
        }
    }

    /// Clé de la page affichée ; `None` quand c'est l'éditeur ou un graphe.
    pub fn active_page(&self) -> Option<&str> {
        self.page().map(|page| page.key.as_str())
    }

    #[cfg(all(test, unix))]
    pub fn page_keys(&self) -> Vec<String> {
        self.pages.iter().map(|page| page.key.clone()).collect()
    }

    #[cfg(all(test, unix))]
    pub fn page_view<V: 'static>(&self, key: &str) -> Option<Entity<V>> {
        let page = self.pages.iter().find(|page| page.key == key)?;
        page.view.clone().downcast().ok()
    }

    /// Titre de l'onglet de la page affichée.
    #[cfg(test)]
    pub fn active_title(&self) -> Option<SharedString> {
        self.page().map(|page| page.title.clone())
    }

    /// Dit quelle page est à l'écran, quand ce n'est plus la même.
    fn announce(&mut self, cx: &mut Context<Self>) {
        let shown = self.active_page().map(String::from);
        if self.announced != shown {
            self.announced = shown.clone();
            self.workspace.update(cx, |_, cx| cx.emit(PageShown(shown)));
        }
    }

    fn page(&self) -> Option<&Page> {
        match self.shown {
            Shown::Page(index) => self.pages.get(index),
            _ => None,
        }
    }

    /// Affiche une page, dans son onglet si elle est déjà ouverte.
    fn open_page(&mut self, request: &OpenPage, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.pages.iter().position(|page| page.key == request.key);
        if let Some(index) = open {
            (request.again)(&self.pages[index].view, window, cx);
        }
        let index = self.page_tab(request, window, cx);
        self.show(Shown::Page(index), window, cx);
    }

    /// Place d'une page, ouverte sans être affichée si elle ne l'est pas déjà.
    fn page_tab(&mut self, page: &OpenPage, window: &mut Window, cx: &mut Context<Self>) -> usize {
        let open = self.pages.iter().position(|open| open.key == page.key);
        open.unwrap_or_else(|| {
            self.pages.push(Page::build(page, window, cx));
            self.pages.len() - 1
        })
    }

    /// Ferme la page et revient au nœud d'où elle a été ouverte, tel qu'il a été laissé.
    fn leave_page(&mut self, leave: &LeavePage, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.pages.iter().position(|page| page.key == leave.key) {
            self.pages.remove(index);
            let closed = Shown::Page(index);
            self.shown = self.shown.after_closing(closed, self.graphs.len());
        }
        self.open(leave.graph, window, cx);
        if let Some(graph) = self.active().cloned() {
            graph.update(cx, |graph, cx| graph.back_to(&leave.node, cx));
        }
    }

    /// Affiche un graphe, dans son onglet s'il est déjà ouvert.
    pub fn open(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let index = self.graph_tab(id, window, cx);
        self.show(Shown::Graph(index), window, cx);
    }

    /// Place d'un graphe, ouvert sans être affiché s'il ne l'est pas déjà.
    fn graph_tab(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) -> usize {
        let known = |graph: &Opened| graph.view.read(cx).id() == id;
        match self.graphs.iter().position(known) {
            Some(index) => index,
            None => {
                let opened = match self.kept.iter().position(known) {
                    Some(index) => self.kept.remove(index),
                    None => {
                        let (workspace, planner) = (self.workspace.clone(), self.planner.clone());
                        let view = cx.new(|cx| GraphView::new(workspace, planner, id, window, cx));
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
        }
    }

    /// Rouvre un onglet de la session d'avant, sans prendre le focus. `active` : c'était celui
    /// affiché ; il le redevient, sauf si l'utilisateur a demandé autre chose depuis.
    pub(super) fn reopen(
        &mut self,
        tab: Reopened,
        active: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (shown, view) = match tab {
            Reopened::Graph(id) => {
                let index = self.graph_tab(id, window, cx);
                (Shown::Graph(index), self.graphs[index].view.entity_id())
            }
            Reopened::Page(page) => {
                let index = self.page_tab(&page, window, cx);
                (Shown::Page(index), self.pages[index].view.entity_id())
            }
        };
        if active && !self.asked {
            self.shown = shown;
            self.seen.push(view);
        }
        cx.notify();
    }

    /// Graphes, puis pages, avec la place de l'onglet affiché ; `None` : l'éditeur.
    pub(super) fn opened(&self) -> (Vec<&Entity<GraphView>>, &[Page], Option<usize>) {
        let graphs: Vec<_> = self.graphs.iter().map(|graph| &graph.view).collect();
        let shown = match self.shown {
            Shown::Editor => None,
            Shown::Graph(index) => Some(index),
            Shown::Page(index) => Some(graphs.len() + index),
        };
        (graphs, &self.pages, shown)
    }

    pub(super) fn workspace(&self) -> &Entity<Workspace> {
        &self.workspace
    }

    pub(super) fn editor(&self) -> &Entity<EditorView> {
        &self.editor
    }

    /// Affiche un graphe tout juste créé, prêt à être modifié.
    pub fn open_editing(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        self.open(id, window, cx);
        if let Some(graph) = self.active().cloned() {
            graph.update(cx, |graph, cx| graph.edit_once_read(cx));
        }
    }

    /// Ferme l'onglet du graphe ou de la page affichés ; faux quand c'est l'éditeur.
    pub fn close_active(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match self.shown {
            Shown::Editor => return false,
            Shown::Graph(index) => self.close(index, window, cx),
            Shown::Page(index) => self.close_page(index, window, cx),
        }
        true
    }

    /// Un graphe ou une page a son onglet.
    pub fn has_tabs(&self) -> bool {
        !self.graphs.is_empty() || !self.pages.is_empty()
    }

    /// Ferme les graphes et les pages ; une résolution de conflits en cours demande confirmation.
    pub fn close_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // De la fin : les places restantes ne bougent pas.
        for index in (0..self.graphs.len()).rev() {
            self.close(index, window, cx);
        }
        for index in (0..self.pages.len()).rev() {
            self.close_page(index, window, cx);
        }
    }

    /// Ferme une page ; demande d'abord confirmation quand une résolution de conflits y est en
    /// cours.
    fn close_page(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(page) = self.pages.get(index) else {
            return;
        };
        let conflicts = page.view.clone().downcast::<ConflictsPage>();
        let skills = page.view.clone().downcast::<SkillsPage>();
        let question = if conflicts.is_ok_and(|page| page.read(cx).in_progress(cx)) {
            Question::new(
                t("native.git.conflicts.close.title"),
                t("native.git.conflicts.close.message"),
                t("native.git.conflicts.close.ok"),
            )
            .harmless()
        } else if skills.is_ok_and(|page| page.read(cx).is_dirty()) {
            Question::new(
                t("editor.unsaved.title"),
                t("native.skills.discard.close"),
                t("editor.unsaved.ok"),
            )
        } else {
            self.drop_page(index, window, cx);
            return;
        };
        // Déjà demandé.
        if window.has_active_dialog(cx) {
            return;
        }
        let (this, key) = (cx.weak_entity(), page.key.clone());
        question.ask(window, cx, move |window, cx| {
            let (this, key) = (this.clone(), key.clone());
            // Une fois la boîte fermée : elle rend le focus à la page.
            window.defer(cx, move |window, cx| {
                let _ = this.update(cx, |this, cx| {
                    // Les onglets ont pu bouger pendant la question.
                    if let Some(index) = this.pages.iter().position(|page| page.key == key) {
                        this.drop_page(index, window, cx);
                    }
                });
            });
        });
    }

    fn drop_page(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.pages.remove(index);
        self.closed(Shown::Page(index), window, cx);
    }

    /// Montre ce qui prend la place d'un onglet fermé ; le focus ne bouge que s'il était affiché.
    fn closed(&mut self, closed: Shown, window: &mut Window, cx: &mut Context<Self>) {
        let next = match self.shown.after_closing(closed, self.graphs.len()) {
            Shown::Editor if self.shown == closed => self.fallback(cx),
            next => next,
        };
        if self.shown == closed {
            self.show(next, window, cx);
        } else {
            self.shown = next;
            cx.notify();
        }
    }

    /// Ferme l'onglet d'un graphe supprimé.
    pub fn close_graph(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let known = |graph: &Opened| graph.view.read(cx).id() == id;
        if let Some(index) = self.graphs.iter().position(known) {
            // La suppression a pris du temps : le focus reste où l'utilisateur est allé depuis.
            let elsewhere = window.focused(cx);
            let elsewhere = elsewhere.filter(|_| !self.focus.contains_focused(window, cx));
            self.close(index, window, cx);
            if let Some(focus) = elsewhere {
                focus.focus(window, cx);
            }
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
        let saved = closed.view.update(cx, |view, cx| {
            view.close_window(cx);
            view.flush(cx)
        });
        let view = closed.view.read(cx);
        // Gardée aussi quand le cœur peut encore retenir ce qui part (graphe repris entre-temps).
        let held = saved && view.sync.may_hold();
        if held || view.board().is_some_and(|board| board.unapplied()) {
            self.kept.push(closed);
        } else if !saved {
            let note = Notification::warning(t("orchestrator.unsavedOnClose"));
            window.push_notification(note, cx);
        }
        self.closed(Shown::Graph(index), window, cx);
    }

    fn show(&mut self, shown: Shown, window: &mut Window, cx: &mut Context<Self>) {
        self.shown = shown;
        self.asked = true;
        let seen = match (self.active(), self.page()) {
            (Some(graph), _) => Some(graph.entity_id()),
            (_, Some(page)) => Some(page.view.entity_id()),
            _ => None,
        };
        if let Some(seen) = seen {
            let mut views = std::mem::take(&mut self.seen);
            views.retain(|view| *view != seen && self.tab_of(*view).is_some());
            views.push(seen);
            self.seen = views;
        }
        self.focus_shown(window, cx);
        cx.notify();
    }

    fn focus_shown(&self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = match (self.active(), self.page()) {
            (Some(graph), _) => graph.focus_handle(cx),
            (_, Some(page)) => page.focus.clone(),
            _ => self.editor.focus_handle(cx),
        };
        focus.focus(window, cx);
    }

    /// Au bout de la barre : ouvrir un fichier, les conversations, et agrandir le volet, qui n'a pas
    /// de barre du dock pour le faire.
    fn tools(&self, cx: &App) -> impl IntoElement + use<> {
        let (zoom, label) = match self.zoomed {
            true => (IconName::Minimize, "native.frame.zoomOut"),
            false => (IconName::Maximize, "native.frame.zoomIn"),
        };
        let button = |id, icon, label, command| {
            icon_button(id, icon, label, command, cx).debug_selector(move || id.into())
        };
        h_flex()
            .flex_none()
            .px(SPACE_SM)
            .gap(SPACE_XS)
            .child(button(
                "centre-fichier",
                IconName::FileSearch,
                "native.frame.openFile",
                "file.quickOpen",
            ))
            .child(button(
                "centre-conversations",
                IconName::MessagesSquare,
                "claude.conversations.title",
                "view.claude",
            ))
            .child(button("centre-agrandir", zoom, label, "layout.zoomCenter"))
    }

    fn bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tabs = self.graphs.iter().enumerate().map(|(index, graph)| {
            let view = graph.view.read(cx);
            let board = view.board();
            let title = match board.map(|board| board.graph().title.trim()) {
                Some(title) if !title.is_empty() => SharedString::from(title.to_string()),
                _ => format!("#{}", view.id()).into(),
            };
            let icon = match board.and_then(|board| state_style::graph_tab(board.tab_state())) {
                Some(state) => state.mark(gpui_component::Size::Small, cx),
                None => div().child(Icon::new(IconName::Workflow).small()),
            };
            Tab::new()
                .prefix(h_flex().pl_2().child(icon))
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
        let pages = self.pages.iter().enumerate().map(|(index, page)| {
            Tab::new()
                .prefix(h_flex().pl_2().child(Icon::new(page.icon).small()))
                .label(page.title.clone())
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |this, _, window, cx| this.close_page(index, window, cx)),
                )
                .suffix(
                    h_flex().pr_1().child(
                        Button::new(("fermer-page", index))
                            .ghost()
                            .xsmall()
                            .icon(IconName::X)
                            .tooltip(t("native.tab.close"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close_page(index, window, cx);
                            })),
                    ),
                )
        });
        let tabs: Vec<Tab> = tabs.chain(pages).collect();
        let graphs = self.graphs.len();
        let selected = match self.shown {
            Shown::Editor => None,
            Shown::Graph(index) => Some(index),
            Shown::Page(index) => Some(graphs + index),
        };
        TabBar::new("onglets-graphes")
            .when_some(selected, |bar, index| bar.selected_index(index))
            .children(tabs)
            .on_click(cx.listener(move |this, index: &usize, window, cx| {
                let shown = match index.checked_sub(graphs) {
                    None => Shown::Graph(*index),
                    Some(index) => Shown::Page(index),
                };
                this.show(shown, window, cx);
            }))
    }
}

impl Render for CenterTabs {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content: AnyView = match (self.active(), self.page()) {
            (Some(graph), _) => graph.clone().into(),
            (_, Some(page)) => page.view.clone(),
            _ => self.editor.clone().into(),
        };
        let own = self.has_tabs().then(|| self.bar(cx).into_any_element());
        let shown = self.shown == Shown::Editor;
        let files = self.editor.read(cx).has_files().then(|| {
            let editor = self.editor.clone();
            editor.update(cx, |editor, cx| {
                editor.tab_bar(shown, cx).into_any_element()
            })
        });
        // Les fichiers prennent la place qui reste ; les graphes gardent la leur, au plus la moitié.
        let alone = files.is_none();
        let empty = own.is_none() && alone;
        // Toujours là, même sans onglet : ses boutons ouvrent un fichier, et remettent à sa place un
        // volet agrandi.
        let bar = h_flex()
            .flex_none()
            .w_full()
            .min_h(rems(2.))
            .items_stretch()
            .bg(cx.theme().tab_bar)
            .children(own.map(|own| match alone {
                true => div().flex_1().min_w_0().child(own),
                false => div().flex_none().max_w(relative(0.5)).child(own),
            }))
            .children(files.map(|files| div().flex_1().min_w_0().child(files)))
            .child(
                h_flex()
                    .justify_end()
                    .when(empty, |tools| tools.flex_1())
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(self.tools(cx)),
            );
        let body = v_flex().size_full().child(bar);
        body.child(div().flex_1().min_h_0().child(content))
    }
}

/// Demande d'ouvrir un graphe, depuis une autre vue du projet.
pub fn open_graph(workspace: &Entity<Workspace>, id: i64, cx: &mut App) {
    workspace.update(cx, |_, cx| cx.emit(OpenGraph(id)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_a_tab_shows_its_left_neighbour() {
        use Shown::{Editor, Graph, Page};
        // Deux graphes restent.
        let after = |shown: Shown, closed| shown.after_closing(closed, 2);
        assert_eq!(after(Page(1), Page(1)), Page(0));
        assert_eq!(after(Page(0), Page(0)), Graph(1));
        assert_eq!(Page(0).after_closing(Page(0), 0), Editor);
        assert_eq!(after(Graph(0), Graph(0)), Editor);
        // Un autre onglet se ferme : le même reste affiché.
        assert_eq!(after(Page(2), Page(0)), Page(1));
        assert_eq!(after(Graph(1), Page(0)), Graph(1));
        assert_eq!(after(Page(1), Graph(0)), Page(1));
        assert_eq!(after(Editor, Graph(0)), Editor);
    }
}
