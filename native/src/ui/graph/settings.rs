//! Réglages d'exécution, dans la barre du graphe : un contrôle compact par réglage, qui ouvre son
//! menu. Quand la place manque, ils perdent leur texte puis passent dans le menu « ... », qui porte
//! aussi les outils du graphe. La barre ne passe jamais à la ligne.
//!
//! Ajouter un réglage : un [`Control`] de plus dans [`GraphView::controls`].

use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    Anchor, AnyElement, App, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, WeakEntity, Window, div, px, rems,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_component::notification::Notification;
use gpui_component::{Disableable, Icon, Selectable, Sizable, WindowExt, h_flex};
use ideuh_core::assistants::AssistantId;
use ideuh_core::orchestrator::{GraphConfig, GraphStatus, VerifyMode};
use ideuh_core::tasks::Autonomy;

use super::GraphView;
use super::header::{AUTONOMIES, autonomy_key};
use super::models::model_entries;
use super::state::Board;
use super::sync::Action;
use crate::ui::i18n::{t, t_with};
use crate::ui::icons::IconName;
use crate::ui::settings::assistant_name;
use crate::ui::style::SPACE_XS;
use crate::ui::tasks::confirm;

const MAX_PARALLELISM: u32 = 8;
/// Largeur, en rem, d'une phrase d'explication dans un menu, où elle passe à la ligne.
const HINT_WIDTH: f32 = 20.;
/// Seuils de pause proposés, en pourcentage du quota (0 : jamais).
const PAUSES: [u32; 8] = [0, 50, 60, 70, 80, 90, 95, 100];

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

/// Entrées du menu d'un réglage.
type Entries = Rc<dyn Fn(PopupMenu) -> PopupMenu>;

#[derive(Clone)]
enum Input {
    Menu(Entries),
    /// Bascule : un clic l'inverse.
    Switch(bool),
}

#[derive(Clone)]
pub(super) struct Control {
    id: &'static str,
    icon: IconName,
    /// Clé du nom du réglage.
    name: &'static str,
    hint: SharedString,
    value: SharedString,
    /// Utilité : le plus petit cède sa place en premier.
    pub(super) keep: u8,
    /// Clé de ce qui le fige.
    frozen: Option<&'static str>,
    input: Input,
}

impl Control {
    /// « Nom : valeur ».
    fn title(&self) -> SharedString {
        let name = t(self.name);
        t_with(
            "native.graph.setting",
            &[("name", &name), ("value", &self.value)],
        )
    }

    /// Texte dans la barre : la bascule se lit à son état enfoncé, son texte la nomme.
    pub(super) fn label(&self) -> SharedString {
        match self.input {
            Input::Switch(_) => t(self.name),
            Input::Menu(_) => self.value.clone(),
        }
    }

    fn tooltip(&self) -> SharedString {
        let mut text = format!("{}\n{}", self.title(), self.hint);
        if let Some(reason) = self.frozen {
            text = format!("{text}\n{}", t(reason));
        }
        text.into()
    }
}

// ---------------------------------------------------------------------------
// Ce qui tient dans la barre
// ---------------------------------------------------------------------------

/// Forme d'un contrôle selon la place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Shape {
    Full,
    Icon,
    Menu,
}

/// Largeurs estimées d'un contrôle, en pixels, et son utilité.
#[derive(Debug, Clone, Copy)]
pub(super) struct Width {
    pub full: f32,
    pub icon: f32,
    pub keep: u8,
}

/// Largeurs estimées de la seconde ligne de la barre.
#[derive(Debug)]
pub(super) struct Widths {
    pub room: f32,
    /// Avancement, tâches actives et durée.
    pub left: f32,
    /// Barre d'avancement et coût, cédés avant qu'un réglage ne quitte la barre.
    pub bar: f32,
    pub cost: f32,
    /// Bouton « ... ».
    pub menu: f32,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Layout {
    pub bar: bool,
    pub cost: bool,
    pub shapes: Vec<Shape>,
}

pub(super) fn layout(widths: &Widths, controls: &[Width]) -> Layout {
    let gap = SPACE_XS.as_f32();
    let needed = |shapes: &[Shape]| {
        let each = shapes
            .iter()
            .zip(controls)
            .map(|(shape, width)| match shape {
                Shape::Full => width.full + gap,
                Shape::Icon => width.icon + gap,
                Shape::Menu => 0.,
            });
        widths.menu + each.sum::<f32>()
    };
    let mut order: Vec<usize> = (0..controls.len()).collect();
    order.sort_by_key(|&index| controls[index].keep);
    // La barre puis le coût restent tant que les icônes seules leur laissent la place.
    let icons = needed(&vec![Shape::Icon; controls.len()]);
    let bar = widths.left + widths.bar + icons <= widths.room;
    let left = widths.left + if bar { widths.bar } else { 0. };
    let cost = widths.cost > 0. && left + widths.cost + icons <= widths.room;
    let room = widths.room - left - if cost { widths.cost } else { 0. };
    let mut shapes = vec![Shape::Full; controls.len()];
    for shape in [Shape::Icon, Shape::Menu] {
        for &index in &order {
            if needed(&shapes) <= room {
                return Layout { bar, cost, shapes };
            }
            shapes[index] = shape;
        }
    }
    Layout { bar, cost, shapes }
}

// ---------------------------------------------------------------------------
// Contrôles et menu
// ---------------------------------------------------------------------------

/// Ce que le menu « ... » montre, pris au dessin.
struct Tools {
    hidden: Vec<Control>,
    objective: bool,
    /// Annulation proposée, et si elle est refusée pour le moment.
    cancel: Option<bool>,
}

/// Une ligne par choix : son texte, s'il est coché, et la valeur qu'il donne.
fn picks<T: Copy + 'static>(
    view: &WeakEntity<GraphView>,
    launch: bool,
    choices: Vec<(SharedString, bool, T)>,
    set: fn(&mut GraphConfig, T),
) -> Input {
    let view = view.clone();
    Input::Menu(Rc::new(move |menu| {
        choices.iter().fold(menu, |menu, (label, checked, value)| {
            let (view, value) = (view.clone(), *value);
            menu.item(
                PopupMenuItem::new(label.clone())
                    .checked(*checked)
                    .on_click(move |_, _, cx| {
                        let _ = view.update(cx, |this, cx| {
                            this.configure(launch, |config| set(config, value), cx);
                        });
                    }),
            )
        })
    }))
}

/// Clé de l'explication d'un mode de vérification.
fn verify_hint(mode: VerifyMode) -> &'static str {
    match mode {
        VerifyMode::Final => "orchestrator.config.verifyFinalHint",
        VerifyMode::Each => "orchestrator.config.verifyEachHint",
    }
}

/// Phrase d'explication dans un menu : le texte d'un [`PopupMenuItem::label`] ne passe pas à la
/// ligne et serait coupé.
fn explanation(id: &'static str, key: &'static str) -> PopupMenuItem {
    let text = t(key);
    PopupMenuItem::element(move |_, _| {
        div()
            .debug_selector(move || id.into())
            .w(rems(HINT_WIDTH))
            .py_1()
            .whitespace_normal()
            .child(text.clone())
    })
    .disabled(true)
}

/// Ajoute au menu des vérifications l'explication du mode choisi, puis la relecture de sécurité :
/// une case, et sa phrase.
fn with_security(
    input: Input,
    verify: VerifyMode,
    security: bool,
    view: &WeakEntity<GraphView>,
) -> Input {
    match input {
        Input::Menu(entries) => {
            let view = view.clone();
            Input::Menu(Rc::new(move |menu| {
                let view = view.clone();
                entries(menu)
                    .separator()
                    .item(explanation("explication-verification", verify_hint(verify)))
                    .separator()
                    .item(
                        PopupMenuItem::new(t("orchestrator.config.security"))
                            .checked(security)
                            .on_click(move |_, _, cx| {
                                let _ = view.update(cx, |this, cx| {
                                    this.configure(true, |c| c.security_review = !security, cx);
                                });
                            }),
                    )
                    .item(explanation(
                        "explication-securite",
                        "orchestrator.config.securityHint",
                    ))
            }))
        }
        other => other,
    }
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

    fn flip_escalate(&mut self, cx: &mut Context<Self>) {
        self.configure(false, |config| config.escalate = !config.escalate, cx);
    }

    fn assistant_label(&self, id: AssistantId) -> SharedString {
        let info = self.assistants.iter().find(|a| a.id == id.as_str());
        assistant_name(id.as_str(), info.map_or(id.as_str(), |a| &a.name))
    }

    /// Les réglages d'exécution, dans l'ordre de la barre.
    pub(super) fn controls(&self, board: &Board, cx: &mut Context<Self>) -> Vec<Control> {
        let config = board.graph().config.clone();
        let frozen = frozen(board.graph().status, board.read_only());
        let launch = frozen.reason().filter(|_| frozen.launch);
        let live = frozen.reason().filter(|_| frozen.live);
        let view = cx.weak_entity();

        let executors = self
            .assistants
            .iter()
            .filter(|a| a.problem.is_none())
            .filter_map(|a| AssistantId::parse(&a.id))
            .map(|id| (self.assistant_label(id), id == config.executor, id))
            .collect();
        let models = self
            .assistants
            .iter()
            .find(|a| a.id == config.executor.as_str())
            .map(|a| a.models.clone())
            .unwrap_or_default();
        let model = config.agent_model.clone();
        let model_value = match model.trim() {
            "" => t("native.graph.modelDefault"),
            model => model.to_string().into(),
        };
        let model_input = {
            let view = view.clone();
            let set = Rc::new(move |model: String, cx: &mut App| {
                let _ = view.update(cx, |this, cx| {
                    this.configure(true, |config| config.agent_model = model, cx);
                });
            });
            let title = t("orchestrator.config.agentModel");
            Input::Menu(Rc::new(move |menu| {
                model_entries(menu, &title, &models, &model, set.clone())
            }))
        };

        let counts = (1..=MAX_PARALLELISM)
            .map(|n| (n.to_string().into(), n == config.parallelism, n))
            .collect();
        let autonomy_label = |autonomy| t(&format!("tasks.autonomy.{}", autonomy_key(autonomy)));
        let autonomies = AUTONOMIES
            .into_iter()
            .map(|a| (autonomy_label(a), a == config.autonomy, a))
            .collect();
        let mut pauses = PAUSES.to_vec();
        if !pauses.contains(&config.pause_at) {
            pauses.push(config.pause_at);
            pauses.sort_unstable();
        }
        let percent = |value: u32| SharedString::from(format!("{value} %"));
        let pauses = pauses
            .into_iter()
            .map(|n| (percent(n), n == config.pause_at, n))
            .collect();
        let escalate = t(if config.escalate {
            "native.graph.on"
        } else {
            "native.graph.off"
        });
        let verifies: Vec<(SharedString, bool, VerifyMode)> = [
            (VerifyMode::Final, "orchestrator.config.verifyFinal"),
            (VerifyMode::Each, "orchestrator.config.verifyEach"),
        ]
        .into_iter()
        .map(|(mode, key)| (t(key), config.verify == mode, mode))
        .collect();
        // La barre montre un libellé court ; le long reste dans le menu.
        let verify_value = {
            let mode = t(match config.verify {
                VerifyMode::Final => "orchestrator.config.verifyFinalShort",
                VerifyMode::Each => "orchestrator.config.verifyEachShort",
            });
            if config.security_review {
                t_with(
                    "orchestrator.config.verifyWithSecurity",
                    &[("verify", &mode)],
                )
            } else {
                mode
            }
        };

        vec![
            Control {
                id: "reglage-executeur",
                icon: IconName::SquareTerminal,
                name: "orchestrator.executor.label",
                hint: t("orchestrator.executor.hint"),
                value: self.assistant_label(config.executor),
                keep: 2,
                frozen: launch,
                input: picks(&view, true, executors, |c, id| c.executor = id),
            },
            Control {
                id: "reglage-modele",
                icon: IconName::Bot,
                name: "orchestrator.config.agentModel",
                hint: t("orchestrator.config.agentModelHint"),
                value: model_value,
                keep: 5,
                frozen: launch,
                input: model_input,
            },
            Control {
                id: "reglage-parallelisme",
                icon: IconName::GitFork,
                name: "orchestrator.config.parallelism",
                hint: t("orchestrator.config.parallelismHint"),
                value: config.parallelism.to_string().into(),
                keep: 4,
                frozen: live,
                input: picks(&view, false, counts, |c, n| c.parallelism = n),
            },
            Control {
                id: "reglage-autonomie",
                icon: match config.autonomy {
                    Autonomy::Bypass => IconName::ShieldOff,
                    _ => IconName::ShieldCheck,
                },
                name: "orchestrator.config.autonomy",
                hint: t(&format!(
                    "orchestrator.autonomy.{}",
                    autonomy_key(config.autonomy)
                )),
                value: autonomy_label(config.autonomy),
                keep: 3,
                frozen: live,
                input: picks(&view, false, autonomies, |c, a| c.autonomy = a),
            },
            // Vérifications et relecture de sécurité : un seul contrôle, dont le menu porte les deux.
            Control {
                id: "reglage-verification",
                icon: IconName::ListChecks,
                name: "orchestrator.config.verify",
                hint: t(verify_hint(config.verify)),
                value: verify_value,
                keep: 3,
                frozen: launch,
                input: with_security(
                    picks(&view, true, verifies, |c, mode| c.verify = mode),
                    config.verify,
                    config.security_review,
                    &view,
                ),
            },
            Control {
                id: "reglage-pause",
                icon: IconName::Gauge,
                name: "orchestrator.config.pauseAt",
                hint: t("orchestrator.config.pauseAtHint"),
                value: percent(config.pause_at),
                keep: 1,
                frozen: live,
                input: picks(&view, false, pauses, |c, n| c.pause_at = n),
            },
            Control {
                id: "reglage-escalade",
                icon: IconName::TrendingUp,
                name: "orchestrator.config.escalate",
                hint: t("orchestrator.config.escalateHint"),
                value: escalate,
                keep: 0,
                frozen: live,
                input: Input::Switch(config.escalate),
            },
        ]
    }

    /// Un contrôle de la barre, avec ou sans son texte.
    fn control(control: Control, full: bool, cx: &mut Context<Self>) -> AnyElement {
        let (id, label) = (control.id, control.label());
        let button = Button::new(id)
            .debug_selector(move || id.into())
            .ghost()
            .small()
            .icon(control.icon)
            .tooltip(control.tooltip())
            .disabled(control.frozen.is_some())
            .when(full, |button| button.label(label));
        match control.input {
            Input::Switch(on) => button
                .selected(on)
                .on_click(cx.listener(|this, _, _, cx| this.flip_escalate(cx)))
                .into_any_element(),
            // Figé : pas de menu du tout.
            Input::Menu(_) if control.frozen.is_some() => button.into_any_element(),
            Input::Menu(entries) => button
                .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| entries(menu))
                .into_any_element(),
        }
    }

    /// Les réglages qui tiennent, puis le menu « ... ».
    pub(super) fn settings_bar(
        &self,
        board: &Board,
        controls: Vec<Control>,
        shapes: &[Shape],
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let mut shown = Vec::new();
        let mut hidden = Vec::new();
        for (control, shape) in controls.into_iter().zip(shapes) {
            match shape {
                Shape::Menu => hidden.push(control),
                // Un parent par contrôle : l'état de chaque menu a son propre identifiant.
                shape => shown.push(div().id(control.id).flex_none().child(Self::control(
                    control,
                    *shape == Shape::Full,
                    cx,
                ))),
            }
        }
        h_flex().flex_none().gap(SPACE_XS).children(shown).child(
            div()
                .id("plus-graphe")
                .flex_none()
                .child(self.more_menu(board, hidden, cx)),
        )
    }

    /// Le menu « ... » : les réglages sans place, les outils, puis l'annulation.
    fn more_menu(
        &self,
        board: &Board,
        hidden: Vec<Control>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let graph = board.graph();
        let stoppable = matches!(graph.status, GraphStatus::Running | GraphStatus::Paused);
        let tools = Tools {
            hidden,
            objective: !graph.objective.trim().is_empty(),
            cancel: stoppable.then(|| board.read_only() || self.sync.acting()),
        };
        let look = self.look_menu(board, cx);
        let revision = self.revision_menu(board, cx);
        let view = cx.weak_entity();
        Button::new("menu-graphe")
            .debug_selector(|| "menu-graphe".into())
            .ghost()
            .small()
            .icon(IconName::Ellipsis)
            .tooltip(t("native.graph.more"))
            .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, window, cx| {
                for control in &tools.hidden {
                    let title = control.title();
                    let icon = Icon::new(control.icon);
                    menu = match (&control.input, control.frozen) {
                        (Input::Switch(on), frozen) => {
                            let view = view.clone();
                            menu.item(
                                PopupMenuItem::new(t(control.name))
                                    .checked(*on)
                                    .disabled(frozen.is_some())
                                    .on_click(move |_, _, cx| {
                                        let _ = view.update(cx, Self::flip_escalate);
                                    }),
                            )
                        }
                        (Input::Menu(_), Some(reason)) => menu
                            .item(PopupMenuItem::new(title).icon(icon).disabled(true))
                            .item(PopupMenuItem::label(t(reason))),
                        (Input::Menu(entries), None) => {
                            let entries = entries.clone();
                            menu.submenu_with_icon(
                                Some(icon),
                                title,
                                window,
                                cx,
                                move |sub, _, _| entries(sub),
                            )
                        }
                    };
                }
                menu = menu.separator();
                if tools.objective {
                    let view = view.clone();
                    menu = menu.item(
                        PopupMenuItem::new(t("orchestrator.objective"))
                            .icon(IconName::Target)
                            .on_click(move |_, window, cx| {
                                let view = view.clone();
                                // Le menu se ferme d'abord, et rend le focus.
                                window.defer(cx, move |window, cx| {
                                    let _ = view.update(cx, |this, cx| {
                                        this.show_objective(window, cx);
                                    });
                                });
                            }),
                    );
                }
                menu = look(menu, window, cx);
                menu = revision(menu);
                if let Some(refused) = tools.cancel {
                    let view = view.clone();
                    menu = menu.separator().item(
                        PopupMenuItem::new(t("orchestrator.cancel"))
                            .icon(IconName::CircleX)
                            .danger()
                            .disabled(refused)
                            .on_click(move |_, window, cx| {
                                let view = view.clone();
                                window.defer(cx, move |window, cx| {
                                    confirm(
                                        t("orchestrator.cancelConfirm"),
                                        t("orchestrator.cancel"),
                                        view.clone(),
                                        window,
                                        cx,
                                        |this: &mut Self, _, cx| this.cancel_run(cx),
                                    );
                                });
                            }),
                    );
                }
                menu
            })
    }

    /// L'objectif, consultable hors édition.
    pub(super) fn show_objective(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(board) = &self.board else { return };
        let graph = board.graph();
        let title = SharedString::from(graph.title.clone());
        let objective = SharedString::from(graph.objective.trim().to_string());
        if objective.is_empty() {
            return;
        }
        window.open_alert_dialog(cx, move |alert, _, _| {
            alert.title(title.clone()).child(
                div()
                    .id("objectif-graphe")
                    .max_h(px(360.))
                    .overflow_y_scroll()
                    .child(objective.clone()),
            )
        });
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

    /// Identifiant et raison du gel de chaque réglage.
    #[cfg(all(test, unix))]
    pub(super) fn settings_for_test(
        &self,
        cx: &mut Context<Self>,
    ) -> Vec<(&'static str, Option<&'static str>)> {
        let Some(board) = &self.board else {
            return Vec::new();
        };
        let controls = self.controls(board, cx);
        controls.iter().map(|c| (c.id, c.frozen)).collect()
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
    fn controls_lose_their_text_then_leave_the_bar() {
        use Shape::{Full as F, Icon as I, Menu as M};
        let controls = [1, 0, 2].map(|keep| Width {
            full: 96.,
            icon: 20.,
            keep,
        });
        // Menu 24, chaque contrôle avec son écart : 100 avec son texte, 24 sans.
        let shown = |room| {
            let widths = Widths {
                room,
                left: 200.,
                bar: 90.,
                cost: 40.,
                menu: 24.,
            };
            let layout = layout(&widths, &controls);
            (layout.bar, layout.cost, layout.shapes)
        };
        assert_eq!(shown(654.), (true, true, vec![F, F, F]));
        assert_eq!(shown(653.), (true, true, vec![F, I, F]));
        assert_eq!(shown(502.), (true, true, vec![I, I, F]));
        assert_eq!(shown(426.), (true, true, vec![I, I, I]));
        // Le coût cède, puis la barre, et enfin les contrôles eux-mêmes.
        assert_eq!(shown(425.), (true, false, vec![I, I, I]));
        assert_eq!(shown(385.), (false, true, vec![I, I, I]));
        assert_eq!(shown(295.), (false, false, vec![I, M, I]));
        assert_eq!(shown(100.), (false, false, vec![M, M, M]));
    }
}
