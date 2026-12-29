//! Panneau d'un nœud, à droite du canevas : en-tête, consigne et décision (relecture numérotée,
//! actions), journal de l'agent en direct, sortie des vérifications et diff des fichiers.
//!
//! Les règles sont dans [`actions`], [`fix`] et [`live`], sans affichage. Le nœud affiché vient du
//! [`GraphView`] parent ; journal, vérifications et diff sont lus par le cœur, hors du fil
//! principal.

pub mod actions;
mod detail;
pub mod fix;
pub mod form;
pub mod live;
mod media;
mod records;
#[cfg(test)]
mod tests;
mod window;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use gpui::{
    AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render,
    ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Subscription, Task, WeakEntity,
    Window, div, prelude::FluentBuilder, px,
};
use gpui_component::WindowExt;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::diff::{DiffFile, DiffState};
use gpui_component::input::{InputState, TextareaState};
use gpui_component::notification::Notification;
use gpui_component::spinner::Spinner;
use gpui_component::tab::{Tab, TabBar};
use gpui_component::{ActiveTheme, Disableable, Icon, Selectable, Sizable, h_flex, v_flex};
use ideuh_core::core::{Core, CoreEvent, ProjectEvent, executor};
use ideuh_core::error::{Error, Result};
use ideuh_core::orchestrator::takeover::graph_node_takeover;
use ideuh_core::orchestrator::{
    Dismissed, GraphConfig, GraphNode, GraphStatus, NodeKind, NodeState, Risk,
};
use ideuh_core::platform::Slash;
use ideuh_core::reviewer;
use ideuh_core::scheduler::{self, ChatEntry, NodeAction, interact, pause_point};
use ideuh_core::tasks::{Autonomy, TaskInfo, task_list};

use self::actions::{ActionNode, NodeActionId, can_pause_after, run_actions};
use self::fix::{FindingChoice, default_choice, fix_request};
use self::form::NodeForm;
use self::live::{LivePhase, parse_live};
pub use self::window::NodeWindow;
use self::window::place_buttons;
use super::graph::{GraphView, flatten, kind_icon, kind_key, state_label, tone, tone_color};
use super::i18n::{t, t_count, t_with};
use super::markdown::blocks::hard_breaks;
use super::run;
use super::tasks::confirm;
use crate::app::terminals::TerminalRequest;
use crate::app::{Status, Workspace};

const WIDTH: f32 = 440.;
/// Attente avant de relire le journal : l'agent s'annonce à chaque outil.
const CHAT_DELAY: Duration = Duration::from_millis(400);
/// Rythme de lecture des vérifications d'un nœud en cours.
const LIVE_PERIOD: Duration = Duration::from_secs(1);
/// Messages gardés dans le fil (comme `CHAT_LIMIT` côté cœur).
const CHAT_LIMIT: usize = 600;

/// Où est le panneau.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// À droite du canevas.
    Docked,
    /// Par-dessus le canevas, à côté du nœud.
    Floating,
    /// Dans sa propre fenêtre.
    Window,
}

/// Ce que le panneau montre d'un nœud, donné par le graphe.
pub struct NodeData {
    pub node: GraphNode,
    pub status: GraphStatus,
    pub config: GraphConfig,
    pub dismissed: Vec<Dismissed>,
    pub read_only: bool,
    /// Un run de son dépôt attend d'être fusionné.
    pub run_open: bool,
    pub activity: Option<SharedString>,
    /// Session reprise en main, à rendre.
    pub taken: Option<String>,
    /// Nœud connu du cœur : les actions sur son exécution le demandent.
    pub applied: bool,
    /// En édition, et ce nœud peut encore changer : le formulaire remplace le panneau.
    pub editable: bool,
    /// Médias de l'agent, et ceux qui n'ont pas encore été regardés.
    pub media: usize,
    pub fresh_media: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelTab {
    Detail,
    Journal,
    Checks,
    Files,
    Media,
}

/// Diff des fichiers de la tâche du nœud.
enum Files {
    Unread,
    Reading,
    /// Pas de worktree, ou lecture impossible.
    Missing(SharedString),
    Ready {
        diff: Entity<DiffState>,
        count: usize,
        truncated: bool,
    },
}

/// Relecture affichée : les choix par point repartent quand elle change.
#[derive(Default)]
struct Choices {
    key: Vec<(String, String)>,
    picked: Vec<FindingChoice>,
    reasons: Vec<Entity<InputState>>,
}

pub struct NodePanel {
    workspace: Entity<Workspace>,
    view: WeakEntity<GraphView>,
    graph: i64,
    node: String,
    place: Place,
    tab: PanelTab,
    choices: Choices,
    instruction: Entity<TextareaState>,
    /// Une action est en route.
    busy: bool,
    goal_open: bool,
    chat: Vec<ChatEntry>,
    /// Messages mis en forme, par rang.
    texts: HashMap<usize, SharedString>,
    /// Outils du journal dépliés.
    unfolded: HashSet<usize>,
    /// Gates (début et nom) dont la sortie a été dépliée ou repliée à la main.
    toggled: HashSet<(u64, String)>,
    live: Vec<LivePhase>,
    files: Files,
    /// État et tentatives au dernier dessin : un changement fait relire l'onglet.
    seen: Option<(NodeState, u32)>,
    scroll: ScrollHandle,
    form: Option<Entity<NodeForm>>,
    /// Lecture du journal en cours ; `true` : à refaire.
    chat_reading: Option<bool>,
    chat_timer: Option<Task<()>>,
    live_reading: bool,
    live_timer: Option<Task<()>>,
    _subscriptions: [Subscription; 2],
}

/// Rang à partir duquel redemander le journal : le premier outil sans résultat parmi les derniers
/// messages, sinon le dernier (la fin d'un tour peut le compléter).
fn tail_start(chat: &[ChatEntry]) -> usize {
    let recent = &chat[chat.len().saturating_sub(50)..];
    let pending = recent
        .iter()
        .find(|e| e.kind == "tool" && e.output.is_none());
    pending.or(recent.last()).map_or(0, |e| e.seq)
}

/// Patch des fichiers d'une tâche, découpé en fichiers. Bloquant.
fn read_diff(worktree: &str, base: &str) -> Result<(Vec<DiffFile>, bool)> {
    let (mut patch, truncated) = reviewer::task_diff(Path::new(worktree), base)?;
    // Coupé au milieu d'un fichier : ce fichier-là ne se lit pas.
    if truncated && let Some(cut) = patch.rfind("\ndiff --git ") {
        patch.truncate(cut + 1);
    }
    if patch.trim().is_empty() {
        return Ok((Vec::new(), truncated));
    }
    let files =
        DiffFile::parse(&patch).map_err(|e| Error::msg(format!("diff illisible : {e:?}")))?;
    Ok((files, truncated))
}

/// Tâche d'un nœud, avec son worktree et sa session.
async fn find_task(core: &Core, root: &str, id: &str) -> Result<TaskInfo> {
    let tasks = task_list(core, root).await?;
    let task = tasks.into_iter().find(|task| task.id == id);
    task.ok_or_else(|| Error::msg(t("native.node.sessionMissing").to_string()))
}

impl NodePanel {
    pub fn new(
        workspace: Entity<Workspace>,
        view: &Entity<GraphView>,
        graph: i64,
        node: String,
        kind: NodeKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = match kind {
            NodeKind::Agent => "orchestrator.fix.agentPlaceholder",
            NodeKind::Review => "orchestrator.fix.extraPlaceholder",
            _ => "orchestrator.fix.instructionPlaceholder",
        };
        let instruction = cx.new(|cx| {
            let state = TextareaState::new(window, cx);
            state.placeholder(t(placeholder))
        });
        let subscriptions = [
            cx.observe(view, |_, _, cx| cx.notify()),
            cx.subscribe(&workspace, |this, _, event: &CoreEvent, cx| {
                if let CoreEvent::Project { event, .. } = event {
                    this.received(event, cx);
                }
            }),
        ];
        Self {
            workspace,
            view: view.downgrade(),
            graph,
            node,
            place: Place::Docked,
            tab: PanelTab::Detail,
            choices: Choices::default(),
            instruction,
            busy: false,
            goal_open: false,
            chat: Vec::new(),
            texts: HashMap::new(),
            unfolded: HashSet::new(),
            toggled: HashSet::new(),
            live: Vec::new(),
            files: Files::Unread,
            seen: None,
            scroll: ScrollHandle::new(),
            form: None,
            chat_reading: None,
            chat_timer: None,
            live_reading: false,
            live_timer: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn node_id(&self) -> &str {
        &self.node
    }

    pub fn set_place(&mut self, place: Place, cx: &mut Context<Self>) {
        if self.place != place {
            self.place = place;
            cx.notify();
        }
    }

    #[cfg(all(test, unix))]
    pub fn place(&self) -> Place {
        self.place
    }

    /// Ce qui suit s'ouvre dans la fenêtre du projet : elle passe devant celle du nœud.
    fn raise(&self, cx: &mut Context<Self>) {
        if self.place == Place::Window {
            let _ = self.view.update(cx, |view, cx| view.raise(cx));
        }
    }

    pub fn tab(&self) -> PanelTab {
        self.tab
    }

    /// Formulaire affiché à la place du panneau, pendant l'édition.
    pub fn form(&self) -> Option<&Entity<NodeForm>> {
        self.form.as_ref()
    }

    fn project(&self, cx: &gpui::App) -> Option<(Core, String)> {
        let workspace = self.workspace.read(cx);
        let ready = *workspace.status() == Status::Ready;
        let root = workspace.root().filter(|_| ready)?.slash();
        Some((workspace.core().clone(), root))
    }

    fn data(&self, cx: &gpui::App) -> Option<NodeData> {
        self.view.upgrade()?.read(cx).node_data(&self.node)
    }

    fn received(&mut self, event: &ProjectEvent, cx: &mut Context<Self>) {
        match event {
            ProjectEvent::GraphActivity {
                graph_id, node_id, ..
            } if *graph_id == self.graph && *node_id == self.node => {
                if self.tab == PanelTab::Journal {
                    self.schedule_chat(cx);
                }
            }
            ProjectEvent::GraphChanged { graph_id } if *graph_id == self.graph => {
                self.refresh(cx);
            }
            _ => {}
        }
    }

    pub fn show_tab(&mut self, tab: PanelTab, cx: &mut Context<Self>) {
        if self.tab != tab {
            self.tab = tab;
            self.scroll = ScrollHandle::new();
            // Journal et vérifications s'ouvrent sur la fin.
            if matches!(tab, PanelTab::Journal | PanelTab::Checks) {
                self.scroll.scroll_to_bottom();
            }
            self.refresh(cx);
            if tab == PanelTab::Media {
                let node = self.node.clone();
                let _ = self.view.update(cx, |view, cx| view.seen(node, cx));
            }
            cx.notify();
        }
    }

    /// Relit ce que montre l'onglet.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        match self.tab {
            PanelTab::Detail => {}
            PanelTab::Journal => self.load_chat(false, cx),
            PanelTab::Checks => self.load_live(cx),
            PanelTab::Files => self.load_files(cx),
            // Tenus à jour par le graphe.
            PanelTab::Media => {}
        }
    }

    fn schedule_chat(&mut self, cx: &mut Context<Self>) {
        self.chat_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(CHAT_DELAY).await;
            let _ = this.update(cx, |this, cx| this.load_chat(false, cx));
        }));
    }

    fn load_chat(&mut self, whole: bool, cx: &mut Context<Self>) {
        if let Some(again) = &mut self.chat_reading {
            *again = true;
            return;
        }
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        let since = if whole { 0 } else { tail_start(&self.chat) };
        let (graph, node) = (self.graph, self.node.clone());
        self.chat_reading = Some(false);
        let reading = executor::spawn(async move {
            scheduler::graph_node_chat(&core, &root, graph, node, Some(since)).await
        });
        cx.spawn(async move |this, cx| {
            let result = flatten(reading.await);
            let _ = this.update(cx, |this, cx| {
                let again = this.chat_reading.take() == Some(true);
                // Journal illisible : ce qui est affiché reste. La relecture demandée pendant
                // celle-ci est refaite, après un délai.
                let Ok(list) = result else {
                    if again {
                        this.schedule_chat(cx);
                    }
                    return;
                };
                // Journal raccourci entre-temps (rangs décalés) : relu en entier.
                if since > 0 && list.first().is_none_or(|e| e.seq != since) {
                    return this.load_chat(true, cx);
                }
                let follow = this.at_bottom();
                this.chat.retain(|e| since > 0 && e.seq < since);
                this.texts.retain(|seq, _| since > 0 && *seq < since);
                for entry in list.iter().filter(|e| e.kind != "tool") {
                    let text = hard_breaks(&entry.text).into();
                    this.texts.insert(entry.seq, text);
                }
                this.chat.extend(list);
                let extra = this.chat.len().saturating_sub(CHAT_LIMIT);
                this.chat.drain(..extra);
                if follow {
                    this.scroll.scroll_to_bottom();
                }
                if again {
                    this.load_chat(false, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// L'utilisateur n'a pas remonté le fil.
    fn at_bottom(&self) -> bool {
        let below = self.scroll.max_offset().y + self.scroll.offset().y;
        below < px(40.)
    }

    fn load_live(&mut self, cx: &mut Context<Self>) {
        if self.live_reading {
            return;
        }
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        let (graph, node) = (self.graph, self.node.clone());
        self.live_reading = true;
        let reading = executor::spawn(async move {
            let text = scheduler::graph_node_live(&core, &root, graph, node).await?;
            Ok::<_, Error>(parse_live(&text))
        });
        cx.spawn(async move |this, cx| {
            let result = flatten(reading.await);
            let _ = this.update(cx, |this, cx| {
                this.live_reading = false;
                if let Ok(phases) = result
                    && phases != this.live
                {
                    if this.tab == PanelTab::Checks && this.at_bottom() {
                        this.scroll.scroll_to_bottom();
                    }
                    this.live = phases;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Relit les vérifications chaque seconde tant que le nœud est en cours et l'onglet affiché.
    fn poll_live(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.tab != PanelTab::Checks || !active {
            self.live_timer = None;
        } else if self.live_timer.is_none() {
            self.live_timer = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(LIVE_PERIOD).await;
                    if this.update(cx, |this, cx| this.load_live(cx)).is_err() {
                        break;
                    }
                }
            }));
        }
    }

    fn load_files(&mut self, cx: &mut Context<Self>) {
        if matches!(self.files, Files::Reading) {
            return;
        }
        let task = self.data(cx).and_then(|data| data.node.task_id);
        let (Some(task), Some((core, root))) = (task, self.project(cx)) else {
            self.files = Files::Missing(t("native.node.noWorktree"));
            return;
        };
        if matches!(self.files, Files::Unread | Files::Missing(_)) {
            self.files = Files::Reading;
        }
        let reading = executor::spawn(async move {
            let task = find_task(&core, &root, &task).await?;
            if !task.exists {
                return Err(Error::msg(t("native.node.noWorktree").to_string()));
            }
            let read = move || read_diff(&task.worktree, &task.base_sha);
            executor::spawn_blocking(read)
                .await
                .map_err(|e| Error::msg(e.to_string()))?
        });
        cx.spawn(async move |this, cx| {
            let result = flatten(reading.await);
            let _ = this.update(cx, |this, cx| {
                this.files = match result {
                    Ok((files, truncated)) => Files::Ready {
                        count: files.len(),
                        diff: cx.new(|cx| DiffState::new(files, cx)),
                        truncated,
                    },
                    Err(error) => Files::Missing(error.into()),
                };
                cx.notify();
            });
        })
        .detach();
    }

    // -----------------------------------------------------------------------
    // Actions
    // -----------------------------------------------------------------------

    /// Attend un travail du cœur ; son échec est montré. Le graphe se relit par `graph:changed`.
    fn work<T: Send + 'static>(
        &mut self,
        work: impl Future<Output = Result<T>> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.busy = true;
        cx.notify();
        let work = executor::spawn(work);
        cx.spawn_in(window, async move |this, cx| {
            let result = flatten(work.await);
            // Montré même si le panneau a été refermé entre-temps.
            if let Err(error) = &result {
                let note = Notification::error(error.clone());
                let _ = cx.update(|window, cx| window.push_notification(note, cx));
            }
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                cx.notify();
                if let Ok(value) = result {
                    done(this, value, window, cx);
                }
            });
        })
        .detach();
    }

    fn decide(&mut self, action: NodeAction, window: &mut Window, cx: &mut Context<Self>) {
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        let (graph, node) = (self.graph, self.node.clone());
        let work =
            async move { scheduler::graph_node_action(&core, &root, graph, node, action).await };
        self.work(work, window, cx, |_, (), _, _| {});
    }

    /// Demande confirmation avant une action qui perd quelque chose.
    fn ask_first(
        &self,
        question: &str,
        accept: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        confirm(t(question), t(accept), cx.weak_entity(), window, cx, done);
    }

    /// Demande de correction : points cochés, points écartés et consigne.
    pub(in crate::ui) fn request(&self, cx: &gpui::App) -> interact::FixRequest {
        let reasons: Vec<String> = self
            .choices
            .reasons
            .iter()
            .map(|reason| reason.read(cx).value().to_string())
            .collect();
        let instruction = self.instruction.read(cx).value();
        fix_request(&self.choices.picked, &reasons, &instruction)
    }

    fn send(&mut self, instruct: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        let request = self.request(cx);
        let (graph, node) = (self.graph, self.node.clone());
        let work = async move {
            if instruct {
                let text = request.instruction;
                return interact::graph_node_instruct(&core, &root, graph, node, text).await;
            }
            interact::graph_node_fix(&core, &root, graph, node, request)
                .await
                .map(drop)
        };
        self.work(work, window, cx, |this, (), window, cx| {
            this.instruction
                .update(cx, |input, cx| input.set_value("", window, cx));
        });
    }

    /// Ouvre la session de l'agent dans un terminal.
    fn open_session(&mut self, task: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        let work = async move { find_task(&core, &root, &task).await };
        self.work(work, window, cx, |this, task, _, cx| {
            this.show_task(task, cx)
        });
    }

    fn show_task(&mut self, task: TaskInfo, cx: &mut Context<Self>) {
        let request = TerminalRequest::Task {
            id: task.id,
            cwd: task.cwd,
            title: task.title.into(),
            session: task.session_id,
            bypass: task.autonomy == Autonomy::Bypass,
        };
        self.workspace.update(cx, |_, cx| cx.emit(request));
        self.raise(cx);
    }

    /// Arrête le tour de l'agent et ouvre sa session ; à sa fermeture, le nœud reprend.
    fn take_over(&mut self, task: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        let (graph, node) = (self.graph, self.node.clone());
        let work = async move {
            // La tâche d'abord : introuvable, l'agent n'est pas arrêté pour rien.
            let task = find_task(&core, &root, &task).await?;
            let session = graph_node_takeover(&core, &root, graph, node).await?;
            Ok((session, task))
        };
        self.work(work, window, cx, |this, (session, task), _, cx| {
            let node = this.node.clone();
            let _ = this
                .view
                .update(cx, |view, cx| view.taken_over(node, Some(session), cx));
            this.show_task(task, cx);
        });
    }

    fn give_back(&mut self, session: String, cx: &mut Context<Self>) {
        let node = self.node.clone();
        let _ = self
            .view
            .update(cx, |view, cx| view.taken_over(node, None, cx));
        let request = TerminalRequest::Close { session };
        self.workspace.update(cx, |_, cx| cx.emit(request));
    }

    pub(in crate::ui) fn act(
        &mut self,
        action: NodeActionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use NodeActionId as A;
        let Some(data) = self.data(cx) else { return };
        let reads = matches!(action, A::Session | A::Watch | A::SeeChanges);
        if (data.read_only || !data.applied) && !reads {
            return;
        }
        let task = data.node.task_id.clone();
        match action {
            A::Fix => self.send(false, window, cx),
            A::Instruct => self.send(true, window, cx),
            A::Done | A::Approve | A::MarkDone => self.decide(NodeAction::Done, window, cx),
            A::Retry => self.decide(NodeAction::Retry, window, cx),
            A::Skip => self.decide(NodeAction::Skip, window, cx),
            A::Reject => self.decide(NodeAction::Reject, window, cx),
            A::CancelClimb => self.decide(NodeAction::CancelClimb, window, cx),
            A::Reset => self.ask_first(
                "orchestrator.node.resetConfirm",
                "orchestrator.node.reset",
                window,
                cx,
                |this, window, cx| this.decide(NodeAction::Reset, window, cx),
            ),
            A::Stop => self.ask_first(
                "orchestrator.node.stopConfirm",
                "orchestrator.node.stop",
                window,
                cx,
                |this, window, cx| {
                    let Some((core, root)) = this.project(cx) else {
                        return;
                    };
                    let (graph, node) = (this.graph, this.node.clone());
                    let work =
                        async move { scheduler::graph_node_stop(&core, &root, graph, node).await };
                    this.work(work, window, cx, |_, _, _, _| {});
                },
            ),
            A::TakeOver => {
                if let Some(task) = task {
                    self.ask_first(
                        "orchestrator.node.takeOverConfirm",
                        "orchestrator.node.takeOver",
                        window,
                        cx,
                        move |this, window, cx| this.take_over(task.clone(), window, cx),
                    );
                }
            }
            A::Session => {
                if let Some(task) = task {
                    self.open_session(task, window, cx);
                }
            }
            A::Watch => self.show_tab(PanelTab::Journal, cx),
            A::SeeChanges => run::review(&self.workspace, data.node.repo.clone(), window, cx),
        }
    }

    pub(in crate::ui) fn toggle_pause(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(data), Some((core, root))) = (self.data(cx), self.project(cx)) else {
            return;
        };
        if data.read_only || !data.applied {
            return;
        }
        let (graph, node, enabled) = (self.graph, self.node.clone(), !data.node.pause_after);
        let work = async move {
            pause_point::graph_node_pause_after(&core, &root, graph, node, enabled).await
        };
        self.work(work, window, cx, |_, (), _, _| {});
    }

    /// Reprend les choix par défaut quand la relecture change.
    fn follow_review(&mut self, data: &NodeData, window: &mut Window, cx: &mut Context<Self>) {
        let findings = data.node.review.iter().flat_map(|r| &r.findings);
        let key: Vec<(String, String)> = findings
            .clone()
            .map(|f| (f.file.clone(), f.title.clone()))
            .collect();
        if key == self.choices.key {
            return;
        }
        self.choices = Choices {
            picked: findings.map(|f| default_choice(f.severity)).collect(),
            reasons: key
                .iter()
                .map(|_| {
                    cx.new(|cx| {
                        let state = InputState::new(window, cx);
                        state.placeholder(t("orchestrator.fix.reasonPlaceholder"))
                    })
                })
                .collect(),
            key,
        };
    }

    pub(in crate::ui) fn choose(
        &mut self,
        finding: usize,
        choice: FindingChoice,
        cx: &mut Context<Self>,
    ) {
        if let Some(picked) = self.choices.picked.get_mut(finding) {
            *picked = choice;
            cx.notify();
        }
    }

    // -----------------------------------------------------------------------
    // Cadre
    // -----------------------------------------------------------------------

    fn head(&self, data: &NodeData, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let node = &data.node;
        let theme = cx.theme();
        let color = tone_color(tone(node.state), cx);
        let title = if node.title.trim().is_empty() {
            t(&format!("orchestrator.kind.{}", kind_key(node.kind)))
        } else {
            node.title.clone().into()
        };
        let mut facts = vec![node.id.clone()];
        if node.kind == NodeKind::Agent {
            let model = node.agent_model(&data.config).unwrap_or_else(|| {
                let executor = node.executor_in(&data.config);
                executor.assistant().name().to_string()
            });
            facts.push(model);
        } else {
            facts.push(t(&format!("orchestrator.kind.{}", kind_key(node.kind))).to_string());
        }
        if node.risk != Risk::Low {
            let risk = match node.risk {
                Risk::Medium => "medium",
                _ => "high",
            };
            facts.push(t(&format!("orchestrator.risk.{risk}")).to_string());
        }
        if node.attempts > 1 {
            let count = node.attempts.to_string();
            facts.push(t_with("native.node.attempts", &[("count", &count)]).to_string());
        }
        h_flex()
            .items_start()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .child(Icon::new(kind_icon(node.kind)).text_color(color))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(title))
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_2()
                            .text_xs()
                            .child(div().text_color(color).child(state_label(node.state)))
                            .child(
                                div()
                                    .text_color(theme.muted_foreground)
                                    .child(facts.join(" · ")),
                            ),
                    ),
            )
            .children(place_buttons(self.place, &self.view, &self.node))
    }

    /// Onglets qui ont un sens pour ce nœud.
    fn tabs(data: &NodeData) -> Vec<PanelTab> {
        let node = &data.node;
        let mut tabs = vec![PanelTab::Detail];
        if matches!(
            node.kind,
            NodeKind::Agent | NodeKind::Explore | NodeKind::Review
        ) {
            tabs.push(PanelTab::Journal);
        }
        if matches!(
            node.kind,
            NodeKind::Agent | NodeKind::Check | NodeKind::Test | NodeKind::Shell
        ) {
            tabs.push(PanelTab::Checks);
        }
        if node.task_id.is_some() {
            tabs.push(PanelTab::Files);
        }
        // Vide aussi pour un agent : c'est de là que ses journaux se relisent.
        if data.media > 0 || matches!(node.kind, NodeKind::Agent | NodeKind::Explore) {
            tabs.push(PanelTab::Media);
        }
        tabs
    }

    fn tab_bar(
        &self,
        tabs: Vec<PanelTab>,
        data: &NodeData,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let mut fresh = (data.fresh_media > 0).then(|| {
            let dot = div().mr_2().size(px(6.)).flex_none();
            dot.rounded_full().bg(cx.theme().primary)
        });
        let selected = tabs.iter().position(|tab| *tab == self.tab).unwrap_or(0);
        let labels = tabs.iter().map(|tab| {
            let key = match tab {
                PanelTab::Detail => "orchestrator.panel.details",
                PanelTab::Journal => "orchestrator.panel.chat",
                PanelTab::Checks => "orchestrator.panel.checks",
                PanelTab::Files => "native.node.files",
                PanelTab::Media => {
                    let count = i64::try_from(data.media).unwrap_or(i64::MAX);
                    let label = Tab::new().label(t_count("orchestrator.panel.media", count, &[]));
                    // Des médias pas encore regardés.
                    return label.when_some(fresh.take(), Tab::suffix);
                }
            };
            Tab::new().label(t(key))
        });
        let labels: Vec<Tab> = labels.collect();
        TabBar::new("onglets-noeud")
            .selected_index(selected)
            .children(labels)
            .on_click(cx.listener(move |this, index: &usize, _, cx| {
                if let Some(tab) = tabs.get(*index) {
                    this.show_tab(*tab, cx);
                }
            }))
    }

    /// Pied : suivre la session, prendre la main, arrêter, point de pause.
    fn foot(&self, data: &NodeData, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        use NodeActionId as A;
        let node = &data.node;
        let actions = run_actions(ActionNode::of(node), node.task_id.is_some());
        let buttons = actions.into_iter().map(|action| {
            let (id, label, hint) = match action {
                A::Session => ("session", "node.session", "node.sessionHint"),
                A::Watch => ("regarder", "node.watch", "node.watchHint"),
                A::TakeOver => ("prendre-la-main", "node.takeOver", "node.takeOverHint"),
                A::Stop => ("arreter", "node.stop", "node.stopHint"),
                _ => ("ignorer-attente", "node.skip", "node.skipHint"),
            };
            let button = Button::new(id)
                .small()
                .label(t(&format!("orchestrator.{label}")))
                .tooltip(t(&format!("orchestrator.{hint}")))
                .disabled(
                    self.busy
                        || ((data.read_only || !data.applied)
                            && !matches!(action, A::Session | A::Watch)),
                )
                .on_click(cx.listener(move |this, _, window, cx| this.act(action, window, cx)));
            if matches!(action, A::TakeOver | A::Stop) {
                button.danger()
            } else {
                button
            }
        });
        let buttons: Vec<Button> = buttons.collect();
        let give_back = data.taken.clone().map(|session| {
            Button::new("rendre-la-main")
                .small()
                .primary()
                .label(t("native.node.giveBack"))
                .tooltip(t("native.node.giveBackHint"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.give_back(session.clone(), cx);
                }))
        });
        let paused = node.pause_after;
        let pause = (paused || can_pause_after(data.status, node.state)).then(|| {
            Button::new("pause-fin")
                .small()
                .icon(crate::ui::icons::IconName::Pause)
                .label(t(if paused {
                    "orchestrator.node.pauseAfterOff"
                } else {
                    "orchestrator.node.pauseAfter"
                }))
                .tooltip(t("orchestrator.node.pauseAfterHint"))
                .selected(paused)
                .disabled(self.busy || data.read_only || !data.applied)
                .on_click(cx.listener(|this, _, window, cx| this.toggle_pause(window, cx)))
        });
        h_flex()
            .flex_wrap()
            .gap_2()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(cx.theme().border)
            .when(self.busy, |foot| foot.child(Spinner::new().small()))
            .children(buttons)
            .children(give_back)
            .children(pause)
    }
}

impl Render for NodePanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = v_flex()
            .id("panneau-noeud")
            .map(|panel| match self.place {
                Place::Docked => panel
                    .w(px(WIDTH))
                    .flex_none()
                    .h_full()
                    .border_l_1()
                    .border_color(cx.theme().border),
                Place::Floating | Place::Window => panel.size_full(),
            })
            .text_sm();
        let Some(data) = self.data(cx) else {
            return panel;
        };
        if data.editable {
            self.live_timer = None;
            let (view, node) = (self.view.clone(), self.node.clone());
            let form = self
                .form
                .get_or_insert_with(|| cx.new(|cx| NodeForm::new(view, node, window, cx)));
            form.update(cx, |form, _| form.place = self.place);
            return panel.child(form.clone());
        }
        self.form = None;
        self.follow_review(&data, window, cx);
        let now = (data.node.state, data.node.attempts);
        if self.seen.replace(now).is_some_and(|seen| seen != now) {
            self.refresh(cx);
        }
        let tabs = Self::tabs(&data);
        if !tabs.contains(&self.tab) {
            self.tab = PanelTab::Detail;
        }
        self.poll_live(data.node.state.is_active(), cx);
        let body = match self.tab {
            PanelTab::Detail => self.detail(&data, cx),
            PanelTab::Journal => self.journal(&data, cx),
            PanelTab::Checks => self.checks(&data, cx),
            PanelTab::Files => self.changes(cx),
            PanelTab::Media => self.media(&data, cx),
        };
        let theme = cx.theme();
        let activity = data
            .activity
            .clone()
            .filter(|_| data.node.state.is_active())
            .map(|text| {
                h_flex()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(Spinner::new().xsmall())
                    .child(div().flex_1().min_w_0().truncate().child(text))
            });
        let message = data.node.message.clone().map(|message| {
            div()
                .id("message-noeud")
                .max_h(px(120.))
                .overflow_y_scroll()
                .px_3()
                .py_1()
                .text_xs()
                .bg(theme.muted)
                .child(SharedString::from(message))
        });
        panel
            .child(self.head(&data, cx))
            .children(activity)
            .children(message)
            .child(self.tab_bar(tabs, &data, cx))
            .child(div().flex_1().min_h_0().child(body))
            .child(self.foot(&data, cx))
    }
}
