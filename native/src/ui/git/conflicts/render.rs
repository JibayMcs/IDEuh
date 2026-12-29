//! Dessin de la page des conflits.

use std::path::Path;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::EditorState;
use gpui_component::resizable::{h_resizable, resizable_panel};
use gpui_component::spinner::Spinner;
use gpui_component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use ideuh_core::git_model::conflicts::Choice;

use super::ops::file_name;
use super::{ConflictsPage, Shown, Side, banner};
use crate::ui::commands::SaveFile;
use crate::ui::i18n::{t, t_count, t_with};
use crate::ui::icons::IconName;

impl ConflictsPage {
    /// Fichiers encore en conflit.
    fn files(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let shown = self.shown.as_ref().map(|shown| shown.path.clone());
        let theme = cx.theme();
        let (hover, active, muted) = (theme.list_hover, theme.list_active, theme.muted_foreground);
        let border = theme.border;
        let files: Vec<(String, String)> = self
            .git
            .read(cx)
            .conflicted()
            .map(|change| (change.path.clone(), change.rel_path.clone()))
            .collect();
        let title = t_count("native.git.conflicts.files", files.len() as i64, &[]);
        let rows = files.into_iter().enumerate().map(|(index, (path, rel))| {
            let selected = shown.as_ref() == Some(&path);
            let (dir, name) = rel.rsplit_once('/').unwrap_or(("", &rel));
            v_flex()
                .id(("fichier-en-conflit", index))
                .px_2()
                .py_1()
                .cursor_pointer()
                .hover(move |row| row.bg(hover))
                .when(selected, |row| row.bg(active))
                .child(div().truncate().child(name.to_string()))
                .when(!dir.is_empty(), |row| {
                    let dir = div().truncate().text_xs().text_color(muted);
                    row.child(dir.child(rel[..rel.len() - name.len() - 1].to_string()))
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.select(path.clone(), window, cx);
                }))
        });
        v_flex()
            .id("fichiers-en-conflit")
            .flex_none()
            .w(px(200.))
            .h_full()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(border)
            .child(div().px_2().py_1().text_color(muted).child(title))
            .children(rows)
    }

    /// Conflit courant et ses choix, puis ceux qui règlent tout le fichier.
    fn toolbar(&self, shown: &Shown, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let count = shown.blocks.len();
        let conflicted = self.is_conflicted(&shown.path, cx);
        let busy = self.git.read(cx).busy().is_some();
        let theme = cx.theme();
        let (border, muted) = (theme.border, theme.muted_foreground);
        let step = |id: &'static str, icon: IconName, hint: &str, next: bool| {
            Button::new(id)
                .ghost()
                .xsmall()
                .icon(icon)
                .tooltip(t(hint))
                .on_click(cx.listener(move |this, _, _, cx| this.go(next, cx)))
        };
        let choices =
            Choice::ALL.map(|choice| {
                let key = choice.label_key();
                Button::new(key).xsmall().outline().label(t(key)).on_click(
                    cx.listener(move |this, _, window, cx| this.accept(choice, window, cx)),
                )
            });
        let position = (shown.current + 1).to_string();
        let total = count.to_string();
        let position = t_with(
            "native.git.conflicts.position",
            &[("index", &position), ("count", &total)],
        );
        let blocks = (count > 0).then(|| {
            h_flex()
                .flex_wrap()
                .gap_1()
                .child(step(
                    "precedent",
                    IconName::ArrowUp,
                    "native.git.conflicts.previous",
                    false,
                ))
                .child(step(
                    "suivant",
                    IconName::ArrowDown,
                    "native.git.conflicts.next",
                    true,
                ))
                .child(div().px_1().text_color(muted).child(position))
                .children(choices)
                .child(
                    Button::new("editer")
                        .xsmall()
                        .outline()
                        .icon(IconName::Pencil)
                        .label(t("native.git.conflicts.edit"))
                        .on_click(cx.listener(|this, _, window, cx| this.edit(window, cx))),
                )
        });
        let unread = shown.sides.is_none();
        let take = |side: Side| {
            let key = format!("conflicts.takeAll.{}", side.name());
            Button::new(("tout-prendre", side as usize))
                .ghost()
                .xsmall()
                .label(t(&key))
                .disabled(busy || unread)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.take_all(side, window, cx);
                }))
        };
        h_flex()
            .flex_none()
            .flex_wrap()
            .gap_2()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(border)
            .child(file_name(&shown.path).to_string())
            .when(conflicted, |bar| {
                let left = t_count("conflicts.remaining", count as i64, &[]);
                bar.child(div().text_color(muted).child(left))
            })
            .children(blocks)
            .child(div().flex_1())
            .when(conflicted, |bar| {
                bar.child(take(Side::Ours)).child(take(Side::Theirs)).child(
                    Button::new("resolu")
                        .xsmall()
                        .primary()
                        .label(t("conflicts.markResolved"))
                        .disabled(busy || !self.can_resolve(cx))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.mark_resolved(window, cx);
                        })),
                )
            })
    }

    /// Un des trois textes, sous son titre ; `state` absent : `note` à la place.
    fn pane(
        &self,
        title: &str,
        state: Option<(&Entity<EditorState>, bool)>,
        note: SharedString,
        cx: &App,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let content: AnyElement = match state {
            Some((state, writable)) => {
                let surface = self.editor.read(cx).surface(state);
                surface.readonly(!writable).into_any_element()
            }
            None => div().p_3().text_color(muted).child(note).into_any_element(),
        };
        v_flex()
            .size_full()
            .overflow_hidden()
            .child(
                div()
                    .flex_none()
                    .px_2()
                    .py_0p5()
                    .bg(theme.muted)
                    .text_color(muted)
                    .child(t(title)),
            )
            .child(div().flex_1().min_h_0().child(content))
    }

    fn panes(&self, shown: &Shown, cx: &mut Context<Self>) -> AnyElement {
        let result = self.result(cx);
        let Some(sides) = &shown.sides else {
            return div().p_3().child(Spinner::new().small()).into_any_element();
        };
        let deleted = || t("native.git.conflicts.deletedSide");
        let side = |title, state, text: &Option<String>| {
            let state = text.as_ref().map(|_| (state, false));
            self.pane(title, state, deleted(), cx)
        };
        let ours = side("conflicts.ours", &shown.ours.state, &sides.ours);
        let theirs = side("conflicts.theirs", &shown.theirs.state, &sides.theirs);
        let middle = match (&result, shown.missing) {
            (Some(_), _) | (None, true) => {
                let state = result.as_ref().map(|state| (state, true));
                self.pane("conflicts.result", state, deleted(), cx)
                    .into_any_element()
            }
            // Pas encore lu, onglet fermé, ou pas du texte.
            (None, false) => v_flex()
                .p_3()
                .gap_2()
                .items_start()
                .child(t("native.git.conflicts.notOpen"))
                .child(
                    Button::new("relire")
                        .small()
                        .label(t("git.changes.openFile"))
                        .on_click(cx.listener(|this, _, window, cx| this.load(window, cx))),
                )
                .into_any_element(),
        };
        h_resizable("versions")
            .child(resizable_panel().child(ours))
            .child(resizable_panel().child(middle))
            .child(resizable_panel().child(theirs))
            .into_any_element()
    }
}

impl Render for ConflictsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.reveal(window, cx);
        let muted = cx.theme().muted_foreground;
        let banner = banner(&self.git, None, cx);
        let files = self.files(cx);
        let page = v_flex()
            .track_focus(&self.focus)
            .size_full()
            .text_sm()
            .on_action(cx.listener(|this, _: &SaveFile, window, cx| this.save(window, cx)))
            .children(banner);
        // Le seul fichier en conflit est celui que l'on voit : sa liste n'apprendrait rien.
        let current = self.shown.as_ref().map(|shown| &shown.path);
        let conflicted = self.git.read(cx).conflicted();
        let others = conflicted.filter(|change| Some(&change.path) != current);
        let listed = others.count() > 0;
        let Some(shown) = &self.shown else {
            let note = t("native.git.conflicts.none");
            return page.child(div().p_3().text_color(muted).child(note));
        };
        // Résolu, ou opération abandonnée : le fichier reste lisible.
        let settled = !self.is_conflicted(&shown.path, cx) && self.git.read(cx).is_read();
        let settled = settled.then(|| {
            div()
                .flex_none()
                .px_2()
                .py_1()
                .text_color(muted)
                .child(t("conflicts.noSides"))
        });
        let toolbar = self.toolbar(shown, cx);
        let relative = self.git.read(cx).dir().and_then(|dir| {
            let path = Path::new(&shown.path).strip_prefix(dir).ok()?;
            Some(path.display().to_string())
        });
        let body = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(toolbar)
            .children(settled)
            .child(div().flex_1().min_h_0().child(self.panes(shown, cx)))
            .children(relative.map(|path| {
                div()
                    .flex_none()
                    .px_2()
                    .py_0p5()
                    .truncate()
                    .text_color(muted)
                    .child(path)
            }));
        page.child(
            h_flex()
                .flex_1()
                .min_h_0()
                .items_start()
                .when(listed, |row| row.child(files))
                .child(body),
        )
    }
}
