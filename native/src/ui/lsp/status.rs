//! État du serveur du fichier affiché, équivalent de `src/components/LspStatus.tsx` : la pastille
//! et son menu, et le bandeau qui propose d'installer un langage.

use std::path::Path;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Entity, IntoElement, ParentElement, SharedString, Styled, Window, div, px,
    relative,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_component::progress::Progress;
use gpui_component::{ActiveTheme, Icon, Sizable, h_flex};
use ideuh_core::lsp_client::client::{ClientState, ClientStatus};
use ideuh_core::settings::AnalysisMode;
use ideuh_core::toolchain::{Language, LanguageStatus};

use super::install::size_text;
use super::{LspProject, language_of, log, reason_text, running};

/// Ouvre le journal du serveur d'un langage.
pub(in crate::ui) fn show_log(
    lsp: &Entity<LspProject>,
    language: &'static Language,
    window: &mut Window,
    cx: &mut App,
) {
    log::show(lsp, language, window, cx);
}
use crate::app;
use crate::ui::commands::OpenSettings;
use crate::ui::i18n::{t, t_with};
use crate::ui::icons::IconName;

/// Modes d'analyse, avec les clés de leur nom et de leur aide.
const MODES: [(AnalysisMode, &str, &str); 3] = [
    (
        AnalysisMode::OnDemand,
        "lsp.modes.onDemand",
        "lsp.modes.onDemandHint",
    ),
    (AnalysisMode::Auto, "lsp.modes.auto", "lsp.modes.autoHint"),
    (AnalysisMode::Off, "lsp.modes.off", "lsp.modes.offHint"),
];

fn mode(cx: &App) -> AnalysisMode {
    app::state(cx).read(cx).core().settings.get().analysis.mode
}

/// Ce que dit la pastille après le nom du langage.
fn summary(status: Option<&ClientStatus>, mode: AnalysisMode) -> Option<SharedString> {
    match status {
        Some(status) if running(status) => status.progress.clone().map(Into::into),
        _ if mode == AnalysisMode::Off => Some(t("lsp.chip.off")),
        Some(status) if status.state == ClientState::Error => Some(t("lsp.chip.error")),
        _ => Some(t("lsp.chip.idle")),
    }
}

fn hint(status: Option<&ClientStatus>, mode: AnalysisMode) -> SharedString {
    if let Some(status) = status {
        if let Some(reason) = &status.reason {
            return reason_text(reason);
        }
        if let Some(progress) = &status.progress {
            return progress.clone().into();
        }
        if running(status) {
            let server = status.server.clone().unwrap_or_default();
            return match status.managed {
                true => server.into(),
                false => t_with("lsp.chip.systemServer", &[("server", &server)]),
            };
        }
    }
    match mode {
        AnalysisMode::Off => t("lsp.chip.analysisOff"),
        _ => t("lsp.chip.idleHint"),
    }
}

/// Première ligne du menu : quel serveur tourne.
fn server_label(status: Option<&ClientStatus>, mode: AnalysisMode) -> SharedString {
    match status {
        Some(status) if running(status) => {
            let server = status.server.clone().unwrap_or_default();
            let key = match status.managed {
                true => "lsp.menu.managed",
                false => "lsp.menu.system",
            };
            t_with(key, &[("server", &server)])
        }
        _ if mode == AnalysisMode::Off => t("lsp.menu.analysisOff"),
        _ => t("lsp.menu.analysisIdle"),
    }
}

/// Pastille du serveur de `path` ; absente si rien ne sert ce langage.
pub fn chip(lsp: &Entity<LspProject>, path: &Path, cx: &App) -> Option<AnyElement> {
    let language = language_of(path)?;
    let project = lsp.read(cx);
    let status = project.status(language.id);
    let installed = project
        .language_status(language.id)
        .is_some_and(|l| l.installed);
    let theme = cx.theme();
    // Absent et pas en cours d'installation : le dire, et pouvoir retrouver la proposition.
    if project.installing(language.id).is_none() && project.missing(path).is_some() {
        let lsp = lsp.clone();
        let content = h_flex()
            .gap_1p5()
            .child(
                Icon::new(IconName::CircleQuestionMark)
                    .xsmall()
                    .text_color(theme.warning),
            )
            .child(language.name)
            .child(
                div()
                    .text_color(theme.muted_foreground)
                    .child(t("lsp.chip.missing")),
            );
        let chip = Button::new("serveur-absent")
            .ghost()
            .xsmall()
            .tooltip(t("lsp.chip.missingHint"))
            .child(content)
            .on_click(move |_, _, cx| {
                lsp.update(cx, |lsp, cx| lsp.restore_offer(language.id, cx));
            });
        return Some(chip.into_any_element());
    }
    if status.is_none() && !installed {
        return None;
    }
    let color = match status.map(|status| status.state) {
        Some(ClientState::Ready) => theme.success,
        Some(ClientState::Starting) => theme.warning,
        Some(ClientState::Error) => theme.danger,
        _ => theme.muted_foreground,
    };
    let mode = mode(cx);
    let summary = summary(status, mode);
    let content = h_flex()
        .gap_1p5()
        .child(div().size(px(7.)).flex_none().rounded_full().bg(color))
        .child(language.name)
        .children(summary.map(|text| {
            div()
                .max_w(px(260.))
                .truncate()
                .text_color(theme.muted_foreground)
                .child(text)
        }));
    let lsp = lsp.clone();
    let chip = Button::new("serveur-de-langage")
        .ghost()
        .xsmall()
        .tooltip(hint(status, mode))
        .child(content)
        .dropdown_menu(move |menu, _, cx| chip_menu(menu, &lsp, language, cx));
    Some(chip.into_any_element())
}

fn chip_menu(
    menu: PopupMenu,
    lsp: &Entity<LspProject>,
    language: &'static Language,
    cx: &App,
) -> PopupMenu {
    let mode = mode(cx);
    let project = lsp.read(cx);
    let status = project.status(language.id);
    let is_running = status.is_some_and(running);
    let failed = status.is_some_and(|status| status.state == ClientState::Error);
    let item = |key: &str, act: fn(&LspProject, &'static Language)| {
        let lsp = lsp.clone();
        PopupMenuItem::new(t(key)).on_click(move |_, _, cx| act(lsp.read(cx), language))
    };
    let mut menu = menu.max_w(px(420.)).label(server_label(status, mode));
    if let Some(reason) = status.and_then(|status| status.reason.as_ref()) {
        menu = menu.label(reason_text(reason));
    }
    menu = menu.separator();
    if is_running {
        menu = menu.item(item("lsp.menu.sleepNow", |lsp, l| lsp.sleep(l.id)));
    } else if mode != AnalysisMode::Off {
        menu = menu.item(item("lsp.menu.start", |lsp, l| lsp.start_now(l)));
    }
    if is_running || failed {
        menu = menu.item(item("lsp.menu.restart", |lsp, l| lsp.restart(l.id)));
    }
    menu = menu.separator().label(t("lsp.menu.modeTitle"));
    for (choice, name, hint) in MODES {
        let label = format!("{} : {}", t(name), t(hint));
        let item = PopupMenuItem::new(label).checked(choice == mode);
        menu = menu.item(item.on_click(move |_, _, cx| {
            app::state(cx).update(cx, |state, _| {
                state.update_settings(move |settings| settings.analysis.mode = choice)
            });
        }));
    }
    let logged = lsp.clone();
    menu.separator()
        .item(
            PopupMenuItem::new(t("lsp.menu.showLog"))
                .on_click(move |_, window, cx| log::show(&logged, language, window, cx)),
        )
        .item(
            PopupMenuItem::new(t("prefs.keys.cmd.app.preferences")).action(Box::new(OpenSettings)),
        )
}

/// Ce qui sera téléchargé : les composants absents, et leur taille.
fn missing(language: &LanguageStatus) -> (String, String) {
    let absent = || language.components.iter().filter(|c| !c.installed);
    let names: Vec<_> = absent().map(|c| c.name).collect();
    let mut size = size_text(absent().filter_map(|c| c.download_size).sum()).to_string();
    if absent().any(|c| c.download_size.is_none()) {
        size.push_str(&t("lsp.banner.npmPackages"));
    }
    (names.join(" + "), size)
}

/// Bandeau au-dessus du fichier : proposition d'installer le support de son langage, avancement de
/// l'installation, ou échec.
pub fn banner(lsp: &Entity<LspProject>, path: &Path, cx: &App) -> Option<AnyElement> {
    let language = language_of(path)?;
    let project = lsp.read(cx);
    let theme = cx.theme();
    let bar = h_flex()
        .flex_none()
        .gap_2()
        .px_3()
        .py_1()
        .text_sm()
        .border_b_1()
        .border_color(theme.border)
        .bg(theme.muted);
    let button =
        |id: &'static str,
         key: &str,
         act: fn(&mut LspProject, &'static str, &mut gpui::Context<LspProject>)| {
            let lsp = lsp.clone();
            Button::new(id).small().label(t(key)).on_click(
                move |_, _: &mut Window, cx: &mut App| {
                    lsp.update(cx, |lsp, cx| act(lsp, language.id, cx));
                },
            )
        };
    let Some(install) = project.installing(language.id) else {
        project.offer(path)?;
        let (components, size) = missing(project.language_status(language.id)?);
        let absent = t_with(
            "lsp.banner.absent",
            &[
                ("name", language.name),
                ("components", &components),
                ("size", &size),
            ],
        );
        return Some(
            bar.child(Icon::new(IconName::Info).text_color(theme.info))
                .child(div().flex_1().min_w_0().child(absent))
                .child(
                    button("installer-langage", "lsp.actions.install", |lsp, id, cx| {
                        lsp.install(id, cx)
                    })
                    .outline(),
                )
                .child(
                    button("pas-maintenant", "lsp.banner.later", |lsp, id, cx| {
                        lsp.dismiss_offer(id, cx)
                    })
                    .ghost(),
                )
                .into_any_element(),
        );
    };
    let bar = match &install.error {
        Some(error) => bar
            .child(Icon::new(IconName::CircleX).text_color(theme.danger))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(SharedString::from(format!("{} : {error}", install.text))),
            )
            .child(
                button(
                    "reessayer-langage",
                    "common.actions.retry",
                    |lsp, id, cx| lsp.install(id, cx),
                )
                .primary(),
            )
            .child(button(
                "fermer-installation",
                "common.actions.close",
                |lsp, id, cx| lsp.forget_install(id, cx),
            )),
        None => bar
            .child(div().flex_none().child(install.text.clone()))
            .child(div().flex_1().max_w(relative(0.5)).child(
                Progress::new("avancement-installation").map(|bar| match install.ratio {
                    Some(ratio) => bar.value(ratio * 100.),
                    None => bar.loading(true),
                }),
            )),
    };
    Some(bar.into_any_element())
}

#[cfg(test)]
mod tests {
    use ideuh_core::lsp_client::client::StatusReason;

    use super::*;

    #[test]
    fn a_server_is_summed_up() {
        let mut status = ClientStatus {
            state: ClientState::Ready,
            server: Some("rust-analyzer".into()),
            managed: true,
            reason: None,
            progress: None,
        };
        let mode = AnalysisMode::OnDemand;
        assert_eq!(summary(Some(&status), mode), None);
        assert_eq!(hint(Some(&status), mode), "rust-analyzer");
        status.progress = Some("Indexing 3/9".into());
        assert_eq!(summary(Some(&status), mode).unwrap(), "Indexing 3/9");
        status = ClientStatus {
            state: ClientState::Error,
            progress: None,
            reason: Some(StatusReason::Exited(Some(3))),
            ..status
        };
        assert_eq!(summary(Some(&status), mode), Some(t("lsp.chip.error")));
        assert!(hint(Some(&status), mode).contains('3'));
        assert_eq!(summary(None, mode), Some(t("lsp.chip.idle")));
        let off = AnalysisMode::Off;
        assert_eq!(server_label(None, off), t("lsp.menu.analysisOff"));
    }
}
