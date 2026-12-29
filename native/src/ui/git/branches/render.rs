//! Dessin du menu des branches : création, filtre, liste, actions de la branche choisie.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, ClickEvent, Context, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, Window, div, px, uniform_list,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::Input;
use gpui_component::scroll::Scrollbar;
use gpui_component::spinner::Spinner;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Disableable, Icon, Sizable, h_flex, v_flex};

use super::{BranchMenu, Form, Row};
use crate::ui::git::{CloseForm, FORM_CONTEXT, focus};
use crate::ui::i18n::{t, t_with};
use crate::ui::icons::IconName;

/// Hauteur d'une ligne : la même pour toutes, condition de la virtualisation.
const ROW_HEIGHT: f32 = 24.;
/// Lignes visibles sans défiler.
const VISIBLE_ROWS: usize = 14;

impl BranchMenu {
    fn row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let title = |key: &str| {
            h_flex()
                .h(px(ROW_HEIGHT))
                .px_2()
                .text_xs()
                .text_color(muted)
                .child(t(key))
                .into_any_element()
        };
        let branch = match self.rows.get(index) {
            Some(Row::Local) => return title("git.branchMenu.local"),
            Some(Row::Remote) => return title("git.branchMenu.remote"),
            Some(Row::None) => return title("git.branchMenu.none"),
            Some(Row::Branch(index)) => self.branches.get(*index),
            None => None,
        };
        let Some(branch) = branch else {
            return div().into_any_element();
        };
        let selected = self.selected.as_deref() == Some(&branch.name);
        let (hover, active) = (theme.list_hover, theme.list_active);
        let tracked = branch.upstream.as_deref();
        let tracked = tracked.map_or_else(String::new, |up| format!(" ({up})"));
        let hint = SharedString::from(format!("{}{tracked}\n{}", branch.name, branch.summary));
        let gap = |icon: IconName, commits: usize| {
            (commits > 0).then(|| {
                h_flex()
                    .flex_none()
                    .text_xs()
                    .text_color(muted)
                    .child(Icon::new(icon).xsmall())
                    .child(commits.to_string())
            })
        };
        let name = branch.name.clone();
        h_flex()
            .id(("branche", index))
            .h(px(ROW_HEIGHT))
            .w_full()
            .gap_1p5()
            .px_2()
            .rounded(theme.radius)
            .cursor_pointer()
            .when(selected, |row| row.bg(active))
            .hover(move |row| row.bg(hover))
            .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
            .child(
                div()
                    .w(px(14.))
                    .flex_none()
                    .children(branch.current.then(|| {
                        Icon::new(IconName::Check)
                            .xsmall()
                            .text_color(theme.primary)
                    })),
            )
            .child(
                div()
                    .max_w(px(240.))
                    .flex_none()
                    .truncate()
                    .child(name.clone()),
            )
            .children(gap(IconName::ArrowUp, branch.ahead))
            .children(gap(IconName::ArrowDown, branch.behind))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(muted)
                    .child(branch.summary.clone()),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if event.click_count() == 2 {
                    this.checkout(&name, window, cx);
                } else {
                    this.select(&name, cx);
                }
            }))
            .into_any_element()
    }

    /// Actions de la branche choisie, sous la liste.
    fn actions(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let branch = self.selected()?;
        let git = self.git.read(cx);
        let busy = git.busy().is_some();
        let status = git.status();
        let into = status.branch.clone().filter(|_| !status.detached);
        let (name, current, remote) = (branch.name.clone(), branch.current, branch.remote);
        let button = |id: &'static str, label: SharedString| {
            Button::new(id).ghost().xsmall().label(label).disabled(busy)
        };
        let task = !remote && git.task_of_branch(&name).is_some();
        // Le worktree d'une tâche suivie garde sa branche.
        let checkout = (!current && (task || git.focused().is_none())).then(|| {
            let name = name.clone();
            let label = if task {
                "tasks.focus.follow"
            } else if remote {
                "git.branchMenu.checkoutTrack"
            } else {
                "git.branchMenu.checkout"
            };
            button("basculer", t(label))
                .on_click(cx.listener(move |this, _, window, cx| this.checkout(&name, window, cx)))
        });
        let create = {
            let from = (!current).then(|| name.clone());
            button("creer-ici", t("git.branchMenu.newBranchFromHere")).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.start(Form::Create { from: from.clone() }, window, cx);
                },
            ))
        };
        let merge = into.filter(|_| !current).map(|into| {
            let name = name.clone();
            let label = t_with("git.branchMenu.mergeInto", &[("name", &into)]);
            button("fusionner", label).on_click(cx.listener(move |this, _, window, cx| {
                let name = name.clone();
                this.act(
                    move |git, window, cx| git.merge(name, window, cx),
                    window,
                    cx,
                );
            }))
        });
        let rename = (!remote).then(|| {
            let old = name.clone();
            button("renommer", t("git.branchMenu.renameEllipsis")).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.start(Form::Rename { old: old.clone() }, window, cx);
                },
            ))
        });
        let delete = (!remote && !current).then(|| {
            let name = name.clone();
            button("supprimer", t("common.actions.delete"))
                .text_color(cx.theme().danger)
                .on_click(cx.listener(move |this, _, window, cx| {
                    let name = name.clone();
                    this.act(
                        move |git, window, cx| git.delete_branch(name, window, cx),
                        window,
                        cx,
                    );
                }))
        });
        Some(
            v_flex()
                .gap_1()
                .pt_1()
                .border_t_1()
                .border_color(cx.theme().border)
                .child(div().px_2().truncate().child(name.clone()))
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap_1()
                        .children(checkout)
                        .child(create)
                        .children(merge)
                        .children(rename)
                        .children(delete),
                ),
        )
    }

    fn form(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let form = self.form.as_ref()?;
        let creating = matches!(form, Form::Create { .. });
        let (title, accept) = match form {
            Form::Create { from } => {
                let current = self.git.read(cx).status().branch.clone();
                let from = from.clone().or(current).unwrap_or_default();
                (
                    t_with("git.branchMenu.newBranchFrom", &[("name", &from)]),
                    "common.actions.create",
                )
            }
            Form::Rename { old } => (
                t_with("git.branchMenu.renameBranch", &[("name", old)]),
                "common.actions.rename",
            ),
        };
        let ready = self.typed_name(cx).is_some() && self.git.read(cx).busy().is_none();
        let switch = creating.then(|| {
            Checkbox::new("basculer-ensuite")
                .small()
                .label(t("git.branchMenu.checkoutNew"))
                .checked(self.switch)
                .on_click(cx.listener(|this, on: &bool, _, cx| {
                    this.switch = *on;
                    cx.notify();
                }))
        });
        Some(
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(title),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&self.name).small()),
                        )
                        .child(
                            Button::new("valider")
                                .small()
                                .primary()
                                .label(t(accept))
                                .disabled(!ready)
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.submit(window, cx)),
                                ),
                        ),
                )
                .children(switch),
        )
    }
}

impl Render for BranchMenu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let form = self.form(cx);
        let actions = self.actions(cx);
        let theme = cx.theme();
        let list = if self.loaded {
            let list = uniform_list(
                "branches",
                self.rows.len(),
                cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                    range.map(|index| this.row(index, cx)).collect()
                }),
            )
            .track_scroll(&self.scroll)
            .size_full();
            div()
                .relative()
                .h(px(ROW_HEIGHT * self.rows.len().min(VISIBLE_ROWS) as f32))
                .child(list)
                .child(Scrollbar::vertical(&self.scroll))
        } else {
            div().p_2().child(Spinner::new().small())
        };
        v_flex()
            // Échap referme d'abord le formulaire, puis le menu.
            .when(self.form.is_some(), |menu| menu.key_context(FORM_CONTEXT))
            .on_action(cx.listener(|this, _: &CloseForm, window, cx| {
                this.form = None;
                this.filter
                    .update(cx, |filter, cx| filter.focus(window, cx));
                cx.notify();
            }))
            .w(px(440.))
            .gap_2()
            .text_sm()
            .children(focus::banner(&self.git, cx))
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.filter).small()),
                    )
                    .child(
                        Button::new("nouvelle-branche")
                            .small()
                            .primary()
                            .label(t("git.branchMenu.newBranch"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.start(Form::Create { from: None }, window, cx);
                            })),
                    ),
            )
            .children(form)
            .children(
                self.error
                    .clone()
                    .map(|error| div().text_color(theme.danger).child(error)),
            )
            .child(list)
            .children(actions)
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t("git.branchMenu.hint")),
            )
    }
}
