//! État du serveur du fichier affiché, équivalent de `src/components/LspStatus.tsx` : son
//! badge et son menu dans la barre d'état, et le bandeau qui propose d'installer un langage.

use std::path::{Path, PathBuf};

use gpui::prelude::FluentBuilder;
use gpui::{
    Anchor, AnyElement, App, Context, Entity, InteractiveElement, IntoElement, ParentElement,
    SharedString, Styled, Window, div, px, relative, rems,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_component::progress::Progress;
use gpui_component::{ActiveTheme, Icon, Sizable, h_flex};
use ideuh_core::lsp_client::client::{ClientState, ClientStatus};
use ideuh_core::settings::AnalysisMode;
use ideuh_core::toolchain::{LANGUAGES, Language, LanguageStatus};

use super::install::size_text;
use super::{Health, LspProject, language_of, log, reason_text, running};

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
use crate::editor::EditorView;
use crate::ui::commands::OpenSettings;
use crate::ui::i18n::{t, t_with};
use crate::ui::icons::IconName;
use crate::ui::problems::describe;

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

/// Mot de l'état, pour la barre d'état. L'indisponible se distingue du démarrage et du prêt par le
/// texte autant que par l'icône.
fn label(health: &Health) -> SharedString {
    let server = |language: &Language, key: &str| {
        let values = [("name", language.name), ("state", &*t(key))];
        t_with("native.status.server", &values)
    };
    match health {
        Health::Off => t("lsp.menu.analysisOff"),
        Health::Starting(Some(progress)) | Health::Analyzing(progress) => progress.clone(),
        Health::Starting(None) => t("problems.state.startingTitle"),
        Health::Missing(language) => server(language, "native.status.serverMissing"),
        Health::Failed { language, .. } => server(language, "native.status.serverFailed"),
        Health::Idle(Some(language)) => server(language, "native.status.serverIdle"),
        Health::Idle(None) => t("lsp.menu.analysisIdle"),
        Health::Ready(servers) => servers.join(", ").into(),
    }
}

/// Fichier dont parle l'état de l'analyse : celui affiché s'il a un langage servi, sinon un fichier
/// ouvert que rien n'analyse.
pub fn subject(lsp: &Entity<LspProject>, editor: &Entity<EditorView>, cx: &App) -> Option<PathBuf> {
    let (editor, lsp) = (editor.read(cx), lsp.read(cx));
    let shown = editor.path().filter(|path| language_of(path).is_some());
    let shown = shown.or_else(|| editor.paths().find(|path| lsp.missing(path).is_some()));
    shown.map(Path::to_path_buf)
}

/// Ce que vaut l'analyse de ce fichier, ou du projet s'il n'y en a pas.
pub fn project_health(lsp: &Entity<LspProject>, editor: &Entity<EditorView>, cx: &App) -> Health {
    let subject = subject(lsp, editor, cx);
    lsp.read(cx).health(subject.as_deref(), mode(cx))
}

/// Serveur de langage dans la barre d'état ; un clic ouvre ce qu'on peut en faire. `health` : ce que
/// donne [`project_health`].
pub fn badge(
    health: &Health,
    lsp: &Entity<LspProject>,
    editor: &Entity<EditorView>,
    cx: &App,
) -> impl IntoElement + use<> {
    let (icon, color, title, detail) = describe(health, cx);
    let hint = match health {
        // « Aucun problème signalé » ne vaut que devant la liste.
        Health::Ready(_) => detail,
        _ => format!("{title}\n{detail}").into(),
    };
    let content = h_flex()
        .min_w_0()
        .gap_1p5()
        .text_sm()
        .child(Icon::new(icon).xsmall().flex_none().text_color(color))
        .child(
            div()
                .min_w_0()
                .max_w(rems(16.))
                .truncate()
                .child(label(health)),
        );
    let (lsp, editor) = (lsp.clone(), editor.clone());
    Button::new("serveur-de-langage")
        .debug_selector(|| "etat-serveur".into())
        // La barre d'état peut manquer de place : le nom se tronque.
        .flex_shrink_1()
        .min_w_0()
        .ghost()
        .small()
        .tooltip(hint)
        .child(content)
        .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, window, cx| {
            badge_menu(menu, &lsp, &editor, window, cx)
        })
}

/// Le langage du fichier affiché, puis chacun de ceux qui ont eu un serveur.
fn badge_menu(
    menu: PopupMenu,
    lsp: &Entity<LspProject>,
    editor: &Entity<EditorView>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let path = subject(lsp, editor, cx);
    let subject = path.as_deref().and_then(language_of);
    let project = lsp.read(cx);
    let mut others: Vec<&'static Language> = LANGUAGES
        .iter()
        .filter(|l| project.status(l.id).is_some())
        .filter(|l| subject.is_none_or(|subject| subject.id != l.id))
        .collect();
    let subject = subject.or_else(|| (others.len() == 1).then(|| others.remove(0)));
    let mut menu = menu.max_w(px(420.));
    // Absent, ou installation en échec : le bandeau du fichier propose la suite.
    let offered = path.filter(|path| {
        let failed = subject.and_then(|l| project.installing(l.id));
        project.missing(path).is_some() || failed.is_some_and(|install| install.error.is_some())
    });
    if let (Some(path), Some(language)) = (offered, subject) {
        let (lsp, editor) = (lsp.clone(), editor.clone());
        let missing = t_with("problems.state.missingTitle", &[("name", language.name)]);
        menu = menu
            .label(missing)
            .item(
                PopupMenuItem::new(t("native.status.offer")).on_click(move |_, window, cx| {
                    lsp.update(cx, |lsp, cx| lsp.restore_offer(language.id, cx));
                    let path = path.clone();
                    editor.update(cx, |editor, cx| editor.request_open(path, window, cx));
                }),
            );
    } else if let Some(language) = subject {
        menu = server_items(menu, lsp, language, cx);
    } else if others.is_empty() {
        menu = menu.label(server_label(None, mode(cx)));
    }
    for language in others {
        let lsp = lsp.clone();
        menu = menu.submenu(language.name, window, cx, move |menu, _, cx| {
            server_items(menu.max_w(px(420.)), &lsp, language, cx)
        });
    }
    let mode = mode(cx);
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
    menu.separator().item(
        PopupMenuItem::new(t("prefs.keys.cmd.app.preferences")).action(Box::new(OpenSettings)),
    )
}

/// Le serveur d'un langage, et ce qu'on peut lui demander.
fn server_items(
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
    let mut menu = menu.label(server_label(status, mode));
    if let Some(reason) = status.and_then(|status| status.reason.as_ref()) {
        menu = menu.label(reason_text(reason));
    }
    if is_running {
        menu = menu.item(item("lsp.menu.sleepNow", |lsp, l| lsp.sleep(l.id)));
    } else if mode != AnalysisMode::Off {
        menu = menu.item(item("lsp.menu.start", |lsp, l| lsp.start_now(l)));
    }
    if is_running || failed {
        menu = menu.item(item("lsp.menu.restart", |lsp, l| lsp.restart(l.id)));
    }
    let logged = lsp.clone();
    menu.item(
        PopupMenuItem::new(t("lsp.menu.showLog"))
            .on_click(move |_, window, cx| log::show(&logged, language, window, cx)),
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
    use super::*;

    #[test]
    fn each_state_has_its_own_words() {
        let rust = LANGUAGES.iter().find(|l| l.id == "rust").unwrap();
        let failed = Health::Failed {
            language: rust,
            reason: None,
            install: false,
        };
        let states = [
            Health::Off,
            Health::Starting(None),
            Health::Missing(rust),
            failed,
            Health::Idle(Some(rust)),
            Health::Idle(None),
            Health::Ready(vec!["rust-analyzer".into()]),
        ];
        let labels: std::collections::HashSet<_> = states.iter().map(label).collect();
        assert_eq!(labels.len(), states.len());
        assert!(labels.contains("rust-analyzer"));
        let indexing = Health::Analyzing("Indexing 3/9".into());
        assert_eq!(label(&indexing), "Indexing 3/9");
        let off = AnalysisMode::Off;
        assert_eq!(server_label(None, off), t("lsp.menu.analysisOff"));
    }
}
