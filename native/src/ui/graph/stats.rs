//! Statistiques d'un graphe : temps d'exécution, coût, jetons, puis le détail par nœud.
//!
//! La durée est dans la barre dès que le graphe a été lancé ; un clic ouvre le détail. Relues à
//! chaque changement du graphe et toutes les 10 s pendant l'exécution ; entre deux lectures, les
//! durées avancent à la seconde. Un graphe qui n'est pas à l'écran ne lit rien, une application
//! sans le focus n'est pas redessinée pour elles.

use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder;
use gpui::{
    Anchor, App, Context, Hsla, InteractiveElement, IntoElement, ParentElement, Pixels,
    SharedString, StatefulInteractiveElement, Styled, Task, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::popover::Popover;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Disableable, Icon, Sizable, h_flex, v_flex};
use ideuh_core::context::short_tokens;
use ideuh_core::core::executor;
use ideuh_core::orchestrator::GraphStatus;
use ideuh_core::turns::{GraphStats, stats_of};

use super::state::Board;
use super::timer::clock;
use super::{GraphView, flatten};
use crate::ui::i18n::{lang, t, t_count, t_with};
use crate::ui::icons::IconName;
use crate::ui::motion;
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
    /// Le graphe était en cours à cette lecture : ses durées avancent depuis son calcul.
    read_running: bool,
    /// Le détail est affiché.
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

/// Temps passé depuis le calcul, à ajouter pour un graphe en cours.
fn since(running: bool, stats: &GraphStats, now: i64) -> i64 {
    if running { (now - stats.at).max(0) } else { 0 }
}

/// Durée montrée dans la barre : aucune pour un brouillon, « … » tant que rien n'est lu.
fn chip(
    status: GraphStatus,
    stats: Option<&GraphStats>,
    read_running: bool,
    now: i64,
) -> Option<String> {
    if matches!(status, GraphStatus::Draft | GraphStatus::Deleted) {
        return None;
    }
    let running = read_running && status == GraphStatus::Running;
    Some(stats.map_or_else(
        || "…".into(),
        |stats| clock(stats.running_secs + since(running, stats, now)),
    ))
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
        if running && !motion::quiet(cx) && self.stats.ticker.is_none() {
            self.stats.ticker = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(TICK).await;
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
        let running = self
            .board
            .as_ref()
            .is_some_and(|board| board.graph().status == GraphStatus::Running);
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
                        this.stats.read_running = running;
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
        self.stats.open = !self.stats.open;
        cx.notify();
    }

    fn show_costs(&self, cx: &App) -> bool {
        let core = self.workspace.read(cx).core();
        core.settings.get().appearance.show_costs
    }

    /// Durée et coût de la barre ; `None` pour un brouillon.
    pub(super) fn duration_texts(
        &self,
        board: &Board,
        cx: &App,
    ) -> Option<(String, Option<String>)> {
        let stats = self.stats.data.as_ref();
        let now = chrono::Utc::now().timestamp();
        let status = board.graph().status;
        let time = chip(status, stats, self.stats.read_running, now)?;
        let spent = stats
            .filter(|_| self.show_costs(cx))
            .map(|stats| cost(stats.cost_usd, lang()));
        Some((time, spent))
    }

    /// La durée dans la barre, et la popup des statistiques qu'elle ouvre.
    pub(super) fn duration_button(
        &self,
        board: &Board,
        text: String,
        room: Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let details = self.stats.open.then(|| self.details(board, room, cx));
        let view = cx.weak_entity();
        let icon = if self.stats.error.is_some() {
            IconName::TriangleAlert
        } else {
            IconName::Clock
        };
        Popover::new("statistiques-graphe")
            .anchor(Anchor::TopLeft)
            .open(self.stats.open)
            .on_open_change(move |open, _, cx| {
                let _ = view.update(cx, |this, cx| {
                    this.stats.open = *open;
                    cx.notify();
                });
            })
            .trigger(
                Button::new("duree-graphe")
                    .debug_selector(|| "duree-graphe".into())
                    .ghost()
                    .small()
                    .icon(icon)
                    .label(text)
                    .tooltip(t("native.graph.durationHint")),
            )
            .when_some(details, |popover, details| popover.child(details))
    }

    /// Totaux et nœuds, précédés de l'échec de la dernière lecture.
    fn details(
        &self,
        board: &Board,
        room: Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let costs = self.show_costs(cx);
        let muted = cx.theme().muted_foreground;
        let warning = cx.theme().warning;
        let failed = self.stats.error.as_ref().map(|error| {
            h_flex()
                .gap_2()
                .child(
                    Icon::new(IconName::TriangleAlert)
                        .small()
                        .text_color(warning),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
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
                )
        });
        let stats = self.stats.data.as_ref();
        let running = self.stats.read_running && board.graph().status == GraphStatus::Running;
        let elapsed = stats.map_or(0, |stats| {
            since(running, stats, chrono::Utc::now().timestamp())
        });
        let empty: Option<SharedString> = match stats {
            None => self.stats.error.is_none().then(|| "…".into()),
            Some(stats) => (stats.calls == 0).then(|| t("orchestrator.stats.none")),
        };
        v_flex()
            .id("statistiques")
            .debug_selector(|| "statistiques".into())
            .w(px(380.))
            .max_h(room.min(px(560.)))
            .overflow_y_scroll()
            .gap_3()
            .text_xs()
            .child(t("orchestrator.stats.title"))
            .children(failed)
            .children(stats.map(|stats| totals(stats, elapsed, costs)))
            .children(empty.map(|text| div().text_color(muted).child(text)))
            .children(
                stats
                    .filter(|stats| !stats.nodes.is_empty())
                    .map(|stats| nodes(stats, board, elapsed, costs, muted)),
            )
    }
}

/// Titre à gauche, valeur à droite, comme le détail des ressources de la machine.
fn line(left: impl IntoElement, right: impl IntoElement) -> gpui::Div {
    h_flex()
        .justify_between()
        .gap_3()
        .child(div().min_w_0().truncate().child(left))
        .child(div().flex_none().child(right))
}

/// Totaux du graphe, part du Planner comprise.
fn totals(stats: &GraphStats, elapsed: i64, costs: bool) -> gpui::Div {
    let running = duration(stats.running_secs + elapsed);
    v_flex()
        .gap_1()
        .child(line(t("orchestrator.stats.running"), running))
        .when(costs, |list| {
            let mut text = cost(stats.cost_usd, lang()).to_string();
            if stats.planner_cost_usd > 0. {
                let planner = cost(stats.planner_cost_usd, lang());
                let share = t_with("orchestrator.stats.planner", &[("cost", &planner)]);
                text = format!("{text} ({share})");
            }
            let hint = t("orchestrator.stats.costHint");
            list.child(
                line(t("orchestrator.stats.cost"), text)
                    .id("cout-graphe")
                    .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx)),
            )
        })
        .child(t_count("orchestrator.stats.calls", stats.calls, &[]))
        .when(costs, |list| {
            let used = tokens(stats.input_tokens, stats.output_tokens);
            list.child(line(t("orchestrator.stats.tokens"), used))
        })
}

/// Deux lignes par nœud qui a travaillé : son temps, puis ses appels, son coût et ses jetons.
fn nodes(stats: &GraphStats, board: &Board, elapsed: i64, costs: bool, muted: Hsla) -> gpui::Div {
    let lines = stats.nodes.iter().map(|used| {
        let node = board.node(&used.node_id);
        let title = node.map_or(&used.node_id, |node| &node.title).clone();
        let active = node.is_some_and(|node| node.state.is_active());
        let secs = used.active_secs + if active { elapsed } else { 0 };
        let mut detail = t_count("orchestrator.stats.calls", used.calls, &[]).to_string();
        if used.interrupted > 0 {
            let stopped = t_count("orchestrator.stats.interrupted", used.interrupted, &[]);
            detail = format!("{detail} · {stopped}");
        }
        if costs {
            if used.cost_usd > 0. {
                detail = format!("{detail} · {}", cost(used.cost_usd, lang()));
            }
            let spent = tokens(used.input_tokens, used.output_tokens);
            detail = format!("{detail} · {spent}");
        }
        v_flex()
            .child(line(title, duration(secs)))
            .child(div().text_color(muted).child(detail))
    });
    let head = line(t("orchestrator.stats.node"), t("orchestrator.stats.time"));
    v_flex()
        .gap_1()
        .child(head.font_weight(gpui::FontWeight::SEMIBOLD))
        .children(lines)
}

#[cfg(test)]
mod tests {
    use ideuh_core::orchestrator::GraphStatus;
    use ideuh_core::turns::GraphStats;

    use super::{chip, duration};

    #[test]
    fn the_bar_shows_the_time_once_launched() {
        let stats = GraphStats {
            at: 1000,
            running_secs: 250,
            ..Default::default()
        };
        let at = |status, running| chip(status, Some(&stats), running, 1010);
        assert_eq!(at(GraphStatus::Draft, false), None);
        assert_eq!(at(GraphStatus::Running, true).as_deref(), Some("4:20"));
        // Lue en pause, puis relancé : la pause ne compte pas.
        assert_eq!(at(GraphStatus::Running, false).as_deref(), Some("4:10"));
        for status in [GraphStatus::Paused, GraphStatus::Done] {
            assert_eq!(at(status, true).as_deref(), Some("4:10"), "{status:?}");
        }
        let unread = chip(GraphStatus::Done, None, false, 1010);
        assert_eq!(unread.as_deref(), Some("…"));
    }

    #[test]
    fn durations_are_readable() {
        let shown = [-3, 0, 12, 251, 3_900].map(duration);
        assert_eq!(shown, ["0 s", "0 s", "12 s", "4 min 11 s", "1 h 05 min"]);
    }
}
