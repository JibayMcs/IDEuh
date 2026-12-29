//! Statistiques d'un graphe : temps d'exécution, coût, jetons, puis le détail par nœud.
//!
//! Relues à chaque changement du graphe et toutes les 10 s pendant l'exécution ; entre deux
//! lectures, les durées avancent à la seconde quand le détail est déplié. Un graphe qui n'est pas à
//! l'écran ne lit rien.

use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Task, div, px,
};
use gpui_component::button::Button;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Disableable, Icon, Sizable, h_flex, v_flex};
use ideuh_core::context::short_tokens;
use ideuh_core::core::executor;
use ideuh_core::orchestrator::GraphStatus;
use ideuh_core::turns::{GraphStats, stats_of};

use super::state::Board;
use super::{GraphView, flatten};
use crate::ui::i18n::{lang, t, t_count, t_with};
use crate::ui::icons::IconName;
use crate::ui::tasks::state::cost;

/// Entre deux lectures pendant l'exécution.
const REFRESH: Duration = Duration::from_secs(10);
/// Avance des durées affichées.
const TICK: Duration = Duration::from_secs(1);

#[derive(Default)]
pub struct Stats {
    data: Option<GraphStats>,
    /// Échec de la dernière lecture.
    error: Option<SharedString>,
    /// Le graphe a changé depuis la dernière lecture.
    pub stale: bool,
    /// Début de la dernière lecture, réussie ou non.
    read_at: Option<Instant>,
    reading: bool,
    open: bool,
    /// Prochain dessin pendant l'exécution.
    ticker: Option<Task<()>>,
}

/// Durée lisible : « 12 s », « 4 min 11 s », « 1 h 05 min ».
fn duration(secs: i64) -> String {
    let secs = secs.max(0);
    let (hours, minutes) = (secs / 3600, secs / 60 % 60);
    match (hours, minutes) {
        (0, 0) => format!("{secs} s"),
        (0, _) => format!("{minutes} min {:02} s", secs % 60),
        _ => format!("{hours} h {minutes:02} min"),
    }
}

fn tokens(input: i64, output: i64) -> String {
    let short = |count| short_tokens(count, lang());
    format!("{} / {}", short(input), short(output))
}

impl GraphView {
    /// À chaque dessin : relit ce qui est périmé et prépare le dessin suivant d'un graphe en cours.
    pub(super) fn follow_stats(&mut self, cx: &mut Context<Self>) {
        let Some(board) = &self.board else { return };
        let running = board.graph().status == GraphStatus::Running;
        let stats = &self.stats;
        let old = stats.read_at.is_none_or(|at| at.elapsed() >= REFRESH);
        if !stats.reading && (stats.stale || (running && old)) {
            self.read_stats(cx);
        }
        if running && self.stats.ticker.is_none() {
            let wait = if self.stats.open { TICK } else { REFRESH };
            self.stats.ticker = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |this, cx| {
                    this.stats.ticker = None;
                    cx.notify();
                });
            }));
        }
    }

    fn read_stats(&mut self, cx: &mut Context<Self>) {
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        self.stats.reading = true;
        self.stats.stale = false;
        self.stats.read_at = Some(Instant::now());
        let id = self.id;
        let reading = executor::spawn(async move { stats_of(&core, &root, id).await });
        cx.spawn(async move |this, cx| {
            let result = flatten(reading.await);
            let _ = this.update(cx, |this, cx| {
                this.stats.reading = false;
                match result {
                    Ok(data) => {
                        this.stats.data = Some(data);
                        this.stats.error = None;
                    }
                    Err(error) => this.stats.error = Some(error.into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    #[cfg(all(test, unix))]
    pub fn stats_for_test(&self) -> Option<&GraphStats> {
        self.stats.data.as_ref()
    }

    #[cfg(all(test, unix))]
    pub fn toggle_stats_for_test(&mut self, cx: &mut Context<Self>) {
        self.toggle_stats(cx);
    }

    fn toggle_stats(&mut self, cx: &mut Context<Self>) {
        self.stats.open = !self.stats.open;
        // Au bon rythme dès maintenant.
        self.stats.ticker = None;
        cx.notify();
    }

    /// Les statistiques, précédées de l'échec de leur dernière lecture ; rien tant que rien n'est
    /// lu.
    pub(super) fn stats_rows(&self, board: &Board, cx: &mut Context<Self>) -> Option<AnyElement> {
        let summary = self.stats_summary(board, cx);
        let Some(error) = &self.stats.error else {
            return summary;
        };
        let failed = h_flex()
            .gap_2()
            .text_xs()
            .child(
                Icon::new(IconName::TriangleAlert)
                    .small()
                    .text_color(cx.theme().warning),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(t_with("native.graph.statsFailed", &[("reason", error)])),
            )
            .child(
                Button::new("relire-statistiques")
                    .xsmall()
                    .label(t("common.actions.retry"))
                    .loading(self.stats.reading)
                    .disabled(self.stats.reading)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.read_stats(cx);
                        cx.notify();
                    })),
            );
        let rows = v_flex().gap_1().child(failed).children(summary);
        Some(rows.into_any_element())
    }

    /// Ligne de résumé et, dépliée, le détail.
    fn stats_summary(&self, board: &Board, cx: &mut Context<Self>) -> Option<AnyElement> {
        let stats = self.stats.data.as_ref()?;
        let open = self.stats.open;
        let costs = {
            let core = self.workspace.read(cx).core();
            core.settings.get().appearance.show_costs
        };
        // Temps passé depuis le calcul, pour un graphe en cours.
        let elapsed = if board.graph().status == GraphStatus::Running {
            (chrono::Utc::now().timestamp() - stats.at).max(0)
        } else {
            0
        };
        let theme = cx.theme();
        let mut summary = format!(
            "{} · {}",
            t("orchestrator.stats.title"),
            duration(stats.running_secs + elapsed)
        );
        if costs {
            summary = format!("{summary} · {}", cost(stats.cost_usd, lang()));
        }
        let heading = h_flex()
            .id("statistiques")
            .gap_1()
            .cursor_pointer()
            .child(
                Icon::new(if open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .xsmall(),
            )
            .child(summary)
            .on_click(cx.listener(|this, _, _, cx| this.toggle_stats(cx)));
        let body = v_flex()
            .gap_1()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(heading);
        if !open {
            return Some(body.into_any_element());
        }
        if stats.calls == 0 {
            let none = div().pl_4().child(t("orchestrator.stats.none"));
            return Some(body.child(none).into_any_element());
        }
        Some(
            body.child(totals(stats, elapsed, costs))
                .when(!stats.nodes.is_empty(), |body| {
                    body.child(nodes(stats, board, elapsed, costs))
                })
                .into_any_element(),
        )
    }
}

/// Totaux du graphe, part du Planner comprise.
fn totals(stats: &GraphStats, elapsed: i64, costs: bool) -> impl IntoElement + use<> {
    let running = duration(stats.running_secs + elapsed);
    h_flex()
        .flex_wrap()
        .gap_x_4()
        .pl_4()
        .child(format!("{} {running}", t("orchestrator.stats.running")))
        .when(costs, |row| {
            let mut text = format!(
                "{} {}",
                t("orchestrator.stats.cost"),
                cost(stats.cost_usd, lang())
            );
            if stats.planner_cost_usd > 0. {
                let planner = cost(stats.planner_cost_usd, lang());
                let share = t_with("orchestrator.stats.planner", &[("cost", &planner)]);
                text = format!("{text} ({share})");
            }
            let hint = t("orchestrator.stats.costHint");
            row.child(
                div()
                    .id("cout-graphe")
                    .child(text)
                    .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx)),
            )
        })
        .child(t_count("orchestrator.stats.calls", stats.calls, &[]))
        .when(costs, |row| {
            let used = tokens(stats.input_tokens, stats.output_tokens);
            row.child(format!("{} {used}", t("orchestrator.stats.tokens")))
        })
}

/// Une ligne par nœud qui a travaillé.
fn nodes(stats: &GraphStats, board: &Board, elapsed: i64, costs: bool) -> impl IntoElement + use<> {
    let row = |[title, time, calls, cost, tokens]: [SharedString; 5]| {
        h_flex()
            .gap_2()
            .child(div().flex_1().min_w_0().truncate().child(title))
            .child(div().w(px(90.)).child(time))
            .child(div().w(px(170.)).truncate().child(calls))
            .when(costs, |row| {
                row.child(div().w(px(70.)).child(cost))
                    .child(div().w(px(170.)).truncate().child(tokens))
            })
    };
    let head = row([
        t("orchestrator.stats.node"),
        t("orchestrator.stats.time"),
        SharedString::default(),
        t("orchestrator.stats.cost"),
        t("orchestrator.stats.tokens"),
    ]);
    let lines = stats.nodes.iter().map(|line| {
        let node = board.node(&line.node_id);
        let title = node.map_or(&line.node_id, |node| &node.title).clone();
        let active = node.is_some_and(|node| node.state.is_active());
        let secs = line.active_secs + if active { elapsed } else { 0 };
        let mut calls = t_count("orchestrator.stats.calls", line.calls, &[]).to_string();
        if line.interrupted > 0 {
            let stopped = t_count("orchestrator.stats.interrupted", line.interrupted, &[]);
            calls = format!("{calls} · {stopped}");
        }
        let spent = if line.cost_usd > 0. {
            cost(line.cost_usd, lang())
        } else {
            "-".into()
        };
        row([
            title.into(),
            duration(secs).into(),
            calls.into(),
            spent.into(),
            tokens(line.input_tokens, line.output_tokens).into(),
        ])
    });
    v_flex()
        .id("statistiques-noeuds")
        .pl_4()
        .max_h(px(180.))
        .overflow_y_scroll()
        .child(head.font_weight(gpui::FontWeight::SEMIBOLD))
        .children(lines)
}

#[cfg(test)]
mod tests {
    use super::duration;

    #[test]
    fn durations_are_readable() {
        let shown = [-3, 0, 12, 251, 3_900].map(duration);
        assert_eq!(shown, ["0 s", "0 s", "12 s", "4 min 11 s", "1 h 05 min"]);
    }
}
