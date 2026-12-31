//! Formulaire d'un nœud modifiable, à la place du panneau pendant l'édition.
//! Chaque changement part aussitôt dans le graphe affiché par la vue, qui
//! l'enregistre (ou le garde jusqu'à « Appliquer » si le graphe tourne).

use std::path::Path;
use std::rc::Rc;

use chrono::Local;
use gpui::{
    AnyElement, AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement,
    Render, SharedString, StatefulInteractiveElement, Styled, Subscription, WeakEntity, Window,
    div, prelude::FluentBuilder, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};
use ideuh_core::assistants::AssistantId;
use ideuh_core::graph_model::edit::{self, EditNode};
use ideuh_core::graph_model::layout::MERGE;
use ideuh_core::i18n::Lang;
use ideuh_core::orchestrator::{NodeKind, Plan, PlannedTask, Risk, validate};
use ideuh_core::settings::Rung;

use super::super::graph::{GraphView, kind_key};
use super::super::i18n::{lang, t, t_with};
use super::Place;
use super::window::place_buttons;
use crate::ui::icons::IconName;
use crate::ui::settings::assistant_name;

mod shutdown;

const KINDS: [NodeKind; 11] = [
    NodeKind::Agent,
    NodeKind::Explore,
    NodeKind::Shell,
    NodeKind::Check,
    NodeKind::Test,
    NodeKind::Review,
    NodeKind::Security,
    NodeKind::Approval,
    NodeKind::Human,
    NodeKind::Notify,
    NodeKind::Shutdown,
];
const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
const RISKS: [(Risk, &str); 3] = [
    (Risk::Low, "low"),
    (Risk::Medium, "medium"),
    (Risk::High, "high"),
];

/// Champ saisi au clavier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Title,
    Goal,
    Command,
    Model,
    Effort,
    Checks,
    Acceptance,
    Paths,
    ReadOnly,
    Locks,
    /// Heure d'une extinction.
    At,
}

/// Valeur prise dans une liste.
#[derive(Debug, Clone, PartialEq)]
pub enum Pick {
    Kind(NodeKind),
    Repo(String),
    Executor(Option<AssistantId>),
    /// `None` : hérité.
    Model(Option<String>),
    OtherModel,
    Effort(Option<String>),
    OtherEffort,
    Tier(Option<u32>),
    Risk(Risk),
    AfterMerge(bool),
}

/// Une valeur par ligne, lignes vides ignorées.
pub fn to_lines(text: &str) -> Vec<String> {
    let lines = text.split('\n').map(str::trim);
    lines
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

fn optional(text: &str) -> Option<String> {
    Some(text.trim().to_string()).filter(|text| !text.is_empty())
}

/// Texte d'un champ pour ce nœud.
pub fn text_of(field: Field, node: &EditNode, shared: &str) -> String {
    let task = &node.task;
    match field {
        Field::Title => task.title.clone(),
        Field::Goal => task.goal.clone(),
        Field::Command => task.command.clone().unwrap_or_default(),
        Field::Model => node.model.clone().unwrap_or_default(),
        Field::Effort => task.effort.clone().unwrap_or_default(),
        Field::Checks => task.checks.join("\n"),
        Field::Acceptance => task.acceptance.join("\n"),
        Field::Paths => task.paths.join("\n"),
        Field::ReadOnly => task.read_only_paths.join("\n"),
        Field::Locks => edit::format_locks(&task.locks, shared),
        Field::At => shutdown::at_text(node),
    }
}

/// Reporte le texte saisi sur le nœud.
pub fn write(field: Field, node: &mut EditNode, text: &str, shared: &str) {
    let task = &mut node.task;
    match field {
        Field::Title => task.title = text.into(),
        Field::Goal => task.goal = text.into(),
        // Une commande absente le reste tant que le champ est vide.
        Field::Command if text.is_empty() && task.command.is_none() => {}
        Field::Command => task.command = Some(text.into()),
        Field::Model => node.model = optional(text),
        Field::Effort => task.effort = optional(text),
        Field::Checks => task.checks = to_lines(text),
        Field::Acceptance => task.acceptance = to_lines(text),
        Field::Paths => task.paths = to_lines(text),
        Field::ReadOnly => task.read_only_paths = to_lines(text),
        Field::Locks => task.locks = edit::parse_locks(text, shared),
        Field::At => shutdown::write_at(node, text, Local::now().naive_local()),
    }
}

/// Le texte dit déjà ce que porte le nœud : il n'est pas réécrit, sinon la ligne vide qu'on vient
/// d'ouvrir disparaîtrait.
fn says(field: Field, node: &EditNode, text: &str, shared: &str) -> bool {
    let mut typed = node.clone();
    write(field, &mut typed, text, shared);
    typed == *node
}

/// Reporte le choix sur le nœud.
pub fn apply_pick(pick: &Pick, node: &mut EditNode) {
    match pick.clone() {
        Pick::Kind(kind) => {
            let before = node.task.kind;
            node.task.kind = kind;
            if kind == NodeKind::Shell {
                node.task.command.get_or_insert_default();
            }
            if kind != before {
                shutdown::kind_changed(node);
            }
        }
        Pick::Repo(repo) => node.task.repo = repo,
        Pick::Executor(executor) => node.executor = executor,
        Pick::Model(model) => node.model = model,
        Pick::Effort(effort) => node.task.effort = effort,
        Pick::Tier(tier) => node.task.tier = tier,
        Pick::Risk(risk) => node.task.risk = risk,
        Pick::AfterMerge(after) => node.task.power_off.after_merge = after,
        Pick::OtherModel | Pick::OtherEffort => {}
    }
}

/// Ce dont le nœud dépend : la fusion pour une extinction qui l'attend, puis ses nœuds.
pub fn depends_on(task: &PlannedTask) -> Vec<String> {
    let merge = task.kind == NodeKind::Shutdown && task.power_off.after_merge;
    let merge = merge.then(|| MERGE.to_string());
    merge.into_iter().chain(task.depends.clone()).collect()
}

/// Problèmes que le cœur relèverait sur ce nœud (mêmes règles qu'à l'enregistrement).
fn node_errors(nodes: &[EditNode], id: &str, root: &Path, repos: &[String]) -> Vec<String> {
    // Dépôts pas encore lus : tout nœud paraîtrait dans un dépôt inconnu.
    if repos.is_empty() {
        return Vec::new();
    }
    let plan = Plan {
        title: String::new(),
        summary: String::new(),
        tasks: nodes.iter().map(|n| n.task.clone()).collect(),
    };
    let id = [id.to_string()];
    let mut errors = validate(&plan, root, repos);
    errors.retain(|e| !edit::invalid_nodes(std::slice::from_ref(e), &id).is_empty());
    errors
}

/// Ce que le formulaire montre du graphe, relu seulement quand la clé change.
struct Derived {
    /// Version du graphe, langue, dépôts et assistants dont tout le reste découle.
    key: (u64, Lang, usize, usize),
    node: EditNode,
    /// Exécuteur du graphe, hérité par le nœud.
    inherited: AssistantId,
    escalate: bool,
    repos: Vec<String>,
    executors: Vec<(AssistantId, SharedString)>,
    models: Vec<String>,
    ladder: Vec<Rung>,
    errors: Vec<SharedString>,
}

impl Derived {
    fn read(id: &str, view: &GraphView, cx: &gpui::App) -> Option<Self> {
        let board = view.board()?;
        let node = EditNode::of(board.node(id)?);
        let config = &board.graph().config;
        let assistants = view.assistants();
        let executors = assistants
            .iter()
            .filter(|a| a.problem.is_none())
            .filter_map(|a| {
                let id = AssistantId::parse(&a.id)?;
                Some((id, assistant_name(&a.id, &a.name)))
            });
        let executor = edit::agent_executor(&node, config);
        let assistant = |id: AssistantId| assistants.iter().find(|a| a.id == id.as_str());
        let suggested = match node.task.kind {
            NodeKind::Agent => executor,
            _ => AssistantId::CLAUDE,
        };
        let models = assistant(suggested).map(|a| a.models.clone());
        let ladder = assistant(executor).map(|a| a.ladder.clone());
        let errors = view.root(cx).map_or_else(Vec::new, |root| {
            let nodes = edit::editable(&board.graph().nodes);
            node_errors(&nodes, id, &root, view.repos())
        });
        Some(Self {
            key: Self::key(view)?,
            inherited: config.executor,
            escalate: config.escalate,
            repos: view.repos().to_vec(),
            executors: executors.collect(),
            models: models.unwrap_or_default(),
            ladder: ladder.unwrap_or_default(),
            errors: errors.into_iter().map(SharedString::from).collect(),
            node,
        })
    }

    /// Les dépôts et les assistants ne sont lus qu'une fois par la vue : leur nombre suffit.
    fn key(view: &GraphView) -> Option<(u64, Lang, usize, usize)> {
        let version = view.board()?.version();
        Some((version, lang(), view.repos().len(), view.assistants().len()))
    }
}

pub struct NodeForm {
    view: WeakEntity<GraphView>,
    node: String,
    /// Où est le panneau qui porte ce formulaire.
    pub(super) place: Place,
    inputs: Vec<(Field, Entity<InputState>)>,
    areas: Vec<(Field, Entity<TextareaState>)>,
    /// « Autre… » choisi : saisie libre du modèle, de l'effort.
    other_model: bool,
    other_effort: bool,
    /// Aide longue d'une extinction dépliée.
    help_open: bool,
    /// `None` : à relire.
    derived: Option<Rc<Derived>>,
    _subscriptions: Vec<Subscription>,
}

impl NodeForm {
    pub fn new(
        view: WeakEntity<GraphView>,
        node: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut subscriptions = Vec::new();
        let mut inputs = Vec::new();
        for (field, placeholder) in [
            (Field::Title, SharedString::default()),
            (Field::Command, "npm install".into()),
            (Field::Model, t("orchestrator.form.inherited")),
            (Field::Effort, t("orchestrator.form.inherited")),
            (Field::At, t("orchestrator.form.shutdown.placeholder")),
        ] {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            subscriptions.push(cx.subscribe(&input, move |this, input, event, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = input.read(cx).value();
                    this.typed(field, &text, cx);
                }
            }));
            inputs.push((field, input));
        }
        let mut areas = Vec::new();
        let shared = t("orchestrator.lock.shared");
        for (field, placeholder) in [
            (Field::Goal, String::new()),
            (Field::Checks, "cargo build".into()),
            (Field::Acceptance, String::new()),
            (Field::Paths, "src/lib/**".into()),
            (
                Field::ReadOnly,
                t("native.graph.readOnlyExample").to_string(),
            ),
            (Field::Locks, format!("src/api/**\npackage.json ({shared})")),
        ] {
            let area = cx.new(|cx| TextareaState::new(window, cx).placeholder(placeholder));
            subscriptions.push(cx.subscribe(&area, move |this, area, event, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = area.read(cx).value();
                    this.typed(field, &text, cx);
                }
            }));
            areas.push((field, area));
        }
        Self {
            view,
            node,
            place: Place::Docked,
            inputs,
            areas,
            other_model: false,
            other_effort: false,
            help_open: false,
            derived: None,
            _subscriptions: subscriptions,
        }
    }

    fn update(&self, change: impl FnOnce(&mut EditNode), cx: &mut Context<Self>) {
        let _ = self
            .view
            .update(cx, |view, cx| view.update_node(&self.node, change, cx));
    }

    fn typed(&mut self, field: Field, text: &str, cx: &mut Context<Self>) {
        let shared = t("orchestrator.lock.shared");
        self.update(|node| write(field, node, text, &shared), cx);
        // Même refusée, la saisie est à comparer au nœud.
        self.derived = None;
        // Le message sous l'heure suit la saisie.
        cx.notify();
    }

    /// Ce que montre le graphe, et les champs remis d'accord avec lui s'il a changé.
    fn derive(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Rc<Derived>> {
        let view = self.view.upgrade()?;
        let key = Derived::key(view.read(cx))?;
        if let Some(derived) = self.derived.as_ref().filter(|d| d.key == key) {
            return Some(derived.clone());
        }
        let derived = Rc::new(Derived::read(&self.node, view.read(cx), cx)?);
        self.fill(&derived.node, window, cx);
        self.derived = Some(derived.clone());
        Some(derived)
    }

    pub(in crate::ui) fn pick(&mut self, pick: Pick, cx: &mut Context<Self>) {
        match pick {
            Pick::OtherModel => self.other_model = true,
            Pick::OtherEffort => self.other_effort = true,
            Pick::Model(_) => self.other_model = false,
            Pick::Effort(_) => self.other_effort = false,
            _ => {}
        }
        self.update(|node| apply_pick(&pick, node), cx);
        cx.notify();
    }

    fn unlink(&mut self, from: &str, cx: &mut Context<Self>) {
        self.update(
            |node| match from {
                MERGE => node.task.power_off.after_merge = false,
                _ => node.task.depends.retain(|d| d != from),
            },
            cx,
        );
    }

    /// Recopie dans les champs ce qui a changé sans eux (relecture, « Abandonner »).
    fn fill(&self, node: &EditNode, window: &mut Window, cx: &mut Context<Self>) {
        let shared = t("orchestrator.lock.shared");
        for (field, input) in &self.inputs {
            if !says(*field, node, &input.read(cx).value(), &shared) {
                let text = text_of(*field, node, &shared);
                input.update(cx, |input, cx| input.set_value(text, window, cx));
            }
        }
        for (field, area) in &self.areas {
            if !says(*field, node, &area.read(cx).value(), &shared) {
                let text = text_of(*field, node, &shared);
                area.update(cx, |area, cx| area.set_value(text, window, cx));
            }
        }
    }

    fn input(&self, field: Field) -> Option<AnyElement> {
        let (_, input) = self.inputs.iter().find(|(f, _)| *f == field)?;
        Some(Input::new(input).small().into_any_element())
    }

    fn area(&self, field: Field, height: f32) -> Option<AnyElement> {
        let (_, area) = self.areas.iter().find(|(f, _)| *f == field)?;
        let area = Textarea::new(area).small().h(px(height));
        Some(area.into_any_element())
    }

    /// Liste de choix : la valeur retenue sur le bouton, et cochée dans le menu.
    fn menu(
        id: &'static str,
        value: SharedString,
        hint: Option<SharedString>,
        options: Vec<(SharedString, Pick)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let form = cx.weak_entity();
        let button = Button::new(id).small().outline().label(value.clone());
        let button = match hint {
            Some(hint) => button.tooltip(hint),
            None => button,
        };
        let menu = button.dropdown_menu(move |menu, _, _| {
            options.iter().fold(menu, |menu, (label, pick)| {
                let (form, pick) = (form.clone(), pick.clone());
                let item = PopupMenuItem::new(label.clone()).checked(*label == value);
                menu.item(item.on_click(move |_, _, cx| {
                    let pick = pick.clone();
                    let _ = form.update(cx, |form, cx| form.pick(pick, cx));
                }))
            })
        });
        h_flex().child(menu).into_any_element()
    }
}

/// Libellé, champ, aide.
fn labelled(
    label: SharedString,
    body: impl IntoElement,
    hint: Option<SharedString>,
    cx: &gpui::App,
) -> gpui::Div {
    let muted = cx.theme().muted_foreground;
    v_flex()
        .gap_1()
        .child(div().text_xs().text_color(muted).child(label))
        .child(body)
        .children(hint.map(|hint| div().text_xs().text_color(muted).child(hint)))
}

/// Choix « hérité », propositions, valeur hors liste et « Autre… ».
fn choices(
    value: &Option<String>,
    suggestions: impl IntoIterator<Item = String>,
    other: bool,
    set: fn(Option<String>) -> Pick,
    ask: Pick,
) -> (SharedString, Vec<(SharedString, Pick)>) {
    let inherited = t("orchestrator.form.inherited");
    let mut options = vec![(inherited.clone(), set(None))];
    let mut known: Vec<String> = suggestions.into_iter().filter(|s| !s.is_empty()).collect();
    if let Some(value) = value
        && !known.contains(value)
    {
        known.push(value.clone());
    }
    options.extend(known.into_iter().map(|s| (s.clone().into(), set(Some(s)))));
    let label = t("common.choice.other");
    options.push((label.clone(), ask));
    let shown = match value {
        _ if other => label,
        Some(value) => value.clone().into(),
        None => inherited,
    };
    (shown, options)
}

fn executor_label(id: AssistantId, assistants: &[(AssistantId, SharedString)]) -> SharedString {
    let found = assistants.iter().find(|(a, _)| *a == id);
    found.map_or_else(
        || assistant_name(id.as_str(), id.as_str()),
        |(_, name)| name.clone(),
    )
}

impl Render for NodeForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(derived) = self.derive(window, cx) else {
            return div().into_any_element();
        };
        let Derived {
            node,
            repos,
            executors,
            models,
            ladder,
            ..
        } = &*derived;
        let kind = node.task.kind;

        let has = |kinds: &[NodeKind]| kinds.contains(&kind);
        let kinds = KINDS.map(|k| {
            let label = t(&format!("orchestrator.kind.{}", kind_key(k)));
            (label, Pick::Kind(k))
        });
        let kind_label = t(&format!("orchestrator.kind.{}", kind_key(kind)));
        let goal_label = t(&format!("orchestrator.goalLabel.{}", kind_key(kind)));
        let kind_hint = t(&format!("orchestrator.kindHint.{}", kind_key(kind)));

        let mut fields: Vec<AnyElement> = Vec::new();
        let mut add = |field: gpui::Div| fields.push(field.into_any_element());

        add(labelled(
            t("orchestrator.form.name"),
            div().children(self.input(Field::Title)),
            None,
            cx,
        ));
        let menu = Self::menu("form-type", kind_label, None, kinds.into(), cx);
        add(labelled(
            t("orchestrator.form.kind"),
            menu,
            Some(kind_hint),
            cx,
        ));

        // Comme `multiRepo()` de la version Tauri.
        let multi = repos.len() > 1 || repos.iter().any(|r| !r.is_empty());
        if multi && kind.uses_repo() {
            let name = |repo: &str| -> SharedString {
                match repo {
                    "" => ".".into(),
                    repo => repo.to_string().into(),
                }
            };
            let current = &node.task.repo;
            let shown = if repos.contains(current) {
                name(current)
            } else if current.is_empty() {
                t("repos.choose")
            } else {
                t_with("repos.missing", &[("repo", current)])
            };
            let options = repos.iter().map(|r| (name(r), Pick::Repo(r.clone())));
            let hint = Some(t("repos.nodeHint"));
            let menu = Self::menu("form-depot", shown, hint, options.collect(), cx);
            add(labelled(t("repos.label"), menu, None, cx));
        }

        // La note d'une extinction tient en quelques lignes.
        let height = if kind == NodeKind::Shutdown {
            66.
        } else {
            130.
        };
        add(labelled(
            goal_label,
            div().children(self.area(Field::Goal, height)),
            None,
            cx,
        ));
        if kind == NodeKind::Shutdown {
            for field in self.shutdown_fields(node, cx) {
                add(field);
            }
        }
        if has(&[NodeKind::Shell]) {
            add(labelled(
                t("orchestrator.detail.command"),
                div()
                    .font_family(cx.theme().mono_font_family.clone())
                    .children(self.input(Field::Command)),
                None,
                cx,
            ));
        }
        if has(&[NodeKind::Agent]) {
            let name = executor_label(derived.inherited, executors);
            let inherit = t_with("orchestrator.executor.inherit", &[("name", &name)]);
            let shown = node
                .executor
                .map_or_else(|| inherit.clone(), |id| executor_label(id, executors));
            let mut options = vec![(inherit, Pick::Executor(None))];
            options.extend(
                executors
                    .iter()
                    .map(|(id, name)| (name.clone(), Pick::Executor(Some(*id)))),
            );
            let hint = Some(t("orchestrator.executor.hint"));
            let menu = Self::menu("form-executeur", shown, hint, options, cx);
            add(labelled(t("orchestrator.executor.label"), menu, None, cx));
        }
        if has(&[NodeKind::Agent, NodeKind::Explore]) || kind.is_review() {
            // Sans proposition, simple champ texte.
            let typed = self.other_model || models.is_empty();
            let menu = (!models.is_empty()).then(|| {
                let (shown, options) = choices(
                    &node.model,
                    models.iter().cloned(),
                    self.other_model,
                    Pick::Model,
                    Pick::OtherModel,
                );
                Self::menu("form-modele", shown, None, options, cx)
            });
            let input = self.input(Field::Model).filter(|_| typed);
            let body = v_flex().gap_1().children(menu).children(input);
            add(labelled(t("orchestrator.form.model"), body, None, cx));

            if node.model.is_some() {
                let (shown, options) = choices(
                    &node.task.effort,
                    EFFORTS.map(String::from),
                    self.other_effort,
                    Pick::Effort,
                    Pick::OtherEffort,
                );
                let hint = Some(t("orchestrator.form.effortHint"));
                let menu = Self::menu("form-effort", shown, hint, options, cx);
                let input = self.input(Field::Effort).filter(|_| self.other_effort);
                let body = v_flex().gap_1().child(menu).children(input);
                add(labelled(t("orchestrator.form.effort"), body, None, cx));
            } else if derived.escalate && ladder.len() > 1 {
                // Le dernier palier, à valider, n'est jamais un départ.
                let options: Vec<(SharedString, Pick)> = ladder[..ladder.len() - 1]
                    .iter()
                    .zip(0u32..)
                    .map(|(rung, i)| {
                        let model = match rung.model.trim() {
                            "" => t("orchestrator.executor.defaultModel").to_string(),
                            model => model.to_string(),
                        };
                        let label = match rung.effort.trim() {
                            "" => format!("{}. {model}", i + 1),
                            effort => format!("{}. {model} · {effort}", i + 1),
                        };
                        (label.into(), Pick::Tier((i > 0).then_some(i)))
                    })
                    .collect();
                let tier = node.task.tier.unwrap_or(0) as usize;
                let shown = options.get(tier).or(options.first());
                let shown = shown.map(|o| o.0.clone()).unwrap_or_default();
                let hint = Some(t("orchestrator.form.tierHint"));
                let menu = Self::menu("form-palier", shown, hint, options, cx);
                add(labelled(t("orchestrator.form.tier"), menu, None, cx));
            }
        }
        if has(&[NodeKind::Agent, NodeKind::Check, NodeKind::Test]) {
            let label = match kind {
                NodeKind::Check => "orchestrator.form.checkCommands",
                NodeKind::Test => "orchestrator.form.testCommands",
                _ => "orchestrator.detail.checks",
            };
            add(labelled(
                t(label),
                div().children(self.area(Field::Checks, 66.)),
                None,
                cx,
            ));
        }
        if has(&[NodeKind::Agent]) {
            for (label, field) in [
                ("orchestrator.detail.acceptance", Field::Acceptance),
                ("orchestrator.detail.paths", Field::Paths),
            ] {
                add(labelled(
                    t(label),
                    div().children(self.area(field, 66.)),
                    None,
                    cx,
                ));
            }
        }
        if has(&[NodeKind::Agent, NodeKind::Explore]) || kind.is_review() {
            add(labelled(
                t("orchestrator.detail.readOnlyPaths"),
                div().children(self.area(Field::ReadOnly, 52.)),
                Some(t("orchestrator.form.readOnlyPathsHint")),
                cx,
            ));
        }
        // Une extinction n'a ni verrous ni risque.
        if kind != NodeKind::Shutdown {
            let shared = t("orchestrator.lock.shared");
            add(labelled(
                t("orchestrator.detail.locks"),
                div().children(self.area(Field::Locks, 66.)),
                Some(t_with(
                    "orchestrator.form.locksHint",
                    &[("shared", &shared)],
                )),
                cx,
            ));
            let risk_label = |key: &str| t(&format!("orchestrator.risk.{key}"));
            let shown = RISKS.iter().find(|(risk, _)| *risk == node.task.risk);
            let shown = shown.map(|(_, key)| risk_label(key)).unwrap_or_default();
            let options = RISKS.map(|(risk, key)| (risk_label(key), Pick::Risk(risk)));
            let menu = Self::menu("form-risque", shown, None, options.into(), cx);
            add(labelled(t("orchestrator.form.risk"), menu, None, cx));
        }

        let depends = depends_on(&node.task).into_iter().enumerate();
        let depends = depends.map(|(rank, from)| {
            let name = match from.as_str() {
                MERGE => t("orchestrator.merge"),
                _ => SharedString::from(from.clone()),
            };
            h_flex().gap_1().child(name).child(
                Button::new(("delier", rank))
                    .ghost()
                    .xsmall()
                    .icon(IconName::X)
                    .tooltip(t("orchestrator.form.unlink"))
                    .on_click(cx.listener(move |this, _, _, cx| this.unlink(&from, cx))),
            )
        });
        let depends: Vec<_> = depends.collect();
        let none = depends.is_empty();
        let body = h_flex()
            .flex_wrap()
            .gap_2()
            .when(none, |row| row.child(t("orchestrator.form.noDeps")))
            .children(depends);
        add(labelled(
            t("orchestrator.detail.depends"),
            body,
            Some(t("orchestrator.form.linkHint")),
            cx,
        ));

        let theme = cx.theme();
        let errors = derived.errors.iter();
        let errors = v_flex()
            .text_xs()
            .text_color(theme.danger)
            .children(errors.map(|e| div().child(e.clone())));
        let head = h_flex()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_1()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(t_with("orchestrator.form.title", &[("id", &self.node)])),
            )
            .children(place_buttons(self.place, &self.view, &self.node));
        let foot = h_flex()
            .gap_2()
            .child(
                Button::new("form-dupliquer")
                    .small()
                    .icon(IconName::Copy)
                    .label(t("orchestrator.form.duplicate"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let node = this.node.clone();
                        let _ = this.view.update(cx, |view, cx| {
                            // La sélection a pu changer : une fenêtre à part ne la suit pas toujours.
                            view.select(vec![node], cx);
                            view.duplicate(cx);
                        });
                    })),
            )
            .child(
                Button::new("form-supprimer")
                    .small()
                    .danger()
                    .icon(IconName::Trash)
                    .label(t("orchestrator.form.delete"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        let node = this.node.clone();
                        let _ = this.view.update(cx, |view, cx| {
                            view.select(vec![node], cx);
                            view.delete_selection(window, cx);
                        });
                    })),
            );
        v_flex()
            .size_full()
            .child(head)
            .child(
                v_flex()
                    .id("formulaire-noeud")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .gap_3()
                    .px_3()
                    .py_2()
                    .child(errors)
                    .children(fields)
                    .child(foot),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use ideuh_core::graph_model::edit::blank_node;
    use ideuh_core::orchestrator::LockMode;

    use super::*;

    #[test]
    fn fields_are_read_back_from_what_was_typed() {
        let mut node = blank_node(NodeKind::Agent, "n1", "Un", None, "");
        let shared = "partagé";
        // La ligne vide en cours de saisie ne fait pas réécrire le champ.
        write(Field::Paths, &mut node, "src/a\n\n  src/b  \n", shared);
        assert_eq!(node.task.paths, ["src/a", "src/b"]);
        assert!(says(Field::Paths, &node, "src/a\nsrc/b\n", shared));
        assert!(!says(Field::Paths, &node, "src/a", shared));
        write(
            Field::Locks,
            &mut node,
            "src/**\nCargo.toml (partagé)",
            shared,
        );
        assert_eq!(node.task.locks[1].mode, LockMode::Shared);
        assert_eq!(
            text_of(Field::Locks, &node, shared),
            "src/**\nCargo.toml (partagé)"
        );
        // Un champ vide rend la valeur héritée, et n'invente pas de commande.
        write(Field::Model, &mut node, "  ", shared);
        assert_eq!(node.model, None);
        assert!(says(Field::Command, &node, "", shared));
        apply_pick(&Pick::Kind(NodeKind::Shell), &mut node);
        assert_eq!(node.task.command.as_deref(), Some(""));
    }

    #[test]
    fn a_shutdown_waiting_for_the_merge_depends_on_it() {
        let mut node = blank_node(NodeKind::Shutdown, "n1", "Nuit", None, "");
        assert_eq!(depends_on(&node.task), [MERGE]);
        node.task.depends = vec!["a".into()];
        assert_eq!(depends_on(&node.task), [MERGE, "a"]);
        node.task.power_off.after_merge = false;
        assert_eq!(depends_on(&node.task), ["a"]);
    }

    #[test]
    fn the_errors_of_a_node_are_those_of_the_core() {
        let root = tempfile::tempdir().unwrap();
        let mut node = blank_node(NodeKind::Shell, "n1", "", None, "");
        node.task.paths = vec!["../dehors".into()];
        let other = blank_node(NodeKind::Shell, "n2", "Deux", None, "");
        let errors = node_errors(&[node, other], "n1", root.path(), &[String::new()]);
        // Titre vide, commande vide, chemin qui remonte ; rien de l'autre nœud.
        assert_eq!(errors.len(), 3, "{errors:?}");
    }
}
