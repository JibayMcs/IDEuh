//! Volets du dock d'un projet : l'explorateur, les modifications Git, l'historique, les tâches, l'éditeur, les conversations, les terminaux, les problèmes et le débogage.

use gpui::{
    App, AppContext, Context, Entity, EntityId, EventEmitter, FocusHandle, Focusable,
    InteractiveElement, IntoElement, ParentElement, Render, Styled, Window, div, px,
};
use gpui_component::ActiveTheme;
use gpui_component::dock::{
    BasePanel, DockArea, DockLayout, DockPlacement, DockSkin, Panel, PanelEvent, panel_handle,
};

use super::super::conversations::ConversationsView;
use super::super::debug::{DebugView, ShowPanel};
use super::super::explorer::{ExplorerView, IgnoreChanged, RevealInTree};
use super::super::git::changes::ChangesView;
use super::super::git::history::HistoryView;
use super::super::graph::tabs::CenterTabs;
use super::super::i18n::{t, t_with};
use super::super::main_window::project_name;
use super::super::problems::ProblemsView;
use super::super::tasks::TasksView;
use super::super::terminal::{Reveal, TerminalsPanel};
use crate::app::commands::OpenFile;
use crate::app::{Status, Workspace};
use crate::editor::EditorView;

/// Volet central : l'éditeur et les graphes ouverts, une fois le projet ouvert.
struct Center {
    workspace: Entity<Workspace>,
    tabs: Entity<CenterTabs>,
    focus: FocusHandle,
}

impl EventEmitter<PanelEvent> for Center {}

impl Focusable for Center {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl BasePanel for Center {
    /// Nom enregistré dans une disposition : à ne plus changer.
    fn panel_name(&self) -> &'static str {
        "ideuh.editor"
    }

    fn closable(&self, _: &App) -> bool {
        false
    }
}

impl Panel for Center {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        t("native.dock.editor")
    }
}

impl Render for Center {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let body = div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .text_color(muted);
        let workspace = self.workspace.read(cx);
        if *workspace.status() == Status::Ready {
            return body.items_stretch().child(self.tabs.clone());
        }
        // Projet pas encore ouvert : son nom et la raison, à la place de l'éditeur.
        let name = workspace.root().map(project_name).unwrap_or_default();
        let state = match workspace.status() {
            Status::Opening => Some(t("native.workspace.opening")),
            Status::Failed(reason) => {
                Some(t_with("native.workspace.failed", &[("reason", reason)]))
            }
            Status::Empty | Status::Ready => None,
        };
        body.child(
            div()
                .text_xl()
                .text_color(cx.theme().foreground)
                .child(name),
        )
        .children(state.map(|text| div().child(text)))
    }
}

/// Ouvre dans l'éditeur les fichiers demandés par Ctrl+P, Ctrl+T et la recherche.
fn open_requested(
    workspace: &Entity<Workspace>,
    editor: &Entity<EditorView>,
    window: &mut Window,
    cx: &mut App,
) {
    let editor = editor.downgrade();
    window
        .subscribe(workspace, cx, move |_, file: &OpenFile, window, cx| {
            let _ = editor.update(cx, |editor, cx| {
                let target = file.position.map(Into::into);
                editor.open_at(file.path.clone(), target, window, cx);
            });
        })
        .detach();
}

/// Déplie un côté du dock et y affiche un volet.
fn show(
    area: &Entity<DockArea>,
    side: DockPlacement,
    panel: EntityId,
    window: &mut Window,
    cx: &mut App,
) {
    area.update(cx, |area, cx| {
        if !area.is_dock_open(side) {
            area.toggle_dock(side, window, cx);
        }
        area.select_panel(panel.into(), window, cx);
    });
}

/// Déplie le bas du dock et y affiche un volet.
pub fn show_bottom(area: &Entity<DockArea>, panel: EntityId, window: &mut Window, cx: &mut App) {
    show(area, DockPlacement::Bottom, panel, window, cx);
}

/// Montre dans l'arbre les fichiers demandés par les autres vues.
fn reveal_in_tree(
    workspace: &Entity<Workspace>,
    area: &Entity<DockArea>,
    explorer: &Entity<ExplorerView>,
    window: &mut Window,
    cx: &mut App,
) {
    let (area, explorer) = (area.downgrade(), explorer.downgrade());
    window
        .subscribe(workspace, cx, move |_, file: &RevealInTree, window, cx| {
            if let (Some(area), Some(explorer)) = (area.upgrade(), explorer.upgrade()) {
                show(&area, DockPlacement::Left, explorer.entity_id(), window, cx);
                explorer.update(cx, |tree, cx| tree.reveal_in_tree(&file.0, window, cx));
            }
        })
        .detach();
}

/// Affiche un volet du bas quand il demande à être vu, par l'événement `E`.
fn reveal_requested<P: Panel + EventEmitter<E>, E: 'static>(
    area: &Entity<DockArea>,
    panel: &Entity<P>,
    window: &mut Window,
    cx: &mut App,
) {
    let area = area.downgrade();
    window
        .subscribe(panel, cx, move |panel, _: &E, window, cx| {
            if let Some(area) = area.upgrade() {
                show_bottom(&area, panel.entity_id(), window, cx);
            }
        })
        .detach();
}

/// Le dock d'un projet et les vues de ses volets que le reste de la fenêtre commande.
pub struct Views {
    pub dock: Entity<DockArea>,
    pub explorer: Entity<ExplorerView>,
    pub editor: Entity<EditorView>,
    pub center: Entity<CenterTabs>,
    pub tasks: Entity<TasksView>,
    pub conversations: Entity<ConversationsView>,
    pub debug: Entity<DebugView>,
    pub terminals: Entity<TerminalsPanel>,
}

/// Le dock d'un projet : l'éditeur au centre, et ses trois volets.
pub fn dock(workspace: &Entity<Workspace>, window: &mut Window, cx: &mut App) -> Views {
    let id = workspace.read(cx).id().to_string();
    let (area, _) = DockSkin::dock_area(format!("projet-{id}"), Some(1), window, cx);
    let editor = cx.new(|cx| EditorView::new(workspace.clone(), window, cx));
    open_requested(workspace, &editor, window, cx);
    let explorer = cx.new(|cx| ExplorerView::new(workspace.clone(), editor.clone(), window, cx));
    let changes = cx.new(|cx| ChangesView::new(workspace.clone(), editor.clone(), window, cx));
    reveal_in_tree(workspace, &area, &explorer, window, cx);
    editor.update(cx, |editor, _| editor.set_changes(changes.downgrade()));
    {
        let git = changes.read(cx).git().downgrade();
        cx.subscribe(&explorer, move |_, _: &IgnoreChanged, cx| {
            let _ = git.update(cx, |git, cx| git.refresh(cx));
        })
        .detach();
    }
    let conversations = cx.new(|cx| ConversationsView::new(workspace.clone(), window, cx));
    conversations.update(cx, |view, _| view.set_changes(changes.downgrade()));
    changes.update(cx, |view, cx| view.set_conversations(&conversations, cx));
    let terminals = cx.new(|cx| TerminalsPanel::new(workspace.clone(), window, cx));
    let history = {
        let git = changes.read(cx).git().clone();
        cx.new(|cx| HistoryView::new(git, editor.clone(), window, cx))
    };
    let debug = cx.new(|cx| DebugView::new(workspace.clone(), editor.clone(), window, cx));
    reveal_requested::<_, Reveal>(&area, &terminals, window, cx);
    reveal_requested::<_, ShowPanel>(&area, &debug, window, cx);
    let tabs = cx.new(|cx| CenterTabs::new(workspace.clone(), editor.clone(), window, cx));
    let tasks = {
        let (tabs, terminals) = (tabs.clone(), terminals.clone());
        cx.new(|cx| TasksView::new(workspace.clone(), tabs, terminals, window, cx))
    };
    let center = cx.new(|cx: &mut Context<Center>| {
        cx.observe(workspace, |_, _, cx| cx.notify()).detach();
        Center {
            workspace: workspace.clone(),
            tabs: tabs.clone(),
            focus: cx.focus_handle(),
        }
    });
    let center = DockLayout::tabs().panel_view(panel_handle(center), cx);
    let files = DockLayout::tabs()
        .panel_view(panel_handle(explorer.clone()), cx)
        .panel_view(panel_handle(changes), cx)
        .panel_view(panel_handle(history), cx)
        .panel_view(panel_handle(tasks.clone()), cx);
    let right = DockLayout::tabs().panel_view(panel_handle(conversations.clone()), cx);
    let problems = cx.new(|cx| ProblemsView::new(workspace.clone(), editor.clone(), cx));
    let bottom = DockLayout::tabs()
        .panel_view(panel_handle(terminals.clone()), cx)
        .panel_view(panel_handle(problems), cx)
        .panel_view(panel_handle(debug.clone()), cx);
    let docks = [
        (DockPlacement::Left, files, 260.),
        (DockPlacement::Right, right, 360.),
        (DockPlacement::Bottom, bottom, 220.),
    ];
    area.update(cx, |area, cx| {
        area.set_center(DockLayout::h_split().child(center, None), window, cx);
        for (placement, layout, size) in docks {
            area.set_dock(placement, layout, window, cx);
            area.set_dock_size(placement, px(size), window, cx);
        }
    });
    Views {
        dock: area,
        explorer,
        editor,
        center: tabs,
        tasks,
        conversations,
        debug,
        terminals,
    }
}
