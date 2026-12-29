//! Serveurs MCP vus par Claude depuis le projet (`claude mcp list`), équivalent de
//! `src/components/McpStatus.tsx`. La vérification lance chaque serveur (quelques secondes) : elle
//! est faite à l'ouverture du projet et à la demande seulement.

use std::time::Instant;

use gpui::prelude::FluentBuilder;
use gpui::{
    Anchor, App, Context, Entity, Hsla, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::popover::Popover;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Disableable, Icon, Sizable, h_flex, v_flex};
use ideuh_core::claude_cli::{self, McpServer, McpState};
use ideuh_core::core::executor;

use crate::app::{Status, Workspace};
use crate::ui::conversations::ConversationsView;
use crate::ui::i18n::{t, t_with};
use crate::ui::icons::IconName;

pub struct McpView {
    workspace: Entity<Workspace>,
    conversations: Entity<ConversationsView>,
    /// En échec d'abord : ce sont eux qu'on vient voir.
    servers: Vec<McpServer>,
    checking: bool,
    checked_at: Option<Instant>,
    error: Option<SharedString>,
    open: bool,
}

fn state_key(state: McpState) -> &'static str {
    match state {
        McpState::Connected => "mcp.states.connected",
        McpState::Failed => "mcp.states.failed",
        McpState::NeedsAuth => "mcp.states.needsAuth",
        McpState::Unknown => "mcp.states.unknown",
    }
}

fn sort(servers: &mut [McpServer]) {
    servers.sort_by(|a, b| {
        let connected = |s: &McpServer| s.state == McpState::Connected;
        connected(a)
            .cmp(&connected(b))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}

pub fn ago(at: Instant) -> SharedString {
    let seconds = at.elapsed().as_secs();
    let count = |key, n: u64| t_with(key, &[("n", &n.to_string())]);
    match seconds {
        0..60 => t("common.time.justNow"),
        60..3_600 => count("common.time.minutesAgo", seconds / 60),
        _ => count("common.time.hoursAgo", seconds / 3_600),
    }
}

impl McpView {
    pub fn new(
        workspace: Entity<Workspace>,
        conversations: Entity<ConversationsView>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&workspace, |this, _, cx| this.first_check(cx))
            .detach();
        let mut this = Self {
            workspace,
            conversations,
            servers: Vec::new(),
            checking: false,
            checked_at: None,
            error: None,
            open: false,
        };
        this.first_check(cx);
        this
    }

    /// À l'ouverture du projet, une seule fois.
    fn first_check(&mut self, cx: &mut Context<Self>) {
        // Un test ne lance pas les outils de l'utilisateur.
        if !cfg!(test) && self.checked_at.is_none() {
            self.check(cx);
        }
    }

    pub fn check(&mut self, cx: &mut Context<Self>) {
        let workspace = self.workspace.read(cx);
        if self.checking || *workspace.status() != Status::Ready {
            return;
        }
        let Some(root) = workspace.root() else {
            return;
        };
        let (core, root) = (
            workspace.core().clone(),
            root.to_string_lossy().into_owned(),
        );
        self.checking = true;
        self.error = None;
        let listing = executor::spawn(async move { claude_cli::mcp_list(&core, &root).await });
        cx.spawn(async move |this, cx| {
            let result = match listing.await {
                Ok(result) => result.map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            };
            let _ = this.update(cx, |this, cx| this.checked(result, cx));
        })
        .detach();
        cx.notify();
    }

    fn checked(&mut self, result: Result<Vec<McpServer>, String>, cx: &mut Context<Self>) {
        self.checking = false;
        self.checked_at = Some(Instant::now());
        match result {
            Ok(mut servers) => {
                sort(&mut servers);
                self.servers = servers;
            }
            // La dernière liste reste affichée.
            Err(error) => self.error = Some(error.into()),
        }
        cx.notify();
    }

    /// Le détail est affiché.
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn open(&mut self, cx: &mut Context<Self>) {
        self.open = true;
        cx.notify();
    }

    /// Serveurs connectés, et les autres.
    fn counts(&self) -> (usize, usize) {
        let ok = self.servers.iter();
        let ok = ok.filter(|s| s.state == McpState::Connected).count();
        (ok, self.servers.len() - ok)
    }

    fn hint(&self) -> SharedString {
        let (ok, ko) = self.counts();
        match &self.error {
            _ if self.checking => t("mcp.checkingTitle"),
            Some(error) => t_with("mcp.errorTitle", &[("error", error)]),
            None => t_with(
                "mcp.summary",
                &[("ok", &ok.to_string()), ("ko", &ko.to_string())],
            ),
        }
    }

    fn row(&self, index: usize, server: &McpServer, cx: &App) -> impl IntoElement {
        let theme = cx.theme();
        let color = match server.state {
            McpState::Connected => theme.success,
            McpState::Failed => theme.danger,
            McpState::NeedsAuth => theme.warning,
            McpState::Unknown => theme.muted_foreground,
        };
        let state = t(state_key(server.state));
        let hint = SharedString::from(format!("{state}\n{}\n{}", server.target, server.detail));
        let detail = (server.state != McpState::Connected).then(|| {
            div()
                .pl_4()
                .text_color(theme.muted_foreground)
                .child(SharedString::from(server.detail.clone()))
        });
        v_flex()
            .id(("serveur-mcp", index))
            .py_0p5()
            .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
            .child(
                h_flex()
                    .gap_2()
                    .child(div().size(px(7.)).flex_none().rounded_full().bg(color))
                    .child(
                        div()
                            .flex_none()
                            .child(SharedString::from(server.name.clone())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(theme.muted_foreground)
                            .child(SharedString::from(server.target.clone())),
                    ),
            )
            .children(detail)
    }

    fn menu(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut title = t("mcp.title").to_string();
        if let Some(at) = self.checked_at.filter(|_| !self.checking) {
            let checked = t_with("mcp.checkedAt", &[("ago", &ago(at))]);
            title = format!("{title} · {checked}");
        }
        let recheck = Button::new("reverifier-mcp")
            .link()
            .xsmall()
            .label(t(if self.checking {
                "mcp.checking"
            } else {
                "mcp.recheck"
            }))
            .disabled(self.checking)
            .on_click(cx.listener(|this, _, _, cx| this.check(cx)));
        let empty = self.servers.is_empty().then(|| {
            div()
                .text_color(cx.theme().muted_foreground)
                .child(t(if self.checking {
                    "mcp.launching"
                } else {
                    "mcp.none"
                }))
        });
        let rows: Vec<_> = self
            .servers
            .iter()
            .enumerate()
            .map(|(index, server)| self.row(index, server, cx))
            .collect();
        // Gestion : `/mcp` dans la session ouverte.
        let manage = self
            .conversations
            .read(cx)
            .command_session()
            .map(|session| {
                Button::new("gerer-mcp")
                    .ghost()
                    .small()
                    .label(format!("{}  /mcp", t("mcp.manage")))
                    .tooltip(t("mcp.manageTitle"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open = false;
                        this.conversations.update(cx, |conversations, cx| {
                            conversations.insert_command(&session, "/mcp", cx)
                        });
                        cx.notify();
                    }))
            });
        v_flex()
            .w(px(380.))
            .gap_2()
            .text_xs()
            .child(
                h_flex()
                    .justify_between()
                    .gap_2()
                    .child(SharedString::from(title))
                    .child(recheck),
            )
            .children(self.error.clone().map(|error| {
                div()
                    .text_color(cx.theme().danger)
                    .child(t_with("mcp.errorTitle", &[("error", &error)]))
            }))
            .child(
                v_flex()
                    .id("serveurs-mcp")
                    .max_h(px(420.))
                    .overflow_y_scroll()
                    .children(empty)
                    .children(rows),
            )
            .children(manage)
    }
}

/// Une icône et un nombre : la couleur ne dit rien à elle seule.
fn mark(icon: IconName, color: Hsla, count: usize) -> impl IntoElement {
    h_flex()
        .gap_1()
        .child(Icon::new(icon).xsmall().text_color(color))
        .child(count.to_string())
}

impl Render for McpView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (ok, ko) = self.counts();
        let counted = !self.checking && !self.servers.is_empty();
        let content = h_flex()
            .gap_1p5()
            .child("MCP")
            .text_sm()
            .when(self.checking, |row| {
                row.child(Icon::new(IconName::LoaderCircle).xsmall())
            })
            .when(!self.checking && self.error.is_some(), |row| {
                let icon = Icon::new(IconName::TriangleAlert).xsmall();
                row.child(icon.text_color(theme.warning))
            })
            .when(counted, |row| {
                row.child(mark(IconName::CircleCheck, theme.success, ok))
            })
            .when(counted && ko > 0, |row| {
                row.child(mark(IconName::CircleX, theme.danger, ko))
            });
        let view = cx.weak_entity();
        let menu = self.open.then(|| self.menu(cx));
        Popover::new("serveurs-mcp")
            .anchor(Anchor::BottomRight)
            .open(self.open)
            .on_open_change(move |open, _, cx| {
                let _ = view.update(cx, |this, cx| {
                    this.open = *open;
                    cx.notify();
                });
            })
            .trigger(
                Button::new("etat-mcp")
                    .ghost()
                    .small()
                    .tooltip(self.hint())
                    .child(content),
            )
            .when_some(menu, |popover, menu| popover.child(menu))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_in_trouble_come_first() {
        let server = |name: &str, state| McpServer {
            name: name.into(),
            target: String::new(),
            state,
            detail: String::new(),
        };
        let mut servers = [
            server("b", McpState::Connected),
            server("z", McpState::Failed),
            server("a", McpState::Connected),
            server("m", McpState::NeedsAuth),
        ];
        sort(&mut servers);
        let names: Vec<_> = servers.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["m", "z", "a", "b"]);
    }
}
