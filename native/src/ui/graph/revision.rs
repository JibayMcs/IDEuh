//! Ce qu'on fait d'un graphe entier : le faire revoir par le Planner d'après des remarques, ou
//! l'enregistrer comme modèle. Les deux partent de ce que le cœur a enregistré : les modifications
//! en attente y vont d'abord.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, AppContext, Context, Entity, IntoElement, ParentElement, SharedString, Styled,
    Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::notification::Notification;
use gpui_component::spinner::Spinner;
use gpui_component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use ideuh_core::core::executor;
use ideuh_core::orchestrator::GraphStatus;
use ideuh_core::templates::{Scope, template_save};

use super::state::Board;
use super::{GraphView, flatten};
use crate::ui::i18n::{t, t_with};
use crate::ui::icons::IconName;
use crate::ui::orchestrate::planner::{Planned, Planner};
use crate::ui::orchestrate::scope_key;
use crate::ui::tasks::form::select;

/// À lancer une fois tout enregistré.
pub enum AfterSave {
    Replan(String),
    Template {
        name: String,
        description: String,
        scope: Scope,
    },
}

/// Saisie ouverte sous l'en-tête.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    Feedback,
    Template,
}

pub struct Revision {
    form: Option<Form>,
    feedback: Entity<TextareaState>,
    name: Entity<InputState>,
    description: Entity<InputState>,
    scope: Scope,
    pub after_save: Option<AfterSave>,
}

impl Revision {
    pub fn new(window: &mut Window, cx: &mut Context<GraphView>) -> Self {
        let feedback = cx.new(|cx| {
            TextareaState::new(window, cx).placeholder(t("orchestrator.feedbackPlaceholder"))
        });
        let name =
            cx.new(|cx| InputState::new(window, cx).placeholder(t("orchestrator.templates.name")));
        let description = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t("orchestrator.templates.description"))
        });
        // Les boutons dépendent de ce qui est saisi.
        let typed = |_: &mut GraphView, event: &InputEvent, cx: &mut Context<GraphView>| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        };
        cx.subscribe(&feedback, move |this, _, event, cx| typed(this, event, cx))
            .detach();
        cx.subscribe(&name, move |this, _, event, cx| typed(this, event, cx))
            .detach();
        Self {
            form: None,
            feedback,
            name,
            description,
            scope: Scope::Project,
            after_save: None,
        }
    }
}

impl GraphView {
    fn toggle_revision(&mut self, form: Form, window: &mut Window, cx: &mut Context<Self>) {
        let revision = &mut self.revision;
        if revision.form == Some(form) {
            revision.form = None;
            cx.notify();
            return;
        }
        revision.form = Some(form);
        match form {
            Form::Feedback => {
                let feedback = revision.feedback.clone();
                feedback.update(cx, |input, cx| input.focus(window, cx));
            }
            Form::Template => {
                let title = self.board.as_ref().map(|board| &board.graph().title);
                let title = title.cloned().unwrap_or_default();
                revision.name.clone().update(cx, |input, cx| {
                    input.set_value(title, window, cx);
                    input.focus(window, cx);
                });
                let description = revision.description.clone();
                description.update(cx, |input, cx| input.set_value("", window, cx));
            }
        }
        cx.notify();
    }

    /// Fait revoir le graphe par le Planner.
    pub fn replan(&mut self, feedback: &str, cx: &mut Context<Self>) {
        let feedback = feedback.trim().to_string();
        let draft = |board: &Board| board.graph().status == GraphStatus::Draft;
        let possible = self.board.as_ref().is_some_and(draft) && !self.locked(cx);
        if feedback.is_empty() || !possible || self.planner.read(cx).busy() {
            return;
        }
        self.when_saved(AfterSave::Replan(feedback), cx);
    }

    /// Enregistre le graphe comme modèle.
    pub fn save_template(
        &mut self,
        name: &str,
        description: &str,
        scope: Scope,
        cx: &mut Context<Self>,
    ) {
        let name = name.trim().to_string();
        if !name.is_empty() {
            let description = description.trim().to_string();
            let template = AfterSave::Template {
                name,
                description,
                scope,
            };
            self.when_saved(template, cx);
        }
    }

    fn when_saved(&mut self, then: AfterSave, cx: &mut Context<Self>) {
        if self.project(cx).is_none() {
            self.show(Notification::warning(t("native.graph.notReady")), cx);
            return;
        }
        self.commit_names(cx);
        self.commit_read_only(cx);
        self.revision.after_save = Some(then);
        self.save(cx);
        self.saved(cx);
        cx.notify();
    }

    /// Une écriture vient de finir, ou il n'y en avait pas besoin.
    pub(super) fn saved(&mut self, cx: &mut Context<Self>) {
        if self.sync.writing() || self.sync.unsaved() {
            return;
        }
        match self.revision.after_save.take() {
            None => {}
            Some(AfterSave::Replan(feedback)) => {
                let id = self.id;
                self.planner
                    .clone()
                    .update(cx, |planner, cx| planner.replan(id, feedback, cx));
            }
            Some(AfterSave::Template {
                name,
                description,
                scope,
            }) => self.write_template(name, description, scope, cx),
        }
    }

    fn write_template(
        &mut self,
        name: String,
        description: String,
        scope: Scope,
        cx: &mut Context<Self>,
    ) {
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        let (id, saved) = (self.id, name.clone());
        // Retenues par un graphe en cours, elles ne sont pas dans ce que le cœur enregistre.
        let unapplied = self.board.as_ref().is_some_and(Board::unapplied);
        let saving = executor::spawn(async move {
            template_save(&core, &root, id, name, description, scope).await
        });
        cx.spawn(async move |this, cx| {
            let result = flatten(saving.await);
            let _ = this.update(cx, |this, cx| {
                let note = match result {
                    Ok(_) => {
                        if this.revision.form == Some(Form::Template) {
                            this.revision.form = None;
                        }
                        let name = [("name", saved.as_str())];
                        if unapplied {
                            Notification::warning(t_with("native.graph.templateWithout", &name))
                        } else {
                            let scope = scope_key(scope);
                            let key = format!("orchestrator.templates.saved.{scope}");
                            Notification::success(t_with(&key, &name))
                        }
                    }
                    Err(error) => Notification::error(error),
                };
                this.show(note, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Le Planner a rendu un graphe : si c'est celui-ci, les remarques sont traitées. Le graphe
    /// lui-même est relu par l'événement du cœur.
    pub(super) fn replanned(
        &mut self,
        _: &Entity<Planner>,
        planned: &Planned,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if planned.id != self.id {
            return;
        }
        if self.revision.form == Some(Form::Feedback) {
            self.revision.form = None;
        }
        let feedback = self.revision.feedback.clone();
        feedback.update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    /// Replanifier et enregistrer comme modèle, pour le menu « ... » de la barre.
    pub(super) fn revision_menu(
        &self,
        board: &Board,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu) -> PopupMenu + use<> {
        let form = self.revision.form;
        let draft = board.graph().status == GraphStatus::Draft;
        let busy = self.planner.read(cx).busy() || board.read_only();
        let empty = board.graph().nodes.is_empty();
        let view = cx.weak_entity();
        move |menu| {
            let item = |label: &str, icon: IconName, opened: Form| {
                let view = view.clone();
                PopupMenuItem::new(t(label))
                    .icon(icon)
                    .checked(form == Some(opened))
                    .on_click(move |_, window, cx| {
                        let view = view.clone();
                        // Le menu se ferme d'abord : le champ ouvert garde le focus.
                        window.defer(cx, move |window, cx| {
                            let _ = view.update(cx, |this, cx| {
                                this.toggle_revision(opened, window, cx);
                            });
                        });
                    })
            };
            let menu = if draft {
                let replan = item("orchestrator.replan", IconName::Sparkles, Form::Feedback);
                menu.item(replan.disabled(busy))
            } else {
                menu
            };
            let save = "orchestrator.templates.save";
            menu.item(item(save, IconName::BookmarkPlus, Form::Template).disabled(empty))
        }
    }

    /// Avancement du Planner sur ce graphe, ou la saisie ouverte.
    pub(super) fn revision_rows(
        &self,
        board: &Board,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.planner.read(cx).replanning(self.id) {
            let cancelling = self.planner.read(cx).cancelling();
            return Some(
                h_flex()
                    .gap_2()
                    .text_xs()
                    .child(Spinner::new().small())
                    .child(div().flex_1().child(t("orchestrator.replanning")))
                    .child(
                        Button::new("annuler-planner")
                            .xsmall()
                            .label(t("common.actions.cancel"))
                            .disabled(cancelling)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.planner.update(cx, Planner::cancel);
                            })),
                    )
                    .into_any_element(),
            );
        }
        let revision = &self.revision;
        let waiting = revision.after_save.is_some();
        match revision.form? {
            // Le graphe a été lancé entre-temps.
            Form::Feedback if board.graph().status != GraphStatus::Draft => None,
            Form::Feedback => {
                let empty = revision.feedback.read(cx).value().trim().is_empty();
                let busy = waiting || self.planner.read(cx).busy() || board.read_only();
                Some(
                    v_flex()
                        .gap_1()
                        .child(Textarea::new(&revision.feedback).small().h(px(72.)))
                        .child(
                            h_flex().justify_end().child(
                                Button::new("replanifier-remarques")
                                    .small()
                                    .primary()
                                    .label(t("orchestrator.replanSubmit"))
                                    .disabled(empty || busy)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let feedback = this.revision.feedback.read(cx).value();
                                        this.replan(&feedback, cx);
                                    })),
                            ),
                        )
                        .into_any_element(),
                )
            }
            Form::Template => Some(self.template_form(board, waiting, cx)),
        }
    }

    fn template_form(&self, board: &Board, waiting: bool, cx: &mut Context<Self>) -> AnyElement {
        let revision = &self.revision;
        let empty = revision.name.read(cx).value().trim().is_empty();
        let scope_name = |scope| {
            t(&format!(
                "orchestrator.templates.scope.{}",
                scope_key(scope)
            ))
        };
        let scopes = [Scope::Project, Scope::Global].map(|scope| (scope_name(scope), scope));
        let warning = board.unapplied().then(|| {
            let text = div().text_xs().text_color(cx.theme().warning);
            text.child(t("native.graph.templateUnapplied"))
        });
        let row = h_flex()
            .gap_2()
            .text_color(cx.theme().foreground)
            .child(div().w(px(220.)).child(Input::new(&revision.name).small()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&revision.description).small()),
            )
            .child(select(
                "portee-modele",
                SharedString::default(),
                scope_name(revision.scope),
                scopes.into(),
                cx.weak_entity(),
                |this: &mut Self, scope| this.revision.scope = scope,
            ))
            .child(
                Button::new("garder-modele")
                    .small()
                    .primary()
                    .label(t("common.actions.save"))
                    .disabled(empty || waiting)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let name = this.revision.name.read(cx).value();
                        let description = this.revision.description.read(cx).value();
                        this.save_template(&name, &description, this.revision.scope, cx);
                    })),
            )
            .child(
                Button::new("laisser-modele")
                    .small()
                    .ghost()
                    .label(t("common.actions.cancel"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.revision.form = None;
                        cx.notify();
                    })),
            )
            .when(waiting, |row| row.child(Spinner::new().small()));
        let form = v_flex().gap_1().children(warning).child(row);
        form.into_any_element()
    }
}
