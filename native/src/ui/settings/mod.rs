//! Réglages : un panneau de la fenêtre principale, qui lit les réglages du cœur et enregistre
//! chaque changement aussitôt (`AppState::update_settings`). Les champs saisis au clavier sont
//! enregistrés à la sortie du champ, à Entrée et à la fermeture du panneau.

mod claude_plugin;
pub mod fields;
pub(super) mod keys;
mod ladder;
mod languages;
#[cfg(test)]
mod tests;
mod text;

use std::collections::HashMap;

use gpui::{
    AnyElement, Context, Entity, FocusHandle, Focusable, FontWeight, InteractiveElement,
    IntoElement, ParentElement, Pixels, Render, SharedString, StatefulInteractiveElement, Styled,
    Subscription, Task, Window, div, px, rems,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::switch::Switch;
use gpui_component::{ActiveTheme, Disableable, Icon, Sizable, h_flex, v_flex};
use ideuh_core::assistants::{self, AssistantInfo};
use ideuh_core::core::{CoreEvent, executor};
use ideuh_core::settings::{Settings, settings_path};
use ideuh_core::toolchain::LANGUAGES;

use super::commands::CloseSettings;
use super::i18n::{t, t_with};
use super::icons::IconName;
use crate::app::AppState;
use claude_plugin::ClaudePlugin;
use fields::{FIELDS, Field, Kind, Section, field};
use keys::Capture;
use ladder::Ladders;
use languages::Languages;
use text::TextField;

/// Largeur de la colonne de lecture.
const COLUMN: Pixels = px(720.);

/// Taille du texte à partir de laquelle chaque contrôle passe sous son texte.
const LARGE_TEXT: Pixels = px(17.);

pub struct SettingsView {
    state: Entity<AppState>,
    /// Réglages affichés : ceux du cœur, plus les changements d'ici pas encore revenus.
    settings: Settings,
    section: Section,
    inputs: HashMap<&'static str, TextField>,
    /// Raccourci en cours de saisie.
    capture: Option<Capture>,
    ladders: Ladders,
    languages: Languages,
    plugin: ClaudePlugin,
    assistants: Vec<AssistantInfo>,
    focus: FocusHandle,
    _loading: Task<()>,
    _subscriptions: Vec<Subscription>,
}

/// Valeur d'un champ saisi, telle qu'affichée.
fn typed_value(field: &Field, settings: &Settings) -> Option<String> {
    match field.kind {
        Kind::Number { get, .. } => Some(get(settings).to_string()),
        Kind::Text { get, .. } | Kind::Area { get, .. } => Some(get(settings)),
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
            let input = match f.kind {
                Kind::Area {
                    rows, placeholder, ..
                } => TextField::area(value, rows, placeholder, window, cx),
                _ => TextField::line(value, "", window, cx),
            };
            let id = f.id;
            subscriptions.push(
                input.on_commit(window, cx, move |this: &mut Self, window, cx| {
                    this.commit(id, window, cx);
                }),
            );
            inputs.insert(id, input);
        }
        let languages = Languages::new(&settings, &mut subscriptions, window, cx);
        let plugin = ClaudePlugin::new(window, cx);
        for field in [&plugin.handoff, &plugin.decisions] {
            subscriptions.push(field.on_commit(window, cx, |this: &mut Self, window, cx| {
                this.commit_handoff_paths(window, cx);
            }));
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
            capture: None,
            ladders: Ladders::default(),
            languages,
            plugin,
            assistants: Vec::new(),
            focus: cx.focus_handle(),
            _loading: Task::ready(()),
            _subscriptions: subscriptions,
        };
        view.sync_ladders(window, cx);
        view.load_assistants(cx);
        view
    }

    /// Montre la section de l'extension Claude, où elle s'active.
    pub fn show_claude_plugin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.go_to(Section::ClaudePlugin, window, cx);
    }

    /// Montre une section, après avoir enregistré ce qui est saisi dans la précédente.
    fn go_to(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_all(window, cx);
        self.capture = None;
        self.section = section;
        // Le champ qui avait le focus n'est plus à l'écran.
        self.focus.focus(window, cx);
        match section {
            Section::Languages => self.load_languages(cx),
            Section::ClaudePlugin => self.load_plugin(window, cx),
            _ => {}
        }
        cx.notify();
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
            input.sync(value, window, cx);
        }
        self.sync_ladders(window, cx);
        self.languages.sync(&self.settings, window, cx);
        // Extension activée ou non : ses commandes et son dossier en dépendent.
        if self.section == Section::ClaudePlugin {
            self.load_plugin(window, cx);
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
        let Some(typed) = input.changed(cx) else {
            return;
        };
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
            Kind::Area { get, set, .. } => {
                self.change(move |s| set(s, typed.clone()), cx);
                Ok(get(&self.settings))
            }
            _ => return,
        };
        let value = accepted.unwrap_or_else(|problem| {
            self.state
                .update(cx, |_, cx| cx.emit(crate::app::CommandFailed(problem)));
            typed_value(f, &self.settings).unwrap_or_default()
        });
        if let Some(input) = self.inputs.get_mut(id) {
            input.show(value, window, cx);
        }
    }

    /// Remet la valeur par défaut d'un texte.
    fn reset(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Kind::Area { get, set, .. }) = field(id).map(|f| &f.kind) else {
            return;
        };
        let (set, value) = (*set, get(&Settings::default()));
        if let Some(input) = self.inputs.get_mut(id) {
            input.show(value.clone(), window, cx);
        }
        self.change(move |s| set(s, value.clone()), cx);
    }

    /// Enregistre ce qui est encore en cours de saisie (fermeture du panneau).
    pub fn commit_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for f in FIELDS {
            self.commit(f.id, window, cx);
        }
        self.commit_ladders(cx);
        for language in LANGUAGES {
            self.commit_system_path(language.id, cx);
        }
        self.commit_handoff_paths(window, cx);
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

    fn row(&self, f: &'static Field, cx: &mut Context<Self>) -> AnyElement {
        // Un texte sur plusieurs lignes prend toute la colonne.
        let below = matches!(f.kind, Kind::Area { .. });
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
                    rems(8.5)
                } else {
                    rems(22.)
                };
                let input = self.inputs.get(f.id).map(TextField::element);
                div()
                    .w(width)
                    .max_w_full()
                    .children(input)
                    .into_any_element()
            }
            Kind::Area { get, reset, .. } => {
                let input = self.inputs.get(f.id);
                let default = get(&Settings::default());
                let is_default = input.is_some_and(|i| i.typed(cx) == default);
                let reset = reset.map(|label| {
                    Button::new(SharedString::from(format!("{}=defaut", f.id)))
                        .xsmall()
                        .ghost()
                        .label(t(label))
                        .disabled(is_default)
                        .on_click(cx.listener(|this, _, window, cx| this.reset(f.id, window, cx)))
                });
                v_flex()
                    .w_full()
                    .gap_1()
                    .children(input.map(TextField::element))
                    .child(h_flex().justify_end().children(reset))
                    .into_any_element()
            }
        };
        self.entry(t(f.label), f.hint.map(t), control, below, cx)
    }

    /// Un réglage : son titre et son explication, et le contrôle à côté.
    fn labelled(
        &self,
        label: SharedString,
        hint: Option<SharedString>,
        control: impl IntoElement,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.entry(label, hint, control, false, cx)
    }

    /// Le contrôle passe sous le texte avec `below`, à grande police, ou faute de place.
    fn entry(
        &self,
        label: SharedString,
        hint: Option<SharedString>,
        control: impl IntoElement,
        below: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let below = below || theme.font_size >= LARGE_TEXT;
        let text = v_flex()
            .min_w_0()
            .child(div().font_weight(FontWeight::MEDIUM).child(label))
            .children(hint.map(|hint| {
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(hint)
            }));
        let row = div().flex().py_3().border_b_1().border_color(theme.border);
        if below {
            row.flex_col()
                .gap_2()
                .child(text)
                .child(div().w_full().child(control))
        } else {
            // La largeur minimale du texte fait passer un contrôle trop large à la ligne.
            row.flex_wrap()
                .items_center()
                .gap_4()
                .child(text.flex_1().min_w(rems(16.)))
                .child(div().flex_none().max_w_full().child(control))
        }
        .into_any_element()
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                Button::new("retour-reglages")
                    .ghost()
                    .small()
                    .icon(IconName::ArrowLeft)
                    .accessibility_label(t("native.settings.back"))
                    .tooltip(t("native.settings.back"))
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(CloseSettings), cx);
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(t("prefs.title")),
            )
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

/// Sous-titre d'un groupe de réglages.
fn group_title(title: SharedString, cx: &gpui::App) -> AnyElement {
    div()
        .pt_4()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(cx.theme().muted_foreground)
        .child(title.to_uppercase())
        .into_any_element()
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
                .w_full()
                .flex_none()
                .accessibility_label(t(section.title()))
                // Le contenu d'un bouton est centré : une ligne pleine largeur l'aligne à gauche.
                .child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .child(Icon::new(section.icon()).small())
                        .child(t(section.title())),
                )
                .on_click(cx.listener(move |this, _, window, cx| this.go_to(section, window, cx)));
            if section == self.section {
                button.primary()
            } else {
                button.ghost()
            }
        });
        let mut rows = Vec::new();
        for f in FIELDS.iter().filter(|f| f.section == self.section) {
            if let Some(title) = fields::group(f.id) {
                rows.push(group_title(t(title), cx));
            }
            rows.push(self.row(f, cx));
        }
        rows.extend(match self.section {
            Section::Assistants => self.ladders_section(cx),
            Section::Claude => self.claude_section(cx),
            Section::ClaudePlugin => self.plugin_section(cx),
            Section::Keys => self.keys_section(cx),
            Section::Languages => self.languages_section(cx),
            _ => Vec::new(),
        });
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
                    .justify_center()
                    .gap_4()
                    .px_4()
                    .child(
                        v_flex()
                            .id("sections-des-reglages")
                            .flex_none()
                            .w(rems(15.))
                            .gap_1()
                            .py_4()
                            .overflow_y_scroll()
                            .children(nav),
                    )
                    .child(
                        div()
                            // Un identifiant par section : chacune garde son défilement.
                            .id(self.section.title())
                            .flex_1()
                            .min_w_0()
                            .max_w(COLUMN)
                            .overflow_y_scroll()
                            .px_2()
                            .py_4()
                            .child(
                                div()
                                    .pb_2()
                                    .text_xl()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(t(self.section.title())),
                            )
                            .children(rows),
                    ),
            )
    }
}
