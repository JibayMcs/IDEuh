//! Options avec lesquelles chaque session a été lancée : indicateur du bypass, bandeau quand les
//! réglages ont changé depuis, et relance. Une session relancée reprend sa conversation.

use std::time::Instant;

use gpui::{Context, IntoElement, ParentElement, SharedString, Styled, Window, div};
use gpui_component::button::Button;
use gpui_component::{ActiveTheme, Icon, Sizable, h_flex};
use ideuh_core::assistants::AssistantId;
use ideuh_core::settings::Settings;

use super::ConversationsView;
use crate::terminal::Prepared;
use crate::ui::i18n::{t, t_count};
use crate::ui::icons::IconName;
use crate::ui::terminal::SessionPrepared;

/// Une session lancée d'ici.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Launched {
    pub at: Instant,
    /// Sans demande de permissions.
    pub bypass: bool,
    /// Options de Claude des réglages.
    pub options: Vec<String>,
}

impl Launched {
    pub fn new(at: Instant, bypass: bool, settings: &Settings) -> Self {
        Self {
            at,
            bypass,
            options: settings.claude.args.clone(),
        }
    }

    /// Session repartie d'elle-même dans son terminal.
    pub fn again(at: Instant, prepared: &Prepared) -> Self {
        Self {
            at,
            bypass: prepared.bypass,
            options: prepared.options.clone(),
        }
    }

    /// Clé du texte qui dit ce qui a changé depuis le lancement. Les options de Claude ne vont pas
    /// aux autres assistants.
    fn outdated(&self, engine: AssistantId, settings: &Settings) -> Option<&'static str> {
        let bypass = settings.security.bypass_permissions;
        if self.bypass != bypass {
            return Some(match bypass {
                true => "claude.banner.bypassOn",
                false => "claude.banner.bypassOff",
            });
        }
        let changed = engine == AssistantId::CLAUDE && self.options != settings.claude.args;
        changed.then_some("claude.banner.optionsChanged")
    }
}

impl ConversationsView {
    /// La session s'ouvre : demandée, son terminal n'est pas encore là.
    pub(super) fn is_opening(&self, id: &str) -> bool {
        let launched = self.busy.contains(id) && self.launches.contains_key(id);
        launched || self.preparing.contains(id)
    }

    /// Une conversation est repartie dans son terminal, sans passer par ce panneau.
    pub(super) fn prepared(&mut self, event: &SessionPrepared, cx: &mut Context<Self>) {
        let at = cx.background_executor().now();
        self.busy.insert(event.session.clone());
        self.opening(&event.session, Launched::again(at, &event.prepared), cx);
        // Son terminal est peut-être déjà ouvert, et déjà annoncé.
        self.refresh_open(cx);
        self.reload(cx);
    }

    pub(in crate::ui) fn is_bypass(&self, id: &str) -> bool {
        self.launches.get(id).is_some_and(|l| l.bypass)
    }

    /// Sessions ouvertes que les réglages ne décrivent plus, et la raison à donner : le bypass
    /// d'abord.
    pub(in crate::ui) fn outdated(
        &self,
        cx: &Context<Self>,
    ) -> Option<(&'static str, Vec<String>)> {
        let settings = self.workspace.read(cx).core().settings.get();
        let found: Vec<(&'static str, String)> = self
            .list
            .iter()
            .filter(|c| self.open.contains_key(&c.id) && !self.busy.contains(&c.id))
            .filter_map(|c| {
                let reason = self.launches.get(&c.id)?.outdated(c.engine, &settings)?;
                Some((reason, c.id.clone()))
            })
            .collect();
        let options = |reason: &str| reason == "claude.banner.optionsChanged";
        let bypass = found.iter().find(|(reason, _)| !options(reason));
        let reason = bypass.or(found.first())?.0;
        Some((reason, found.into_iter().map(|(_, id)| id).collect()))
    }

    pub(super) fn relaunch(
        &mut self,
        ids: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for id in ids {
            if !self.busy.contains(&id) {
                self.launch(id, true, window, cx);
            }
        }
    }

    pub(super) fn outdated_banner(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let (reason, ids) = self.outdated(cx)?;
        let count = i64::try_from(ids.len()).unwrap_or(i64::MAX);
        let label: SharedString = t_count("claude.banner.relaunch", count, &[]);
        let theme = cx.theme();
        Some(
            h_flex()
                .flex_none()
                .flex_wrap()
                .gap_2()
                .px_2()
                .py_1()
                .bg(theme.muted)
                .child(
                    Icon::new(IconName::TriangleAlert)
                        .small()
                        .text_color(theme.warning),
                )
                .child(div().flex_1().min_w_0().child(t(reason)))
                .child(
                    Button::new("relancer-sessions")
                        .xsmall()
                        .icon(IconName::RefreshCw)
                        .label(label)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.relaunch(ids.clone(), window, cx)
                        })),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_is_outdated_by_what_it_was_launched_with() {
        let mut settings = Settings::default();
        settings.security.bypass_permissions = false;
        let (claude, codex) = (AssistantId::CLAUDE, AssistantId::CODEX);
        let asking = Launched::new(Instant::now(), false, &settings);
        assert_eq!(asking.outdated(claude, &settings), None);
        settings.claude.args.push("--model sonnet".into());
        assert_eq!(
            asking.outdated(claude, &settings),
            Some("claude.banner.optionsChanged")
        );
        assert_eq!(asking.outdated(codex, &settings), None);
        settings.security.bypass_permissions = true;
        for engine in [claude, codex] {
            let reason = asking.outdated(engine, &settings);
            assert_eq!(reason, Some("claude.banner.bypassOn"));
        }
        let free = Launched::new(Instant::now(), true, &settings);
        settings.security.bypass_permissions = false;
        let reason = free.outdated(claude, &settings);
        assert_eq!(reason, Some("claude.banner.bypassOff"));
    }
}
