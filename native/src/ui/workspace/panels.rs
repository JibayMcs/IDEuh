//! Volets du dock d'un projet : l'explorateur, la recherche, les modifications Git, l'historique, les tâches, l'éditeur, les conversations, les terminaux, les problèmes et le débogage.

use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, ParentElement, Render, Styled, Window, div,
};
use gpui_component::ActiveTheme;
use gpui_component::dock::{BasePanel, DockArea, Panel, PanelEvent, panel_handle};
use ideuh_core::core::{CoreEvent, ProjectEvent};

use super::super::conversations::{ConversationsView, Found};
use super::super::debug::{DebugView, ShowPanel};
use super::super::explorer::{ExplorerView, IgnoreChanged, RevealInTree};
use super::super::git::changes::ChangesView;
use super::super::git::history::HistoryView;
use super::super::graph::pages::OpenPage;
use super::super::graph::tabs::{CenterTabs, OpenGraph};
use super::super::i18n::{t, t_with};
use super::super::main_window::project_name;
use super::super::problems::ProblemsView;
use super::super::search::SearchView;
use super::super::tasks::{ShowChanges, TasksView};
use super::super::terminal::{Reveal, TerminalsPanel};
use super::arrangement::View;
use super::chrome;
use super::layout::{Layout, Panels};
use crate::app::commands::OpenFile;
use crate::app::{Status, Workspace};
use crate::editor::{EditorView, Requested};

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

    /// Seul au centre, ses propres onglets suffisent : « Éditeur » n'y apprend rien.
    fn title_bar(&self, _: &App) -> bool {
        false
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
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

/// Montre dans l'arbre les fichiers demandés par les autres vues.
fn reveal_in_tree(
    layout: &Entity<Layout>,
    workspace: &Entity<Workspace>,
    explorer: &Entity<ExplorerView>,
    window: &mut Window,
    cx: &mut App,
) {
    let (layout, explorer) = (layout.downgrade(), explorer.downgrade());
    window
        .subscribe(workspace, cx, move |_, file: &RevealInTree, window, cx| {
            let _ = layout.update(cx, |layout, cx| layout.show(View::Files, window, cx));
            let _ = explorer.update(cx, |tree, cx| tree.reveal_in_tree(&file.0, window, cx));
        })
        .detach();
}

/// Affiche un panneau quand il demande à être vu, par l'événement `E` de `from`.
fn reveal_requested<P: 'static + EventEmitter<E>, E: 'static>(
    layout: &Entity<Layout>,
    from: &Entity<P>,
    view: View,
    window: &mut Window,
    cx: &mut App,
) {
    let layout = layout.downgrade();
    window
        .subscribe(from, cx, move |_, _: &E, window, cx| {
            let _ = layout.update(cx, |layout, cx| layout.show(view, window, cx));
        })
        .detach();
}

/// Demander l'historique montre aussi ses commits, au centre.
fn show_commits(layout: &Entity<Layout>, history: &Entity<HistoryView>, cx: &mut App) {
    let history = history.downgrade();
    cx.subscribe(layout, move |_, chosen: &super::layout::Chosen, cx| {
        if chosen.0 == View::History {
            let _ = history.update(cx, |history, cx| history.show_commits(cx));
        }
    })
    .detach();
}

/// Ce qui s'ouvre au centre (fichier, graphe, page) réaffiche l'éditeur masqué, comme dans la
/// version Tauri.
fn reveal_center(
    layout: &Entity<Layout>,
    workspace: &Entity<Workspace>,
    editor: &Entity<EditorView>,
    window: &mut Window,
    cx: &mut App,
) {
    reveal_requested::<_, Requested>(layout, editor, View::Editor, window, cx);
    reveal_requested::<_, OpenGraph>(layout, workspace, View::Editor, window, cx);
    reveal_requested::<_, OpenPage>(layout, workspace, View::Editor, window, cx);
    let layout = layout.downgrade();
    window
        .subscribe(workspace, cx, move |_, event: &CoreEvent, window, cx| {
            if let CoreEvent::Project {
                event: ProjectEvent::GraphOpen { .. },
                ..
            } = event
            {
                let _ = layout.update(cx, |layout, cx| layout.show(View::Editor, window, cx));
            }
        })
        .detach();
}

/// Le dock d'un projet et les vues de ses volets que le reste de la fenêtre commande.
pub struct Views {
    pub dock: Entity<DockArea>,
    pub layout: Entity<Layout>,
    pub explorer: Entity<ExplorerView>,
    pub editor: Entity<EditorView>,
    pub center: Entity<CenterTabs>,
    pub search: Entity<SearchView>,
    pub problems: Entity<ProblemsView>,
    pub changes: Entity<ChangesView>,
    pub tasks: Entity<TasksView>,
    pub conversations: Entity<ConversationsView>,
    pub debug: Entity<DebugView>,
    pub terminals: Entity<TerminalsPanel>,
}

/// Le dock d'un projet, dans la disposition enregistrée.
pub fn dock(workspace: &Entity<Workspace>, window: &mut Window, cx: &mut App) -> Views {
    let id = workspace.read(cx).id().to_string();
    let (area, owner) = chrome::dock_area(format!("projet-{id}"), window, cx);
    let editor = cx.new(|cx| EditorView::new(workspace.clone(), window, cx));
    open_requested(workspace, &editor, window, cx);
    let explorer = cx.new(|cx| ExplorerView::new(workspace.clone(), editor.clone(), window, cx));
    let search = cx.new(|cx| SearchView::new(workspace.clone(), editor.clone(), window, cx));
    let changes = cx.new(|cx| ChangesView::new(workspace.clone(), editor.clone(), window, cx));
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
    let debug = {
        let (editor, terminals) = (editor.clone(), terminals.clone());
        cx.new(|cx| DebugView::new(workspace.clone(), editor, terminals, window, cx))
    };
    let tabs = cx.new(|cx| CenterTabs::new(workspace.clone(), editor.clone(), window, cx));
    let tasks = {
        let (tabs, terminals) = (tabs.clone(), terminals.clone());
        let git = changes.read(cx).git().clone();
        cx.new(|cx| TasksView::new(workspace.clone(), tabs, terminals, git, window, cx))
    };
    let center = cx.new(|cx: &mut Context<Center>| {
        cx.observe(workspace, |_, _, cx| cx.notify()).detach();
        Center {
            workspace: workspace.clone(),
            tabs: tabs.clone(),
            focus: tabs.read(cx).focus().clone(),
        }
    });
    let problems = cx.new(|cx| ProblemsView::new(workspace.clone(), editor.clone(), cx));
    let panels: Panels = [
        panel_handle(center),
        panel_handle(explorer.clone()),
        panel_handle(search.clone()),
        panel_handle(changes.clone()),
        panel_handle(history.clone()),
        panel_handle(tasks.clone()),
        panel_handle(conversations.clone()),
        panel_handle(terminals.clone()),
        panel_handle(problems.clone()),
        panel_handle(debug.clone()),
    ]
    .into_iter()
    .filter_map(|panel| Some((View::from_panel(panel.panel_name(cx))?, panel)))
    .collect();
    let layout = cx.new(|cx| Layout::new(area.clone(), panels, window, cx));
    // Une seule disposition par dock : la place est libre.
    let _ = owner.set(layout.downgrade());
    tabs.update(cx, |tabs, cx| {
        tabs.follow_zoom(&area, cx);
        tabs.follow_session(&changes, &history, window, cx);
    });
    show_commits(&layout, &history, cx);
    reveal_requested::<_, Reveal>(&layout, &terminals, View::Terminal, window, cx);
    reveal_requested::<_, ShowPanel>(&layout, &debug, View::Debug, window, cx);
    reveal_requested::<_, ShowChanges>(&layout, &tasks, View::Changes, window, cx);
    {
        let layout = layout.downgrade();
        window
            .subscribe(&conversations, cx, move |_, _: &Found, window, cx| {
                let _ = layout.update(cx, |layout, cx| layout.found_sessions(window, cx));
            })
            .detach();
    }
    reveal_in_tree(&layout, workspace, &explorer, window, cx);
    reveal_center(&layout, workspace, &editor, window, cx);
    Views {
        dock: area,
        layout,
        explorer,
        editor,
        center: tabs,
        search,
        problems,
        changes,
        tasks,
        conversations,
        debug,
        terminals,
    }
}
