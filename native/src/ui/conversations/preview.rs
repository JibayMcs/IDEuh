//! Aperçu d'une conversation au survol de sa ligne : ses derniers messages, et de quoi la reprendre.

use gpui::prelude::FluentBuilder;
use gpui::{
    AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render,
    ScrollHandle, SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::spinner::Spinner;
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};
use ideuh_core::conversations;
use ideuh_core::core::executor;

use super::ConversationsView;
use crate::app::Workspace;
use crate::ui::graph::flatten;
use crate::ui::i18n::t;
use crate::ui::markdown::{self, blocks};

const WIDTH: f32 = 440.;
const MAX_HEIGHT: f32 = 340.;

pub(super) struct Message {
    /// Écrit par l'utilisateur.
    user: bool,
    pub text: SharedString,
}

pub(super) struct Preview {
    view: WeakEntity<ConversationsView>,
    workspace: Entity<Workspace>,
    id: String,
    title: SharedString,
    /// La session est ouverte dans un terminal.
    open: bool,
    /// `None` : lecture en cours.
    pub messages: Option<Result<Vec<Message>, SharedString>>,
    scroll: ScrollHandle,
}

impl Preview {
    pub fn new(workspace: Entity<Workspace>, cx: &mut Context<ConversationsView>) -> Entity<Self> {
        let view = cx.weak_entity();
        cx.new(|_| Self {
            view,
            workspace,
            id: String::new(),
            title: SharedString::default(),
            open: false,
            messages: None,
            scroll: ScrollHandle::new(),
        })
    }

    pub fn shows(&self, id: &str) -> bool {
        self.id == id
    }

    /// Lit les derniers messages de la conversation.
    fn load(
        &mut self,
        id: String,
        title: SharedString,
        open: bool,
        reading: impl Future<Output = Result<Vec<conversations::TailMessage>, String>> + 'static,
        cx: &mut Context<Self>,
    ) {
        self.id = id.clone();
        self.title = title;
        self.open = open;
        self.messages = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = reading.await;
            let _ = this.update(cx, |this, cx| {
                if this.id != id {
                    return;
                }
                let read = |message: conversations::TailMessage| Message {
                    user: message.role == "user",
                    text: blocks::hard_breaks(&message.text).into(),
                };
                let result = result.map(|list| list.into_iter().map(read).collect());
                this.messages = Some(result.map_err(SharedString::from));
                this.scroll.scroll_to_bottom();
                cx.notify();
            });
        })
        .detach();
    }

    fn body(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (muted, danger, back) = (theme.muted_foreground, theme.danger, theme.muted);
        let body = v_flex()
            .id("derniers-messages")
            .max_h(px(MAX_HEIGHT))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .gap_2();
        match &self.messages {
            None => body.child(Spinner::new().small()),
            Some(Err(error)) => body.text_color(danger).child(error.clone()),
            Some(Ok(messages)) if messages.is_empty() => {
                body.text_color(muted).child(t("claude.preview.empty"))
            }
            Some(Ok(messages)) => {
                body.children(messages.iter().enumerate().map(|(index, message)| {
                    let id = SharedString::from(format!("message-{}-{index}", self.id));
                    div()
                        .flex_none()
                        .w_full()
                        .rounded(theme.radius)
                        // Les demandes de l'utilisateur se distinguent des réponses.
                        .when(message.user, |m| m.px_2().py_1().bg(back))
                        .child(markdown::message(
                            id,
                            message.text.clone(),
                            &self.workspace,
                            cx,
                        ))
                }))
            }
        }
    }
}

impl Render for Preview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let label = match self.open {
            true => "native.conversations.show",
            false => "claude.preview.resume",
        };
        v_flex()
            .w(px(WIDTH))
            .gap_2()
            .text_sm()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(self.title.clone()),
                    )
                    .child(
                        Button::new("reprendre-apercu")
                            .xsmall()
                            .primary()
                            .label(t(label))
                            .on_click(cx.listener(|this, _, window, cx| {
                                let id = this.id.clone();
                                let _ = this.view.update(cx, |view, cx| view.open(id, window, cx));
                            })),
                    ),
            )
            .child(self.body(cx))
    }
}

impl ConversationsView {
    /// La carte d'une ligne vient de s'ouvrir.
    pub(super) fn show_preview(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        let (title, open) = (self.title_of(id), self.open.contains_key(id));
        let asked = id.to_string();
        let reading =
            executor::spawn(async move { conversations::tail(&core, &root, asked).await });
        let reading = async move { flatten(reading.await) };
        self.preview.update(cx, |preview, cx| {
            preview.load(id.to_string(), title, open, reading, cx);
        });
    }
}
