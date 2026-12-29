//! Réglages > Langages : ce qu'IDEuh gère lui-même (boîte à outils) et, séparément, ce qui est
//! détecté sur le système, utilisé seulement sur option.

use std::collections::{HashMap, HashSet};

use gpui::{
    AnyElement, Context, FontWeight, IntoElement, ParentElement, SharedString, Styled,
    Subscription, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariant, ButtonVariants};
use gpui_component::dialog::DialogButtonProps;
use gpui_component::switch::Switch;
use gpui_component::{ActiveTheme, Icon, Sizable, WindowExt, h_flex, v_flex};
use ideuh_core::core::executor;
use ideuh_core::platform::Slash;
use ideuh_core::settings::{LspLanguage, Settings};
use ideuh_core::toolchain::{
    ComponentStatus, Kind, LANGUAGES, LanguageStatus, toolchain_dir, toolchain_status,
    toolchain_uninstall,
};

use super::SettingsView;
use super::text::TextField;
use crate::app::CommandFailed;
use crate::ui::i18n::{t, t_with};
use crate::ui::icons::IconName;
use crate::ui::lsp::ToolchainChange;
use crate::ui::lsp::install::{self, Install, size_text};

pub(super) struct Languages {
    statuses: Vec<LanguageStatus>,
    installs: HashMap<&'static str, Install>,
    uninstalling: HashSet<&'static str>,
    /// Chemin du serveur du système, par langage.
    pub paths: HashMap<&'static str, TextField>,
}

fn system_path(settings: &Settings, id: &str) -> String {
    let language = settings.lsp.get(id);
    language.map_or_else(String::new, |l| l.system_path.clone())
}

impl Languages {
    pub fn new(
        settings: &Settings,
        subscriptions: &mut Vec<Subscription>,
        window: &mut Window,
        cx: &mut Context<SettingsView>,
    ) -> Self {
        let mut paths = HashMap::new();
        for language in LANGUAGES {
            let id = language.id;
            let value = system_path(settings, id);
            let field = TextField::line(value, t("prefs.languages.serverPath"), window, cx);
            subscriptions.push(field.on_commit(window, cx, move |this, _, cx| {
                this.commit_system_path(id, cx)
            }));
            paths.insert(id, field);
        }
        Self {
            statuses: Vec::new(),
            installs: HashMap::new(),
            uninstalling: HashSet::new(),
            paths,
        }
    }

    pub fn sync(
        &mut self,
        settings: &Settings,
        window: &mut Window,
        cx: &mut Context<SettingsView>,
    ) {
        for (id, field) in &mut self.paths {
            field.sync(system_path(settings, id), window, cx);
        }
    }
}

impl SettingsView {
    /// Relit ce qui est installé (disque).
    pub(super) fn load_languages(&mut self, cx: &mut Context<Self>) {
        let core = self.state.read(cx).core().clone();
        let reading = executor::spawn_blocking(move || toolchain_status(&core));
        cx.spawn(async move |this, cx| {
            if let Ok(statuses) = reading.await {
                let _ = this.update(cx, |this, cx| {
                    this.languages.statuses = statuses;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn change_language(
        &mut self,
        id: &'static str,
        mutate: impl Fn(&mut LspLanguage) + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        self.change(move |s| mutate(s.lsp.0.entry(id.into()).or_default()), cx);
    }

    pub(super) fn commit_system_path(&mut self, id: &'static str, cx: &mut Context<Self>) {
        let Some(field) = self.languages.paths.get_mut(id) else {
            return;
        };
        if let Some(path) = field.changed(cx) {
            field.sent(cx);
            self.change_language(id, move |l| l.system_path = path.clone(), cx);
        }
    }

    fn install_language(&mut self, id: &'static str, cx: &mut Context<Self>) {
        let installs = &mut self.languages.installs;
        if installs.get(id).is_some_and(|i| i.error.is_none()) {
            return;
        }
        installs.insert(id, Install::preparing());
        cx.notify();
        let state = self.state.clone();
        let (events, installing) = install::run(state.read(cx).core(), id);
        cx.spawn(async move |this, cx| {
            // Le canal se ferme avec l'installation.
            while let Ok(event) = events.recv().await {
                let _ = this.update(cx, |this, cx| {
                    let languages = &mut this.languages;
                    if let Some(install) = install::step(&event, &languages.statuses) {
                        languages.installs.insert(id, install);
                        cx.notify();
                    }
                });
            }
            let failure = install::failure(installing.await);
            // Même panneau fermé, les projets ouverts prennent le serveur, et l'échec s'affiche.
            state.update(cx, |_, cx| match &failure {
                Some(error) => cx.emit(CommandFailed(error.clone())),
                None => cx.emit(ToolchainChange::Changed(id)),
            });
            let _ = this.update(cx, |this, cx| {
                match failure {
                    Some(error) => {
                        this.languages.installs.insert(id, Install::failed(error));
                    }
                    None => {
                        this.languages.installs.remove(id);
                    }
                }
                this.load_languages(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn confirm_uninstall(
        &mut self,
        id: &'static str,
        name: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let view = view.clone();
            alert
                .title(t_with("prefs.languages.uninstallTitle", &[("name", name)]))
                .description(t_with(
                    "prefs.languages.uninstallMessage",
                    &[("name", name)],
                ))
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(t("lsp.actions.uninstall"))
                        .ok_variant(ButtonVariant::Danger)
                        .cancel_text(t("common.actions.cancel")),
                )
                .confirm()
                .on_ok(move |_, _, cx| {
                    let _ = view.update(cx, |this, cx| this.uninstall_language(id, cx));
                    true
                })
        });
    }

    fn uninstall_language(&mut self, id: &'static str, cx: &mut Context<Self>) {
        if !self.languages.uninstalling.insert(id) {
            return;
        }
        cx.notify();
        let state = self.state.clone();
        // Chaque projet garde l'envoyeur le temps d'arrêter son serveur : le canal se ferme quand
        // tous l'ont fait. Sous Windows, les fichiers d'un serveur lancé ne s'effacent pas.
        let (stopping, stopped) = smol::channel::bounded::<()>(1);
        state.update(cx, |_, cx| cx.emit(ToolchainChange::Removing(id, stopping)));
        cx.spawn(async move |this, cx| {
            let _ = stopped.recv().await;
            let removed = executor::spawn_blocking(move || toolchain_uninstall(id)).await;
            let failure = install::failure(removed);
            state.update(cx, |_, cx| {
                if let Some(error) = failure {
                    cx.emit(CommandFailed(error));
                }
                cx.emit(ToolchainChange::Changed(id));
            });
            let _ = this.update(cx, |this, cx| {
                this.languages.uninstalling.remove(id);
                this.load_languages(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn languages_section(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let location = toolchain_dir().map_or_else(|_| "?".to_string(), |dir| dir.slash());
        let intro = format!(
            "{} {} {}",
            t("prefs.languages.introStart"),
            t("prefs.languages.introStrong"),
            t_with("prefs.languages.introEnd", &[("location", &location)]),
        );
        let intro = div()
            .py_2()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(intro);
        let cards = self.languages.statuses.iter();
        let cards = cards.map(|status| self.language_card(status, cx));
        std::iter::once(intro.into_any_element())
            .chain(cards)
            .collect()
    }

    fn language_card(&self, status: &LanguageStatus, cx: &mut Context<Self>) -> AnyElement {
        let (id, name) = (status.id, status.name);
        let size: u64 = status
            .components
            .iter()
            .filter_map(|c| c.installed_size)
            .sum();
        let state = match status.installed {
            true => t_with("prefs.languages.installed", &[("size", &size_text(size))]),
            false => t("prefs.languages.notInstalled"),
        };
        let button = |label: &str| {
            Button::new(SharedString::from(format!("langage-{id}")))
                .small()
                .label(t(label))
        };
        let install = self.languages.installs.get(id);
        let running = install.is_some_and(|i| i.error.is_none());
        let action = if status.installed {
            button("lsp.actions.uninstall")
                .outline()
                .loading(self.languages.uninstalling.contains(id))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.confirm_uninstall(id, name, window, cx)
                }))
        } else {
            button("lsp.actions.install")
                .primary()
                .loading(running)
                .on_click(cx.listener(move |this, _, _, cx| this.install_language(id, cx)))
        };
        let language = self.settings.lsp.get(id).cloned().unwrap_or_default();
        let use_system = Switch::new(SharedString::from(format!("systeme-{id}")))
            .small()
            .checked(language.use_system)
            .label(t("prefs.languages.useSystem"))
            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                let checked = *checked;
                this.change_language(id, move |l| l.use_system = checked, cx);
            }));
        let path = self
            .languages
            .paths
            .get(id)
            .filter(|_| language.use_system)
            .map(|field| div().w_full().max_w(px(420.)).child(field.element()));
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let title = |key: &str| div().pt_1().text_color(muted).child(t(key));
        let detected = match &status.system_server {
            Some(path) => path.clone().into(),
            None => t("prefs.languages.noServer"),
        };
        let progress = install.map(|i| {
            let (text, color) = match &i.error {
                Some(error) => (format!("{} : {error}", i.text).into(), theme.danger),
                None => (i.text.clone(), muted),
            };
            div().text_color(color).child(text)
        });
        let missing: Vec<String> = status
            .missing_project_tools
            .iter()
            .map(|tool| format!("{} ({})", tool.command, tool.purpose))
            .collect();
        let missing = (!missing.is_empty()).then(|| {
            div().pt_1().text_color(theme.warning).child(format!(
                "{} {}",
                t("prefs.languages.missingTools"),
                missing.join(", ")
            ))
        });
        let components = status.components.iter().map(|c| component_row(c, cx));
        v_flex()
            .gap_1()
            .my_2()
            .p_3()
            .text_sm()
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius)
            .child(
                h_flex()
                    .gap_2()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
                    .child(
                        div()
                            .flex_1()
                            .text_color(if status.installed {
                                theme.success
                            } else {
                                muted
                            })
                            .child(state),
                    )
                    .child(action),
            )
            .children(progress)
            .child(title("prefs.languages.managed"))
            .children(components)
            .child(title("prefs.languages.detected"))
            .child(div().child(detected))
            .child(use_system)
            .children(path)
            .children(missing)
            .into_any_element()
    }
}

fn component_row(
    component: &ComponentStatus,
    cx: &Context<SettingsView>,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let (icon, color) = match component.installed {
        true => (IconName::CircleCheck, theme.success),
        false => (IconName::Circle, muted),
    };
    let kind = match component.kind {
        Kind::Runtime => t("prefs.languages.runtime"),
        _ => t("prefs.languages.server"),
    };
    let size = match (component.installed, component.download_size) {
        (true, _) => component.installed_size.map(size_text),
        (false, Some(size)) => Some(t_with(
            "prefs.languages.toDownload",
            &[("size", &size_text(size))],
        )),
        (false, None) => Some(t("prefs.languages.viaNpm")),
    };
    h_flex()
        .flex_wrap()
        .gap_2()
        .child(Icon::new(icon).xsmall().text_color(color))
        .child(component.name)
        .child(
            div()
                .flex_1()
                .text_color(muted)
                .child(format!("{} {kind}", component.version)),
        )
        .children(size.map(|size| div().text_color(muted).child(size)))
}
