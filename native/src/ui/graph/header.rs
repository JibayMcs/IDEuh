//! En-tête d'un graphe : titre, état, avancement, décisions en attente et action principale ; les
//! alertes au-dessus du canevas, et la barre d'édition. Les réglages de la barre sont dans
//! [`super::settings`], la durée et ses statistiques dans [`super::stats`].

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px, relative,
};
use gpui_component::button::{Button, ButtonCustomVariant, ButtonVariants};
use gpui_component::input::{Input, Textarea};
use gpui_component::spinner::Spinner;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Disableable, Icon, Selectable, Sizable, h_flex, v_flex};
use ideuh_core::graph_model::edit;
use ideuh_core::integration::RunStatus;
use ideuh_core::orchestrator::{Graph, GraphNode, GraphStatus, Landing, NodeKind};
use ideuh_core::tasks::Autonomy;

use super::paint::kind_icon;
use super::settings::{Width, Widths, layout};
use super::state::Board;
use super::sync::Action;
use super::{GraphView, kind_key};
use crate::theme::{self, color};
use crate::ui::i18n::{t, t_count, t_with};
use crate::ui::icons::IconName;
use crate::ui::node::actions::ActionNode;
use crate::ui::run;
use crate::ui::state_style::{self, Tone};
use crate::ui::style::{SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XS};

/// Types de nœuds, dans l'ordre de la barre d'ajout.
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
pub(in crate::ui) const AUTONOMIES: [Autonomy; 3] =
    [Autonomy::Auto, Autonomy::Edits, Autonomy::Bypass];

pub(in crate::ui) fn autonomy_key(autonomy: Autonomy) -> &'static str {
    match autonomy {
        Autonomy::Auto => "auto",
        Autonomy::Edits => "edits",
        Autonomy::Bypass => "bypass",
    }
}

/// Ce que dit le bandeau d'un graphe.
#[derive(Debug)]
enum Banner<'a> {
    Message(&'a str),
    Closed(&'a Landing),
}

/// Devenir du travail une fois le graphe terminé (fusionné, run abandonné), sinon le message du
/// graphe : un run clos n'invite plus à fusionner.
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

/// Action principale : celle que l'état du graphe permet vraiment.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Main {
    Run,
    Resume,
    /// Suspend : l'exécution se reprend. L'arrêt définitif est à part, dans le menu « ... ».
    Pause,
    /// Relire puis fusionner le run de ce dépôt.
    Review {
        repo: String,
        run: i64,
    },
}

fn main_actions(graph: &Graph) -> Vec<Main> {
    match graph.status {
        GraphStatus::Draft => vec![Main::Run],
        GraphStatus::Paused => vec![Main::Resume],
        GraphStatus::Running => vec![Main::Pause],
        GraphStatus::Done => {
            let open = graph.landings.iter();
            let open = open.filter(|landing| landing.status == RunStatus::Open);
            open.map(|landing| Main::Review {
                repo: landing.repo.clone(),
                run: landing.run,
            })
            .collect()
        }
        GraphStatus::Cancelled | GraphStatus::Deleted => Vec::new(),
    }
}

/// Nœuds qui attendent une décision, dans l'ordre du graphe. Annulé, il n'y a plus rien à décider.
pub(super) fn waiting(board: &Board) -> Vec<&GraphNode> {
    let graph = board.graph();
    if matches!(graph.status, GraphStatus::Cancelled | GraphStatus::Deleted) {
        return Vec::new();
    }
    let nodes = graph.nodes.iter();
    nodes
        .filter(|node| ActionNode::of(node).waiting() && board.known(&node.id))
        .collect()
}

/// Part du travail intégré, de 0 à 1.
#[allow(clippy::cast_precision_loss)]
fn ratio(merged: usize, total: usize) -> f32 {
    if total == 0 {
        0.
    } else {
        merged as f32 / total as f32
    }
}

pub(super) fn count_of(count: usize) -> i64 {
    i64::try_from(count).unwrap_or(i64::MAX)
}

impl GraphView {
    /// Titre, état et action principale, puis avancement, durée et réglages.
    pub(super) fn header(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let board = self.board.as_ref()?;
        Some(
            v_flex()
                .debug_selector(|| "barre-graphe".into())
                .flex_none()
                .gap(SPACE_SM)
                .px(SPACE_LG)
                .py(SPACE_MD)
                .border_b_1()
                .border_color(cx.theme().border)
                .child(self.title_row(board, cx))
                .child(self.progress_row(board, window, cx))
                .children(self.revision_rows(board, cx))
                .when(board.editing(), |header| {
                    header
                        .child(Textarea::new(&self.objective).small().h(px(72.)))
                        .child(self.read_only_row(board, cx))
                        .child(self.edit_row(board, cx))
                })
                .into_any_element(),
        )
    }

    /// Ce qui demande l'attention sur ce graphe, juste au-dessus du canevas.
    pub(super) fn alerts(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let notices = self.notices(self.board.as_ref()?, cx);
        let theme = cx.theme();
        (!notices.is_empty()).then(|| {
            v_flex()
                .flex_none()
                .gap(SPACE_XS)
                .px(SPACE_LG)
                .py(SPACE_SM)
                .bg(theme.muted)
                .border_b_1()
                .border_color(theme.border)
                .children(notices)
                .into_any_element()
        })
    }

    // -----------------------------------------------------------------------
    // Titre et actions
    // -----------------------------------------------------------------------

    fn title_row(&self, board: &Board, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let graph = board.graph();
        let title = if board.editing() {
            div()
                .flex_1()
                .min_w_0()
                .max_w(px(360.))
                .child(Input::new(&self.title).small())
                .into_any_element()
        } else {
            let title = SharedString::from(graph.title.clone());
            let objective = !graph.objective.trim().is_empty();
            let whole: SharedString = if objective {
                format!("{title}\n{}", t("native.graph.objectiveHint")).into()
            } else {
                title.clone()
            };
            div()
                .id("titre-graphe")
                .min_w_0()
                .truncate()
                .text_lg()
                .text_color(cx.theme().foreground)
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(title)
                .tooltip(move |window, cx| Tooltip::new(whole.clone()).build(window, cx))
                .when(objective, |title| {
                    title
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.show_objective(window, cx);
                        }))
                })
                .into_any_element()
        };
        let state = state_style::graph(graph.status);
        let badge = h_flex()
            .flex_none()
            .gap(SPACE_XS)
            .px(SPACE_SM)
            .py(px(2.))
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(cx.theme().border)
            .text_xs()
            .child(state.mark(gpui_component::Size::XSmall, cx))
            .child(state.label());
        h_flex()
            // La hauteur d'un bouton, même sans aucune action.
            .min_h_8()
            .gap(SPACE_MD)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(SPACE_SM)
                    .child(title)
                    .child(badge)
                    .child(self.id_button(cx)),
            )
            .child(self.actions(board, cx))
    }

    fn actions(&self, board: &Board, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (read_only, acting) = (board.read_only(), self.sync.acting());
        let invalid = !board.errors().is_empty();
        let editing = board.editing();
        h_flex()
            .flex_none()
            .gap(SPACE_SM)
            .when(acting, |bar| bar.child(Spinner::new().small()))
            .children(self.decision_button(board, cx).map(|button| {
                let place = div().debug_selector(|| "decision-graphe".into());
                place.child(button)
            }))
            .when(board.can_edit(), |bar| {
                bar.child(
                    Button::new("modifier")
                        .outline()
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
            .children(main_actions(board.graph()).into_iter().map(|action| {
                let run = |id, label, hint| {
                    Button::new(id)
                        .primary()
                        .icon(IconName::Play)
                        .label(t(label))
                        .tooltip(t(if invalid {
                            "orchestrator.invalid"
                        } else {
                            hint
                        }))
                        .disabled(invalid || read_only || acting)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.commit_names(cx);
                            this.commit_read_only(cx);
                            this.act(Action::Run, cx);
                        }))
                };
                match action {
                    Main::Run => run("executer", "orchestrator.runShort", "orchestrator.run"),
                    Main::Resume => run("reprendre", "orchestrator.resume", "orchestrator.run"),
                    Main::Pause => Button::new("pause")
                        .outline()
                        .icon(IconName::Pause)
                        .label(t("native.graph.pause"))
                        .tooltip(t("orchestrator.pause"))
                        .disabled(read_only || acting)
                        .on_click(cx.listener(|this, _, _, cx| this.act(Action::Pause, cx))),
                    Main::Review { repo, run } => {
                        let label = t("tasks.run.review");
                        // Projet à plusieurs dépôts : un run par dépôt.
                        let label = if repo.is_empty() {
                            label
                        } else {
                            format!("{label} ({repo})").into()
                        };
                        Button::new(SharedString::from(format!("relire-{run}-{repo}")))
                            .primary()
                            .icon(IconName::GitMerge)
                            .label(label)
                            .disabled(read_only)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                run::review(&this.workspace, repo.clone(), window, cx);
                            }))
                    }
                }
            }))
    }

    /// Avancement et durée à gauche, réglages à droite : une seule ligne, à toute largeur.
    fn progress_row(
        &self,
        board: &Board,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let progress = board.progress();
        let (merged, total) = (progress.merged.to_string(), progress.total.to_string());
        let merged = t_with(
            "native.graph.merged",
            &[("merged", &merged), ("total", &total)],
        );
        let active = match progress.active {
            0 => t("native.graph.noActive"),
            count => t_count("native.graph.active", count_of(count), &[]),
        };

        // Largeurs estimées, comme dans la barre d'état : caractère moyen, marges d'un bouton.
        let rem = window.rem_size().as_f32();
        #[allow(clippy::cast_precision_loss)]
        let text = |text: &str| text.chars().count() as f32 * rem * 0.875 * 0.55;
        let square = rem * 1.5;
        let labelled = |label: &str| rem * 2.2 + text(label);
        let gap = SPACE_SM.as_f32();
        let separated = 2. * gap + 1.;
        let time = self.duration_texts(board, cx);
        let mut left = text(&merged) + text(&active) + separated;
        if let Some((time, _)) = &time {
            left += labelled(time) + separated;
        }
        let spent = time.as_ref().and_then(|(_, cost)| cost.as_deref());
        let controls = self.controls(board, cx);
        let widths: Vec<Width> = controls
            .iter()
            .map(|control| Width {
                full: labelled(&control.label()),
                icon: square,
                keep: control.keep,
            })
            .collect();
        // Celle du canevas au dernier dessin ; avant le premier, celle de la fenêtre.
        let width = match self.area.size.width {
            width if width > px(0.) => width,
            _ => window.viewport_size().width,
        };
        let fit = layout(
            &Widths {
                room: width.as_f32() - 2. * SPACE_LG.as_f32(),
                left: left + SPACE_MD.as_f32(),
                bar: 88. + gap,
                cost: spent.map_or(0., |cost| text(cost) + text(" · ")),
                menu: square,
            },
            &widths,
        );

        let theme = cx.theme();
        let (muted, border) = (theme.muted_foreground, theme.border);
        let separator = || div().flex_none().w(px(1.)).h(px(14.)).bg(border);
        let bar = fit.bar.then(|| {
            div()
                .flex_none()
                .w(px(88.))
                .h(px(5.))
                .rounded_full()
                .overflow_hidden()
                .bg(border)
                .child(
                    div()
                        .h_full()
                        .w(relative(ratio(progress.merged, progress.total)))
                        .bg(Tone::Ok.color(cx)),
                )
        });
        let room = window.viewport_size().height - px(160.);
        let duration = time.map(|(time, cost)| {
            let text = match cost.filter(|_| fit.cost) {
                Some(cost) => format!("{time} · {cost}"),
                None => time,
            };
            self.duration_button(board, text, room, cx)
        });
        h_flex()
            // La hauteur d'un petit bouton, qu'il y en ait ou non.
            .h_6()
            .justify_between()
            .gap(SPACE_MD)
            .text_sm()
            .text_color(muted)
            .child(
                h_flex()
                    .min_w_0()
                    .overflow_hidden()
                    .gap(SPACE_SM)
                    .child(div().flex_none().child(merged))
                    .children(bar)
                    .child(separator())
                    .child(div().min_w_0().truncate().child(active))
                    .when_some(duration, |row, duration| {
                        row.child(separator())
                            .child(div().flex_none().child(duration))
                    }),
            )
            .child(self.settings_bar(board, controls, &fit.shapes, cx))
    }

    /// Décisions en attente : la seule mène à son nœud, plusieurs ouvrent leur liste.
    fn decision_button(&self, board: &Board, cx: &mut Context<Self>) -> Option<Button> {
        let waiting = waiting(board);
        let first = waiting.first()?.id.clone();
        let several = waiting.len() > 1;
        let label = t_count("native.graph.decision", count_of(waiting.len()), &[]);
        let roles = theme::roles(cx);
        let (text, fill) = (color(roles.attention), color(roles.attention_bg));
        let look = ButtonCustomVariant::new(cx)
            .color(text)
            .foreground(text)
            .hover(fill)
            .active(fill);
        Some(
            Button::new("decisions")
                .custom(look)
                .icon(IconName::CircleAlert)
                .label(label)
                .tooltip(t(if several {
                    "native.graph.decisionsHint"
                } else {
                    "native.graph.decisionHint"
                }))
                .selected(self.aside.is_open())
                .on_click(cx.listener(move |this, _, window, cx| {
                    if several {
                        this.toggle_aside(window, cx);
                    } else {
                        this.reveal(&first, cx);
                    }
                })),
        )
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
            let state = state_style::run(landing.status);
            let key = match landing.status {
                RunStatus::Merged => "orchestrator.landing.merged",
                _ => "orchestrator.landing.abandoned",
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
            out.push(line(state.icon, state.color(cx), text));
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
        let link = board.removable_link().is_some();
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
    use ideuh_core::orchestrator::{NodeState, Planned};

    use super::*;
    use crate::ui::graph::state_tests::planned;

    #[test]
    fn the_main_action_is_the_one_the_status_allows() {
        let base = tempfile::tempdir().unwrap();
        let mut graph = planned(base.path()).graph;
        let landing = |repo: &str, run, status| Landing {
            repo: repo.into(),
            run,
            status,
            target: "master".into(),
        };
        graph.landings = vec![
            landing("", 1, RunStatus::Merged),
            landing("api", 2, RunStatus::Open),
        ];
        for (status, expected) in [
            (GraphStatus::Draft, vec![Main::Run]),
            (GraphStatus::Running, vec![Main::Pause]),
            (GraphStatus::Paused, vec![Main::Resume]),
            (
                GraphStatus::Done,
                vec![Main::Review {
                    repo: "api".into(),
                    run: 2,
                }],
            ),
            (GraphStatus::Cancelled, vec![]),
        ] {
            graph.status = status;
            assert_eq!(main_actions(&graph), expected, "{status:?}");
        }
        // Terminé et déjà fusionné : plus rien à proposer.
        graph.status = GraphStatus::Done;
        graph.landings.pop();
        assert_eq!(main_actions(&graph), []);
    }

    #[test]
    fn decisions_are_the_nodes_that_wait_for_the_user() {
        let base = tempfile::tempdir().unwrap();
        let mut planned = planned(base.path());
        planned.graph.nodes[1].state = NodeState::Failed;
        planned.graph.nodes[3].state = NodeState::Blocked;
        let ids = |status| {
            let planned = Planned {
                graph: Graph {
                    status,
                    ..planned.graph.clone()
                },
                errors: Vec::new(),
                warnings: Vec::new(),
            };
            let board = Board::new(planned);
            let nodes = waiting(&board);
            nodes.iter().map(|n| n.id.clone()).collect::<Vec<_>>()
        };
        assert_eq!(ids(GraphStatus::Paused), ["b", "d"]);
        // Graphe annulé : rien à décider.
        assert!(ids(GraphStatus::Cancelled).is_empty());
    }

    #[test]
    fn the_add_bar_offers_the_security_review() {
        assert!(KINDS.contains(&NodeKind::Security));
    }

    #[test]
    fn progress_of_an_empty_graph_is_zero() {
        assert_eq!(ratio(0, 0), 0.);
        assert_eq!(ratio(2, 4), 0.5);
        assert_eq!(ratio(5, 5), 1.);
    }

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
