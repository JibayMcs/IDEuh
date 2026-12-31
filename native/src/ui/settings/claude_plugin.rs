//! Réglages > Extension Claude : l'extension Claude Code d'IDEuh (ses commandes, son dossier) et
//! les documents de passation du projet, et l'installation du serveur MCP d'IDEuh.

use gpui::{
    AnyElement, Context, Entity, IntoElement, ParentElement, SharedString, Styled, Task, Window,
    div, rems,
};
use gpui_component::button::Button;
use gpui_component::notification::Notification;
use gpui_component::{ActiveTheme, Sizable, WindowExt, h_flex, v_flex};
use ideuh_core::core::executor;
use ideuh_core::handoff::{ClaudePluginInfo, HandoffPaths, paths_save, plugin_info, plugin_reveal};
use ideuh_core::mcp::mcp_install;
use ideuh_core::platform::Slash;

use super::SettingsView;
use super::fields::Section;
use super::text::TextField;
use crate::app::{AppState, CommandFailed};
use crate::ui::i18n::{t, t_with};
use crate::ui::icons::IconName;
use crate::ui::skills::OpenSkills;

pub(super) struct ClaudePlugin {
    /// `None` : pas encore lue, ou aucun projet ouvert.
    info: Option<Result<ClaudePluginInfo, SharedString>>,
    /// Projet dont `info` et les champs montrent les chemins : une saisie y retourne.
    root: Option<String>,
    pub handoff: TextField,
    pub decisions: TextField,
    /// Installation du serveur MCP en cours.
    installing_mcp: bool,
    _loading: Task<()>,
}

impl ClaudePlugin {
    pub fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        Self {
            info: None,
            root: None,
            handoff: TextField::line(String::new(), "", window, cx),
            decisions: TextField::line(String::new(), "", window, cx),
            installing_mcp: false,
            _loading: Task::ready(()),
        }
    }
}

/// Racine du projet affiché sous les réglages.
fn project_root(state: &Entity<AppState>, cx: &gpui::App) -> Option<String> {
    let active = state.read(cx).active()?;
    active.read(cx).root().map(|root| root.slash())
}

impl SettingsView {
    /// Lit l'extension et les documents du projet ouvert.
    pub(super) fn load_plugin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = project_root(&self.state, cx);
        if self.plugin.root != root {
            // La saisie en cours reste au projet où elle a commencé.
            self.commit_handoff_paths(window, cx);
        }
        let Some(root) = root else {
            self.plugin.info = None;
            self.plugin.root = None;
            return;
        };
        let core = self.state.read(cx).core().clone();
        let asked = root.clone();
        let reading = executor::spawn(async move { plugin_info(&core, &asked).await });
        self.plugin._loading = cx.spawn_in(window, async move |this, cx| {
            let info = match reading.await {
                Ok(Ok(info)) => Ok(info),
                Ok(Err(e)) => Err(e.to_string().into()),
                Err(e) => Err(e.to_string().into()),
            };
            let _ = this.update_in(cx, |this, window, cx| {
                if let Ok(info) = &info {
                    let HandoffPaths { handoff, decisions } = info.paths.clone();
                    this.plugin.handoff.sync(handoff, window, cx);
                    this.plugin.decisions.sync(decisions, window, cx);
                }
                this.plugin.info = Some(info);
                this.plugin.root = Some(root);
                cx.notify();
            });
        });
    }

    /// Enregistre les chemins des documents dans `.ideuh/handoff.toml`, s'ils ont changé.
    pub(super) fn commit_handoff_paths(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let plugin = &mut self.plugin;
        let changed =
            plugin.handoff.changed(cx).is_some() || plugin.decisions.changed(cx).is_some();
        // Avant la lecture des chemins, les champs sont vides.
        if !changed || !matches!(plugin.info, Some(Ok(_))) {
            return;
        }
        let Some(root) = plugin.root.clone() else {
            return;
        };
        let paths = HandoffPaths {
            handoff: plugin.handoff.typed(cx),
            decisions: plugin.decisions.typed(cx),
        };
        plugin.handoff.sent(cx);
        plugin.decisions.sent(cx);
        let core = self.state.read(cx).core().clone();
        let (done, saving) = smol::channel::bounded(1);
        // Sur le fil des réglages : quitter attend cette écriture.
        self.state.read(cx).write_before_quit(move || {
            let _ = done.send_blocking(executor::block_on(paths_save(&core, &root, paths)));
        });
        // Le panneau a pu se fermer entre-temps : l'échec est annoncé par l'état.
        let state = self.state.clone();
        cx.spawn_in(window, async move |this, cx| {
            let failure = match saving.recv().await {
                Ok(Ok(_)) => None,
                Ok(Err(e)) => Some(e.to_string()),
                Err(e) => Some(e.to_string()),
            };
            if let Some(failure) = failure {
                state.update(cx, |_, cx| cx.emit(CommandFailed(failure.into())));
            }
            // Les chemins retenus : valeur par défaut d'un champ vidé, ancienne valeur d'un refus.
            let _ = this.update_in(cx, |this, window, cx| this.load_plugin(window, cx));
        })
        .detach();
    }

    /// Quitte les réglages pour la page Skills du projet ouvert.
    fn open_skills(&mut self, cx: &mut Context<Self>) {
        let Some(workspace) = self.state.read(cx).active().cloned() else {
            return;
        };
        self.state
            .update(cx, |state, cx| state.show_settings(false, cx));
        workspace.update(cx, |_, cx| cx.emit(OpenSkills));
    }

    fn reveal_plugin(&mut self, cx: &mut Context<Self>) {
        let Some(root) = project_root(&self.state, cx) else {
            return;
        };
        let core = self.state.read(cx).core().clone();
        let state = self.state.clone();
        let opening = executor::spawn_blocking(move || plugin_reveal(&core, &root));
        cx.spawn(async move |_, cx| {
            if let Ok(Err(e)) = opening.await {
                state.update(cx, |_, cx| cx.emit(CommandFailed(e.to_string().into())));
            }
        })
        .detach();
    }

    fn install_mcp(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.plugin.installing_mcp = true;
        cx.notify();
        let core = self.state.read(cx).core().clone();
        let installing = executor::spawn(async move { mcp_install(&core).await });
        cx.spawn_in(window, async move |this, cx| {
            let note = match installing.await {
                Ok(Ok(cmd)) => {
                    Notification::info(t_with("prefs.claude.mcpInstalled", &[("cmd", &cmd)]))
                }
                Ok(Err(e)) => Notification::error(e.to_string()),
                Err(e) => Notification::error(e.to_string()),
            };
            let _ = cx.update(|window, cx| window.push_notification(note, cx));
            let _ = this.update(cx, |this, cx| {
                this.plugin.installing_mcp = false;
                cx.notify();
            });
        })
        .detach();
    }

    /// Ce que la section Claude ajoute à ses réglages.
    pub(super) fn claude_section(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let docs = Button::new("documents-de-passation")
            .small()
            .outline()
            .label(t("native.settings.claudePlugin"))
            .on_click(cx.listener(|this, _, window, cx| {
                this.go_to(Section::ClaudePlugin, window, cx);
            }));
        let mcp = Button::new("installer-le-mcp")
            .small()
            .outline()
            .label(t("prefs.claude.mcpInstall"))
            .loading(self.plugin.installing_mcp)
            .on_click(cx.listener(|this, _, window, cx| this.install_mcp(window, cx)));
        let claude = &self.settings.claude;
        let command = |extra: &[String]| {
            let base = ["claude", "--session-id <id>"].map(String::from);
            [&base[..], &claude.args, extra].concat().join(" ")
        };
        let theme = cx.theme();
        let preview = v_flex()
            .gap_1()
            .py_2()
            .text_sm()
            .child(
                div()
                    .font_family(theme.mono_font_family.clone())
                    .child(command(&[])),
            )
            .child(
                div()
                    .font_family(theme.mono_font_family.clone())
                    .text_color(theme.warning)
                    .child(command(&claude.bypass_args)),
            )
            .child(
                div()
                    .text_color(theme.muted_foreground)
                    .child(t("prefs.claude.note")),
            );
        vec![
            self.labelled(
                t("native.settings.handoffDocs"),
                Some(t("native.settings.handoffDocsHint")),
                docs,
                cx,
            ),
            self.labelled(
                t("prefs.claude.mcp"),
                Some(t("prefs.claude.mcpHint")),
                mcp,
                cx,
            ),
            preview.into_any_element(),
        ]
    }

    pub(super) fn plugin_section(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        let mono = theme.mono_font_family.clone();
        let text = |text: SharedString| div().py_2().text_sm().text_color(muted).child(text);
        let mut out = vec![text(t("plugins.claude.intro")).into_any_element()];
        if project_root(&self.state, cx).is_some() {
            let skills = Button::new("ouvrir-les-skills")
                .small()
                .outline()
                .icon(IconName::Sparkles)
                .label(t("native.skills.fromSettings"))
                .on_click(cx.listener(|this, _, _, cx| this.open_skills(cx)));
            out.push(h_flex().py_2().child(skills).into_any_element());
        }
        let info = match &self.plugin.info {
            Some(Ok(info)) => info,
            Some(Err(error)) => {
                let error = t_with("plugins.claude.loadError", &[("error", error)]);
                out.push(text(error).text_color(danger).into_any_element());
                return out;
            }
            None => {
                if project_root(&self.state, cx).is_none() {
                    out.push(text(t("plugins.claude.noProject")).into_any_element());
                }
                return out;
            }
        };
        if !info.commands.is_empty() {
            let commands = info.commands.iter().map(|command| {
                h_flex()
                    .items_start()
                    .gap_2()
                    .text_sm()
                    .child(
                        div()
                            .flex_none()
                            .font_family(mono.clone())
                            .child(format!("/{}", command.name)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(muted)
                            .child(command.description.clone()),
                    )
            });
            out.push(
                v_flex()
                    .gap_1()
                    .py_2()
                    .child(t("plugins.claude.commands"))
                    .children(commands)
                    .into_any_element(),
            );
        }
        out.push(
            v_flex()
                .pt_2()
                .child(t("plugins.claude.paths"))
                .child(
                    div()
                        .text_sm()
                        .text_color(muted)
                        .child(t("plugins.claude.pathsHint")),
                )
                .into_any_element(),
        );
        for (label, field) in [
            (t("plugins.claude.handoffDoc"), &self.plugin.handoff),
            (t("plugins.claude.decisionsDoc"), &self.plugin.decisions),
        ] {
            let field = div().w(rems(24.)).max_w_full().child(field.element());
            out.push(self.labelled(label, None, field, cx));
        }
        // Désactivée, l'extension n'a pas de dossier.
        if !info.dir.is_empty() {
            let open = Button::new("dossier-de-l-extension")
                .small()
                .outline()
                .icon(IconName::FolderOpen)
                .label(t("plugins.claude.openDir"))
                .on_click(cx.listener(|this, _, _, cx| this.reveal_plugin(cx)));
            out.push(
                h_flex()
                    .gap_2()
                    .py_2()
                    .child(open)
                    .child(
                        div()
                            .min_w_0()
                            .text_sm()
                            .text_color(muted)
                            .child(info.dir.clone()),
                    )
                    .into_any_element(),
            );
        }
        out
    }
}
