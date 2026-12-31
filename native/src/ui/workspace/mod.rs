//! Projet d'un onglet : le bandeau du bail, et son dock à trois volets (fichiers, recherche, Git et
//! tâches à gauche,
//! conversations à droite, terminaux en bas) autour de l'éditeur et des
//! graphes ouverts. Chaque onglet a son dock :
//! tailles, volets repliés et contenu survivent au changement d'onglet.

pub mod arrangement;
mod chrome;
mod identity;
pub mod layout;
mod panels;
mod recents;
#[cfg(all(test, unix))]
mod takeover_tests;
#[cfg(test)]
pub(super) mod tests;

use gpui::{
    App, AppContext, Context, Entity, IntoElement, ParentElement, Render, SharedString, Styled,
    Window, div,
};
use gpui_component::dock::DockArea;
use gpui_component::{ActiveTheme, Icon};
use ideuh_core::lease::Holder;

use super::conversations::ConversationsView;
use super::debug::{DebugView, StatusChanged};
use super::explorer::ExplorerView;
use super::git::changes::ChangesView;
use super::graph::tabs::CenterTabs;
use super::i18n::t_with;
use super::icons::IconName;
use super::orchestrate::OrchestrateView;
use super::problems::ProblemsView;
use super::refactor::RefactorView;
use super::search::SearchView;
use super::status::mcp::McpView;
use super::tasks::TasksView;
use super::terminal::TerminalsPanel;
use crate::app::{Status, Workspace};
use crate::editor::EditorView;

pub use arrangement::View;
use layout::Layout;
use recents::RecentFiles;

pub struct WorkspaceView {
    workspace: Entity<Workspace>,
    dock: Entity<DockArea>,
    layout: Entity<Layout>,
    explorer: Entity<ExplorerView>,
    editor: Entity<EditorView>,
    center: Entity<CenterTabs>,
    search: Entity<SearchView>,
    problems: Entity<ProblemsView>,
    changes: Entity<ChangesView>,
    tasks: Entity<TasksView>,
    terminals: Entity<TerminalsPanel>,
    conversations: Entity<ConversationsView>,
    debug: Entity<DebugView>,
    recents: Entity<RecentFiles>,
    /// Aperçu des refactorisations, par-dessus le dock.
    refactor: Entity<RefactorView>,
    /// Boîte « Orchestrer », par-dessus le dock.
    orchestrate: Entity<OrchestrateView>,
    /// Serveurs MCP du projet, affichés dans la barre des onglets.
    mcp: Entity<McpView>,
}

impl WorkspaceView {
    pub fn new(workspace: Entity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&workspace, |_, _, cx| cx.notify()).detach();
        let panels::Views {
            dock,
            layout,
            explorer,
            editor,
            center,
            search,
            problems,
            changes,
            tasks,
            conversations,
            debug,
            terminals,
        } = panels::dock(&workspace, window, cx);
        // Les commandes de débogage écoutées par la fenêtre dépendent de l'état de la session.
        cx.subscribe(&debug, |_, _, _: &StatusChanged, cx| cx.notify())
            .detach();
        // Le menu Affichage et les bascules de zones montrent la disposition.
        cx.observe(&layout, |_, _, cx| cx.notify()).detach();
        let refactor =
            cx.new(|cx| RefactorView::new(workspace.clone(), editor.clone(), window, cx));
        cx.observe(&refactor, |_, _, cx| cx.notify()).detach();
        let orchestrate =
            cx.new(|cx| OrchestrateView::new(workspace.clone(), center.clone(), window, cx));
        let recents = cx.new(|cx| RecentFiles::new(workspace.clone(), &editor, window, cx));
        let mcp = cx.new(|cx| McpView::new(workspace.clone(), conversations.clone(), cx));
        Self {
            mcp,
            refactor,
            orchestrate,
            recents,
            workspace,
            dock,
            layout,
            explorer,
            editor,
            center,
            search,
            problems,
            changes,
            tasks,
            terminals,
            conversations,
            debug,
        }
    }

    pub fn mcp(&self) -> &Entity<McpView> {
        &self.mcp
    }

    pub fn refactor(&self) -> &Entity<RefactorView> {
        &self.refactor
    }

    pub fn orchestrate(&self) -> &Entity<OrchestrateView> {
        &self.orchestrate
    }

    pub fn dock(&self) -> &Entity<DockArea> {
        &self.dock
    }

    pub fn explorer(&self) -> &Entity<ExplorerView> {
        &self.explorer
    }

    pub fn editor(&self) -> &Entity<EditorView> {
        &self.editor
    }

    /// L'éditeur et les graphes ouverts, dans le volet central.
    pub fn center(&self) -> &Entity<CenterTabs> {
        &self.center
    }

    pub fn tasks(&self) -> &Entity<TasksView> {
        &self.tasks
    }

    pub fn terminals(&self) -> &Entity<TerminalsPanel> {
        &self.terminals
    }

    pub fn conversations(&self) -> &Entity<ConversationsView> {
        &self.conversations
    }

    pub fn debug(&self) -> &Entity<DebugView> {
        &self.debug
    }

    /// Où sont les panneaux, et ce qui les déplace.
    pub fn layout(&self) -> &Entity<Layout> {
        &self.layout
    }

    pub fn changes(&self) -> &Entity<ChangesView> {
        &self.changes
    }

    pub fn recents(&self) -> &Entity<RecentFiles> {
        &self.recents
    }

    pub fn workspace(&self) -> &Entity<Workspace> {
        &self.workspace
    }

    /// La recherche du projet : saisie et résultats y restent quand une autre vue est affichée.
    #[cfg(test)]
    pub fn search(&self) -> &Entity<SearchView> {
        &self.search
    }

    /// Affiche la recherche et y place le curseur. La sélection de l'éditeur, sur une ligne, devient
    /// la recherche. Sans effet tant que le projet n'est pas ouvert.
    pub fn search_files(&self, window: &mut Window, cx: &mut App) {
        let state = self.editor.read(cx).active_state();
        let selection = state.map(|state| state.read(cx).selected_value().to_string());
        if self.focus_search(window, cx)
            && let Some(text) = selection.filter(|text| !text.is_empty() && !text.contains('\n'))
        {
            self.search
                .update(cx, |search, cx| search.set_query(text, window, cx));
        }
    }

    /// Affiche la recherche telle qu'on l'a laissée, ou replie sa zone si elle est à l'écran.
    pub fn toggle_search(&self, window: &mut Window, cx: &mut App) {
        if self.layout.read(cx).arrangement().is_shown(View::Search) {
            self.layout
                .update(cx, |layout, cx| layout.toggle(View::Search, window, cx));
        } else {
            self.focus_search(window, cx);
        }
    }

    fn focus_search(&self, window: &mut Window, cx: &mut App) -> bool {
        if *self.workspace.read(cx).status() != Status::Ready {
            return false;
        }
        self.show(View::Search, window, cx);
        self.search
            .update(cx, |search, cx| search.focus_query(window, cx));
        true
    }

    /// Montre les erreurs et les avertissements comptés par la barre d'état, même filtrés.
    pub fn show_problems(&self, window: &mut Window, cx: &mut App) {
        self.show(View::Problems, window, cx);
        self.problems
            .update(cx, |problems, cx| problems.show_counted(cx));
    }

    /// Met un panneau à l'écran, où qu'il soit rangé.
    pub fn show(&self, view: View, window: &mut Window, cx: &mut App) {
        self.layout
            .update(cx, |layout, cx| layout.show(view, window, cx));
    }
}

/// ` (application, PID n)`, sans ce que le fichier du bail ne dit pas (encore vide, par exemple).
fn who(holder: &Holder) -> String {
    let app = Some(holder.app.clone()).filter(|app| !app.is_empty());
    let pid = (holder.pid != 0).then(|| format!("PID {}", holder.pid));
    let known: Vec<String> = app.into_iter().chain(pid).collect();
    if known.is_empty() {
        String::new()
    } else {
        format!(" ({})", known.join(", "))
    }
}

/// Bandeau du bail : qui pilote le projet, ou pourquoi on ne le sait pas.
fn banner(workspace: &Workspace) -> Option<(IconName, SharedString)> {
    if let Some(holder) = workspace.driven_elsewhere() {
        let who = who(holder);
        let text = t_with("native.lease.driven_elsewhere", &[("who", &who)]);
        return Some((IconName::LockKeyhole, text));
    }
    let reason = workspace.lease_warning()?;
    let text = t_with("native.lease.unavailable", &[("reason", reason)]);
    Some((IconName::TriangleAlert, text))
}

impl Render for WorkspaceView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let workspace = self.workspace.read(cx);
        let theme = cx.theme();
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .children(banner(workspace).map(|(icon, text)| {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .text_sm()
                    .bg(theme.muted)
                    .child(Icon::new(icon).text_color(theme.warning))
                    .child(text)
            }))
            .child(div().flex_1().min_h_0().child(self.dock.clone()))
            .child(self.refactor.clone())
            .child(self.orchestrate.clone())
    }
}
