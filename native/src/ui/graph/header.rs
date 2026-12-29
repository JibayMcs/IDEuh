//! En-tête d'un graphe : titre, avancement et actions, objectif, réglages d'exécution, problèmes
//! du plan, et la barre d'édition.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, AppContext, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, WeakEntity, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::dialog::DialogButtonProps;
use gpui_component::input::{Input, InputState, Textarea};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::spinner::Spinner;
use gpui_component::switch::Switch;
use gpui_component::{
    ActiveTheme, Disableable, Icon, Selectable, Sizable, WindowExt, h_flex, v_flex,
};
use ideuh_core::assistants::AssistantId;
use ideuh_core::graph_model::edit;
use ideuh_core::graph_model::tab_status::GraphTabState;
use ideuh_core::integration::RunStatus;
use ideuh_core::orchestrator::{Graph, GraphConfig, GraphStatus, Landing, NodeKind};
use ideuh_core::tasks::Autonomy;

use super::paint::{Tone, kind_icon, tone_color};
use super::state::Board;
use super::sync::Action;
use super::{GraphView, kind_key};
use crate::ui::i18n::{t, t_with};
use crate::ui::icons::IconName;
use crate::ui::run;
use crate::ui::settings::assistant_name;
use crate::ui::tasks::confirm;

/// Types de nœuds, dans l'ordre de la barre d'ajout.
const KINDS: [NodeKind; 9] = [
    NodeKind::Agent,
    NodeKind::Explore,
    NodeKind::Shell,
    NodeKind::Check,
    NodeKind::Test,
    NodeKind::Review,
    NodeKind::Approval,
    NodeKind::Human,
    NodeKind::Notify,
];
const MAX_PARALLELISM: u32 = 8;
/// Seuils de pause proposés, en pourcentage du quota (0 : jamais).
const PAUSES: [u32; 8] = [0, 50, 60, 70, 80, 90, 95, 100];

pub(in crate::ui) const AUTONOMIES: [Autonomy; 3] =
    [Autonomy::Auto, Autonomy::Edits, Autonomy::Bypass];

pub(in crate::ui) fn autonomy_key(autonomy: Autonomy) -> &'static str {
    match autonomy {
        Autonomy::Auto => "auto",
        Autonomy::Edits => "edits",
        Autonomy::Bypass => "bypass",
    }
}

/// Icône et ton d'un graphe, les mêmes sur son onglet, sa ligne et son en-tête.
pub(in crate::ui) fn tab_icon(state: GraphTabState) -> Option<(IconName, Tone, &'static str)> {
    match state {
        GraphTabState::Decision => Some((IconName::CircleAlert, Tone::Wait, "decision")),
        GraphTabState::Running => Some((IconName::LoaderCircle, Tone::Run, "running")),
        GraphTabState::Paused => Some((IconName::Pause, Tone::Wait, "paused")),
        GraphTabState::Cancelled => Some((IconName::Ban, Tone::Idle, "cancelled")),
        GraphTabState::Done => Some((IconName::CircleCheck, Tone::Ok, "done")),
        GraphTabState::None => None,
    }
}

/// Ce que dit le bandeau d'un graphe.
#[derive(Debug)]
enum Banner<'a> {
    Message(&'a str),
    Closed(&'a Landing),
}

/// Devenir du travail une fois le graphe terminé (fusionné, run abandonné), sinon le message du
/// graphe : un run clos n'invite plus à fusionner. Comme `banner` de `GraphView.tsx`.
fn banner(graph: &Graph) -> Vec<Banner<'_>> {
    let done = graph.status == GraphStatus::Done;
    let closed: Vec<Banner> = graph
        .landings
        .iter()
        .filter(|landing| done && landing.status != RunStatus::Open)
        .map(Banner::Closed)
        .collect();
    if !closed.is_empty() {
        return closed;
    }
    let message = graph.message.as_deref().filter(|m| !m.trim().is_empty());
    message.map(Banner::Message).into_iter().collect()
}

/// Une ligne de menu : son texte, si elle est cochée, et ce qu'elle change.
type Choice = (SharedString, bool, Box<dyn Fn(&mut GraphConfig)>);

/// Réglage choisi dans un menu, précédé de son nom.
fn choice(
    id: &'static str,
    label: &str,
    hint: SharedString,
    value: SharedString,
    disabled: bool,
    view: WeakEntity<GraphView>,
    choices: impl Fn() -> Vec<Choice> + 'static,
) -> impl IntoElement {
    h_flex().gap_1().child(t(label)).child(
        Button::new(id)
            .xsmall()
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
                                let _ = view.update(cx, |this, cx| this.configure(&set, cx));
                            },
                        ))
                    })
            }),
    )
}

impl GraphView {
    fn configure(&mut self, change: impl FnOnce(&mut GraphConfig), cx: &mut Context<Self>) {
        if self
            .board
            .as_mut()
            .is_some_and(|board| !board.read_only() && board.configure(change))
        {
            self.sync.configure();
            self.rewrite();
            self.schedule_save(cx);
            cx.notify();
        }
    }

    pub(super) fn header(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let board = self.board.as_ref()?;
        let theme = cx.theme();
        Some(
            v_flex()
                .gap_1()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(theme.border)
                .child(self.title_row(board, cx))
                .children(self.objective_row(board, cx))
                .child(self.config_row(board, cx))
                .children(self.notices(board, cx))
                .when(board.editing(), |header| {
                    header
                        .child(self.read_only_row(board, cx))
                        .child(self.edit_row(board, cx))
                })
                .into_any_element(),
        )
    }

    // -----------------------------------------------------------------------
    // Titre et actions
    // -----------------------------------------------------------------------

    fn title_row(&self, board: &Board, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let graph = board.graph();
        let status = graph.status;
        let state = tab_icon(board.tab_state()).map(|(icon, tone, key)| {
            Button::new("etat-graphe")
                .ghost()
                .xsmall()
                .icon(Icon::new(icon).text_color(tone_color(tone, cx)))
                .tooltip(t(&format!("orchestrator.tabState.{key}")))
        });
        let title = if board.editing() {
            div()
                .w(px(360.))
                .child(Input::new(&self.title).small())
                .into_any_element()
        } else {
            let title = SharedString::from(graph.title.clone());
            div()
                .min_w_0()
                .truncate()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(title)
                .into_any_element()
        };
        let progress = board.progress();
        let progress = t_with(
            "orchestrator.progress",
            &[
                ("merged", &progress.merged.to_string()),
                ("total", &progress.total.to_string()),
                ("active", &progress.active.to_string()),
                ("blocked", &progress.blocked.to_string()),
            ],
        );
        let muted = cx.theme().muted_foreground;
        let status = t(&format!("orchestrator.status.{}", status.as_str()));
        h_flex()
            .gap_2()
            .children(state)
            .child(title)
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(muted)
                    .child(format!("#{} · {status} · {progress}", graph.id)),
            )
            .child(div().flex_1())
            .child(self.actions(board, cx))
    }

    fn actions(&self, board: &Board, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let graph = board.graph();
        let (status, read_only, acting) = (graph.status, board.read_only(), self.sync.acting());
        let stopped = matches!(status, GraphStatus::Draft | GraphStatus::Paused);
        let invalid = !board.errors().is_empty();
        let editing = board.editing();
        let landings: Vec<(String, i64)> = board
            .open_landings()
            .filter(|_| status == GraphStatus::Done)
            .map(|landing| (landing.repo.clone(), landing.run))
            .collect();
        h_flex()
            .flex_none()
            .gap_1()
            .when(acting, |bar| bar.child(Spinner::new().small()))
            .child(
                Button::new("cadrer")
                    .ghost()
                    .small()
                    .icon(IconName::Maximize)
                    .tooltip(t("orchestrator.fit"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(board) = &mut this.board {
                            board.fit();
                            cx.notify();
                        }
                    })),
            )
            .child(
                Button::new("reorganiser")
                    .ghost()
                    .small()
                    .icon(IconName::Network)
                    .tooltip(t("orchestrator.relayoutHint"))
                    .disabled(read_only)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.change(|board| Ok(board.reset_layout()), cx);
                    })),
            )
            .when(board.can_edit(), |bar| {
                bar.child(
                    Button::new("modifier")
                        .small()
                        .icon(if editing {
                            IconName::Check
                        } else {
                            IconName::Pencil
                        })
                        .label(t(if editing {
                            "orchestrator.editDone"
                        } else {
                            "orchestrator.edit"
                        }))
                        .selected(editing)
                        .tooltip(t(if editing {
                            "orchestrator.editDone"
                        } else {
                            "orchestrator.editHint"
                        }))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_editing(!editing, cx);
                        })),
                )
            })
            .when(status == GraphStatus::Running, |bar| {
                bar.child(
                    Button::new("pause")
                        .small()
                        .icon(IconName::Pause)
                        .tooltip(t("orchestrator.pause"))
                        .disabled(read_only || acting)
                        .on_click(cx.listener(|this, _, _, cx| this.act(Action::Pause, cx))),
                )
            })
            .when(
                matches!(status, GraphStatus::Running | GraphStatus::Paused),
                |bar| {
                    bar.child(
                        Button::new("annuler")
                            .small()
                            .ghost()
                            .icon(IconName::CircleX)
                            .tooltip(t("orchestrator.cancel"))
                            .disabled(read_only || acting)
                            .on_click(cx.listener(|_, _, window, cx| {
                                confirm(
                                    t("orchestrator.cancelConfirm"),
                                    t("orchestrator.cancel"),
                                    cx.weak_entity(),
                                    window,
                                    cx,
                                    |this, _, cx| this.act(Action::Cancel, cx),
                                );
                            })),
                    )
                },
            )
            .when(stopped, |bar| {
                bar.child(
                    Button::new("executer")
                        .small()
                        .primary()
                        .icon(IconName::Play)
                        .label(t(if status == GraphStatus::Draft {
                            "orchestrator.runShort"
                        } else {
                            "orchestrator.resume"
                        }))
                        .tooltip(t(if invalid {
                            "orchestrator.invalid"
                        } else {
                            "orchestrator.run"
                        }))
                        .disabled(invalid || read_only || acting)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.commit_names(cx);
                            this.commit_read_only(cx);
                            this.act(Action::Run, cx);
                        })),
                )
            })
            .children(landings.into_iter().map(|(repo, run)| {
                let label = t("tasks.run.review");
                // Projet à plusieurs dépôts : un run par dépôt.
                let label = if repo.is_empty() {
                    label
                } else {
                    format!("{label} ({repo})").into()
                };
                Button::new(SharedString::from(format!("relire-{run}-{repo}")))
                    .small()
                    .primary()
                    .icon(IconName::GitMerge)
                    .label(label)
                    .disabled(read_only)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        run::review(&this.workspace, repo.clone(), window, cx);
                    }))
            }))
    }

    // -----------------------------------------------------------------------
    // Objectif et réglages
    // -----------------------------------------------------------------------

    fn objective_row(&self, board: &Board, cx: &mut Context<Self>) -> Option<AnyElement> {
        if board.editing() {
            let field = Textarea::new(&self.objective).small().h(px(72.));
            return Some(field.into_any_element());
        }
        let objective = board.graph().objective.trim().to_string();
        if objective.is_empty() {
            return None;
        }
        let unfolded = self.unfolded;
        let row = div()
            .id("objectif")
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .cursor_pointer()
            .map(|row| {
                if unfolded {
                    row.max_h(px(180.)).overflow_y_scroll().child(objective)
                } else {
                    row.truncate().child(super::one_line(&objective))
                }
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.unfolded = !this.unfolded;
                cx.notify();
            }));
        Some(row.into_any_element())
    }

    fn config_row(&self, board: &Board, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let graph = board.graph();
        let config = graph.config.clone();
        let read_only = board.read_only();
        // Comme la version Tauri : l'exécuteur et le modèle se choisissent avant de lancer.
        let fixed = read_only || graph.status != GraphStatus::Draft;
        let view = cx.weak_entity();
        let known = |id: AssistantId| {
            let info = self.assistants.iter().find(|a| a.id == id.as_str());
            assistant_name(id.as_str(), info.map_or(id.as_str(), |a| &a.name))
        };
        let executors: Vec<(AssistantId, SharedString)> = self
            .assistants
            .iter()
            .filter(|a| a.problem.is_none())
            .filter_map(|a| AssistantId::parse(&a.id))
            .map(|id| (id, known(id)))
            .collect();
        let models = self
            .assistants
            .iter()
            .find(|a| a.id == config.executor.as_str())
            .map(|a| a.models.clone())
            .unwrap_or_default();
        let default_model = t("orchestrator.executor.defaultModel");
        let model_label = |model: &str| match model {
            "" => default_model.clone(),
            model => model.to_string().into(),
        };
        let percent = |value: u32| SharedString::from(format!("{value} %"));
        let hint = |key: &str| t(key);
        h_flex()
            .flex_wrap()
            .gap_x_3()
            .gap_y_1()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(choice(
                "executeur",
                "orchestrator.executor.label",
                hint("orchestrator.executor.hint"),
                known(config.executor),
                fixed,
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
            ))
            .child(self.model_choice(&config, models, model_label(&config.agent_model), fixed, cx))
            .child(choice(
                "parallelisme",
                "orchestrator.config.parallelism",
                hint("orchestrator.config.parallelismHint"),
                config.parallelism.to_string().into(),
                read_only,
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
            ))
            .child(choice(
                "autonomie",
                "orchestrator.config.autonomy",
                t(&format!(
                    "orchestrator.autonomy.{}",
                    autonomy_key(config.autonomy)
                )),
                t(&format!("tasks.autonomy.{}", autonomy_key(config.autonomy))),
                read_only,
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
            ))
            .child(choice(
                "pause-quota",
                "orchestrator.config.pauseAt",
                hint("orchestrator.config.pauseAtHint"),
                percent(config.pause_at),
                read_only,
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
            ))
            .child(
                Switch::new("escalade")
                    .small()
                    .checked(config.escalate)
                    .disabled(read_only)
                    .label(t("orchestrator.config.escalate"))
                    .tooltip(t("orchestrator.config.escalateHint"))
                    .on_click(cx.listener(|this, escalate: &bool, _, cx| {
                        let escalate = *escalate;
                        this.configure(move |config| config.escalate = escalate, cx);
                    })),
            )
    }

    /// Modèle des agents : ceux que l'assistant propose, ou un autre à saisir.
    fn model_choice(
        &self,
        config: &GraphConfig,
        mut models: Vec<String>,
        value: SharedString,
        disabled: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let current = config.agent_model.clone();
        models.retain(|model| !model.is_empty());
        models.insert(0, String::new());
        if !models.contains(&current) {
            models.push(current.clone());
        }
        let view = cx.weak_entity();
        h_flex()
            .gap_1()
            .child(t("orchestrator.config.agentModel"))
            .child(
                Button::new("modele")
                    .xsmall()
                    .outline()
                    .label(value)
                    .tooltip(t("orchestrator.config.agentModelHint"))
                    .disabled(disabled)
                    .dropdown_menu(move |menu, _, _| {
                        let menu = models.iter().fold(menu, |menu, model| {
                            let label = match model.as_str() {
                                "" => t("orchestrator.executor.defaultModel"),
                                model => model.to_string().into(),
                            };
                            let (view, model) = (view.clone(), model.clone());
                            menu.item(
                                PopupMenuItem::new(label)
                                    .checked(model == current)
                                    .on_click(move |_, _, cx| {
                                        let model = model.clone();
                                        let _ = view.update(cx, |this, cx| {
                                            this.configure(|config| config.agent_model = model, cx);
                                        });
                                    }),
                            )
                        });
                        let view = view.clone();
                        menu.separator().item(
                            PopupMenuItem::new(t("common.choice.other")).on_click(
                                move |_, window, cx| {
                                    let _ = view.update(cx, |this, cx| this.ask_model(window, cx));
                                },
                            ),
                        )
                    }),
            )
    }

    /// Saisie d'un modèle que l'assistant ne propose pas.
    fn ask_model(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(board) = &self.board else { return };
        let current = board.graph().config.agent_model.clone();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t("orchestrator.executor.defaultModel"))
                .default_value(current)
        });
        let view = cx.weak_entity();
        let field = input.clone();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (view, typed) = (view.clone(), field.clone());
            alert
                .title(t("orchestrator.config.agentModel"))
                .child(Input::new(&field))
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(t("common.actions.save"))
                        .cancel_text(t("common.actions.cancel")),
                )
                .confirm()
                .on_ok(move |_, _, cx| {
                    let model = typed.read(cx).value().trim().to_string();
                    let _ = view.update(cx, |this, cx| {
                        this.configure(|config| config.agent_model = model, cx);
                    });
                    true
                })
        });
        cx.defer_in(window, move |_, window, cx| {
            input.update(cx, |input, cx| input.focus(window, cx));
        });
    }

    // -----------------------------------------------------------------------
    // Problèmes et édition
    // -----------------------------------------------------------------------

    /// Problèmes du plan, modifications refusées, message du cœur et sort du run.
    fn notices(&self, board: &Board, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let pending = board.unapplied().then(|| self.unapplied_banner(board, cx));
        let theme = cx.theme();
        let graph = board.graph();
        let line = |icon: IconName, color, text: SharedString| {
            h_flex()
                .items_start()
                .gap_2()
                .text_xs()
                .child(Icon::new(icon).small().text_color(color))
                .child(div().flex_1().min_w_0().child(text))
                .into_any_element()
        };
        let mut out: Vec<AnyElement> = pending.into_iter().collect();
        if !board.errors().is_empty() {
            out.push(line(
                IconName::CircleAlert,
                theme.danger,
                t("orchestrator.invalid"),
            ));
            let errors = board.errors().iter();
            out.push(
                v_flex()
                    .id("problemes")
                    .pl_6()
                    .max_h(px(96.))
                    .overflow_y_scroll()
                    .text_xs()
                    .text_color(theme.danger)
                    .children(errors.map(|error| div().child(error.clone())))
                    .into_any_element(),
            );
        }
        if !board.warnings().is_empty() {
            let warnings = board.warnings().iter().map(|warning| {
                t_with(
                    "orchestrator.warnings.line",
                    &[
                        ("node", &warning.node),
                        ("fields", &warning.fields.join(", ")),
                        ("reason", &warning.reason),
                    ],
                )
            });
            out.push(
                h_flex()
                    .items_start()
                    .gap_2()
                    .text_xs()
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .small()
                            .text_color(theme.warning),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(t("orchestrator.warnings.title"))
                            .children(warnings.map(|text| div().child(text))),
                    )
                    .child(
                        Button::new("oublier-avertissements")
                            .ghost()
                            .xsmall()
                            .icon(IconName::X)
                            .tooltip(t("common.actions.close"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(board) = &mut this.board {
                                    board.forget_warnings();
                                    cx.notify();
                                }
                            })),
                    )
                    .into_any_element(),
            );
        }
        // Plusieurs dépôts : chaque run est nommé par son dépôt.
        let named = graph
            .landings
            .iter()
            .any(|landing| !landing.repo.is_empty());
        for banner in banner(graph) {
            let landing = match banner {
                Banner::Message(message) => {
                    let message = message.to_string().into();
                    out.push(line(IconName::CircleAlert, theme.warning, message));
                    continue;
                }
                Banner::Closed(landing) => landing,
            };
            let run = landing.run.to_string();
            let values = [("target", landing.target.as_str()), ("run", run.as_str())];
            let (icon, color, key) = if landing.status == RunStatus::Merged {
                let color = tone_color(Tone::Ok, cx);
                (IconName::GitMerge, color, "orchestrator.landing.merged")
            } else {
                let key = "orchestrator.landing.abandoned";
                (IconName::Ban, theme.muted_foreground, key)
            };
            let mut text = t_with(key, &values);
            if named {
                let repo = if landing.repo.is_empty() {
                    "."
                } else {
                    &landing.repo
                };
                text = t_with(
                    "orchestrator.landing.named",
                    &[("repo", repo), ("text", &text)],
                );
            }
            out.push(line(icon, color, text));
        }
        out
    }

    /// Modifications d'un graphe en cours, à appliquer ou à abandonner.
    fn unapplied_banner(&self, board: &Board, cx: &mut Context<Self>) -> AnyElement {
        let writing = self.sync.writing();
        let status = board.graph().status;
        let possible = edit::can_edit(status);
        let text = t(match status {
            GraphStatus::Running => "orchestrator.unapplied",
            GraphStatus::Paused | GraphStatus::Draft => "native.graph.unappliedPaused",
            _ => "native.graph.unappliedClosed",
        });
        h_flex()
            .gap_2()
            .text_xs()
            .child(
                Icon::new(IconName::TriangleAlert)
                    .small()
                    .text_color(cx.theme().warning),
            )
            .child(div().flex_1().min_w_0().child(text))
            .when(possible, |banner| {
                banner.child(
                    Button::new("appliquer")
                        .xsmall()
                        .primary()
                        .icon(IconName::Check)
                        .label(t("orchestrator.apply"))
                        .disabled(writing || board.read_only())
                        .on_click(cx.listener(|this, _, _, cx| this.apply_edits(cx))),
                )
            })
            .child(
                Button::new("abandonner")
                    .xsmall()
                    .ghost()
                    .icon(IconName::X)
                    .label(t("orchestrator.discard"))
                    .disabled(writing)
                    .on_click(cx.listener(|this, _, _, cx| this.discard_edits(cx))),
            )
            .into_any_element()
    }

    /// Dossiers en lecture seule de tous les agents du graphe ; fixés une fois le graphe lancé.
    fn read_only_row(&self, board: &Board, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let fixed = board.read_only() || board.graph().status != GraphStatus::Draft;
        let theme = cx.theme();
        v_flex()
            .gap_1()
            .text_xs()
            .child(
                div()
                    .text_color(theme.muted_foreground)
                    .child(t("orchestrator.config.readOnlyPaths")),
            )
            .child(
                Textarea::new(&self.read_only_dirs)
                    .small()
                    .h(px(44.))
                    .disabled(fixed),
            )
            .children(
                self.read_only_error
                    .clone()
                    .map(|error| div().text_color(theme.danger).child(error)),
            )
    }

    fn edit_row(&self, board: &Board, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let nodes = !board.selected_nodes().is_empty();
        let link = board.selected_link().is_some();
        h_flex()
            .flex_wrap()
            .gap_1()
            .text_xs()
            .child(t("orchestrator.add"))
            .children(KINDS.map(|kind| {
                let key = kind_key(kind);
                Button::new(key)
                    .xsmall()
                    .outline()
                    .icon(kind_icon(kind))
                    .label(t(&format!("orchestrator.kind.{key}")))
                    .tooltip(t(&format!("orchestrator.kindHint.{key}")))
                    .on_click(cx.listener(move |this, _, _, cx| this.add(kind, cx)))
            }))
            .child(
                Button::new("dupliquer")
                    .xsmall()
                    .ghost()
                    .icon(IconName::Copy)
                    .tooltip(t("orchestrator.form.duplicate"))
                    .disabled(!nodes)
                    .on_click(cx.listener(|this, _, _, cx| this.duplicate(cx))),
            )
            .child(
                Button::new("supprimer")
                    .xsmall()
                    .ghost()
                    .icon(if link {
                        IconName::Unlink
                    } else {
                        IconName::Trash
                    })
                    .tooltip(t(if link {
                        "orchestrator.form.unlink"
                    } else {
                        "orchestrator.form.delete"
                    }))
                    .disabled(!nodes && !link)
                    .on_click(cx.listener(|this, _, window, cx| this.delete_selection(window, cx))),
            )
            .child(
                div()
                    .text_color(cx.theme().muted_foreground)
                    .child(t("orchestrator.editTips")),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::graph::state_tests::planned;

    #[test]
    fn a_closed_run_replaces_the_invitation_to_merge() {
        let base = tempfile::tempdir().unwrap();
        let mut graph = planned(base.path()).graph;
        let invite = "Toutes les tâches sont intégrées : relisez puis fusionnez le run.";
        graph.message = Some(invite.into());
        graph.status = GraphStatus::Done;
        let landing = |status| Landing {
            repo: String::new(),
            run: 1,
            status,
            target: "master".into(),
        };
        // Run ouvert : le message du cœur reste.
        graph.landings = vec![landing(RunStatus::Open)];
        assert!(matches!(banner(&graph)[..], [Banner::Message(m)] if m == invite));
        for status in [RunStatus::Merged, RunStatus::Abandoned] {
            graph.landings = vec![landing(status)];
            assert!(matches!(banner(&graph)[..], [Banner::Closed(l)] if l.status == status));
        }
        // Graphe relancé : son message d'abord, comme la version Tauri.
        graph.status = GraphStatus::Running;
        assert!(matches!(banner(&graph)[..], [Banner::Message(m)] if m == invite));
    }
}
