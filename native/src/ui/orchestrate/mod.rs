//! Boîte « Orchestrer » : des objectifs, dont le Planner tire un graphe de tâches à relire avant
//! exécution ; ou un graphe tiré d'un modèle, ou vide. Fermer la boîte n'arrête pas le Planner : le
//! graphe s'ouvre quand il est prêt.

pub mod planner;
#[cfg(test)]
mod tests;

use std::path::Path;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Context, Entity, FocusHandle, InteractiveElement, IntoElement,
    KeyBinding, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled,
    Subscription, Window, actions, div, px, relative,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Escape, InputEvent, Textarea, TextareaState};
use gpui_component::notification::Notification;
use gpui_component::spinner::Spinner;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Disableable, Icon, Sizable, WindowExt, h_flex, v_flex};
use ideuh_core::assistants::{self, AssistantId, AssistantInfo};
use ideuh_core::core::executor;
use ideuh_core::error::Result;
use ideuh_core::orchestrator::Planned as Graph;
use ideuh_core::orchestrator::planner::PlanRequest;
use ideuh_core::orchestrator::store::graph_create;
use ideuh_core::templates::{
    Scope, TemplateInfo, graph_from_template, template_delete, template_list,
};
use ideuh_core::{local_store, repos};

use self::planner::{Planned, Planner, announce, project};
use super::graph::tabs::CenterTabs;
use super::graph::{flatten, kind_icon, model_menu};
use super::i18n::{t, t_with};
use super::icons::IconName;
use super::settings::assistant_name;
use super::tasks::confirm;
use super::tasks::form::select;
use crate::app::Workspace;

const KEY_CONTEXT: &str = "IdeuhOrchestrate";
const DEFAULT_TASKS: u32 = 8;
/// Nombres de tâches proposés ; le cœur en accepte 30 au plus.
const MAX_TASKS: [u32; 12] = [1, 2, 3, 4, 6, 8, 10, 12, 15, 20, 25, 30];
/// Longueur du titre tiré des objectifs, en caractères.
const TITLE: usize = 80;

actions!(ideuh_orchestrate, [Cancel]);

pub fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Cancel, Some(KEY_CONTEXT))]);
}

/// Nom de la portée d'un modèle dans les clés de traduction.
pub(super) fn scope_key(scope: Scope) -> &'static str {
    match scope {
        Scope::Builtin => "builtin",
        Scope::Project => "project",
        Scope::Global => "global",
    }
}

pub struct OrchestrateView {
    workspace: Entity<Workspace>,
    center: Entity<CenterTabs>,
    planner: Entity<Planner>,
    open: bool,
    /// Gardé quand la boîte se ferme, jusqu'à ce qu'un graphe en sorte.
    objective: Entity<TextareaState>,
    assistants: Vec<AssistantInfo>,
    /// Assistants du Planner et des agents : ceux des préférences, modifiables pour ce graphe.
    planner_executor: AssistantId,
    executor: AssistantId,
    model: String,
    /// Modèle proposé quand le Planner est Claude : le dernier choisi, sinon celui des réglages.
    claude_model: String,
    max_tasks: u32,
    templates: Vec<TemplateInfo>,
    /// Le projet a un dépôt Git ; `None` tant qu'on ne le sait pas.
    has_repo: Option<bool>,
    /// Projet pas encore prêt à l'ouverture de la boîte : à relire quand il le devient.
    unread: bool,
    /// Création d'un graphe vide ou depuis un modèle.
    creating: bool,
    focus: FocusHandle,
    /// Ce qui avait le focus à l'ouverture.
    previous: Option<FocusHandle>,
    _subscriptions: [Subscription; 4],
}

impl OrchestrateView {
    pub fn new(
        workspace: Entity<Workspace>,
        center: Entity<CenterTabs>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let objective =
            cx.new(|cx| TextareaState::new(window, cx).placeholder(t("orchestrator.placeholder")));
        let planner = center.read(cx).planner().clone();
        let subscriptions = [
            cx.subscribe_in(
                &objective,
                window,
                |this, _, event: &InputEvent, _, cx| match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter {
                        secondary: true, ..
                    } => this.submit(cx),
                    _ => {}
                },
            ),
            cx.observe(&planner, |_, _, cx| cx.notify()),
            cx.subscribe_in(
                &planner,
                window,
                |this, _, planned: &Planned, window, cx| {
                    if planned.created {
                        this.created(planned.id, false, window, cx);
                    }
                },
            ),
            // Le bail décide des actions proposées.
            cx.observe(&workspace, |this, _, cx| {
                if this.open && this.unread {
                    this.load(cx);
                }
                cx.notify();
            }),
        ];
        Self {
            workspace,
            center,
            planner,
            open: false,
            objective,
            assistants: Vec::new(),
            planner_executor: AssistantId::CLAUDE,
            executor: AssistantId::CLAUDE,
            model: String::new(),
            claude_model: String::new(),
            max_tasks: DEFAULT_TASKS,
            templates: Vec::new(),
            has_repo: None,
            unread: false,
            creating: false,
            focus: cx.focus_handle(),
            previous: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn templates(&self) -> &[TemplateInfo] {
        &self.templates
    }

    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.open {
            self.open = true;
            self.previous = window.focused(cx);
            let core = self.workspace.read(cx).core();
            let settings = core.settings.get();
            self.assistants = assistants::list(core)
                .into_iter()
                .filter(|a| a.problem.is_none())
                .collect();
            self.executor = settings.assistants.agents;
            self.max_tasks = DEFAULT_TASKS;
            self.claude_model = settings.tasks.planner_model.trim().to_string();
            self.set_planner(settings.assistants.planner);
            self.load(cx);
        }
        self.objective
            .update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        self.open = false;
        if let Some(previous) = self.previous.take() {
            previous.focus(window, cx);
        }
        cx.notify();
    }

    /// Un modèle de Claude ne veut rien dire pour un autre assistant : le sien par défaut.
    fn set_planner(&mut self, executor: AssistantId) {
        self.planner_executor = executor;
        self.model = if executor == AssistantId::CLAUDE {
            self.claude_model.clone()
        } else {
            String::new()
        };
    }

    /// Lit les modèles de graphe, le dernier modèle du Planner et la présence d'un dépôt.
    fn load(&mut self, cx: &mut Context<Self>) {
        let project = project(&self.workspace, cx);
        self.unread = project.is_none();
        let Some((core, root)) = project else {
            return;
        };
        self.load_templates(cx);
        let proposed = self.claude_model.clone();
        let reading = executor::spawn_blocking(move || {
            let model = local_store::planner_model(&core).unwrap_or_else(|error| {
                eprintln!("[ideuh] modèle du Planner illisible : {error}");
                None
            });
            (model, !repos::ids(Path::new(&root)).is_empty())
        });
        cx.spawn(async move |this, cx| {
            let Ok((model, has_repo)) = reading.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.has_repo = Some(has_repo);
                if let Some(model) = model.filter(|model| !model.trim().is_empty()) {
                    // Déjà changé dans la boîte : ce choix reste.
                    let claude = this.planner_executor == AssistantId::CLAUDE;
                    if claude && this.model == proposed {
                        this.model.clone_from(&model);
                    }
                    this.claude_model = model;
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_templates(&self, cx: &mut Context<Self>) {
        let Some((core, root)) = project(&self.workspace, cx) else {
            return;
        };
        let reading = executor::spawn(async move { template_list(&core, &root).await });
        cx.spawn(async move |this, cx| {
            let result = flatten(reading.await);
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(templates) => this.templates = templates,
                    Err(error) => eprintln!("[ideuh] modèles de graphe : {error}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn read_only(&self, cx: &App) -> bool {
        self.workspace.read(cx).driven_elsewhere().is_some()
    }

    /// Un graphe peut être créé maintenant.
    fn ready(&self, cx: &App) -> bool {
        self.has_repo == Some(true)
            && !self.creating
            && !self.planner.read(cx).busy()
            && !self.read_only(cx)
    }

    fn text(&self, cx: &App) -> String {
        self.objective.read(cx).value().trim().to_string()
    }

    /// Lance le Planner sur les objectifs.
    pub fn submit(&mut self, cx: &mut Context<Self>) {
        let objective = self.text(cx);
        if objective.is_empty() || !self.ready(cx) {
            return;
        }
        if self.planner_executor == AssistantId::CLAUDE {
            self.claude_model.clone_from(&self.model);
            let (core, model) = (self.workspace.read(cx).core().clone(), self.model.clone());
            executor::spawn_blocking(move || {
                if let Err(error) = local_store::save_planner_model(&core, &model) {
                    eprintln!("[ideuh] modèle du Planner non enregistré : {error}");
                }
            });
        }
        let request = PlanRequest {
            objective,
            planner_model: Some(self.model.clone()),
            planner_executor: Some(self.planner_executor),
            executor: Some(self.executor),
            max_tasks: Some(self.max_tasks),
        };
        self.planner
            .update(cx, |planner, cx| planner.plan(request, cx));
    }

    /// Graphe vide, à construire dans l'éditeur.
    fn create_empty(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let objective = self.text(cx);
        let title = title_of(&objective);
        if let Some((core, root)) = project(&self.workspace, cx) {
            let work = async move { graph_create(&core, &root, title, objective).await };
            self.create(work, window, cx);
        }
    }

    /// Graphe tiré d'un modèle, les objectifs à la place de `{objectif}`.
    pub fn create_from(
        &mut self,
        id: String,
        scope: Scope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let objective = self.text(cx);
        if let Some((core, root)) = project(&self.workspace, cx) {
            let work = async move { graph_from_template(&core, &root, id, scope, objective).await };
            self.create(work, window, cx);
        }
    }

    fn create(
        &mut self,
        work: impl Future<Output = Result<Graph>> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.ready(cx) {
            return;
        }
        self.creating = true;
        cx.notify();
        let creating = executor::spawn(work);
        cx.spawn_in(window, async move |this, cx| {
            let result = flatten(creating.await);
            let _ = this.update_in(cx, |this, window, cx| {
                this.creating = false;
                match result {
                    Ok(planned) => {
                        let id = planned.graph.id;
                        if let Some((core, root)) = project(&this.workspace, cx) {
                            announce(&core, &root, id);
                        }
                        this.created(id, true, window, cx);
                    }
                    Err(error) => window.push_notification(Notification::error(error), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Un graphe est sorti de la boîte : elle se ferme, il s'ouvre.
    fn created(&mut self, id: i64, editing: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.close(window, cx);
        self.objective
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.center.update(cx, |center, cx| {
            if editing {
                center.open_editing(id, window, cx);
            } else {
                center.open(id, window, cx);
            }
        });
    }

    fn ask_delete(&self, template: &TemplateInfo, window: &mut Window, cx: &mut Context<Self>) {
        let question = t_with(
            "orchestrator.templates.deleteConfirm",
            &[("name", &template.name)],
        );
        let (id, scope) = (template.id.clone(), template.scope);
        let accept = t("common.actions.delete");
        confirm(
            question,
            accept,
            cx.weak_entity(),
            window,
            cx,
            move |this, window, cx| this.delete(id.clone(), scope, window, cx),
        );
    }

    /// Supprime un modèle du projet ou de l'utilisateur.
    pub fn delete(
        &mut self,
        id: String,
        scope: Scope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((core, root)) = project(&self.workspace, cx) else {
            return;
        };
        let deleting =
            executor::spawn(async move { template_delete(&core, &root, id, scope).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = flatten(deleting.await);
            let _ = this.update_in(cx, |this, window, cx| {
                if let Err(error) = result {
                    window.push_notification(Notification::error(error), cx);
                }
                this.load_templates(cx);
            });
        })
        .detach();
    }

    // -----------------------------------------------------------------------
    // Dessin
    // -----------------------------------------------------------------------

    fn name_of(&self, id: AssistantId) -> SharedString {
        let info = self.assistants.iter().find(|a| a.id == id.as_str());
        assistant_name(id.as_str(), info.map_or(id.as_str(), |a| &a.name))
    }

    /// Assistants, modèle du Planner et nombre de tâches.
    fn choices(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let view = cx.weak_entity();
        let executors: Vec<(SharedString, AssistantId)> = self
            .assistants
            .iter()
            .filter_map(|a| AssistantId::parse(&a.id))
            .map(|id| (self.name_of(id), id))
            .collect();
        let planner = self.planner_executor;
        let info = self.assistants.iter().find(|a| a.id == planner.as_str());
        let models = info.map(|a| a.models.clone()).unwrap_or_default();
        let label = t("orchestrator.planner");
        let set = {
            let view = view.clone();
            move |model, cx: &mut App| {
                let _ = view.update(cx, |this, cx| {
                    this.model = model;
                    cx.notify();
                });
            }
        };
        let hinted = |id: &'static str, hint: &str, field: AnyElement| {
            let hint = t(hint);
            div()
                .id(id)
                .child(field)
                .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
        };
        h_flex()
            .flex_wrap()
            .gap_x_4()
            .gap_y_1()
            .text_xs()
            .child(hinted(
                "aide-planner",
                "orchestrator.plannerExecutorHint",
                select(
                    "assistant-planner",
                    t("orchestrator.plannerExecutor"),
                    self.name_of(planner),
                    executors.clone(),
                    view.clone(),
                    Self::set_planner,
                )
                .into_any_element(),
            ))
            .child(
                h_flex().gap_1().child(label.clone()).child(
                    model_menu(
                        "modele-planner",
                        label,
                        models,
                        &self.model,
                        planner != AssistantId::CLAUDE,
                        set,
                    )
                    .tooltip(t("orchestrator.plannerHint")),
                ),
            )
            .child(hinted(
                "aide-executeur",
                "orchestrator.executor.hint",
                select(
                    "executeur-agents",
                    t("orchestrator.executor.label"),
                    self.name_of(self.executor),
                    executors,
                    view.clone(),
                    |this: &mut Self, executor| this.executor = executor,
                )
                .into_any_element(),
            ))
            .child(select(
                "taches-au-plus",
                t("orchestrator.maxTasks"),
                self.max_tasks.to_string().into(),
                MAX_TASKS.map(|n| (n.to_string().into(), n)).into(),
                view,
                |this: &mut Self, count| this.max_tasks = count,
            ))
    }

    fn template_card(
        &self,
        index: usize,
        template: &TemplateInfo,
        ready: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (muted, hover) = (theme.muted_foreground, theme.muted);
        let (id, scope) = (template.id.clone(), template.scope);
        let own = scope != Scope::Builtin;
        let description = SharedString::from(template.description.clone());
        let hint = description.clone();
        v_flex()
            .id(("modele-graphe", index))
            .w(px(222.))
            .gap_1()
            .p_2()
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius)
            .when(!ready, |card| card.opacity(0.6))
            .when(ready, |card| {
                card.cursor_pointer()
                    .hover(move |card| card.bg(hover))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.create_from(id.clone(), scope, window, cx);
                    }))
            })
            .when(!hint.is_empty(), |card| {
                card.tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
            })
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(SharedString::from(template.name.clone())),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(muted)
                            .child(t(&format!(
                                "orchestrator.templates.scope.{}",
                                scope_key(scope)
                            ))),
                    )
                    .when(own, |row| {
                        row.child(
                            Button::new(("supprimer-modele", index))
                                .ghost()
                                .xsmall()
                                .icon(IconName::Trash)
                                .tooltip(t("common.actions.delete"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    // Sans cela, le clic partirait aussi du modèle.
                                    cx.stop_propagation();
                                    if let Some(template) = this.templates.get(index) {
                                        this.ask_delete(template, window, cx);
                                    }
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .text_xs()
                    .truncate()
                    .text_color(muted)
                    .child(description),
            )
            .child(
                h_flex().flex_wrap().gap_1().children(
                    template
                        .kinds
                        .iter()
                        .map(|kind| Icon::new(kind_icon(*kind)).xsmall().text_color(muted)),
                ),
            )
    }

    fn body(&self, ready: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (muted, warning) = (theme.muted_foreground, theme.warning);
        let planner = self.planner.read(cx);
        let (elapsed, busy, cancelling) = (planner.elapsed(), planner.busy(), planner.cancelling());
        let note = |text: SharedString| {
            h_flex()
                .gap_2()
                .text_xs()
                .child(
                    Icon::new(IconName::TriangleAlert)
                        .small()
                        .text_color(warning),
                )
                .child(div().flex_1().min_w_0().child(text))
        };
        let cards: Vec<_> = self
            .templates
            .iter()
            .enumerate()
            .map(|(index, template)| {
                self.template_card(index, template, ready, cx)
                    .into_any_element()
            })
            .collect();
        v_flex()
            .id("orchestrer-contenu")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .gap_3()
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(t("orchestrator.intro")),
            )
            .child(
                Textarea::new(&self.objective)
                    .h(px(130.))
                    .disabled(busy || self.creating),
            )
            .child(self.choices(cx))
            .children(elapsed.map(|seconds| {
                let seconds = seconds.to_string();
                h_flex()
                    .gap_2()
                    .p_2()
                    .bg(cx.theme().muted)
                    .rounded(cx.theme().radius)
                    .child(Spinner::new().small())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(t_with("orchestrator.planning", &[("seconds", &seconds)])),
                    )
                    .child(
                        Button::new("annuler-planification")
                            .small()
                            .label(t("common.actions.cancel"))
                            .disabled(cancelling)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.planner.update(cx, Planner::cancel);
                            })),
                    )
            }))
            .when(self.read_only(cx), |body| {
                body.child(note(t("native.orchestrate.readOnly")))
            })
            .when(self.has_repo == Some(false), |body| {
                body.child(note(t("tasks.noRepo")))
            })
            .child(
                v_flex()
                    .gap_1()
                    .child(t("orchestrator.templates.title"))
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(t("orchestrator.templates.intro")),
                    )
                    .child(h_flex().flex_wrap().items_stretch().gap_2().children(cards)),
            )
    }

    fn footer(&self, ready: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let empty = self.text(cx).is_empty();
        h_flex()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(t("orchestrator.background")),
            )
            .child(
                Button::new("fermer-orchestrer")
                    .small()
                    .ghost()
                    .label(t("common.actions.close"))
                    .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
            )
            .child(
                Button::new("orchestrer-vide")
                    .small()
                    .label(t("orchestrator.empty"))
                    .tooltip(t("orchestrator.emptyHint"))
                    .disabled(!ready)
                    .on_click(cx.listener(|this, _, window, cx| this.create_empty(window, cx))),
            )
            .child(
                Button::new("planifier")
                    .small()
                    .primary()
                    .icon(IconName::Sparkles)
                    .label(t("orchestrator.plan"))
                    .disabled(!ready || empty)
                    .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
            )
    }
}

/// Titre d'un graphe vide : la première ligne des objectifs.
fn title_of(objective: &str) -> String {
    let line = objective.lines().next().unwrap_or_default();
    line.chars().take(TITLE).collect()
}

impl Render for OrchestrateView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.open {
            return div().into_any_element();
        }
        let ready = self.ready(cx);
        let theme = cx.theme();
        let dialog = v_flex()
            .w(px(740.))
            .max_w_full()
            .max_h(relative(0.9))
            .gap_3()
            .p_4()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .text_sm()
            .shadow_lg()
            .occlude()
            .child(
                h_flex()
                    .justify_between()
                    .child(t("orchestrator.dialogTitle"))
                    .child(
                        Button::new("quitter-orchestrer")
                            .ghost()
                            .xsmall()
                            .icon(IconName::X)
                            .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
                    ),
            )
            .child(self.body(ready, cx))
            .child(self.footer(ready, cx));
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .justify_center()
            .items_start()
            .pt_8()
            .occlude()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Cancel, window, cx| this.close(window, cx)))
            // Le champ des objectifs garde Échap pour lui : il faut le prendre avant.
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                cx.stop_propagation();
                this.close(window, cx);
            }))
            .child(dialog)
            .into_any_element()
    }
}
