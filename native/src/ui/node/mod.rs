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
mod work_diff;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use gpui::{
    AnyWindowHandle, AppContext, Context, Entity, FocusHandle, Focusable, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, Pixels, Render, ScrollHandle, SharedString, Size,
    StatefulInteractiveElement, Styled, Subscription, Task, WeakEntity, Window, div,
    prelude::FluentBuilder, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::diff::{DiffFile, DiffState};
use gpui_component::input::{Escape, InputState, TextareaState};
use gpui_component::spinner::Spinner;
use gpui_component::tab::{Tab, TabBar};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Disableable, Icon, Selectable, Sizable, h_flex, v_flex};
use ideuh_core::core::{Core, CoreEvent, ProjectEvent, executor};
use ideuh_core::error::{Error, Result};
use ideuh_core::orchestrator::{
    Dismissed, GraphConfig, GraphNode, GraphStatus, NodeKind, NodeState, Risk,
};
use ideuh_core::platform::Slash;
use ideuh_core::reviewer;
use ideuh_core::scheduler::{self, ChatEntry, NodeAction, interact};

use self::actions::{ActionNode, NodeActionId, allowed, can_pause_after, run_actions};
use self::fix::{FindingChoice, default_choice, fix_request};
use self::form::NodeForm;
use self::live::{LivePhase, parse_live};
pub use self::window::NodeWindow;
use self::window::place_buttons;
use self::work_diff::{Origin, RunReview, Work};
use super::graph::{GraphView, flatten, kind_icon, kind_key, timer};
use super::i18n::{t, t_count, t_with};
use super::markdown::blocks::hard_breaks;
use super::tasks::confirm;
use crate::app::terminals::TerminalRequest;
use crate::app::{Status, Workspace};
use crate::ui::state_style;
use crate::ui::style::{Frame, SPACE_LG, SPACE_SM, SPACE_XS};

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
    /// Une action sur ce nœud est en route.
    pub busy: bool,
    /// En édition, et ce nœud peut encore changer : le formulaire remplace le panneau.
    pub editable: bool,
    /// Médias de l'agent, et ceux qui n'ont pas encore été regardés.
    pub media: usize,
    pub fresh_media: usize,
    /// Ce nœud pourrait changer, si l'on passait en édition.
    pub can_edit: bool,
    pub depends: Vec<Depend>,
}

/// Nœud dont celui-ci dépend.
pub struct Depend {
    pub id: String,
    /// Titre et état ; `None` s'il n'existe pas.
    pub known: Option<(SharedString, NodeState)>,
}

impl NodeData {
    /// Titre du nœud, ou son type s'il n'en a pas.
    fn title(&self) -> SharedString {
        if self.node.title.trim().is_empty() {
            t(&format!("orchestrator.kind.{}", kind_key(self.node.kind)))
        } else {
            self.node.title.clone().into()
        }
    }

    /// L'état du nœud propose encore cette action.
    pub fn allows(&self, action: NodeActionId) -> bool {
        allowed(ActionNode::of(&self.node), self.run_open, action)
    }

    /// Pourquoi rien ne peut être décidé ici.
    fn refusal(&self) -> Option<&'static str> {
        if self.read_only {
            Some("native.node.readOnly")
        } else if !self.applied {
            Some("native.node.unapplied")
        } else {
            None
        }
    }

    /// Changements à regarder : ceux de la tâche du nœud, ou de tout le run pour une validation.
    fn work(&self) -> Option<Work> {
        if let Some(task) = &self.node.task_id {
            Some(Work::Task(task.clone()))
        } else if self.allows(NodeActionId::SeeChanges) {
            Some(Work::Run(self.node.repo.clone()))
        } else {
            None
        }
    }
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

/// Ce qui passe d'un panneau à celui qui le remplace quand il change de fenêtre : les champs de
/// saisie, eux, sont liés à la leur.
pub struct Draft {
    node: String,
    tab: PanelTab,
    goal_open: bool,
    instruction: SharedString,
    /// Relecture dont viennent les choix.
    key: Vec<(String, String)>,
    picked: Vec<FindingChoice>,
    reasons: Vec<SharedString>,
}

impl Draft {
    pub fn node(&self) -> &str {
        &self.node
    }

    pub fn forget_instruction(&mut self) {
        self.instruction = SharedString::default();
    }
}

/// Raison d'écarter un point de relecture.
fn reason_input(
    text: SharedString,
    window: &mut Window,
    cx: &mut Context<NodePanel>,
) -> Entity<InputState> {
    cx.new(|cx| {
        let state = InputState::new(window, cx);
        let mut state = state.placeholder(t("orchestrator.fix.reasonPlaceholder"));
        if !text.is_empty() {
            state.set_value(text, window, cx);
        }
        state
    })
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
    /// La consigne est partie : à vider au prochain dessin.
    sent: bool,
    /// L'onglet repris d'un autre panneau reste à lire.
    unread: bool,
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
    /// Run d'une validation, lu hors du fil principal ; `None` tant qu'il n'est pas lu ou s'il ne
    /// l'est pas.
    review: Option<RunReview>,
    /// Numéro de la dernière lecture du run : une plus ancienne est ignorée.
    review_ticket: u64,
    /// État et tentatives au dernier dessin : un changement fait relire l'onglet.
    seen: Option<(NodeState, u32)>,
    scroll: ScrollHandle,
    focus: FocusHandle,
    /// La décision et ses boutons, et leur rang dans le détail : le focus qui y entre les ramène à
    /// l'écran, quelle que soit la hauteur de la fenêtre.
    decision_focus: FocusHandle,
    decision_at: usize,
    form: Option<Entity<NodeForm>>,
    /// Lecture du journal en cours ; `true` : à refaire.
    chat_reading: Option<bool>,
    chat_timer: Option<Task<()>>,
    live_reading: bool,
    live_timer: Option<Task<()>>,
    _subscriptions: [Subscription; 3],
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
        let decision_focus = cx.focus_handle();
        let subscriptions = [
            cx.on_focus_in(&decision_focus, window, |this, _, cx| {
                this.scroll.scroll_to_item(this.decision_at);
                cx.notify();
            }),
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
            sent: false,
            unread: false,
            goal_open: false,
            chat: Vec::new(),
            texts: HashMap::new(),
            unfolded: HashSet::new(),
            toggled: HashSet::new(),
            live: Vec::new(),
            files: Files::Unread,
            review: None,
            review_ticket: 0,
            seen: None,
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle().tab_stop(true),
            decision_focus,
            decision_at: 0,
            form: None,
            chat_reading: None,
            chat_timer: None,
            live_reading: false,
            live_timer: None,
            _subscriptions: subscriptions,
        }
    }

    /// Saisie à transmettre au panneau qui remplace celui-ci.
    pub fn draft(&self, cx: &gpui::App) -> Draft {
        let reasons = self.choices.reasons.iter();
        Draft {
            node: self.node.clone(),
            tab: self.tab,
            goal_open: self.goal_open,
            instruction: if self.sent {
                SharedString::default()
            } else {
                self.instruction.read(cx).value()
            },
            key: self.choices.key.clone(),
            picked: self.choices.picked.clone(),
            reasons: reasons.map(|reason| reason.read(cx).value()).collect(),
        }
    }

    /// Reprend la saisie d'un autre panneau du même nœud.
    pub fn restore(&mut self, draft: Draft, window: &mut Window, cx: &mut Context<Self>) {
        self.tab = draft.tab;
        // Lu au premier dessin : la vue du graphe peut être en train de créer ce panneau.
        self.unread = true;
        self.goal_open = draft.goal_open;
        if matches!(self.tab, PanelTab::Journal | PanelTab::Checks) {
            self.scroll.scroll_to_bottom();
        }
        self.instruction.update(cx, |input, cx| {
            input.set_value(draft.instruction, window, cx);
        });
        let reasons = draft.reasons.into_iter();
        self.choices = Choices {
            key: draft.key,
            picked: draft.picked,
            reasons: reasons.map(|text| reason_input(text, window, cx)).collect(),
        };
        cx.notify();
    }

    /// La consigne est partie : elle quitte la saisie.
    pub(in crate::ui) fn instruction_sent(&mut self, cx: &mut Context<Self>) {
        self.sent = true;
        cx.notify();
    }

    #[cfg(all(test, unix))]
    pub fn instruction(&self) -> &Entity<TextareaState> {
        &self.instruction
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

    /// Relit le run d'une validation, en tâche de fond : la dernière lecture seule compte.
    fn load_review(&mut self, data: &NodeData, cx: &mut Context<Self>) {
        let Some(Work::Run(repo)) = data.work() else {
            self.review = None;
            return;
        };
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        self.review_ticket += 1;
        let ticket = self.review_ticket;
        let reading = executor::spawn(work_diff::read_review(core, root, repo));
        cx.spawn(async move |this, cx| {
            let result = flatten(reading.await);
            let _ = this.update(cx, |this, cx| {
                if this.review_ticket == ticket {
                    this.review = result.ok();
                    cx.notify();
                }
            });
        })
        .detach();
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
        let reading = executor::spawn(work_diff::read(core, root, Work::Task(task)));
        cx.spawn(async move |this, cx| {
            let result = flatten(reading.await);
            let _ = this.update(cx, |this, cx| {
                this.files = work_diff::shown(result, cx);
                cx.notify();
            });
        })
        .detach();
    }

    // -----------------------------------------------------------------------
    // Actions
    // -----------------------------------------------------------------------

    /// Fait mener une action par la vue du graphe, qui survit à ce panneau.
    fn ask(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
        ask: impl FnOnce(&mut GraphView, String, AnyWindowHandle, &mut Context<GraphView>),
    ) {
        let (node, from) = (self.node.clone(), window.window_handle());
        let _ = self.view.update(cx, |view, cx| ask(view, node, from, cx));
    }

    fn decide(&self, action: NodeAction, window: &Window, cx: &mut Context<Self>) {
        self.ask(window, cx, |view, node, from, cx| {
            view.decide(node, action, from, cx);
        });
    }

    /// Demande confirmation avant une action qui perd quelque chose. Elle part même si le panneau
    /// a été remplacé pendant la question.
    fn ask_first(
        &self,
        action: NodeActionId,
        question: &str,
        accept: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl Fn(&mut GraphView, String, AnyWindowHandle, &mut Context<GraphView>) + 'static,
    ) {
        let (view, node) = (self.view.clone(), self.node.clone());
        confirm(
            t(question),
            t(accept),
            view,
            window,
            cx,
            move |view, window, cx| {
                // L'état a pu changer pendant la question.
                if view.still(&node, action, cx) {
                    done(view, node.clone(), window.window_handle(), cx);
                }
            },
        );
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

    fn send(&self, instruct: bool, window: &Window, cx: &mut Context<Self>) {
        let request = self.request(cx);
        self.ask(window, cx, |view, node, from, cx| {
            view.send(node, instruct, request, from, cx);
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
        if (data.read_only || !data.applied || data.busy) && !reads {
            return;
        }
        // Le bouton a pu être dessiné avant un changement d'état.
        let node = self.node.clone();
        let still = self
            .view
            .update(cx, |view, cx| view.still(&node, action, cx));
        if !still.unwrap_or(false) {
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
                action,
                "orchestrator.node.resetConfirm",
                "orchestrator.node.reset",
                window,
                cx,
                |view, node, from, cx| view.decide(node, NodeAction::Reset, from, cx),
            ),
            A::Stop => self.ask_first(
                action,
                "orchestrator.node.stopConfirm",
                "orchestrator.node.stop",
                window,
                cx,
                |view, node, from, cx| view.stop_node(node, from, cx),
            ),
            A::TakeOver => {
                if let Some(task) = task {
                    self.ask_first(
                        action,
                        "orchestrator.node.takeOverConfirm",
                        "orchestrator.node.takeOver",
                        window,
                        cx,
                        move |view, node, from, cx| view.take_over(node, task.clone(), from, cx),
                    );
                }
            }
            A::Session => {
                if let Some(task) = task {
                    self.ask(window, cx, |view, node, from, cx| {
                        view.open_session(node, task, from, cx);
                    });
                }
            }
            A::Watch => self.show_tab(PanelTab::Journal, cx),
            A::SeeChanges => self.see_changes(cx),
        }
    }

    /// Montre les changements dans le centre ; Échap y ramène à ce nœud.
    pub(in crate::ui) fn see_changes(&mut self, cx: &mut Context<Self>) {
        let Some(data) = self.data(cx) else { return };
        let Some(work) = data.work() else { return };
        let origin = Origin {
            graph: self.graph,
            node: self.node.clone(),
            title: data.title(),
        };
        // La page est dans la fenêtre du projet.
        self.raise(cx);
        work_diff::open(&self.workspace, origin, work, cx);
    }

    pub(in crate::ui) fn toggle_pause(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(data) = self.data(cx) else { return };
        if data.read_only || !data.applied {
            return;
        }
        let enabled = !data.node.pause_after;
        self.ask(window, cx, |view, node, from, cx| {
            view.pause_after(node, enabled, from, cx);
        });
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
                .map(|_| reason_input(SharedString::default(), window, cx))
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

    /// Identifiant et type, puis l'état et le titre.
    fn head(&self, data: &NodeData, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let node = &data.node;
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let state = state_style::node_of(node.kind, node.state);
        let kind = t(&format!("orchestrator.kind.{}", kind_key(node.kind)));
        let title = data.title();
        let mut facts = Vec::new();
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
        facts.extend(timer::elapsed(node, timer::now()));
        let whole = title.clone();
        v_flex()
            .flex_none()
            .gap(SPACE_XS)
            .px(SPACE_LG)
            .py(SPACE_SM)
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap(SPACE_SM)
                    .text_xs()
                    .text_color(muted)
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(theme.mono_font_family.clone())
                            .child(node.id.clone()),
                    )
                    .child(Icon::new(kind_icon(node.kind)).small())
                    .child(div().flex_1().min_w_0().truncate().child(kind))
                    .children(place_buttons(self.place, &self.view, &self.node)),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .gap(SPACE_SM)
                    .child(
                        h_flex()
                            .gap(SPACE_XS)
                            .text_color(state.color(cx))
                            .child(state.mark(gpui_component::Size::Small, cx))
                            .child(state.label()),
                    )
                    .children((!facts.is_empty()).then(|| {
                        let facts = facts.join(" · ");
                        div().text_xs().text_color(muted).child(facts)
                    })),
            )
            .child(
                div()
                    .id("titre-noeud")
                    .line_clamp(3)
                    .text_lg()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(title)
                    .tooltip(move |window, cx| Tooltip::new(whole.clone()).build(window, cx)),
            )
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
    fn foot(&self, data: &NodeData, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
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
                    data.busy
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
                .disabled(data.busy || data.read_only || !data.applied)
                .on_click(cx.listener(|this, _, window, cx| this.toggle_pause(window, cx)))
        });
        if !data.busy && buttons.is_empty() && give_back.is_none() && pause.is_none() {
            return None;
        }
        // Une décision explique déjà, au-dessus de ses boutons, pourquoi ils sont grisés.
        let refusal = data.refusal().filter(|_| !ActionNode::of(node).waiting());
        Some(
            v_flex()
                .debug_selector(|| "pied-noeud".into())
                .flex_none()
                .gap(SPACE_SM)
                .px(SPACE_LG)
                .py(SPACE_SM)
                .border_t_1()
                .border_color(cx.theme().border)
                .children(refusal.map(|key| detail::refused(key, cx)))
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap(SPACE_SM)
                        .when(data.busy, |foot| foot.child(Spinner::new().small()))
                        .children(buttons)
                        .children(give_back)
                        .children(pause),
                ),
        )
    }

    // -----------------------------------------------------------------------
    // Clavier
    // -----------------------------------------------------------------------

    /// Un champ du panneau a le focus.
    fn writing(&self, window: &Window, cx: &gpui::App) -> bool {
        let reasons = self.choices.reasons.iter();
        self.instruction.focus_handle(cx).is_focused(window)
            || reasons
                .map(|reason| reason.focus_handle(cx))
                .any(|focus| focus.is_focused(window))
    }

    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // Le formulaire a ses propres champs, et ne se quitte pas d'une touche.
        if self.form.is_some() {
            return false;
        }
        match leave(self.writing(window, cx), self.tab, self.place) {
            Leave::Field => self.focus.focus(window, cx),
            Leave::Tab => {
                self.show_tab(PanelTab::Detail, cx);
                self.focus.focus(window, cx);
            }
            Leave::Node => {
                let canvas = self.view.update(cx, |view, cx| {
                    view.deselect(cx);
                    view.focus_handle(cx)
                });
                if let Ok(canvas) = canvas {
                    canvas.focus(window, cx);
                }
            }
            Leave::Nothing => return false,
        }
        true
    }
}

/// Ce que quitte Échap dans le panneau.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Leave {
    /// Le champ : ce qui y est écrit reste.
    Field,
    /// L'onglet, pour revenir au détail du même nœud.
    Tab,
    /// Le nœud, pour revenir au canevas.
    Node,
    Nothing,
}

fn leave(writing: bool, tab: PanelTab, place: Place) -> Leave {
    if writing {
        Leave::Field
    } else if tab != PanelTab::Detail {
        Leave::Tab
    } else if place == Place::Window {
        // Sa fenêtre se ferme par sa croix.
        Leave::Nothing
    } else {
        Leave::Node
    }
}

/// Largeur du panneau ancré : celle du cadre, un peu plus pour un texte agrandi.
fn width(window: Size<Pixels>, text: Pixels) -> Pixels {
    let scale = (f32::from(text) / 13.).clamp(1., 1.3);
    Frame::of(window).right * scale
}

impl Focusable for NodePanel {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for NodePanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = v_flex()
            .id("panneau-noeud")
            .map(|panel| match self.place {
                Place::Docked => panel
                    .w(width(window.viewport_size(), cx.theme().font_size))
                    .flex_none()
                    .h_full()
                    .border_l_1()
                    .border_color(cx.theme().border),
                Place::Floating | Place::Window => panel.size_full(),
            })
            .debug_selector(|| "panneau-noeud".into())
            .track_focus(&self.focus)
            .text_base()
            .text_color(cx.theme().foreground)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                if key.key == "escape" && !key.modifiers.modified() && this.escape(window, cx) {
                    cx.stop_propagation();
                }
            }))
            // Avant un champ de saisie, qui garderait la touche.
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                if this.escape(window, cx) {
                    cx.stop_propagation();
                }
            }));
        if std::mem::take(&mut self.sent) {
            self.instruction
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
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
        let first = self.seen.is_none();
        let changed = self.seen.replace(now).is_some_and(|seen| seen != now);
        if std::mem::take(&mut self.unread) || changed {
            self.refresh(cx);
        }
        if data.node.kind == NodeKind::Approval && (first || changed) {
            self.load_review(&data, cx);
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
        panel
            .child(self.head(&data, cx))
            .children(activity)
            .child(self.tab_bar(tabs, &data, cx))
            .child(div().flex_1().min_h_0().child(body))
            .children(self.foot(&data, cx))
    }
}
