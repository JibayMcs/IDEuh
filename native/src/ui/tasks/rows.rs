//! Dessin du panneau : barre d'outils, runs, graphes et tâches (les nœuds sont dans [`super::nodes`]).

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

use super::state::{Action, Badge, Detail, Shown, cost, counts};
use super::{Section, TasksView};
use crate::ui::commands::Orchestrate;
use crate::ui::graph::translate_wait;
use crate::ui::i18n::{lang, t, t_count, t_with};
use crate::ui::icons::IconName;
use crate::ui::motion;
use crate::ui::run;
use crate::ui::state_style::{self, TaskMark, Tone};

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
            .child(self.gates_button(cx))
    }

    /// Titre d'une section repliable, et ce qu'il faut savoir quand elle est repliée.
    pub(super) fn heading(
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
                                // La fusion porte sur le projet, pas sur la tâche suivie.
                                this.git.update(cx, |git, cx| git.focus_task(None, cx));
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
        let icon = match state_style::graph_tab(self.lists.graph_state(graph)) {
            Some(state) => state.mark(gpui_component::Size::Small, cx),
            None => motion::icon(
                IconName::Workflow,
                theme.muted_foreground,
                gpui_component::Size::Small,
            ),
        };
        let mut facts = format!(
            "#{id} · {} · {}/{}",
            state_style::graph(graph.status).label(),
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
            .child(icon)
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
                                .bg(Tone::Ok.color(cx)),
                        ),
                    ),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.open_graph(id, cx)))
            .context_menu(move |menu, _, _| graph_menu(menu, &view, id, running, read_only))
            .into_any_element()
    }

    /// La relecture est proposée ; le seul réglage lu, une fois pour toute la liste.
    pub(super) fn review_offered(&self, cx: &Context<Self>) -> bool {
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
        let busy = self.busy.contains(&task.id);
        let badges = self.badges(task, cx);
        let reason = self.lists.reason(task).map(|(text, tone)| {
            let text = translate_wait(&text.to_string().into());
            div()
                .text_xs()
                .line_clamp(3)
                .text_color(tone.color(cx))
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
        let hover = cx.theme().muted;
        let git = self.git.read(cx);
        let followed = git.focused().is_some_and(|tree| tree.task == task.id);
        let target = git.repos().iter().find(|repo| repo.id == task.repo);
        let target = target.and_then(|repo| repo.branch.clone());
        let unfold = match self.is_detailed(&task.id, Detail::Files) {
            true => IconName::ChevronDown,
            false => IconName::ChevronRight,
        };
        let group = SharedString::from(format!("tache-{}", task.id));
        let (id, session, files) = (task.id.clone(), task.id.clone(), task.id.clone());
        let menu = TaskMenu {
            view: cx.weak_entity(),
            id: task.id.clone(),
            branch: task.branch.clone(),
            prompt: task.prompt.clone(),
            cwd: task.cwd.clone(),
            target: target.unwrap_or_else(|| "HEAD".into()),
            locked: self.read_only(cx) || busy,
            exists: task.exists,
            followed,
            allowed: Action::ALL
                .into_iter()
                .filter(|action| self.lists.allows(task, *action))
                .filter(|action| review || *action != Action::Review)
                .collect(),
        };
        let details = self.details(task, cx);
        let row = h_flex()
            .id(group.clone())
            .group(group.clone())
            .gap_2()
            .px_2()
            .py_1()
            .when(nested, |row| row.pl_10())
            .when(followed, |row| row.bg(cx.theme().accent))
            .hover(move |row| row.bg(hover))
            .child(
                Button::new(SharedString::from(format!("fichiers-{id}")))
                    .ghost()
                    .xsmall()
                    .icon(unfold)
                    .tooltip(t("tasks.card.filesTitle"))
                    .disabled(!task.exists)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_detail(&files, Detail::Files, cx);
                    })),
            )
            .child(if busy {
                Spinner::new().xsmall().into_any_element()
            } else {
                Icon::new(IconName::GitBranch)
                    .xsmall()
                    .text_color(cx.theme().muted_foreground)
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
                            .text_color(cx.theme().muted_foreground)
                            .child(facts.join(" · ")),
                    )
                    .children(reason),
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
            .context_menu(move |popup, _, _| menu.build(popup));
        v_flex().child(row).children(details).into_any_element()
    }

    /// Pastilles d'une tâche ; celles d'une vérification ou d'une relecture ouvrent son détail.
    fn badges(&self, task: &TaskInfo, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let badge = |(rank, shown): (usize, Shown)| {
            let style = shown.style();
            let detail = shown.badge.detail();
            let hint = match (&shown.badge, detail) {
                (Badge::Mark(TaskMark::NeedsHuman), _) => Some("tasks.verify.needsHumanTitle"),
                (Badge::Gate(TaskMark::Verifying, _) | Badge::Mark(TaskMark::VerifyWaiting), _) => {
                    Some("tasks.verify.runningTitle")
                }
                (_, Some(Detail::Checks)) if shown.outdated => Some("tasks.verify.staleTitle"),
                (_, Some(Detail::Checks)) => Some("tasks.verify.detailsTitle"),
                (_, Some(Detail::Review)) if shown.outdated => Some("tasks.review.staleTitle"),
                (_, Some(Detail::Review)) => Some("tasks.review.detailsTitle"),
                _ => None,
            };
            let text = match shown.badge {
                // En échec, avec les réparations déjà tentées.
                Badge::Gate(TaskMark::VerifyFailed, gates) if task.attempts > 0 => {
                    let max = self.workspace.read(cx).core().settings.get();
                    let max = max.tasks.max_attempts;
                    format!("{gates} ({}/{max})", task.attempts).into()
                }
                Badge::Gate(_, gates) => gates.into(),
                Badge::Points(count) => {
                    t_with("tasks.review.points", &[("count", &count.to_string())])
                }
                Badge::Mark(_) | Badge::Item(_) => style.label(),
            };
            let id = task.id.clone();
            h_flex()
                .id(SharedString::from(format!("pastille-{id}-{rank}")))
                .flex_none()
                .max_w_32()
                .gap_1()
                .text_xs()
                .text_color(style.color(cx))
                .child(style.mark(gpui_component::Size::XSmall, cx))
                .child(div().min_w_0().truncate().child(text))
                .when_some(hint, |badge, hint| {
                    badge.tooltip(move |window, cx| Tooltip::new(t(hint)).build(window, cx))
                })
                .when_some(detail, |badge, detail| {
                    badge
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_detail(&id, detail, cx);
                        }))
                })
                .into_any_element()
        };
        let badges = self.lists.badges(task).into_iter().enumerate();
        badges.map(badge).collect()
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
    cwd: String,
    /// Branche où fusionner directement.
    target: String,
    /// Lecture seule, ou action déjà en cours.
    locked: bool,
    /// Le worktree existe.
    exists: bool,
    /// Les vues Git portent déjà sur elle.
    followed: bool,
    allowed: Vec<Action>,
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
        let act = |action: Action| {
            let (view, id) = (self.view.clone(), self.id.clone());
            let label = t_with(action.label(), &[("branch", &self.target)]);
            PopupMenuItem::new(label)
                .disabled(self.locked || !self.allowed.contains(&action))
                .on_click(move |_, window, cx| {
                    let _ = view.update(cx, |this, cx| this.act(&id, action, window, cx));
                })
        };
        // Suites qui n'ont de sens qu'après un échec, un conflit ou des points relevés.
        let next = |menu: PopupMenu, action: Action| match self.allowed.contains(&action) {
            true => menu.item(act(action)),
            false => menu,
        };
        let menu = menu
            .item(item("tasks.actions.session", TasksView::open_session).disabled(!self.exists))
            .item(item("tasks.actions.terminal", TasksView::open_terminal).disabled(!self.exists))
            .item(
                item("tasks.focus.follow", TasksView::follow)
                    .disabled(!self.exists || self.followed),
            )
            .separator()
            .item(act(Action::Verify));
        let menu = next(next(menu, Action::Repair), Action::Retry).item(act(Action::Review));
        let menu = next(menu, Action::SendReview)
            .item(item("tasks.gates.edit", |this, _, window, cx| {
                this.edit_gates(window, cx);
            }))
            .separator()
            .item(act(Action::Enqueue));
        next(next(menu, Action::Dequeue), Action::AskIntegration)
            .item(act(Action::Merge))
            .separator()
            .item(copy("tasks.actions.copyBranch", &self.branch))
            .item(copy("common.actions.copyPath", &self.cwd))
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let runs: Vec<AnyElement> = self
            .lists
            .runs
            .iter()
            .map(|run| self.run_bar(run, cx).into_any_element())
            .collect();
        let mut rows = self.graphs(cx);
        rows.extend(self.nodes(window, cx));
        rows.extend(self.tasks(cx));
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
