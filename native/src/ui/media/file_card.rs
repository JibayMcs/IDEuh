//! Carte d'un fichier que l'éditeur n'affiche pas : sa nature, son poids, sa date, et de quoi
//! l'ouvrir ailleurs.

use std::path::PathBuf;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Context, FocusHandle, Focusable, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, Styled, Window, div, px,
};
use gpui_component::button::ButtonVariants;
use gpui_component::{ActiveTheme, Icon, Sizable, Size, h_flex, v_flex};
use ideuh_core::core::Core;

use super::{MediaKind, Stamp, date_time, open_button, reveal_button, stamp};
use crate::ui::i18n::byte_size;

pub struct FileCard {
    core: Core,
    path: PathBuf,
    kind: MediaKind,
    stamp: Option<Stamp>,
    focus: FocusHandle,
}

impl Focusable for FileCard {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl FileCard {
    pub fn new(core: Core, path: PathBuf, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            core,
            kind: MediaKind::of(&path),
            path,
            stamp: None,
            focus: cx.focus_handle(),
        };
        this.reload(cx);
        this
    }

    pub fn kind(&self) -> MediaKind {
        self.kind
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let path = self.path.clone();
        let reading = cx
            .background_executor()
            .spawn(async move { stamp(&path).ok() });
        cx.spawn(async move |this, cx| {
            let stamp = reading.await;
            let _ = this.update(cx, |this, cx| {
                this.stamp = stamp;
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for FileCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let name = self.path.file_name().unwrap_or_default().to_string_lossy();
        let name = SharedString::from(name.into_owned());
        let mut facts = vec![self.kind.label().to_string()];
        if let Some(stamp) = self.stamp {
            facts.push(byte_size(stamp.bytes));
            facts.extend(stamp.modified.map(date_time));
        }
        let known = self.kind != MediaKind::Unknown;
        v_flex()
            .size_full()
            .track_focus(&self.focus)
            .items_center()
            .justify_center()
            .gap_3()
            .p_4()
            .child(
                Icon::new(self.kind.icon())
                    .with_size(Size::Size(px(56.)))
                    .text_color(theme.muted_foreground),
            )
            .child(div().max_w_full().truncate().text_lg().child(name))
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(facts.join(" · ")),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .justify_center()
                    .gap_2()
                    .when(known, |row| {
                        row.child(open_button(&self.core, &self.path).primary())
                    })
                    .child(reveal_button(&self.core, &self.path)),
            )
    }
}
