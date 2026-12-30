//! Panneau secondaire d'un graphe, par-dessus le canevas : ses réglages d'exécution, ses
//! statistiques et ses outils, ou la liste filtrable des décisions en attente. Un seul des deux à la
//! fois ; Échap le ferme et rend le focus à ce qui l'avait.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, AppContext, Context, Entity, FocusHandle, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, ScrollHandle, SharedString, StatefulInteractiveElement, Styled,
    WeakEntity, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Escape, Input, InputState, MoveDown, MoveUp};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::notification::Notification;
use gpui_component::switch::Switch;
use gpui_component::{ActiveTheme, Disableable, Icon, Sizable, h_flex, v_flex};
use ideuh_core::assistants::AssistantId;
use ideuh_core::orchestrator::{GraphConfig, GraphNode, GraphStatus};
use ideuh_core::tasks::Autonomy;

use super::header::{AUTONOMIES, autonomy_key, waiting};
use super::state::Board;
use super::sync::Action;
use super::{GraphView, kind_key, model_menu, one_line};
use crate::ui::i18n::t;
use crate::ui::icons::IconName;
use crate::ui::settings::assistant_name;
use crate::ui::state_style;
use crate::ui::style::{SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XS};
use crate::ui::tasks::confirm;

const MAX_PARALLELISM: u32 = 8;
/// Seuils de pause proposés, en pourcentage du quota (0 : jamais).
const PAUSES: [u32; 8] = [0, 50, 60, 70, 80, 90, 95, 100];
const WIDTH: f32 = 360.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown {
    Settings,
    Decisions,
}

pub struct Aside {
    shown: Option<Shown>,
    focus: FocusHandle,
    /// Ce qui avait le focus à l'ouverture.
    back: Option<FocusHandle>,
    /// Filtre des décisions.
    pub filter: Entity<InputState>,
    /// Décision choisie au clavier, parmi celles qui passent le filtre.
    picked: usize,
    scroll: ScrollHandle,
}

impl Aside {
    pub fn new(window: &mut Window, cx: &mut Context<GraphView>) -> Self {
        Self {
            shown: None,
            focus: cx.focus_handle(),
            back: None,
            filter: cx.new(|cx| {
                InputState::new(window, cx).placeholder(t("native.graph.decisionsFilter"))
            }),
            picked: 0,
            scroll: ScrollHandle::new(),
        }
    }

    pub fn shows(&self, shown: Shown) -> bool {
        self.shown == Some(shown)
    }

    /// Se referme sans toucher au focus : il va ailleurs.
    pub fn dismiss(&mut self) {
        self.shown = None;
        self.back = None;
    }
}

/// Réglages qui ne se changent pas dans cet état du graphe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Frozen {
    /// Exécuteur et modèle : choisis avant de lancer, comme dans la version Tauri.
    launch: bool,
    /// Les autres.
    live: bool,
}

fn frozen(status: GraphStatus, read_only: bool) -> Frozen {
    Frozen {
        launch: read_only || status != GraphStatus::Draft,
        live: read_only,
    }
}

impl Frozen {
    /// Pourquoi des réglages sont grisés.
    fn reason(self) -> Option<&'static str> {
        if self.live {
            Some("native.graph.settingsReadOnly")
        } else if self.launch {
            Some("native.graph.settingsFixed")
        } else {
            None
        }
    }
}

/// Tous les mots du filtre sont dans l'un des textes, sans tenir compte de la casse.
fn matches(filter: &str, texts: &[&str]) -> bool {
    let texts: Vec<String> = texts.iter().map(|text| text.to_lowercase()).collect();
    let filter = filter.to_lowercase();
    let mut words = filter.split_whitespace();
    words.all(|word| texts.iter().any(|text| text.contains(word)))
}

/// Une ligne de menu : son texte, si elle est cochée, et ce qu'elle change.
type Choice = (SharedString, bool, Box<dyn Fn(&mut GraphConfig)>);

/// Une ligne de réglage : son nom, puis son contrôle.
fn setting(label: SharedString, control: impl IntoElement) -> gpui::Div {
    h_flex()
        .justify_between()
        .gap(SPACE_MD)
        .child(div().min_w_0().child(label))
        .child(div().flex_none().child(control))
}

/// Réglage choisi dans un menu. `launch` : seulement avant de lancer.
fn choice(
    id: &'static str,
    label: &str,
    hint: SharedString,
    value: SharedString,
    (launch, disabled): (bool, bool),
    view: WeakEntity<GraphView>,
    choices: impl Fn() -> Vec<Choice> + 'static,
) -> impl IntoElement {
    let button = Button::new(id)
        .small()
        .outline()
        .label(value)
        .tooltip(hint)
        .disabled(disabled)
        .dropdown_menu(move |menu, _, _| {
            choices()
                .into_iter()
                .fold(menu, |menu, (label, checked, set)| {
                    let view = view.clone();
                    menu.item(PopupMenuItem::new(label).checked(checked).on_click(
                        move |_, _, cx| {
                            let _ = view.update(cx, |this, cx| this.configure(launch, &set, cx));
                        },
                    ))
                })
        });
    setting(t(label), button)
}

impl GraphView {
    /// `launch` : réglage figé au lancement, refusé si le graphe est parti depuis l'ouverture du
    /// menu.
    fn configure(
        &mut self,
        launch: bool,
        change: impl FnOnce(&mut GraphConfig),
        cx: &mut Context<Self>,
    ) {
        let Some(board) = &mut self.board else { return };
        let frozen = frozen(board.graph().status, board.read_only());
        if frozen.live || (launch && frozen.launch) {
            return;
        }
        if board.configure(change) {
            self.sync.configure();
            self.rewrite();
            self.schedule_save(cx);
            cx.notify();
        }
    }

    // -----------------------------------------------------------------------
    // Ouverture et clavier
    // -----------------------------------------------------------------------

    pub(super) fn toggle_aside(
        &mut self,
        shown: Shown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.aside.shows(shown) {
            self.close_aside(window, cx);
            return;
        }
        // De l'un à l'autre, le focus reviendra toujours à ce qui l'avait au départ.
        if self.aside.shown.is_none() {
            self.aside.back = window.focused(cx);
        }
        self.aside.shown = Some(shown);
        match shown {
            Shown::Settings => self.aside.focus.clone().focus(window, cx),
            Shown::Decisions => {
                self.aside.picked = 0;
                self.aside.filter.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                    input.focus(window, cx);
                });
            }
        }
        cx.notify();
    }

    pub(super) fn close_aside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let back = self.aside.back.take();
        self.aside.dismiss();
        back.unwrap_or_else(|| self.focus.clone()).focus(window, cx);
        cx.notify();
    }

    /// Le filtre a changé : le choix repart du début.
    pub(super) fn filtered(&mut self, cx: &mut Context<Self>) {
        self.aside.picked = 0;
        cx.notify();
    }

    /// Décisions qui passent le filtre.
    fn listed(&self, cx: &gpui::App) -> Vec<&GraphNode> {
        let filter = self.aside.filter.read(cx).value();
        let nodes = self.board.as_ref().map(waiting).unwrap_or_default();
        let keep = |node: &&GraphNode| {
            let kind = t(&format!("orchestrator.kind.{}", kind_key(node.kind)));
            let message = node.message.as_deref().unwrap_or_default();
            matches(&filter, &[&node.id, &node.title, &kind, message])
        };
        nodes.into_iter().filter(keep).collect()
    }

    fn step_decision(&mut self, down: bool, cx: &mut Context<Self>) {
        let count = self.listed(cx).len();
        if count > 0 {
            let picked = self.aside.picked.min(count - 1);
            self.aside.picked = (picked + if down { 1 } else { count - 1 }) % count;
            self.aside.scroll.scroll_to_item(self.aside.picked);
            cx.notify();
        }
    }

    /// Entrée dans le filtre : va au nœud choisi.
    pub(super) fn accept_decision(&mut self, cx: &mut Context<Self>) {
        let listed = self.listed(cx);
        let picked = listed.get(self.aside.picked).or(listed.last());
        if let Some(id) = picked.map(|node| node.id.clone()) {
            self.reveal(&id, cx);
        }
    }

    // -----------------------------------------------------------------------
    // Affichage
    // -----------------------------------------------------------------------

    pub(super) fn aside(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let board = self.board.as_ref()?;
        let shown = self.aside.shown?;
        let (title, body) = match shown {
            Shown::Settings => ("native.graph.settings", self.settings(board, cx)),
            Shown::Decisions => ("native.graph.decisions", self.decisions(cx)),
        };
        let theme = cx.theme();
        // La place du canevas au dernier dessin : le panneau n'en déborde pas.
        let room = (self.area.size.height - SPACE_LG).max(px(160.));
        Some(
            v_flex()
                .id("panneau-graphe")
                .debug_selector(|| "panneau-graphe".into())
                .track_focus(&self.aside.focus)
                .absolute()
                .top(SPACE_SM)
                .right(SPACE_SM)
                .w(px(WIDTH))
                .max_w_full()
                .max_h(room)
                .occlude()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .text_color(theme.popover_foreground)
                .shadow_lg()
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    let key = &event.keystroke;
                    if key.key == "escape" && !key.modifiers.modified() {
                        cx.stop_propagation();
                        this.close_aside(window, cx);
                    }
                }))
                // Avant le champ du filtre, qui garderait ces touches.
                .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                    cx.stop_propagation();
                    this.close_aside(window, cx);
                }))
                .when(shown == Shown::Decisions, |panel| {
                    panel
                        .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                            cx.stop_propagation();
                            this.step_decision(false, cx);
                        }))
                        .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                            cx.stop_propagation();
                            this.step_decision(true, cx);
                        }))
                })
                .child(
                    h_flex()
                        .flex_none()
                        .justify_between()
                        .px(SPACE_LG)
                        .py(SPACE_SM)
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(t(title)),
                        )
                        .child(
                            Button::new("fermer-panneau-graphe")
                                .ghost()
                                .small()
                                .icon(IconName::X)
                                .tooltip(t("common.actions.close"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_aside(window, cx);
                                })),
                        ),
                )
                .child(body)
                .into_any_element(),
        )
    }

    fn decisions(&self, cx: &mut Context<Self>) -> AnyElement {
        let listed = self.listed(cx);
        let picked = self.aside.picked.min(listed.len().saturating_sub(1));
        let theme = cx.theme();
        let (accent, muted) = (theme.accent, theme.muted_foreground);
        let empty = listed.is_empty().then(|| {
            let none = div().px(SPACE_LG).pb(SPACE_MD).text_color(muted);
            none.child(t("native.graph.decisionsNone"))
        });
        let rows = listed.into_iter().enumerate().map(|(index, node)| {
            let state = state_style::node_of(node.kind, node.state);
            let kind = t(&format!("orchestrator.kind.{}", kind_key(node.kind)));
            let title = one_line(&node.title);
            let title = if title.is_empty() {
                kind.clone()
            } else {
                title
            };
            let id = node.id.clone();
            v_flex()
                .id(("decision", index))
                .px(SPACE_LG)
                .py(SPACE_SM)
                .cursor_pointer()
                .hover(|row| row.bg(accent.opacity(0.5)))
                .when(index == picked, |row| row.bg(accent))
                .child(
                    h_flex()
                        .gap(SPACE_SM)
                        .child(state.mark(gpui_component::Size::Small, cx))
                        .child(div().flex_1().min_w_0().truncate().child(title)),
                )
                .child(div().truncate().text_xs().text_color(muted).child(format!(
                    "{} · {kind} · {}",
                    node.id,
                    state.label()
                )))
                .on_click(cx.listener(move |this, _, _, cx| this.reveal(&id, cx)))
        });
        let rows: Vec<_> = rows.collect();
        v_flex()
            .min_h_0()
            .child(
                div()
                    .flex_none()
                    .px(SPACE_LG)
                    .py(SPACE_SM)
                    .child(Input::new(&self.aside.filter)),
            )
            .children(empty)
            .child(
                v_flex()
                    .id("liste-decisions")
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.aside.scroll)
                    .children(rows),
            )
            .into_any_element()
    }

    /// Objectif, réglages d'exécution, statistiques et outils.
    fn settings(&self, board: &Board, cx: &mut Context<Self>) -> AnyElement {
        let graph = board.graph();
        let muted = cx.theme().muted_foreground;
        let section = |key: &str| {
            let title = div().text_xs().text_color(muted).child(t(key));
            v_flex().gap(SPACE_SM).child(title)
        };
        let objective = graph.objective.trim().to_string();
        let objective = (!objective.is_empty())
            .then(|| section("orchestrator.objective").child(SharedString::from(objective)));
        let frozen = frozen(graph.status, board.read_only());
        let reason = frozen.reason().map(|key| {
            h_flex()
                .items_start()
                .gap(SPACE_SM)
                .text_xs()
                .text_color(muted)
                .child(Icon::new(IconName::LockKeyhole).small())
                .child(div().flex_1().min_w_0().child(t(key)))
        });
        let stoppable = matches!(graph.status, GraphStatus::Running | GraphStatus::Paused);
        let stop = stoppable.then(|| {
            Button::new("annuler")
                .small()
                .danger()
                .outline()
                .icon(IconName::CircleX)
                .label(t("orchestrator.cancel"))
                .disabled(board.read_only() || self.sync.acting())
                .on_click(cx.listener(|_, _, window, cx| {
                    confirm(
                        t("orchestrator.cancelConfirm"),
                        t("orchestrator.cancel"),
                        cx.weak_entity(),
                        window,
                        cx,
                        |this, _, cx| this.cancel_run(cx),
                    );
                }))
        });
        let fit = Button::new("cadrer")
            .ghost()
            .small()
            .icon(IconName::Maximize)
            .tooltip(t("orchestrator.fit"))
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(board) = &mut this.board {
                    board.fit();
                    cx.notify();
                }
            }));
        let tools = h_flex()
            .flex_wrap()
            .gap(SPACE_XS)
            .child(fit)
            .children(self.look_buttons(board, cx))
            .children(self.revision_buttons(board, cx));
        v_flex()
            .id("reglages-du-graphe")
            .min_h_0()
            .overflow_y_scroll()
            .gap(SPACE_LG)
            .px(SPACE_LG)
            .py(SPACE_MD)
            .children(objective)
            .child(
                section("orchestrator.stats.running")
                    .children(reason)
                    .children(self.config_rows(board, frozen, cx))
                    .children(stop.map(|stop| h_flex().child(stop))),
            )
            .children(self.stats_rows(board, cx))
            .child(section("native.graph.tools").child(tools))
            .into_any_element()
    }

    /// Annulation confirmée : le graphe a pu finir pendant la question.
    fn cancel_run(&mut self, cx: &mut Context<Self>) {
        let possible = self.board.as_ref().is_some_and(|board| {
            let status = board.graph().status;
            !board.read_only() && matches!(status, GraphStatus::Running | GraphStatus::Paused)
        });
        if possible {
            self.act(Action::Cancel, cx);
        } else {
            self.show(Notification::warning(t("native.graph.changed")), cx);
        }
    }

    fn assistant_label(&self, id: AssistantId) -> SharedString {
        let info = self.assistants.iter().find(|a| a.id == id.as_str());
        assistant_name(id.as_str(), info.map_or(id.as_str(), |a| &a.name))
    }

    /// Exécuteur et modèle des agents ; le modèle par défaut de l'exécuteur ne se nomme pas.
    pub(super) fn executor_summary(&self, config: &GraphConfig) -> SharedString {
        let executor = self.assistant_label(config.executor);
        match config.agent_model.trim() {
            "" => executor,
            model => format!("{executor} · {model}").into(),
        }
    }

    /// Les six réglages d'exécution.
    fn config_rows(
        &self,
        board: &Board,
        frozen: Frozen,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let config = board.graph().config.clone();
        let view = cx.weak_entity();
        let executors: Vec<(AssistantId, SharedString)> = self
            .assistants
            .iter()
            .filter(|a| a.problem.is_none())
            .filter_map(|a| AssistantId::parse(&a.id))
            .map(|id| (id, self.assistant_label(id)))
            .collect();
        let models = self
            .assistants
            .iter()
            .find(|a| a.id == config.executor.as_str())
            .map(|a| a.models.clone())
            .unwrap_or_default();
        let percent = |value: u32| SharedString::from(format!("{value} %"));
        vec![
            choice(
                "executeur",
                "orchestrator.executor.label",
                t("orchestrator.executor.hint"),
                self.assistant_label(config.executor),
                (true, frozen.launch),
                view.clone(),
                {
                    let current = config.executor;
                    move || {
                        let one = |(id, name): &(AssistantId, SharedString)| -> Choice {
                            let id = *id;
                            let set = move |config: &mut GraphConfig| config.executor = id;
                            (name.clone(), id == current, Box::new(set))
                        };
                        executors.iter().map(one).collect()
                    }
                },
            )
            .into_any_element(),
            self.model_choice(&config, models, frozen.launch, cx)
                .into_any_element(),
            choice(
                "parallelisme",
                "orchestrator.config.parallelism",
                t("orchestrator.config.parallelismHint"),
                config.parallelism.to_string().into(),
                (false, frozen.live),
                view.clone(),
                {
                    let current = config.parallelism;
                    move || {
                        let one = |count: u32| -> Choice {
                            let set = move |config: &mut GraphConfig| config.parallelism = count;
                            (count.to_string().into(), count == current, Box::new(set))
                        };
                        (1..=MAX_PARALLELISM).map(one).collect()
                    }
                },
            )
            .into_any_element(),
            choice(
                "autonomie",
                "orchestrator.config.autonomy",
                t(&format!(
                    "orchestrator.autonomy.{}",
                    autonomy_key(config.autonomy)
                )),
                t(&format!("tasks.autonomy.{}", autonomy_key(config.autonomy))),
                (false, frozen.live),
                view.clone(),
                {
                    let current = config.autonomy;
                    move || {
                        let one = |autonomy: Autonomy| -> Choice {
                            let label = t(&format!("tasks.autonomy.{}", autonomy_key(autonomy)));
                            let set = move |config: &mut GraphConfig| config.autonomy = autonomy;
                            (label, autonomy == current, Box::new(set))
                        };
                        AUTONOMIES.map(one).into()
                    }
                },
            )
            .into_any_element(),
            choice(
                "pause-quota",
                "orchestrator.config.pauseAt",
                t("orchestrator.config.pauseAtHint"),
                percent(config.pause_at),
                (false, frozen.live),
                view,
                {
                    let current = config.pause_at;
                    move || {
                        let mut values = PAUSES.to_vec();
                        if !values.contains(&current) {
                            values.push(current);
                            values.sort_unstable();
                        }
                        let one = |value: u32| -> Choice {
                            let set = move |config: &mut GraphConfig| config.pause_at = value;
                            (format!("{value} %").into(), value == current, Box::new(set))
                        };
                        values.into_iter().map(one).collect()
                    }
                },
            )
            .into_any_element(),
            setting(
                t("orchestrator.config.escalate"),
                Switch::new("escalade")
                    .checked(config.escalate)
                    .disabled(frozen.live)
                    .tooltip(t("orchestrator.config.escalateHint"))
                    .on_click(cx.listener(|this, escalate: &bool, _, cx| {
                        let escalate = *escalate;
                        this.configure(false, move |config| config.escalate = escalate, cx);
                    })),
            )
            .into_any_element(),
        ]
    }

    /// Modèle des agents : ceux que l'assistant propose, ou un autre à saisir.
    fn model_choice(
        &self,
        config: &GraphConfig,
        models: Vec<String>,
        disabled: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let label = t("orchestrator.config.agentModel");
        let view = cx.weak_entity();
        setting(
            label.clone(),
            model_menu("modele", label, models, &config.agent_model, true, {
                move |model, cx| {
                    let _ = view.update(cx, |this, cx| {
                        this.configure(true, |config| config.agent_model = model, cx);
                    });
                }
            })
            .tooltip(t("orchestrator.config.agentModelHint"))
            .disabled(disabled),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Les interdictions de la version Tauri : exécuteur et modèle figés hors brouillon, le reste
    /// réglable tant que cette instance pilote le projet.
    #[test]
    fn executor_and_model_are_frozen_once_launched() {
        let draft = frozen(GraphStatus::Draft, false);
        assert!(!draft.launch && !draft.live && draft.reason().is_none());
        for status in [GraphStatus::Running, GraphStatus::Paused, GraphStatus::Done] {
            let started = frozen(status, false);
            assert!(started.launch && !started.live, "{status:?}");
            assert_eq!(started.reason(), Some("native.graph.settingsFixed"));
        }
        for status in [GraphStatus::Draft, GraphStatus::Running] {
            let locked = frozen(status, true);
            assert!(locked.launch && locked.live, "{status:?}");
            assert_eq!(locked.reason(), Some("native.graph.settingsReadOnly"));
        }
    }

    #[test]
    fn the_filter_looks_for_every_word() {
        let texts = ["n12", "Qualité des résultats", "validation"];
        for filter in ["", "  ", "qualité", "RÉSULTATS validation", "n12"] {
            assert!(matches(filter, &texts), "{filter}");
        }
        assert!(!matches("qualité tests", &texts));
    }
}
