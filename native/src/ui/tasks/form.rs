//! Création d'une tâche parallèle : titre, consigne, branche de départ, assistant, modèle et
//! autonomie.

use std::path::Path;

use gpui::prelude::FluentBuilder;
use gpui::{
    AppContext, Context, Entity, EventEmitter, IntoElement, ParentElement, Render, SharedString,
    Styled, Subscription, WeakEntity, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use ideuh_core::assistants::{self, AssistantId, AssistantInfo};
use ideuh_core::core::executor;
use ideuh_core::local_store;
use ideuh_core::platform::Slash;
use ideuh_core::repos::{self, RepoRef};
use ideuh_core::tasks::{Autonomy, Created, NewTask, task_create};

use crate::app::{Status, Workspace};
use crate::ui::graph::{AUTONOMIES, autonomy_key, flatten};
use crate::ui::i18n::t;
use crate::ui::settings::assistant_name;

pub enum FormEvent {
    Created(Box<Created>),
    Cancelled,
}

impl EventEmitter<FormEvent> for Form {}

pub struct Form {
    workspace: Entity<Workspace>,
    title: Entity<InputState>,
    prompt: Entity<TextareaState>,
    base: Entity<InputState>,
    assistants: Vec<AssistantInfo>,
    executor: AssistantId,
    model: Option<String>,
    autonomy: Autonomy,
    /// Choisie dans ce formulaire : la dernière, lue après coup, ne la remplace pas.
    chosen: bool,
    repos: Vec<RepoRef>,
    repo: String,
    creating: bool,
    error: Option<SharedString>,
    _events: Subscription,
}

impl Form {
    pub fn new(workspace: &Entity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let title = cx.new(|cx| InputState::new(window, cx).placeholder(t("tasks.form.title")));
        let prompt =
            cx.new(|cx| TextareaState::new(window, cx).placeholder(t("tasks.form.prompt")));
        let base = cx.new(|cx| InputState::new(window, cx).placeholder(t("tasks.form.baseHint")));
        let events = cx.subscribe(&title, |_, _, event: &InputEvent, cx| {
            // Le bouton de création dépend du titre.
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let core = workspace.read(cx).core();
        let settings = core.settings.get();
        let assistants = assistants::list(core)
            .into_iter()
            .filter(|a| a.interactive && a.problem.is_none())
            .collect();
        let this = Self {
            workspace: workspace.clone(),
            title,
            prompt,
            base,
            assistants,
            executor: settings.assistants.tasks,
            model: None,
            autonomy: settings.tasks.autonomy,
            chosen: false,
            repos: Vec::new(),
            repo: String::new(),
            creating: false,
            error: None,
            _events: events,
        };
        this.find_repos(cx);
        this.recall_autonomy(cx);
        this
    }

    pub fn focus_title(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.title.update(cx, |input, cx| input.focus(window, cx));
    }

    #[cfg(all(test, unix))]
    pub fn autonomy(&self) -> Autonomy {
        self.autonomy
    }

    /// Dépôts du projet : le choix n'est montré que s'il y en a plusieurs.
    fn find_repos(&self, cx: &mut Context<Self>) {
        let Some(root) = self.workspace.read(cx).root().map(Path::to_path_buf) else {
            return;
        };
        let finding = executor::spawn_blocking(move || repos::discover(&root));
        cx.spawn(async move |this, cx| {
            let found = finding.await.unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                if !found.iter().any(|repo| repo.id.is_empty()) {
                    this.repo = found.first().map(|r| r.id.clone()).unwrap_or_default();
                }
                this.repos = found;
                cx.notify();
            });
        })
        .detach();
    }

    /// Reprend l'autonomie de la dernière tâche créée ; à défaut, celle des réglages reste.
    fn recall_autonomy(&self, cx: &mut Context<Self>) {
        let core = self.workspace.read(cx).core().clone();
        let reading = executor::spawn_blocking(move || {
            local_store::task_autonomy(&core).unwrap_or_else(|e| {
                eprintln!("[ideuh] dernière autonomie non lue : {e}");
                None
            })
        });
        cx.spawn(async move |this, cx| {
            let Ok(Some(last)) = reading.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if !this.chosen {
                    this.autonomy = match last {
                        local_store::Autonomy::Auto => Autonomy::Auto,
                        local_store::Autonomy::Edits => Autonomy::Edits,
                        local_store::Autonomy::Bypass => Autonomy::Bypass,
                    };
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// La tâche demandée est en cours de création : fermer le formulaire en perdrait la suite.
    pub fn is_creating(&self) -> bool {
        self.creating
    }

    fn create(&mut self, cx: &mut Context<Self>) {
        let workspace = self.workspace.read(cx);
        // Comme les graphes : rien ne part tant que le projet n'est pas prêt.
        let ready = *workspace.status() == Status::Ready;
        let Some(root) = workspace.root().filter(|_| ready).map(Slash::slash) else {
            return;
        };
        let core = workspace.core().clone();
        let title = self.title.read(cx).value().trim().to_string();
        if title.is_empty() || self.creating {
            return;
        }
        let base = self.base.read(cx).value().trim().to_string();
        let task = NewTask {
            title,
            prompt: self.prompt.read(cx).value().trim().to_string(),
            base: Some(base).filter(|base| !base.is_empty()),
            model: self.model.clone(),
            autonomy: self.autonomy,
            executor: Some(self.executor),
            repo: Some(self.repo.clone()).filter(|repo| !repo.is_empty()),
            paths: Vec::new(),
        };
        self.creating = true;
        self.error = None;
        cx.notify();
        let last = match self.autonomy {
            Autonomy::Auto => local_store::Autonomy::Auto,
            Autonomy::Edits => local_store::Autonomy::Edits,
            Autonomy::Bypass => local_store::Autonomy::Bypass,
        };
        let keeper = core.clone();
        executor::spawn_blocking(move || {
            if let Err(e) = local_store::save_task_autonomy(&keeper, last) {
                eprintln!("[ideuh] autonomie non enregistrée : {e}");
            }
        });
        let creating = executor::spawn(async move { task_create(&core, &root, task).await });
        cx.spawn(async move |this, cx| {
            let result = flatten(creating.await);
            let _ = this.update(cx, |this, cx| {
                this.creating = false;
                match result {
                    Ok(created) => cx.emit(FormEvent::Created(Box::new(created))),
                    Err(error) => this.error = Some(error.into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn models(&self) -> Vec<String> {
        let id = self.executor.as_str();
        let info = self.assistants.iter().find(|a| a.id == id);
        info.map(|a| a.models.clone()).unwrap_or_default()
    }
}

/// Choix dans un menu : son texte, s'il est retenu, et ce qu'il change.
pub(in crate::ui) fn select<V: 'static, T: Clone + 'static>(
    id: &'static str,
    label: SharedString,
    value: SharedString,
    options: Vec<(SharedString, T)>,
    view: WeakEntity<V>,
    set: fn(&mut V, T),
) -> impl IntoElement {
    h_flex().gap_1().text_xs().child(label).child(
        Button::new(id)
            .xsmall()
            .outline()
            .label(value.clone())
            .dropdown_menu(move |menu, _, _| {
                options.iter().fold(menu, |menu, (name, option)| {
                    let (view, option) = (view.clone(), option.clone());
                    let item = PopupMenuItem::new(name.clone()).checked(*name == value);
                    menu.item(item.on_click(move |_, _, cx| {
                        let _ = view.update(cx, |form, cx| {
                            set(form, option.clone());
                            cx.notify();
                        });
                    }))
                })
            }),
    )
}

impl Render for Form {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let view = cx.weak_entity();
        let name = |a: &AssistantInfo| assistant_name(&a.id, &a.name);
        let executors = self
            .assistants
            .iter()
            .filter_map(|a| Some((name(a), AssistantId::parse(&a.id)?)))
            .collect();
        let id = self.executor.as_str();
        let known = self.assistants.iter().find(|a| a.id == id);
        let executor = known.map_or_else(|| id.into(), name);
        let default = t("tasks.form.modelDefault");
        let models = std::iter::once((default.clone(), None))
            .chain(
                self.models()
                    .into_iter()
                    .map(|m| (m.clone().into(), Some(m))),
            )
            .collect();
        let model = self.model.clone().map_or(default, Into::into);
        let autonomy = |a: Autonomy| t(&format!("tasks.autonomy.{}", autonomy_key(a)));
        let repo_name = |repo: &RepoRef| match repo.id.as_str() {
            "" => SharedString::from("."),
            id => id.to_string().into(),
        };
        let repos: Vec<_> = self
            .repos
            .iter()
            .map(|repo| (repo_name(repo), repo.id.clone()))
            .collect();
        let current = repos.iter().find(|(_, id)| *id == self.repo);
        let current = current.map(|(name, _)| name.clone()).unwrap_or_default();
        let empty = self.title.read(cx).value().trim().is_empty();
        v_flex()
            .gap_2()
            .p_2()
            .border_b_1()
            .border_color(theme.border)
            .child(Input::new(&self.title).small())
            .child(Textarea::new(&self.prompt).small().h(px(110.)))
            .child(Input::new(&self.base).small())
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .when(self.repos.len() > 1, |row| {
                        let set = |form: &mut Form, repo| form.repo = repo;
                        let label = t("repos.label");
                        row.child(select("depot", label, current, repos, view.clone(), set))
                    })
                    .child(select(
                        "assistant",
                        t("orchestrator.executor.label"),
                        executor,
                        executors,
                        view.clone(),
                        |form, executor| {
                            form.executor = executor;
                            // Le modèle d'un assistant ne veut rien dire pour un autre.
                            form.model = None;
                        },
                    ))
                    .child(select(
                        "modele",
                        t("tasks.form.model"),
                        model,
                        models,
                        view.clone(),
                        |form, model| form.model = model,
                    ))
                    .child(select(
                        "autonomie",
                        t("orchestrator.config.autonomy"),
                        autonomy(self.autonomy),
                        AUTONOMIES.map(|a| (autonomy(a), a)).into(),
                        view,
                        |form, autonomy| {
                            form.autonomy = autonomy;
                            form.chosen = true;
                        },
                    )),
            )
            .children(
                self.error
                    .clone()
                    .map(|error| div().text_xs().text_color(theme.danger).child(error)),
            )
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("annuler")
                            .small()
                            .ghost()
                            .label(t("common.actions.cancel"))
                            .disabled(self.creating)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(FormEvent::Cancelled))),
                    )
                    .child(
                        Button::new("creer")
                            .small()
                            .primary()
                            .label(t(if self.creating {
                                "tasks.form.creating"
                            } else {
                                "tasks.form.create"
                            }))
                            .disabled(empty || self.creating)
                            .on_click(cx.listener(|this, _, _, cx| this.create(cx))),
                    ),
            )
    }
}
