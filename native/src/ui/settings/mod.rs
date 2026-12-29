//! Réglages : un panneau de la fenêtre principale, qui lit les réglages du cœur et enregistre
//! chaque changement aussitôt (`AppState::update_settings`). Les champs saisis au clavier sont
//! enregistrés à la sortie du champ, à Entrée et à la fermeture du panneau.

pub mod fields;
#[cfg(test)]
mod tests;

use std::collections::HashMap;

use gpui::{
    AppContext, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Subscription, Task,
    Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::switch::Switch;
use gpui_component::{ActiveTheme, Sizable};
use ideuh_core::assistants::{self, AssistantInfo};
use ideuh_core::core::{CoreEvent, executor};
use ideuh_core::settings::{Settings, settings_path};

use super::commands::CloseSettings;
use super::i18n::{t, t_with};
use super::icons::IconName;
use crate::app::AppState;
use fields::{FIELDS, Field, Kind, Section, field};

/// Champ de saisie, et la valeur du réglage qu'il montre : tant que le texte n'en diffère pas, rien
/// n'est à enregistrer.
struct TextInput {
    state: Entity<InputState>,
    synced: String,
}

pub struct SettingsView {
    state: Entity<AppState>,
    /// Réglages affichés : ceux du cœur, plus les changements d'ici pas encore revenus.
    settings: Settings,
    section: Section,
    inputs: HashMap<&'static str, TextInput>,
    assistants: Vec<AssistantInfo>,
    focus: FocusHandle,
    _loading: Task<()>,
    _subscriptions: Vec<Subscription>,
}

/// Valeur d'un champ saisi, telle qu'affichée.
fn typed_value(field: &Field, settings: &Settings) -> Option<String> {
    match field.kind {
        Kind::Number { get, .. } => Some(get(settings).to_string()),
        Kind::Text { get, .. } => Some(get(settings)),
        _ => None,
    }
}

impl SettingsView {
    pub fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = state.read(cx).core().settings.get();
        let mut inputs = HashMap::new();
        let mut subscriptions = Vec::new();
        for f in FIELDS {
            let Some(value) = typed_value(f, &settings) else {
                continue;
            };
            let input = cx.new(|cx| InputState::new(window, cx).default_value(value.clone()));
            let id = f.id;
            subscriptions.push(cx.subscribe_in(
                &input,
                window,
                move |this, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                        this.commit(id, window, cx);
                    }
                },
            ));
            inputs.insert(
                id,
                TextInput {
                    state: input,
                    synced: value,
                },
            );
        }
        // Fichier modifié à la main, ou enregistrement d'ici : les champs suivent.
        subscriptions.push(cx.subscribe_in(
            &state,
            window,
            |this, _, event: &CoreEvent, window, cx| {
                if let CoreEvent::SettingsChanged(settings) = event {
                    this.refresh((**settings).clone(), window, cx);
                }
            },
        ));
        let mut view = Self {
            state,
            settings,
            section: Section::General,
            inputs,
            assistants: Vec::new(),
            focus: cx.focus_handle(),
            _loading: Task::ready(()),
            _subscriptions: subscriptions,
        };
        view.load_assistants(cx);
        view
    }

    /// Liste du registre des assistants, relue avec les réglages (qui en déclarent).
    fn load_assistants(&mut self, cx: &mut Context<Self>) {
        let core = self.state.read(cx).core().clone();
        let reading = executor::spawn_blocking(move || assistants::list(&core));
        self._loading = cx.spawn(async move |this, cx| {
            let Ok(assistants) = reading.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.assistants = assistants;
                cx.notify();
            });
        });
    }

    fn refresh(&mut self, settings: Settings, window: &mut Window, cx: &mut Context<Self>) {
        self.settings = settings;
        for (id, input) in &mut self.inputs {
            let Some(value) = field(id).and_then(|f| typed_value(f, &self.settings)) else {
                continue;
            };
            // Valeur inchangée : une saisie en cours n'est pas écrasée.
            if value != input.synced {
                input.synced = value.clone();
                input
                    .state
                    .update(cx, |state, cx| state.set_value(value, window, cx));
            }
        }
        self.load_assistants(cx);
        cx.notify();
    }

    /// Applique un changement à l'affichage et l'enregistre.
    fn change(&mut self, mutate: impl Fn(&mut Settings) + Send + 'static, cx: &mut Context<Self>) {
        mutate(&mut self.settings);
        self.state.read(cx).update_settings(mutate);
        cx.notify();
    }

    /// Enregistre le texte d'un champ, s'il a changé. Un nombre hors bornes est ramené ; une
    /// saisie illisible ou refusée est annoncée et remplacée par la valeur en place.
    fn commit(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(f), Some(input)) = (field(id), self.inputs.get(id)) else {
            return;
        };
        let typed = input.state.read(cx).value().trim().to_string();
        if typed == input.synced {
            return;
        }
        let accepted: Result<String, SharedString> = match f.kind {
            Kind::Number { min, max, set, .. } => match typed.parse::<u64>() {
                Ok(n) => {
                    let n = n.clamp(min.into(), max.into()) as u32;
                    self.change(move |s| set(s, n), cx);
                    Ok(n.to_string())
                }
                Err(_) => Err(t_with(
                    "native.settings.number",
                    &[("min", &min.to_string()), ("max", &max.to_string())],
                )),
            },
            Kind::Text { set, check, .. } => match check(&typed) {
                None => {
                    let value = typed.clone();
                    self.change(move |s| set(s, value.clone()), cx);
                    Ok(typed)
                }
                Some(problem) => Err(t(problem)),
            },
            _ => return,
        };
        let value = accepted.unwrap_or_else(|problem| {
            self.state
                .update(cx, |_, cx| cx.emit(crate::app::CommandFailed(problem)));
            typed_value(f, &self.settings).unwrap_or_default()
        });
        if let Some(input) = self.inputs.get_mut(id) {
            input.synced = value.clone();
            input
                .state
                .update(cx, |state, cx| state.set_value(value, window, cx));
        }
    }

    /// Enregistre ce qui est encore en cours de saisie (fermeture du panneau).
    pub fn commit_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for f in FIELDS {
            self.commit(f.id, window, cx);
        }
    }

    /// Choix d'un assistant : ceux du registre qui conviennent au rôle, et la valeur en place.
    fn assistant_options(&self, interactive: bool, current: &str) -> Vec<(String, SharedString)> {
        let mut options: Vec<(String, SharedString)> = self
            .assistants
            .iter()
            .filter(|a| a.problem.is_none())
            .filter(|a| !interactive || (a.interactive && a.id != "local"))
            .map(|a| (a.id.clone(), assistant_name(&a.id, &a.name)))
            .collect();
        if !options.iter().any(|(id, _)| id == current) {
            options.push((current.to_string(), assistant_name(current, current)));
        }
        options
    }

    fn choices(
        &self,
        f: &'static Field,
        options: Vec<(String, SharedString)>,
        current: String,
        set: fn(&mut Settings, &str),
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let buttons = options.into_iter().map(|(value, label)| {
            let selected = value == current;
            let button = Button::new(SharedString::from(format!("{}={value}", f.id)))
                .small()
                .label(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let value = value.clone();
                    this.change(move |s| set(s, &value), cx);
                }));
            if selected {
                button.primary()
            } else {
                button.ghost()
            }
        });
        div().flex().flex_wrap().gap_1().children(buttons)
    }

    fn row(&self, f: &'static Field, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let control = match f.kind {
            Kind::Toggle(get, set) => Switch::new(f.id)
                .checked(get(&self.settings))
                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                    let checked = *checked;
                    this.change(move |s| set(s, checked), cx);
                }))
                .into_any_element(),
            Kind::Choice { options, get, set } => {
                let options = options
                    .iter()
                    .map(|(value, label)| (value.to_string(), t(label)))
                    .collect();
                self.choices(f, options, get(&self.settings), set, cx)
                    .into_any_element()
            }
            Kind::Assistant {
                interactive,
                get,
                set,
            } => {
                let current = get(&self.settings);
                let options = self.assistant_options(interactive, &current);
                self.choices(f, options, current, set, cx)
                    .into_any_element()
            }
            Kind::Number { .. } | Kind::Text { .. } => {
                let width = if matches!(f.kind, Kind::Number { .. }) {
                    px(110.)
                } else {
                    px(280.)
                };
                let input = self.inputs.get(f.id).map(|i| Input::new(&i.state).small());
                div().w(width).children(input).into_any_element()
            }
        };
        let theme = cx.theme();
        div()
            .flex()
            .items_start()
            .justify_between()
            .gap_4()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(t(f.label))
                    .children(f.hint.map(|hint| {
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(t(hint))
                    })),
            )
            .child(div().flex_none().max_w(px(420.)).child(control))
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(div().flex_1().child(t("prefs.title")))
            .child(
                Button::new("ouvrir-settings-toml")
                    .ghost()
                    .small()
                    .icon(IconName::FolderOpen)
                    .label(t("prefs.openSettingsFile"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let core = this.state.read(cx).core().clone();
                        executor::spawn_blocking(move || {
                            let shown = settings_path().and_then(|path| core.host.reveal(&path));
                            if let Err(e) = shown {
                                core.emit(CoreEvent::SettingsError(e.to_string()));
                            }
                        });
                    })),
            )
            .child(
                Button::new("fermer-reglages")
                    .ghost()
                    .small()
                    .icon(IconName::X)
                    .tooltip(t("native.settings.close"))
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(CloseSettings), cx);
                    }),
            )
    }
}

/// Nom affiché d'un assistant : traduit pour les intégrés, sinon celui de sa déclaration.
pub(in crate::ui) fn assistant_name(id: &str, name: &str) -> SharedString {
    match id {
        "claude" => t("orchestrator.executor.claude"),
        "codex" => t("orchestrator.executor.codex"),
        "local" => t("orchestrator.executor.local"),
        _ => name.to_string().into(),
    }
}

impl Focusable for SettingsView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let nav = Section::ALL.map(|section| {
            let button = Button::new(section.title())
                .small()
                .label(t(section.title()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.section = section;
                    cx.notify();
                }));
            if section == self.section {
                button.primary()
            } else {
                button.ghost()
            }
        });
        let mut rows: Vec<_> = FIELDS
            .iter()
            .filter(|f| f.section == self.section)
            .map(|f| self.row(f, cx).into_any_element())
            .collect();
        if self.section == Section::Assistants {
            // Déclarations refusées : montrées avec leur raison, pas proposées.
            for a in &self.assistants {
                let Some(problem) = &a.problem else { continue };
                let text = t_with(
                    "prefs.assistants.refused",
                    &[("name", &a.name), ("error", problem)],
                );
                rows.push(
                    div()
                        .py_2()
                        .text_color(cx.theme().danger)
                        .child(text)
                        .into_any_element(),
                );
            }
        }
        div()
            .key_context("Settings")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .child(self.header(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .p_2()
                            .w(px(180.))
                            .bg(cx.theme().muted)
                            .children(nav),
                    )
                    .child(
                        div()
                            // Un identifiant par section : chacune garde son défilement.
                            .id(self.section.title())
                            .flex_1()
                            .min_w_0()
                            .overflow_y_scroll()
                            .px_4()
                            .children(rows),
                    ),
            )
    }
}
