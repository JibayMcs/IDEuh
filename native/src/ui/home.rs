//! Accueil : ouvrir un dossier, ou un projet récent.

use std::path::{Path, PathBuf};

use gpui::{Context, Entity, IntoElement, ParentElement, Render, Styled, Task, Window, div, px};
use gpui_component::ActiveTheme;
use gpui_component::button::{Button, ButtonVariants};
use ideuh_core::core::executor;
use ideuh_core::project;

use super::commands::OpenFolder;
use super::i18n::t;
use super::icons::IconName;
use super::main_window::project_name;
use crate::app::AppState;

pub struct HomeView {
    state: Entity<AppState>,
    recents: Vec<String>,
    _loading: Task<()>,
}

impl HomeView {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        // Chaque projet ouvert ou fermé change les onglets, et souvent les projets récents.
        cx.observe(&state, |this, _, cx| this.reload(cx)).detach();
        let mut home = Self {
            state,
            recents: Vec::new(),
            _loading: Task::ready(()),
        };
        home.reload(cx);
        home
    }

    /// Relit les projets récents hors du fil principal ; une lecture encore en cours est
    /// abandonnée.
    fn reload(&mut self, cx: &mut Context<Self>) {
        let core = self.state.read(cx).core().clone();
        let reading = executor::spawn_blocking(move || project::recents(&core));
        self._loading = cx.spawn(async move |this, cx| {
            let Ok(recents) = reading.await else { return };
            let _ = this.update(cx, |this, cx| {
                if this.recents != recents {
                    this.recents = recents;
                    cx.notify();
                }
            });
        });
    }
}

impl Render for HomeView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let recents = self.recents.iter().enumerate().map(|(index, path)| {
            let state = self.state.clone();
            let root = PathBuf::from(path);
            Button::new(("recent", index))
                .ghost()
                .icon(IconName::Folder)
                .label(project_name(Path::new(path)))
                .tooltip(path.clone())
                .on_click(move |_, _, cx| {
                    state.update(cx, |state, cx| state.open_folder(root.clone(), cx));
                })
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_4()
            .child(
                Button::new("ouvrir-dossier")
                    .primary()
                    .icon(IconName::FolderOpen)
                    .label(t("native.home.open_folder"))
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenFolder), cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .min_w(px(280.))
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(t("native.home.recent")),
                    )
                    .children(recents),
            )
    }
}
