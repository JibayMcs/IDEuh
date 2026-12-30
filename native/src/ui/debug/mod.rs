//! Débogage, équivalent de `src/components/DebugPanel.tsx` et de la partie débogage de
//! `RunToolbar.tsx`, sur la session du cœur (`ideuh_core::dap_session`) : configuration, points
//! d'arrêt dans la marge de l'éditeur, ligne courante, pile, variables, console.
//!
//! La session vit hors du fil principal ; la vue garde une copie de son état, relue à chaque
//! `DebugEvent::Changed`.

mod breakpoints;
mod configs;
mod console;
mod editor;
mod host;
mod render;
#[cfg(test)]
mod tests;
mod variables;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, SharedString, Subscription, Task, UniformListScrollHandle, Window,
};
use gpui_component::dock::{BasePanel, Panel, PanelEvent};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::notification::Notification;
use gpui_component::{ActiveTheme, Theme, WindowExt};
use ideuh_core::core::{Core, WorkspaceId, executor};
use ideuh_core::dap_session::{
    Breakpoint, CoreBackend, DebugEvent, DebugSession, DebugState, DebugStatus,
};
use ideuh_core::local_store;
use ideuh_core::platform::Slash;
use smol::channel::{self, Receiver, Sender};

use crate::app::{Status, Workspace};
use crate::editor::{EditorEvent, EditorView, GutterArea, Layer, LineMark};
use crate::ui::commands::{
    EditRunConfigs, PauseDebug, RestartDebug, RunWithoutDebugging, ShowDebug, StartDebug, StepIn,
    StepOut, StepOver, StopDebug, StopRun, ToggleBreakpoint,
};
use crate::ui::graph::flatten;
use crate::ui::i18n::{lang, t, t_with};
use crate::ui::icons::IconName;
use crate::ui::terminal::TerminalsPanel;
use breakpoints::Breakpoints;
use configs::Configs;
use console::Console;
use variables::Row;

/// Événements traités d'affilée avant de redessiner.
const BATCH: usize = 500;
/// Opacité du fond de la ligne courante, comme la version Tauri.
const CURRENT_LINE: f32 = 0.22;

/// Le panneau demande à être affiché.
pub struct ShowPanel;

/// La session, ou l'exécution sans débogage de la configuration choisie, a commencé, s'est
/// arrêtée, repart ou se termine.
pub struct StatusChanged;

/// Dernière partie d'un chemin.
fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Attente la plus longue d'un arrêt à la fermeture : le temps que l'adaptateur réponde à
/// `disconnect`, pour chaque processus du programme.
const STOP_TIMEOUT: Duration = Duration::from_secs(4);

/// Session d'un projet ouvert.
struct Project {
    core: Core,
    /// Son crochet de fermeture ([`stop_now`]).
    hook: u64,
    root: String,
    session: DebugSession,
    /// Lignes voulues par fichier, à transmettre dans l'ordre.
    lines: Sender<(String, Vec<u32>)>,
    _events: Task<()>,
}

impl Project {
    /// La fermeture de l'onglet ou de l'application arrêtera la session avant de tuer son
    /// adaptateur : tué d'abord, il laisserait tourner le programme débogué.
    fn new(
        core: Core,
        owner: WorkspaceId,
        root: String,
        session: DebugSession,
        events: Task<()>,
    ) -> Self {
        let (sender, wanted) = channel::unbounded();
        executor::spawn(transmit(session.clone(), wanted));
        let closing = session.clone();
        let hook = core
            .projects
            .before_close(owner, move || stop_now(&closing));
        let debugged = session.clone();
        core.projects.announce_before_close(hook, move || {
            debugged.is_debugging().then(|| {
                let name = debugged.with_state(|s| s.name.clone());
                t_with("native.close.debugging", &[("name", &name)]).to_string()
            })
        });
        Self {
            core,
            hook,
            root,
            session,
            lines: sender,
            _events: events,
        }
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        // Vue retirée pendant une session. Le crochet reste jusqu'à la fin de l'arrêt : une
        // application fermée entre-temps l'attend.
        let (session, core, hook) = (self.session.clone(), self.core.clone(), self.hook);
        executor::spawn(async move {
            session.stop().await;
            core.projects.forget_before_close(hook);
        });
    }
}

/// Arrête la session et son programme (`disconnect` avec terminateDebuggee) et attend la fin de
/// l'arrêt, [`STOP_TIMEOUT`] au plus.
fn stop_now(session: &DebugSession) {
    if !session.is_debugging() {
        return;
    }
    let (done, stopped) = std::sync::mpsc::channel();
    let session = session.clone();
    executor::spawn(async move {
        session.stop().await;
        let _ = done.send(());
    });
    if stopped.recv_timeout(STOP_TIMEOUT).is_err() {
        eprintln!("[ideuh] le programme débogué ne s'est pas arrêté à temps");
    }
}

pub struct DebugView {
    workspace: Entity<Workspace>,
    editor: Entity<EditorView>,
    project: Option<Project>,
    opening: Option<Task<()>>,
    breakpoints: Breakpoints,
    /// Points d'arrêt posés avant la lecture du projet : ajoutés à l'ouverture.
    pending: Vec<(String, u32)>,
    configs: Configs,
    /// Où les configurations lancées sans débogueur tournent.
    terminals: Entity<TerminalsPanel>,
    /// La configuration choisie tourne sans débogueur.
    running: bool,
    /// Dernier éditeur de `run.toml` ouvert.
    #[cfg(all(test, unix))]
    editor_dialog: Option<Entity<editor::RunEditor>>,
    /// Copie de l'état de la session, sans sa console.
    state: DebugState,
    rows: Vec<Row>,
    console: Console,
    /// Fichier où la ligne courante est surlignée.
    marked: Option<PathBuf>,
    input: Entity<InputState>,
    last_input: Option<SharedString>,
    variables_scroll: UniformListScrollHandle,
    /// Le panneau est affiché.
    active: bool,
    focus: FocusHandle,
    _subscriptions: [Subscription; 5],
}

impl DebugView {
    pub fn new(
        workspace: Entity<Workspace>,
        editor: Entity<EditorView>,
        terminals: Entity<TerminalsPanel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t("debug.evalWhenStopped")));
        let mut colors = (cx.theme().danger, cx.theme().warning);
        let subscriptions = [
            cx.observe_in(&workspace, window, |this, _, window, cx| {
                this.open(window, cx)
            }),
            cx.subscribe(&editor, Self::editor_event),
            cx.observe(&terminals, |this, _, cx| this.sync_run(cx)),
            cx.subscribe_in(&input, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.evaluate(window, cx);
                }
            }),
            // Les couleurs sont données à l'éditeur avec les marques.
            cx.observe_global::<Theme>(move |this, cx| {
                let now = (cx.theme().danger, cx.theme().warning);
                if colors != now {
                    colors = now;
                    this.mark_all(cx);
                    this.mark_current(cx);
                }
            }),
        ];
        let mut this = Self {
            workspace,
            editor,
            project: None,
            opening: None,
            breakpoints: Breakpoints::default(),
            pending: Vec::new(),
            configs: Configs::default(),
            terminals,
            running: false,
            #[cfg(all(test, unix))]
            editor_dialog: None,
            state: DebugState::default(),
            rows: Vec::new(),
            console: Console::new(),
            marked: None,
            input,
            last_input: None,
            variables_scroll: UniformListScrollHandle::new(),
            active: false,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        this.open(window, cx);
        this
    }

    /// Crée la session une fois le projet ouvert, avec les points d'arrêt et la configuration
    /// enregistrés, communs avec la version Tauri.
    fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.project.is_some() || self.opening.is_some() {
            return;
        }
        let workspace = self.workspace.read(cx);
        if *workspace.status() != Status::Ready {
            return;
        }
        let Some(root) = workspace.root().map(|r| r.slash()) else {
            return;
        };
        let (core, owner) = (workspace.core().clone(), workspace.id().clone());
        let (keep, id) = (core.clone(), owner.clone());
        let (events, received) = channel::unbounded();
        let (locale, name) = (lang().code(), root.clone());
        let reading = executor::spawn_blocking(move || {
            let selected = local_store::selected_run(&core, &name).unwrap_or_else(|e| {
                eprintln!("[ideuh] configuration choisie non retrouvée : {e}");
                None
            });
            let backend = Arc::new(CoreBackend::new(core.clone(), owner));
            let host = Arc::new(host::Host { core, events });
            (DebugSession::new(&name, locale, backend, host), selected)
        });
        self.opening = Some(cx.spawn_in(window, async move |this, cx| {
            let result = reading.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.opening = None;
                let Ok((session, selected)) = result else {
                    return;
                };
                let files = session.breakpoints().into_iter();
                let lines = |points: Vec<Breakpoint>| points.iter().map(|b| b.line).collect();
                this.breakpoints =
                    Breakpoints::new(files.map(|(path, b)| (path, lines(b))).collect());
                this.configs.select(selected);
                let events = Self::listen(received, window, cx);
                this.project = Some(Project::new(keep, id, root, session, events));
                this.mark_all(cx);
                // Clics faits avant la lecture, quand aucun point n'était affiché : tous des
                // ajouts, même sur une ligne qui en avait déjà un.
                for (path, line) in std::mem::take(&mut this.pending) {
                    if !this.breakpoints.lines(&path).contains(&line) {
                        this.toggle_breakpoint(&path, line, cx);
                    }
                }
                if this.active {
                    this.load_configs(window, cx);
                }
                cx.notify();
            });
        }));
    }

    /// Relit dans le volet des terminaux si la configuration choisie tourne.
    fn sync_run(&mut self, cx: &mut Context<Self>) {
        let selected = self.configs.selected();
        let running = selected.is_some_and(|c| self.terminals.read(cx).is_run_active(&c.id, cx));
        if running != self.running {
            self.running = running;
            cx.emit(StatusChanged);
            cx.notify();
        }
    }

    /// Arrête la configuration choisie, lancée sans débogueur.
    fn stop_run(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.configs.selected().map(|c| c.id.clone()) {
            self.terminals
                .update(cx, |terminals, cx| terminals.stop_run(&id, cx));
        }
    }

    fn listen(
        events: Receiver<DebugEvent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(first) = events.recv().await {
                let mut batch = vec![first];
                while batch.len() < BATCH
                    && let Ok(next) = events.try_recv()
                {
                    batch.push(next);
                }
                let received = this.update_in(cx, |this, window, cx| {
                    this.received(batch, window, cx);
                });
                if received.is_err() {
                    break;
                }
            }
        })
    }

    fn received(&mut self, batch: Vec<DebugEvent>, window: &mut Window, cx: &mut Context<Self>) {
        let (mut changed, mut reveal) = (false, None);
        for event in batch {
            match event {
                DebugEvent::Starting => {
                    self.console.clear();
                    cx.emit(ShowPanel);
                }
                DebugEvent::Changed => changed = true,
                DebugEvent::Console(line) => self.console.push(&line),
                DebugEvent::Reveal { path, line } => reveal = Some((path, line)),
                // Cette vue est la seule à les changer. Le journal de l'adaptateur est technique :
                // ses erreurs utiles arrivent aussi dans la console.
                DebugEvent::BreakpointsChanged { .. } | DebugEvent::Log(_) => {}
            }
        }
        if changed {
            self.read_state(window, cx);
        }
        // Reparti entre-temps : la ligne n'est plus la bonne.
        if let Some((path, line)) = reveal.filter(|at| self.state.current.as_ref() == Some(at)) {
            self.show_line(&path, line, window, cx);
        }
        cx.notify();
    }

    fn read_state(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = &self.project else { return };
        // Champ par champ : la console, qui peut être longue, est suivie à part.
        let state = project.session.with_state(|s| DebugState {
            status: s.status,
            name: s.name.clone(),
            config_id: s.config_id.clone(),
            phase: s.phase.clone(),
            thread_id: s.thread_id,
            threads: s.threads.clone(),
            frames: s.frames.clone(),
            frame_id: s.frame_id,
            scopes: s.scopes.clone(),
            children: s.children.clone(),
            console: Default::default(),
            current: s.current.clone(),
        });
        let before = std::mem::replace(&mut self.state, state);
        self.rows = variables::rows(&self.state.scopes, &self.state.children);
        if before.current != self.state.current {
            self.mark_current(cx);
        }
        if before.status != self.state.status {
            let hint = match self.state.status {
                DebugStatus::Stopped => t("debug.evalPlaceholder"),
                _ => t("debug.evalWhenStopped"),
            };
            self.input
                .update(cx, |input, cx| input.set_placeholder(hint, window, cx));
            cx.emit(StatusChanged);
        }
    }

    fn show_line(&self, path: &str, line: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |editor, cx| {
            editor.open_at(path.into(), Some((line, 1).into()), window, cx);
        });
    }

    // -----------------------------------------------------------------------
    // Marges de l'éditeur
    // -----------------------------------------------------------------------

    fn mark_file(&self, path: &str, cx: &mut Context<Self>) {
        let color = cx.theme().danger;
        let lines = self.breakpoints.lines(path).iter();
        let marks = lines
            .map(|line| LineMark::new(*line).icon(IconName::CircleDot.path(), color))
            .collect();
        self.editor.update(cx, |editor, cx| {
            editor.set_marks(Path::new(path), Layer::Breakpoints, marks, cx);
        });
    }

    fn mark_all(&self, cx: &mut Context<Self>) {
        for path in self.breakpoints.files() {
            self.mark_file(path, cx);
        }
    }

    /// Surligne la ligne où le programme est arrêté.
    fn mark_current(&mut self, cx: &mut Context<Self>) {
        let color = cx.theme().warning;
        let current = self.state.current.clone();
        let current = current.map(|(path, line)| (PathBuf::from(path), line));
        let before = self.marked.take();
        self.marked = current.as_ref().map(|(path, _)| path.clone());
        self.editor.update(cx, |editor, cx| {
            if let Some(path) = before {
                editor.set_marks(&path, Layer::Debug, Vec::new(), cx);
            }
            if let Some((path, line)) = current {
                let mark = LineMark::new(line)
                    .icon(IconName::ArrowBigRight.path(), color)
                    .background(color.opacity(CURRENT_LINE));
                editor.set_marks(&path, Layer::Debug, vec![mark], cx);
            }
        });
    }

    fn editor_event(
        &mut self,
        editor: Entity<EditorView>,
        event: &EditorEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            EditorEvent::GutterClicked {
                path,
                line,
                area: GutterArea::Icons,
            } => self.toggle_breakpoint(&path.slash(), *line, cx),
            EditorEvent::MarksMoved {
                path,
                layer: Layer::Breakpoints,
            } => {
                let marks = editor.read(cx).marks(path, Layer::Breakpoints);
                let lines = marks.iter().map(|mark| mark.line).collect();
                self.breakpoints.moved(&path.slash(), lines);
                cx.notify();
            }
            // Texte identique au disque : les lignes déplacées valent pour le programme.
            EditorEvent::Edited { path } | EditorEvent::Saved { path }
                if !editor.read(cx).is_dirty(path) =>
            {
                self.commit(&path.slash());
            }
            EditorEvent::Closed { path } => {
                let path = path.slash();
                if self.breakpoints.revert(&path) {
                    self.mark_file(&path, cx);
                    cx.notify();
                }
            }
            EditorEvent::Renamed { from, to } => {
                let (from, to) = (from.slash(), to.slash());
                // Tampon modifié : ses lignes affichées ne sont pas encore celles du disque.
                let dirty = editor.read(cx).is_dirty(Path::new(&to));
                let [old, new] = self.breakpoints.renamed(&from, &to, dirty);
                self.transmit_lines(&from, old);
                self.transmit_lines(&to, new);
                cx.notify();
            }
            _ => {}
        }
    }

    // -----------------------------------------------------------------------
    // Points d'arrêt
    // -----------------------------------------------------------------------

    /// Transmet les points d'arrêt d'un fichier à la session, qui les enregistre.
    fn commit(&mut self, path: &str) {
        let lines = self.breakpoints.commit(path);
        self.transmit_lines(path, lines);
    }

    fn transmit_lines(&self, path: &str, lines: Option<Vec<u32>>) {
        if let (Some(project), Some(lines)) = (&self.project, lines) {
            let _ = project.lines.try_send((path.to_string(), lines));
        }
    }

    pub fn toggle_breakpoint(&mut self, path: &str, line: u32, cx: &mut Context<Self>) {
        // Pas encore lus : ceux du disque seraient perdus. Le clic attend la lecture.
        if self.project.is_none() {
            self.pending.push((path.to_string(), line));
            return;
        }
        // Sur un tampon modifié, un ajout n'est transmis qu'à l'enregistrement.
        let dirty = self.editor.read(cx).is_dirty(Path::new(path));
        let lines = self.breakpoints.toggle_sent(path, line, dirty);
        self.transmit_lines(path, lines);
        self.mark_file(path, cx);
        cx.notify();
    }

    /// Point d'arrêt à la ligne du curseur (F9).
    fn toggle_at_cursor(&mut self, cx: &mut Context<Self>) {
        let editor = self.editor.read(cx);
        let (Some(path), Some(state)) = (editor.path(), editor.active_state()) else {
            return;
        };
        let line = state.read(cx).cursor_position().line + 1;
        self.toggle_breakpoint(&path.slash(), line, cx);
    }

    fn clear_breakpoints(&mut self, cx: &mut Context<Self>) {
        self.breakpoints.clear();
        for path in self.breakpoints.sent() {
            self.commit(&path);
            self.mark_file(&path, cx);
        }
        cx.notify();
    }

    // -----------------------------------------------------------------------
    // Commandes
    // -----------------------------------------------------------------------

    /// Envoie une commande à la session, sans attendre sa réponse.
    fn send<F>(&self, command: impl FnOnce(DebugSession) -> F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        if let Some(project) = &self.project {
            executor::spawn(command(project.session.clone()));
        }
    }

    /// Lance la session, ou la relance ; un échec est annoncé, en plus de la console.
    fn launch<F>(
        &self,
        command: impl FnOnce(DebugSession) -> F,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) where
        F: Future<Output = ideuh_core::error::Result<()>> + Send + 'static,
    {
        let Some(project) = &self.project else { return };
        let launching = executor::spawn(command(project.session.clone()));
        cx.spawn_in(window, async move |this, cx| {
            if let Err(error) = flatten(launching.await) {
                let _ = this.update_in(cx, |_, window, cx| {
                    window.push_notification(Notification::error(error), cx);
                });
            }
        })
        .detach();
    }

    /// F5 : continue si le programme est arrêté, sinon débogue la configuration choisie.
    fn start_or_continue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.state.status {
            DebugStatus::Stopped => self.resume(),
            DebugStatus::Idle => self.start(window, cx),
            DebugStatus::Starting | DebugStatus::Running => {}
        }
    }

    fn resume(&self) {
        self.send(|session| async move { session.resume().await });
    }

    fn pause(&self) {
        self.send(|session| async move { session.pause().await });
    }

    fn step_over(&self) {
        self.send(|session| async move { session.step_over().await });
    }

    fn step_in(&self) {
        self.send(|session| async move { session.step_in().await });
    }

    fn step_out(&self) {
        self.send(|session| async move { session.step_out().await });
    }

    fn stop(&self) {
        self.send(|session| async move { session.stop().await });
    }

    fn restart(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.launch(|session| async move { session.restart().await }, window, cx);
    }

    fn select_frame(&self, id: i64) {
        self.send(move |session| async move { session.select_frame(id).await });
    }

    /// Déplie ou replie une portée ou une variable.
    fn toggle_row(&self, index: usize) {
        let Some((reference, open)) = self.rows.get(index).map(Row::reference) else {
            return;
        };
        if reference == 0 {
            return;
        }
        self.send(move |session| async move {
            match open {
                true => session.collapse(reference),
                false => session.expand(reference).await,
            }
        });
    }

    fn evaluate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let expression = self.input.read(cx).value();
        if expression.trim().is_empty() {
            return;
        }
        self.last_input = Some(expression.clone());
        self.input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.send(move |session| async move { session.evaluate(&expression).await });
    }

    /// Reprend la dernière expression évaluée (flèche vers le haut).
    fn recall(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(last) = self.last_input.clone() {
            self.input
                .update(cx, |input, cx| input.set_value(last, window, cx));
        }
    }
}

/// Transmet à la session les lignes voulues, un fichier après l'autre : la dernière demande est
/// toujours la dernière enregistrée.
async fn transmit(session: DebugSession, wanted: Receiver<(String, Vec<u32>)>) {
    while let Ok((path, lines)) = wanted.recv().await {
        let known = session.breakpoints().remove(&path).unwrap_or_default();
        let known: Vec<u32> = known.iter().map(|b| b.line).collect();
        for line in known.iter().filter(|line| !lines.contains(line)) {
            session.remove_breakpoint(&path, *line).await;
        }
        for line in lines.iter().filter(|line| !known.contains(line)) {
            session.set_breakpoint(&path, Breakpoint::at(*line)).await;
        }
    }
}

/// Écoute, sur l'élément racine de la fenêtre, les commandes de débogage qui ont un objet : les
/// autres n'apparaissent pas dans la palette et laissent leur raccourci libre.
pub fn listen<E: InteractiveElement>(mut element: E, view: &Entity<DebugView>, cx: &App) -> E {
    type Act = fn(&mut DebugView, &mut Window, &mut Context<DebugView>);
    let on = |act: Act| {
        let view = view.clone();
        move |window: &mut Window, cx: &mut App| view.update(cx, |view, cx| act(view, window, cx))
    };
    let show = on(|_, _, cx| cx.emit(ShowPanel));
    let toggle = on(|view, _, cx| view.toggle_at_cursor(cx));
    let run = on(DebugView::run);
    let edit = on(DebugView::edit_configs);
    element = element
        .on_action(move |_: &ShowDebug, window, cx| show(window, cx))
        .on_action(move |_: &ToggleBreakpoint, window, cx| toggle(window, cx))
        .on_action(move |_: &RunWithoutDebugging, window, cx| run(window, cx))
        .on_action(move |_: &EditRunConfigs, window, cx| edit(window, cx));
    if view.read(cx).running {
        let stop = on(|view, _, cx| view.stop_run(cx));
        element = element.on_action(move |_: &StopRun, window, cx| stop(window, cx));
    }
    let status = view.read(cx).state.status;
    if matches!(status, DebugStatus::Idle | DebugStatus::Stopped) {
        let start = on(DebugView::start_or_continue);
        element = element.on_action(move |_: &StartDebug, window, cx| start(window, cx));
    }
    if status != DebugStatus::Idle {
        let stop = on(|view, _, _| view.stop());
        let restart = on(|view, window, cx| view.restart(window, cx));
        element = element
            .on_action(move |_: &StopDebug, window, cx| stop(window, cx))
            .on_action(move |_: &RestartDebug, window, cx| restart(window, cx));
    }
    if status == DebugStatus::Running {
        let pause = on(|view, _, _| view.pause());
        element = element.on_action(move |_: &PauseDebug, window, cx| pause(window, cx));
    }
    if status == DebugStatus::Stopped {
        let over = on(|view, _, _| view.step_over());
        let into = on(|view, _, _| view.step_in());
        let out = on(|view, _, _| view.step_out());
        element = element
            .on_action(move |_: &StepOver, window, cx| over(window, cx))
            .on_action(move |_: &StepIn, window, cx| into(window, cx))
            .on_action(move |_: &StepOut, window, cx| out(window, cx));
    }
    element
}

impl EventEmitter<PanelEvent> for DebugView {}
impl EventEmitter<ShowPanel> for DebugView {}
impl EventEmitter<StatusChanged> for DebugView {}

impl Focusable for DebugView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl BasePanel for DebugView {
    /// Nom enregistré dans une disposition : à ne plus changer.
    fn panel_name(&self) -> &'static str {
        "ideuh.debug"
    }

    fn closable(&self, _: &App) -> bool {
        false
    }

    fn set_active(&mut self, active: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.active = active;
        // Détecter les configurations lance `cargo metadata` : seulement si on les regarde.
        if active {
            self.load_configs(window, cx);
        }
    }
}

impl Panel for DebugView {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        t("common.views.debug")
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}
