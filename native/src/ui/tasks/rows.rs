//! Dessin du panneau : barre d'outils, runs, graphes et tâches.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, WeakEntity, Window, div,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_component::spinner::Spinner;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Disableable, Icon, Selectable, Sizable, h_flex, v_flex};
use ideuh_core::integration::RunInfo;
use ideuh_core::orchestrator::{GraphStatus, GraphSummary};
use ideuh_core::settings::ReviewMode;
use ideuh_core::tasks::TaskInfo;

use super::state::{Badge, Lists, cost, counts};
use super::{Section, TasksView};
use crate::ui::commands::Orchestrate;
use crate::ui::graph::{tab_icon, tone_color, translate_wait};
use crate::ui::i18n::{lang, t, t_count, t_with};
use crate::ui::icons::IconName;
use crate::ui::run;

fn number(count: usize) -> i64 {
    i64::try_from(count).unwrap_or(i64::MAX)
}

impl TasksView {
    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let locked = self.read_only(cx) || self.project(cx).is_none();
        h_flex()
            .flex_wrap()
            .gap_1()
            .px_2()
            .py_1()
            .child(
                Button::new("nouvelle-tache")
                    .small()
                    .icon(IconName::Plus)
                    .label(t("tasks.new"))
                    .selected(self.form.is_some())
                    .disabled(locked)
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_form(window, cx))),
            )
            .child(
                Button::new("orchestrer")
                    .small()
                    .icon(IconName::Sparkles)
                    .label(t("orchestrator.open"))
                    .disabled(self.project(cx).is_none())
                    .loading(self.center.read(cx).planner().read(cx).busy())
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(Orchestrate), cx)),
            )
            .child(
                Button::new("graphe-vide")
                    .small()
                    .ghost()
                    .icon(IconName::Workflow)
                    .label(t("orchestrator.empty"))
                    .tooltip(t("orchestrator.emptyHint"))
                    .disabled(locked)
                    .on_click(cx.listener(|this, _, window, cx| this.new_graph(window, cx))),
            )
    }

    /// Titre d'une section repliable, et ce qu'il faut savoir quand elle est repliée.
    fn heading(
        &self,
        id: &'static str,
        section: Section,
        title: SharedString,
        folded: Option<SharedString>,
        extra: Option<SharedString>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let open = self.is_open(section);
        let theme = cx.theme();
        let hover = theme.muted;
        h_flex()
            .id(id)
            .gap_1()
            .px_2()
            .py_1()
            .text_xs()
            .text_color(theme.muted_foreground)
            .cursor_pointer()
            .hover(move |row| row.bg(hover))
            .child(Icon::new(if open {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            }))
            .child(title)
            .children(folded.filter(|_| !open))
            .child(div().flex_1())
            .children(extra)
            .on_click(cx.listener(move |this, _, _, cx| this.toggle(section, cx)))
    }

    /// Run ouvert d'un dépôt : branche, avancement de la file, relecture et fusion.
    fn run_bar(&self, run: &RunInfo, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let read_only = self.read_only(cx);
        let [integrated, queued, problems] = counts(run);
        let theme = cx.theme();
        let mut title = t_with(
            "tasks.run.bar",
            &[("branch", &run.branch), ("target", &run.target)],
        );
        if !run.repo.is_empty() {
            title = format!("{} : {title}", run.repo).into();
        }
        let summary = t_with(
            "tasks.run.counts",
            &[
                ("integrated", &integrated.to_string()),
                ("queued", &queued.to_string()),
                ("problems", &problems.to_string()),
            ],
        );
        let id = |name: &str| SharedString::from(format!("{name}-{}", run.repo));
        let repo = run.repo.clone();
        v_flex()
            .gap_1()
            .p_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap_2()
                    .when(run.processing, |row| row.child(Spinner::new().xsmall()))
                    .child(div().min_w_0().truncate().child(title)),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(summary),
            )
            .child(
                h_flex()
                    .gap_1()
                    .when(run.processing, |row| {
                        row.child(
                            Button::new(id("arreter"))
                                .xsmall()
                                .outline()
                                .icon(IconName::Pause)
                                .label(t("tasks.run.stop"))
                                .disabled(read_only)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.drive_run(false, window, cx);
                                })),
                        )
                    })
                    .when(!run.processing && queued > 0, |row| {
                        row.child(
                            Button::new(id("reprendre"))
                                .xsmall()
                                .outline()
                                .icon(IconName::Play)
                                .label(t("tasks.run.resume"))
                                .disabled(read_only)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.drive_run(true, window, cx);
                                })),
                        )
                    })
                    .child(
                        Button::new(id("relire"))
                            .xsmall()
                            .primary()
                            .icon(IconName::GitMerge)
                            .label(t("tasks.run.review"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                run::review(&this.workspace, repo.clone(), window, cx);
                            })),
                    ),
            )
    }

    fn graph_row(
        &self,
        graph: &GraphSummary,
        costs: bool,
        active: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let id = graph.id;
        let section = Section::Graph(id);
        let has_tasks = self.lists.tasks_of(id).next().is_some();
        let icon = match tab_icon(self.lists.graph_state(graph)) {
            Some((icon, tone, _)) => Icon::new(icon).text_color(tone_color(tone, cx)),
            None => Icon::new(IconName::Workflow).text_color(theme.muted_foreground),
        };
        let mut facts = format!(
            "#{id} · {} · {}/{}",
            t(&format!("orchestrator.status.{}", graph.status.as_str())),
            graph.merged,
            graph.nodes
        );
        if costs && graph.cost_usd > 0. {
            facts = format!("{facts} · {}", cost(graph.cost_usd, lang()));
        }
        #[allow(clippy::cast_precision_loss)]
        let done = graph.merged as f32 / graph.nodes.max(1) as f32;
        let title = SharedString::from(graph.title.clone());
        let hover = theme.muted;
        let unfold = if self.is_open(section) {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        };
        let (view, read_only) = (cx.weak_entity(), self.read_only(cx));
        let running = graph.status == GraphStatus::Running;
        h_flex()
            .id(SharedString::from(format!("graphe-{id}")))
            .gap_2()
            .px_2()
            .py_1()
            .cursor_pointer()
            .when(active, |row| row.bg(theme.accent))
            .hover(move |row| row.bg(hover))
            .child(
                Button::new(SharedString::from(format!("deplier-{id}")))
                    .ghost()
                    .xsmall()
                    .icon(unfold)
                    .disabled(!has_tasks)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle(section, cx);
                    })),
            )
            .child(icon.small())
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().child(title))
                    .child(
                        div()
                            .text_xs()
                            .truncate()
                            .text_color(theme.muted_foreground)
                            .child(facts),
                    )
                    // Avancement : part des nœuds intégrés.
                    .child(
                        div().mt_1().h_0p5().w_full().bg(theme.border).child(
                            div()
                                .h_full()
                                .w(gpui::relative(done.min(1.)))
                                .bg(tone_color(crate::ui::graph::Tone::Ok, cx)),
                        ),
                    ),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.open_graph(id, cx)))
            .context_menu(move |menu, _, _| graph_menu(menu, &view, id, running, read_only))
            .into_any_element()
    }

    /// La relecture est proposée ; le seul réglage lu, une fois pour toute la liste.
    fn review_offered(&self, cx: &Context<Self>) -> bool {
        let core = self.workspace.read(cx).core();
        core.settings.get().tasks.review != ReviewMode::Off
    }

    fn task_row(
        &self,
        task: &TaskInfo,
        nested: bool,
        review: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let busy = self.busy.contains(&task.id);
        let badges = self.lists.badges(task).into_iter().map(|(badge, tone)| {
            let text = match badge {
                // Vérification annoncée, pas encore commencée.
                Badge::Gate(gate) if gate == "…" => t("tasks.verify.waiting"),
                Badge::Gate(gate) => translate_wait(&gate.into()),
                Badge::Key(key) => t(key),
                Badge::Points(count) => {
                    t_with("tasks.review.points", &[("count", &count.to_string())])
                }
            };
            div()
                .flex_none()
                .max_w_32()
                .truncate()
                .text_xs()
                .text_color(tone_color(tone, cx))
                .child(text)
        });
        let mut facts = vec![task.branch.clone()];
        if !task.repo.is_empty() {
            facts.insert(0, task.repo.clone());
        }
        if task.ahead > 0 {
            facts.push(t_count("tasks.card.commits", number(task.ahead), &[]).to_string());
        }
        if task.uncommitted > 0 {
            let count = number(task.uncommitted);
            facts.push(t_count("tasks.card.uncommitted", count, &[]).to_string());
        }
        let hint = SharedString::from(task.prompt.clone());
        let hover = theme.muted;
        let group = SharedString::from(format!("tache-{}", task.id));
        let (id, session) = (task.id.clone(), task.id.clone());
        let menu = TaskMenu {
            view: cx.weak_entity(),
            id: task.id.clone(),
            branch: task.branch.clone(),
            prompt: task.prompt.clone(),
            locked: self.read_only(cx) || busy,
            free: task.exists && !Lists::is_busy(task),
            review,
            enqueue: self.lists.can_enqueue(task),
            dequeue: self.lists.can_dequeue(task),
        };
        h_flex()
            .id(group.clone())
            .group(group.clone())
            .gap_2()
            .px_2()
            .py_1()
            .when(nested, |row| row.pl_10())
            .hover(move |row| row.bg(hover))
            .child(if busy {
                Spinner::new().xsmall().into_any_element()
            } else {
                Icon::new(IconName::GitBranch)
                    .xsmall()
                    .text_color(theme.muted_foreground)
                    .into_any_element()
            })
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(SharedString::from(task.title.clone())),
                            )
                            .children(badges),
                    )
                    .child(
                        div()
                            .text_xs()
                            .truncate()
                            .text_color(theme.muted_foreground)
                            .child(facts.join(" · ")),
                    ),
            )
            .child(
                Button::new(SharedString::from(format!("session-{id}")))
                    .ghost()
                    .xsmall()
                    .icon(IconName::SquareTerminal)
                    .tooltip(t("tasks.actions.session"))
                    .disabled(!task.exists || busy)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_session(&session, window, cx);
                    })),
            )
            .when(!hint.is_empty(), |row| {
                row.tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
            })
            .context_menu(move |popup, _, _| menu.build(popup))
            .into_any_element()
    }

    fn graphs(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let graphs: Vec<&GraphSummary> = self.lists.shown_graphs().collect();
        if graphs.is_empty() {
            return Vec::new();
        }
        let costs = {
            let core = self.workspace.read(cx).core();
            core.settings.get().appearance.show_costs
        };
        let running = graphs
            .iter()
            .filter(|g| g.status == GraphStatus::Running)
            .count();
        let total = self.lists.total_cost();
        let total = (costs && total > 0.)
            .then(|| t_with("orchestrator.list.total", &[("cost", &cost(total, lang()))]));
        let active = self.center.read(cx).active().map(|v| v.read(cx).id());
        let mut out = vec![
            self.heading(
                "section-graphes",
                Section::Graphs,
                t_count("orchestrator.list.title", number(graphs.len()), &[]),
                (running > 0).then(|| t_count("orchestrator.list.running", number(running), &[])),
                total,
                cx,
            )
            .into_any_element(),
        ];
        if self.is_open(Section::Graphs) {
            let review = self.review_offered(cx);
            for graph in graphs {
                out.push(self.graph_row(graph, costs, active == Some(graph.id), cx));
                if self.is_open(Section::Graph(graph.id)) {
                    let tasks = self.lists.tasks_of(graph.id);
                    out.extend(tasks.map(|task| self.task_row(task, true, review, cx)));
                }
            }
        }
        out
    }

    fn tasks(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let tasks: Vec<&TaskInfo> = self.lists.own_tasks().collect();
        if tasks.is_empty() {
            return Vec::new();
        }
        let waiting = tasks.iter().filter(|t| t.needs_human).count();
        let count = |key: &str, count: usize| t_with(key, &[("count", &count.to_string())]);
        let mut out = vec![
            self.heading(
                "section-taches",
                Section::Tasks,
                count("tasks.list.title", tasks.len()),
                (waiting > 0).then(|| count("tasks.list.waiting", waiting)),
                None,
                cx,
            )
            .into_any_element(),
        ];
        if self.is_open(Section::Tasks) {
            let review = self.review_offered(cx);
            out.extend(
                tasks
                    .iter()
                    .map(|task| self.task_row(task, false, review, cx)),
            );
        }
        out
    }
}

fn graph_menu(
    menu: PopupMenu,
    view: &WeakEntity<TasksView>,
    id: i64,
    running: bool,
    read_only: bool,
) -> PopupMenu {
    let open = view.clone();
    let delete = |label: &str, cleanup: bool| {
        let view = view.clone();
        PopupMenuItem::new(t(label))
            .danger()
            .disabled(running || read_only)
            .on_click(move |_, window, cx| {
                let _ = view.update(cx, |this, cx| this.delete_graph(id, cleanup, window, cx));
            })
    };
    menu.item(
        PopupMenuItem::new(t("common.actions.open")).on_click(move |_, _, cx| {
            let _ = open.update(cx, |this, cx| this.open_graph(id, cx));
        }),
    )
    .separator()
    .item(delete("common.actions.delete", false))
    .item(delete("orchestrator.deleteCleanup", true))
}

/// Ce que le menu d'une tâche propose, décidé au dessin de sa ligne.
struct TaskMenu {
    view: WeakEntity<TasksView>,
    id: String,
    branch: String,
    prompt: String,
    /// Lecture seule, ou action déjà en cours.
    locked: bool,
    /// Le worktree existe et aucun graphe n'y travaille.
    free: bool,
    review: bool,
    enqueue: bool,
    dequeue: bool,
}

impl TaskMenu {
    fn build(&self, menu: PopupMenu) -> PopupMenu {
        type Act = fn(&mut TasksView, &str, &mut Window, &mut Context<TasksView>);
        let item = |label: &str, act: Act| {
            let (view, id) = (self.view.clone(), self.id.clone());
            PopupMenuItem::new(t(label)).on_click(move |_, window, cx| {
                let _ = view.update(cx, |this, cx| act(this, &id, window, cx));
            })
        };
        let copy = |label: &str, text: &str| {
            let (view, text) = (self.view.clone(), text.to_string());
            PopupMenuItem::new(t(label)).on_click(move |_, _, cx| {
                let _ = view.update(cx, |this, cx| this.copy(text.clone(), cx));
            })
        };
        let off = self.locked || !self.free;
        let queue = if self.dequeue {
            item("tasks.actions.dequeue", |this, id, window, cx| {
                this.queue(id, false, window, cx);
            })
            .disabled(self.locked)
        } else {
            item("tasks.actions.enqueue", |this, id, window, cx| {
                this.queue(id, true, window, cx);
            })
            .disabled(self.locked || !self.enqueue)
        };
        menu.item(item("tasks.actions.session", TasksView::open_session).disabled(!self.free))
            .separator()
            .item(item("tasks.actions.verify", TasksView::verify).disabled(off))
            .item(
                item("tasks.actions.review", TasksView::review_task).disabled(off || !self.review),
            )
            .item(queue)
            .item(
                item("tasks.actions.merge", TasksView::merge_task)
                    .disabled(self.locked || !self.enqueue),
            )
            .separator()
            .item(copy("tasks.actions.copyBranch", &self.branch))
            .item(copy("tasks.actions.copyPrompt", &self.prompt).disabled(self.prompt.is_empty()))
            .separator()
            .item(
                item("tasks.actions.remove", TasksView::remove_task)
                    .danger()
                    .disabled(self.locked),
            )
    }
}

impl Render for TasksView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let runs: Vec<AnyElement> = self
            .lists
            .runs
            .iter()
            .map(|run| self.run_bar(run, cx).into_any_element())
            .collect();
        let rows: Vec<AnyElement> = self.graphs(cx).into_iter().chain(self.tasks(cx)).collect();
        let empty = self.loaded && self.error.is_none() && rows.is_empty();
        v_flex()
            .id("panneau-taches")
            .track_focus(&self.focus)
            .size_full()
            .text_sm()
            .child(self.toolbar(cx))
            .children(self.form.clone())
            .children(
                self.error
                    .clone()
                    .map(|error| div().px_2().text_color(cx.theme().danger).child(error)),
            )
            .children(runs)
            .child(
                v_flex()
                    .id("liste-taches")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(rows)
                    .when(empty, |list| {
                        list.child(div().p_3().text_color(muted).child(t("tasks.empty")))
                    })
                    .when(!self.loaded, |list| {
                        list.child(
                            h_flex()
                                .gap_2()
                                .p_2()
                                .text_color(muted)
                                .child(Spinner::new().small())
                                .child(t("editor.loading")),
                        )
                    }),
            )
    }
}
