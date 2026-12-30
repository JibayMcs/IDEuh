//! Volet des terminaux d'un projet : un onglet par terminal, recherche dans l'historique, menus.
//! Les processus sont au cœur (`ideuh_core::pty`), rattachés à l'onglet du projet ; le terminal
//! lui-même (émulation, dessin, clavier, souris) est dans [`crate::terminal`].
//!
//! Le nombre de terminaux est enregistré dans la session du projet, comme dans la version Tauri
//! (`ideuh_core::local_store`) : à la réouverture, autant de shells reviennent. Un programme ne
//! démarre qu'au premier affichage de son terminal. Les conversations et les sessions de tâches
//! ouvertes le sont aussi ([`sessions`]), mais arrêtées : rien n'est relancé sans l'utilisateur.

mod panel;
mod sessions;
pub(super) mod tabs;
#[cfg(test)]
mod tests;

use std::cell::Cell;
use std::ops::Range;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, SharedString,
    Subscription, Task, Window,
};
use gpui_component::WindowExt;
use gpui_component::input::{InputEvent, InputState};
use gpui_component::notification::Notification;
use ideuh_core::core::{CoreEvent, executor};
use ideuh_core::local_store::OpenConversations;
use ideuh_core::run::RunConfig;
use ideuh_core::settings::Settings;
use ideuh_core::tasks::{Autonomy, TaskInfo};
use ideuh_core::{guard, local_store};

use super::i18n::{t, t_with};
use crate::app::commands::OpenFile;
use crate::app::saver::Saver;
use crate::app::terminals::{SessionShown, TerminalCommand, TerminalRequest};
use crate::app::{self, Status, Workspace};
use crate::terminal::hosted::{self, Launch};
use crate::terminal::{self, Ended, Prepared, Style, TerminalEvent, TerminalView};

/// Terminaux rouverts au plus : un fichier abîmé ne doit pas en lancer des milliers.
const RESTORED_MAX: u32 = 32;
/// Une alerte de cloche au plus par intervalle.
const BELL_INTERVAL: Duration = Duration::from_secs(2);

/// À appeler une fois, avant la première fenêtre.
pub fn init(cx: &mut App) {
    terminal::bind_keys(cx);
}

/// Le volet doit être montré : le dock le déplie.
pub struct Reveal;

/// Une conversation est repartie dans son terminal (Entrée après sa fin), avec ces options. Émis
/// par le [`Workspace`] du projet, pour le panneau des conversations.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionPrepared {
    pub session: String,
    pub prepared: Prepared,
}

/// Texte à coller dans le terminal d'une session, sans le montrer ni le valider. Demandé au
/// [`Workspace`] du projet : seul le terminal sait si son programme accepte un collage encadré.
#[derive(Debug, Clone, PartialEq)]
pub struct PasteInto {
    pub session: String,
    pub text: String,
}

impl EventEmitter<SessionPrepared> for Workspace {}
impl EventEmitter<PasteInto> for Workspace {}

/// Ce qu'un onglet lance, puis relance.
struct Program {
    /// Commande déjà préparée, pour le premier lancement seulement.
    first: Option<Launch>,
    launch: Launch,
}

impl From<Launch> for Program {
    fn from(launch: Launch) -> Self {
        Self {
            first: None,
            launch,
        }
    }
}

struct Tab {
    id: u64,
    view: Entity<TerminalView>,
    /// Nom donné par l'utilisateur.
    name: Option<SharedString>,
    /// Titre de la conversation ou de la tâche ; un simple shell est numéroté.
    title: Option<SharedString>,
    /// Session de la conversation ou de la tâche.
    session: Option<String>,
    /// Configuration d'exécution que l'onglet a lancée.
    run: Option<String>,
    /// Session lancée sans demande de permissions.
    bypass: bool,
    /// Simple shell, le seul à revenir à la réouverture du projet.
    shell: bool,
    /// Worktree où ce shell a été ouvert ; il n'existera peut-être plus à la réouverture.
    worktree: Option<String>,
    /// La cloche a sonné hors de la vue de l'utilisateur.
    bell: bool,
    _events: Subscription,
}

struct SearchBar {
    input: Entity<InputState>,
    /// La saisie n'est nulle part dans le terminal.
    missing: bool,
    _events: Subscription,
}

struct Renaming {
    tab: u64,
    input: Entity<InputState>,
    _events: Subscription,
}

pub struct TerminalsPanel {
    workspace: Entity<Workspace>,
    tabs: Vec<Tab>,
    active: usize,
    next_id: u64,
    style: Style,
    /// Reçoit le focus quand il n'y a aucun terminal.
    focus: FocusHandle,
    search: Option<SearchBar>,
    renaming: Option<Renaming>,
    /// Lecture du nombre de terminaux à rouvrir ; rien n'est enregistré avant.
    restoring: Option<Task<()>>,
    restored: bool,
    /// Un onglet a été demandé ou choisi : les sessions d'avant ne changent plus celui affiché.
    chosen: bool,
    /// Dernier nombre enregistré, et enregistrement en cours.
    saved: u32,
    saving: Option<Task<()>>,
    /// Dernière session montrée.
    last_session: Option<String>,
    /// Dernières sessions enregistrées ; `None` tant que celles d'avant ne sont pas lues.
    saved_sessions: Option<OpenConversations>,
    sessions_saver: Option<Saver<OpenConversations>>,
    /// Sessions d'avant au-delà de [`RESTORED_MAX`] : sans onglet, mais gardées enregistrées.
    held_sessions: Vec<String>,
    last_bell: Option<Instant>,
}

impl EventEmitter<Reveal> for TerminalsPanel {}

fn style(settings: &Settings) -> Style {
    let family = settings.editor.font_family.trim();
    Style {
        font_family: (!family.is_empty()).then(|| family.to_string().into()),
        // Mêmes bornes que le panneau des réglages, au cas où le fichier serait modifié à la main.
        font_size: Some(settings.terminal.font_size.clamp(8, 32) as f32),
        scrollback: settings.terminal.scrollback as usize,
        follow_theme: true,
    }
}

impl TerminalsPanel {
    pub fn new(workspace: Entity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe_in(&workspace, window, |this, _, window, cx| {
            this.restore(window, cx)
        })
        .detach();
        cx.subscribe_in(
            &workspace,
            window,
            |this, _, request: &TerminalRequest, window, cx| {
                this.requested(request, window, cx);
            },
        )
        .detach();
        cx.subscribe(&workspace, |this, _, paste: &PasteInto, cx| {
            this.paste_into(paste, cx);
        })
        .detach();
        cx.subscribe(&app::state(cx), |this, _, event: &CoreEvent, cx| {
            if let CoreEvent::SettingsChanged(settings) = event {
                this.style = style(settings);
                for tab in &this.tabs {
                    let style = this.style.clone();
                    tab.view.update(cx, |view, cx| view.set_style(style, cx));
                }
            }
        })
        .detach();
        let style = style(&workspace.read(cx).core().settings.get());
        let mut this = Self {
            workspace,
            tabs: Vec::new(),
            active: 0,
            next_id: 0,
            style,
            focus: cx.focus_handle(),
            search: None,
            renaming: None,
            restoring: None,
            restored: false,
            chosen: false,
            saved: 0,
            saving: None,
            last_session: None,
            saved_sessions: None,
            sessions_saver: None,
            held_sessions: Vec::new(),
            last_bell: None,
        };
        this.restore(window, cx);
        this
    }

    /// Racine du projet, telle que la version Tauri la nommait dans ses données.
    fn root(&self, cx: &App) -> Option<String> {
        let workspace = self.workspace.read(cx);
        let ready = *workspace.status() == Status::Ready;
        ready.then(|| {
            workspace
                .root()
                .map(|root| root.to_string_lossy().into_owned())
        })?
    }

    // -----------------------------------------------------------------------
    // Session du projet
    // -----------------------------------------------------------------------

    /// Rouvre les terminaux de la dernière session, une fois le projet ouvert : un au moins.
    fn restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.restored || self.restoring.is_some() {
            return;
        }
        let Some(root) = self.root(cx) else { return };
        let core = self.workspace.read(cx).core().clone();
        let asked = root.clone();
        let (count_core, count_root) = (core.clone(), asked.clone());
        let reading =
            executor::spawn_blocking(move || local_store::terminals(&count_core, &count_root));
        let sessions = executor::spawn(sessions::earlier(core, asked));
        self.restoring = Some(cx.spawn_in(window, async move |this, cx| {
            let count = match reading.await {
                Ok(Ok(count)) => count,
                Ok(Err(e)) => {
                    eprintln!("[ideuh] terminaux non retrouvés : {e}");
                    None
                }
                Err(_) => None,
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.restored = true;
                this.saved = count.unwrap_or(0);
                // Un terminal demandé entre-temps reste affiché, après les autres.
                let asked = this.tabs.len();
                for index in 0..this.saved.clamp(1, RESTORED_MAX) as usize {
                    let launch = Launch::Shell { cwd: root.clone() };
                    let tab = this.tab(launch, None, None, window, cx);
                    this.tabs.insert(index, tab);
                }
                let restored = this.tabs.len() - asked;
                this.active = match asked {
                    0 => restored - 1,
                    _ => this.active + restored,
                };
                this.changed(cx);
            });
            // Lire les conversations peut être long : les shells n'attendent pas.
            if let Ok(Some(earlier)) = sessions.await {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.restore_sessions(earlier, window, cx);
                });
            }
        }));
    }

    /// Les onglets ont changé : redessine, et enregistre leur nombre s'il est nouveau.
    fn changed(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        self.save_sessions();
        if self.saving.is_some() || !self.restored || count(&self.tabs) == self.saved {
            return;
        }
        let Some(root) = self.root(cx) else { return };
        let core = self.workspace.read(cx).core().clone();
        // Une écriture à la fois : la dernière enregistrée est toujours la plus récente.
        self.saving = Some(cx.spawn(async move |this, cx| {
            loop {
                let next = this.update(cx, |this, _| {
                    let count = count(&this.tabs);
                    let due = count != this.saved;
                    this.saved = count;
                    if !due {
                        this.saving = None;
                    }
                    due.then_some(count)
                });
                let Ok(Some(count)) = next else { break };
                let (core, root) = (core.clone(), root.clone());
                let save = move || local_store::save_terminals(&core, &root, count);
                if let Ok(Err(e)) = executor::spawn_blocking(save).await {
                    eprintln!("[ideuh] terminaux non enregistrés : {e}");
                }
            }
        }));
    }

    // -----------------------------------------------------------------------
    // Onglets
    // -----------------------------------------------------------------------

    fn tab(
        &mut self,
        program: impl Into<Program>,
        title: Option<SharedString>,
        session: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Tab {
        let Program { first, launch } = program.into();
        self.next_id += 1;
        let id = self.next_id;
        let workspace = self.workspace.read(cx);
        let (core, owner) = (workspace.core().clone(), workspace.id().clone());
        // Fichiers des liens : le dossier de lancement (worktree d'une tâche), puis le projet.
        let launched_in = match &launch {
            Launch::Shell { cwd }
            | Launch::Command { cwd, .. }
            | Launch::Line { cwd, .. }
            | Launch::Task { cwd, .. }
            | Launch::Conversation { root: cwd, .. } => cwd,
        };
        let shell = matches!(launch, Launch::Shell { .. });
        let mut dirs = vec![PathBuf::from(launched_in)];
        dirs.extend(workspace.root().map(PathBuf::from));
        dirs.dedup();
        let first = Cell::new(first);
        let start = Box::new(move |setup| {
            let launch = first.take().unwrap_or_else(|| launch.clone());
            Ok(hosted::spawn(&core, &owner, launch, setup))
        });
        let style = self.style.clone();
        let view = cx.new(|cx| TerminalView::embedded(start, style, dirs, cx));
        let events = cx.subscribe_in(&view, window, move |this, _, event, window, cx| {
            this.on_event(id, event, window, cx);
        });
        Tab {
            id,
            view,
            name: None,
            title,
            session,
            run: None,
            bypass: false,
            shell,
            worktree: None,
            bell: false,
            _events: events,
        }
    }

    /// Nouveau shell à la racine du projet, affiché et prêt à recevoir la saisie.
    pub fn new_shell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(cwd) = self.root(cx) {
            let tab = self.tab(Launch::Shell { cwd }, None, None, window, cx);
            self.push(tab, window, cx);
        }
    }

    /// Shell dans le worktree d'une tâche ; déjà ouvert, il est montré.
    pub fn open_worktree(
        &mut self,
        cwd: &str,
        title: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self.of_worktree(cwd) {
            return self.show(index, window, cx);
        }
        let launch = Launch::Shell { cwd: cwd.into() };
        let mut tab = self.tab(launch, Some(title), None, window, cx);
        tab.shell = false;
        tab.worktree = Some(cwd.into());
        self.push(tab, window, cx);
    }

    fn of_worktree(&self, cwd: &str) -> Option<usize> {
        let there = |tab: &Tab| tab.worktree.as_deref() == Some(cwd);
        self.tabs.iter().position(there)
    }

    /// Ferme le shell d'un worktree qui va être supprimé.
    pub fn close_worktree(&mut self, cwd: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.of_worktree(cwd) {
            self.close_tab(index, window, cx);
        }
    }

    // -----------------------------------------------------------------------
    // Configurations d'exécution
    // -----------------------------------------------------------------------

    /// Lance une configuration sans déboguer. Déjà ouverte, elle repart à la place de son
    /// onglet.
    pub fn run_config(&mut self, config: &RunConfig, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut cwd) = self.root(cx).map(PathBuf::from) else {
            return;
        };
        if !config.cwd.is_empty() {
            cwd.push(&config.cwd);
        }
        let env = config.env.iter().map(|(k, v)| (k.clone(), v.clone()));
        let launch = Launch::Line {
            line: config.command.clone(),
            cwd: cwd.to_string_lossy().into_owned(),
            env: env.collect(),
        };
        let title = config.name.clone().into();
        let mut tab = self.tab(launch, Some(title), None, window, cx);
        tab.run = Some(config.id.clone());
        let known = self.of_run(&config.id);
        let replaced = known.and_then(|index| self.retire(index, cx));
        // Un projet en arrière-plan n'affiche pas l'onglet : le programme part quand même.
        tab.view
            .update(cx, |view, cx| view.start_unseen(replaced, window, cx));
        match known {
            Some(index) => {
                tab.name = self.tabs[index].name.take();
                self.tabs[index] = tab;
                self.drop_search(cx);
                self.show(index, window, cx);
                self.changed(cx);
            }
            None => self.push(tab, window, cx),
        }
    }

    /// Arrête le programme d'un onglet qui va être remplacé. Le nouveau attendra sa fin : il
    /// reprend peut-être son port, ou sa conversation.
    fn retire(&self, index: usize, cx: &mut Context<Self>) -> Option<Ended> {
        self.tabs[index].view.update(cx, |view, cx| view.retire(cx))
    }

    fn of_run(&self, id: &str) -> Option<usize> {
        self.tabs
            .iter()
            .position(|tab| tab.run.as_deref() == Some(id))
    }

    /// La configuration tourne, ou va être lancée.
    pub fn is_run_active(&self, id: &str, cx: &App) -> bool {
        self.of_run(id)
            .is_some_and(|index| !self.tabs[index].view.read(cx).is_stopped())
    }

    /// Arrête l'exécution d'une configuration ; son onglet reste ouvert, Entrée la relance.
    pub fn stop_run(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(index) = self.of_run(id) {
            self.tabs[index].view.update(cx, |view, cx| view.stop(cx));
        }
    }

    #[cfg(all(test, unix))]
    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    /// Sessions ouvertes : identifiant, nom de l'onglet, et si leur programme est arrêté.
    #[cfg(all(test, unix))]
    pub fn sessions(&self, cx: &App) -> Vec<(String, String, bool)> {
        let tabs = self.tabs.iter().enumerate();
        tabs.filter_map(|(index, tab)| {
            let stopped = tab.view.read(cx).is_stopped();
            Some((tab.session.clone()?, self.label(index).to_string(), stopped))
        })
        .collect()
    }

    /// Session de l'onglet affiché.
    #[cfg(all(test, unix))]
    pub fn active_session(&self) -> Option<&str> {
        self.tabs.get(self.active)?.session.as_deref()
    }

    #[cfg(all(test, unix))]
    pub fn run_contents(&self, id: &str, cx: &App) -> Option<String> {
        let index = self.of_run(id)?;
        Some(self.tabs[index].view.read(cx).contents())
    }

    /// Session d'une tâche ou d'un nœud de graphe, dans son worktree (`tasks::task_launch`).
    pub fn open_task(&mut self, task: &TaskInfo, window: &mut Window, cx: &mut Context<Self>) {
        let title = task.title.clone().into();
        let session = task.session_id.clone();
        let bypass = task.autonomy == Autonomy::Bypass;
        self.open_task_session(&task.id, &task.cwd, title, session, bypass, window, cx);
    }

    #[expect(clippy::too_many_arguments, reason = "champs de la demande")]
    fn open_task_session(
        &mut self,
        id: &str,
        cwd: &str,
        title: SharedString,
        session: String,
        bypass: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(root) = self.root(cx) {
            let launch = Launch::Task {
                root,
                id: id.to_string(),
                cwd: cwd.to_string(),
            };
            self.open_session(launch, title, Some(session), bypass, window, cx);
        }
    }

    fn requested(
        &mut self,
        request: &TerminalRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match request.clone() {
            TerminalRequest::Run(TerminalCommand {
                title,
                session,
                program,
                args,
                cwd,
                env,
                bypass,
                replace,
            }) => {
                // Une commande préparée ne vaut que pour un lancement : la relance d'une
                // conversation la redemande au cœur.
                let again = session.clone().map(|id| Launch::Conversation {
                    root: cwd.clone(),
                    id,
                });
                let command = Launch::Command {
                    program,
                    args,
                    cwd,
                    env,
                };
                let launch = match again {
                    Some(launch) => Program {
                        first: Some(command),
                        launch,
                    },
                    None => command.into(),
                };
                let running = session.as_deref().and_then(|s| self.of_session(s));
                match running.filter(|_| replace) {
                    Some(index) => self.replace(index, launch, title, bypass, window, cx),
                    None => self.open_session(launch, title, session, bypass, window, cx),
                }
            }
            TerminalRequest::Task {
                id,
                cwd,
                title,
                session,
                bypass,
            } => {
                self.open_task_session(&id, &cwd, title, session, bypass, window, cx);
            }
            TerminalRequest::Close { session } => self.close_session(&session, window, cx),
            TerminalRequest::Show { session } => {
                if let Some(index) = self.of_session(&session) {
                    self.show(index, window, cx);
                }
            }
        }
    }

    fn of_session(&self, session: &str) -> Option<usize> {
        let owned = |tab: &Tab| tab.session.as_deref() == Some(session);
        self.tabs.iter().position(owned)
    }

    /// Ouvre une session dans un onglet. Déjà ouverte, elle est montrée ; terminée, son onglet est
    /// remplacé.
    fn open_session(
        &mut self,
        launch: impl Into<Program>,
        title: SharedString,
        session: Option<String>,
        bypass: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let known = session.as_deref().and_then(|s| self.of_session(s));
        if let Some(index) = known
            && !self.tabs[index].view.read(cx).is_stopped()
        {
            self.show(index, window, cx);
            return;
        }
        let mut tab = self.tab(launch, Some(title), session, window, cx);
        tab.bypass = bypass;
        // Une passation ouvre sa reprise sans que le projet soit forcément affiché.
        tab.view
            .update(cx, |view, cx| view.start_unseen(None, window, cx));
        match known {
            Some(index) => {
                self.tabs[index] = tab;
                self.show(index, window, cx);
                self.changed(cx);
            }
            None => self.push(tab, window, cx),
        }
    }

    /// Relance une session dans son onglet, qui garde son nom et sa place. L'onglet affiché et le
    /// focus ne changent pas : plusieurs sessions peuvent être relancées d'un coup.
    fn replace(
        &mut self,
        index: usize,
        launch: Program,
        title: SharedString,
        bypass: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focused = self.tabs[index]
            .view
            .focus_handle(cx)
            .contains_focused(window, cx);
        if index == self.active {
            self.drop_search(cx);
        }
        let session = self.tabs[index].session.clone();
        let mut tab = self.tab(launch, Some(title), session, window, cx);
        tab.bypass = bypass;
        tab.name = self.tabs[index].name.take();
        // Affiché ou non, il démarre une fois l'ancien programme fini.
        let replaced = self.retire(index, cx);
        tab.view
            .update(cx, |view, cx| view.start_unseen(replaced, window, cx));
        self.tabs[index] = tab;
        if focused {
            self.focus_active(window, cx);
        }
        self.changed(cx);
    }

    fn push(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        self.tabs.push(tab);
        self.show(self.tabs.len() - 1, window, cx);
        self.changed(cx);
    }

    /// Le projet est celui que la fenêtre affiche.
    fn on_screen(&self, cx: &App) -> bool {
        let state = app::state(cx).read(cx);
        !state.settings_open() && state.active() == Some(&self.workspace)
    }

    /// Affiche un onglet, déplie le volet et lui donne le focus.
    fn show(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.activate(index, window, cx);
        cx.emit(Reveal);
    }

    pub fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        tab.bell = false;
        self.chosen = true;
        if self.active != index {
            self.drop_search(cx);
            self.active = index;
        }
        // Un projet en arrière-plan ne prend pas la saisie de celui qui est affiché.
        if self.on_screen(cx) {
            self.focus_active(window, cx);
        }
        self.announce(cx);
        self.save_sessions();
        cx.notify();
    }

    /// Dit au projet quelle session est affichée ; un simple shell ne change pas la dernière.
    fn announce(&mut self, cx: &mut Context<Self>) {
        let shown = self.tabs.get(self.active).and_then(|tab| {
            Some(SessionShown {
                session: tab.session.clone()?,
                title: tab.title.clone().unwrap_or_default(),
            })
        });
        if let Some(shown) = shown {
            self.last_session = Some(shown.session.clone());
            self.workspace.update(cx, |_, cx| cx.emit(shown));
        }
    }

    /// Donne le focus au terminal affiché.
    pub fn focus_active(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle(cx).focus(window, cx);
    }

    /// Ferme des onglets, et arrête leurs programmes.
    fn close(&mut self, range: Range<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let range = range.start.min(self.tabs.len())..range.end.min(self.tabs.len());
        if range.is_empty() {
            return;
        }
        let focused = self.focus_handle(cx).contains_focused(window, cx);
        let shown = range.contains(&self.active);
        // Affiché après coup : le même, sinon son voisin.
        self.active = match self.active {
            active if active >= range.end => active - range.len(),
            active if shown => range.start.min(active),
            active => active,
        };
        // Fermée : oubliée aussi, même rouverte depuis la liste des sessions retenues.
        for tab in self.tabs.drain(range) {
            self.held_sessions
                .retain(|id| Some(id) != tab.session.as_ref());
        }
        self.active = self.active.min(self.tabs.len().saturating_sub(1));
        if shown {
            self.search = None;
            self.announce(cx);
        }
        if focused {
            self.focus_active(window, cx);
        }
        self.changed(cx);
    }

    pub fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.close(index..index + 1, window, cx);
    }

    /// Ferme l'onglet d'une session : son dossier va être supprimé.
    pub fn close_session(&mut self, session: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.of_session(session) {
            self.close_tab(index, window, cx);
        } else {
            self.held_sessions.retain(|id| id != session);
            self.save_sessions();
        }
    }

    fn close_others(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.close(index + 1..self.tabs.len(), window, cx);
        self.close(0..index, window, cx);
    }

    fn reorder(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if from == to || from >= self.tabs.len() || to >= self.tabs.len() {
            return;
        }
        let active = self.tabs[self.active].id;
        let moved = self.tabs.remove(from);
        self.tabs.insert(to, moved);
        self.active = self.position(active).unwrap_or(0);
        self.save_sessions();
        cx.notify();
    }

    fn position(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.id == id)
    }

    /// Nom affiché d'un onglet : celui de l'utilisateur, celui de la session, ou un numéro.
    fn label(&self, index: usize) -> SharedString {
        let tab = &self.tabs[index];
        let given = tab.name.clone().or_else(|| tab.title.clone());
        given.unwrap_or_else(|| t_with("terminal.tab", &[("n", &(index + 1).to_string())]))
    }

    // -----------------------------------------------------------------------
    // Renommage
    // -----------------------------------------------------------------------

    fn start_rename(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        let (id, label) = (tab.id, self.label(index));
        let input = cx.new(|cx| InputState::new(window, cx).default_value(label));
        let events = cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => {
                this.finish_rename(cx);
                this.focus_active(window, cx);
            }
            InputEvent::Blur => this.finish_rename(cx),
            _ => {}
        });
        self.renaming = Some(Renaming {
            tab: id,
            input: input.clone(),
            _events: events,
        });
        // Après la fermeture du menu contextuel, qui rend le focus à qui l'avait.
        cx.defer_in(window, move |_, window, cx| {
            input.update(cx, |input, cx| {
                let end = input.value().len();
                input.set_selected_range(0..end, cx);
                input.focus(window, cx);
            });
        });
        cx.notify();
    }

    fn finish_rename(&mut self, cx: &mut Context<Self>) {
        if let Some(renaming) = self.renaming.take() {
            let name = renaming.input.read(cx).value();
            if let Some(index) = self.position(renaming.tab)
                && name != self.label(index)
            {
                self.rename(index, &name, cx);
            }
            cx.notify();
        }
    }

    /// Un nom vide rend à l'onglet celui d'origine.
    pub fn rename(&mut self, index: usize, name: &str, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get_mut(index) {
            let name = name.trim();
            tab.name = (!name.is_empty()).then(|| name.to_string().into());
            cx.notify();
        }
    }

    // -----------------------------------------------------------------------
    // Recherche
    // -----------------------------------------------------------------------

    pub fn show_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        if self.search.is_none() {
            // Un mot sélectionné est cherché d'emblée.
            let selected = tab.view.read(cx).selection_text();
            let selected = selected.filter(|text| !text.contains('\n'));
            let placeholder = t("native.terminal.searchPlaceholder");
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(selected.unwrap_or_default())
            });
            let events = cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
                InputEvent::Change => this.search_changed(cx),
                InputEvent::PressEnter { shift, .. } => this.search_again(!shift, cx),
                _ => {}
            });
            self.search = Some(SearchBar {
                input,
                missing: false,
                _events: events,
            });
            self.search_changed(cx);
        }
        if let Some(search) = &self.search {
            search.input.update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
    }

    fn search_changed(&mut self, cx: &mut Context<Self>) {
        let (Some(search), Some(tab)) = (&mut self.search, self.tabs.get(self.active)) else {
            return;
        };
        let text = search.input.read(cx).value();
        let found = tab.view.update(cx, |view, cx| view.search(&text, cx));
        search.missing = !found && !text.is_empty();
        cx.notify();
    }

    fn search_again(&mut self, older: bool, cx: &mut Context<Self>) {
        let (Some(search), Some(tab)) = (&mut self.search, self.tabs.get(self.active)) else {
            return;
        };
        let empty = search.input.read(cx).value().is_empty();
        let found = tab.view.update(cx, |view, cx| view.search_again(older, cx));
        search.missing = !found && !empty;
        cx.notify();
    }

    fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.drop_search(cx);
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Referme la recherche, et retire ses occurrences du terminal affiché.
    fn drop_search(&mut self, cx: &mut Context<Self>) {
        if self.search.take().is_some()
            && let Some(tab) = self.tabs.get(self.active)
        {
            tab.view.update(cx, |view, cx| view.search("", cx));
        }
    }

    // -----------------------------------------------------------------------
    // Demandes d'un terminal
    // -----------------------------------------------------------------------

    fn on_event(
        &mut self,
        id: u64,
        event: &TerminalEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            TerminalEvent::Started | TerminalEvent::Stopped => cx.notify(),
            TerminalEvent::Prepared(prepared) => self.prepared(id, prepared, cx),
            TerminalEvent::Bell => self.bell(id, window, cx),
            TerminalEvent::OpenUrl(url) => {
                let core = self.workspace.read(cx).core().clone();
                let url = url.clone();
                let opening = executor::spawn_blocking(move || core.host.open_url(&url));
                cx.spawn_in(window, async move |this, cx| {
                    if let Ok(Err(e)) = opening.await {
                        let _ = this.update_in(cx, |_, window, cx| {
                            window.push_notification(Notification::error(e.to_string()), cx);
                        });
                    }
                })
                .detach();
            }
            TerminalEvent::OpenFile { path, position } => {
                // La sortie d'un programme ne fait pas sortir du projet : le cœur en juge.
                let checked = guard::check(self.workspace.read(cx).core(), path);
                match checked {
                    Ok(_) => {
                        let file = OpenFile {
                            path: path.clone(),
                            position: Some(*position),
                        };
                        self.workspace.update(cx, |_, cx| cx.emit(file));
                    }
                    Err(e) => {
                        window.push_notification(Notification::error(e.to_string()), cx);
                    }
                }
            }
        }
    }

    /// Une conversation repart avec les réglages du moment : son onglet et le panneau des
    /// conversations le disent.
    fn prepared(&mut self, id: u64, prepared: &Prepared, cx: &mut Context<Self>) {
        let Some(index) = self.position(id) else {
            return;
        };
        let tab = &mut self.tabs[index];
        tab.bypass = prepared.bypass;
        if let Some(session) = tab.session.clone() {
            let event = SessionPrepared {
                session,
                prepared: prepared.clone(),
            };
            self.workspace.update(cx, |_, cx| cx.emit(event));
        }
        cx.notify();
    }

    fn paste_into(&mut self, paste: &PasteInto, cx: &mut Context<Self>) {
        if let Some(index) = self.of_session(&paste.session) {
            // Un retour à la ligne validerait la saisie si le collage n'est pas encadré.
            let text = paste.text.replace(['\r', '\n'], " ");
            self.tabs[index]
                .view
                .update(cx, |view, cx| view.paste_text(&text, cx));
        }
    }

    /// Cloche : l'onglet est marqué s'il n'est pas sous les yeux de l'utilisateur, et la fenêtre
    /// se signale par l'hôte si elle n'a pas le focus.
    fn bell(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.position(id) else {
            return;
        };
        let core = self.workspace.read(cx).core().clone();
        let away = !core.host.is_focused();
        let focused = self.tabs[index].view.focus_handle(cx).is_focused(window);
        if away || (index != self.active && !focused) {
            self.tabs[index].bell = true;
            cx.notify();
        }
        let recent = self
            .last_bell
            .is_some_and(|last| last.elapsed() < BELL_INTERVAL);
        if away && !recent {
            self.last_bell = Some(Instant::now());
            core.host.request_attention();
        }
    }
}

/// Terminaux à rouvrir : les conversations et les tâches ont leur propre liste.
fn count(tabs: &[Tab]) -> u32 {
    let shells = tabs.iter().filter(|tab| tab.shell).count();
    u32::try_from(shells).unwrap_or(u32::MAX)
}

impl Focusable for TerminalsPanel {
    /// Le terminal affiché, sinon le volet.
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self.tabs.get(self.active) {
            Some(tab) => tab.view.focus_handle(cx),
            None => self.focus.clone(),
        }
    }
}
