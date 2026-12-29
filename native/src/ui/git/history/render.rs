//! Dessin du panneau : branche affichée et filtre, commits avec leur graphe, détail d'un commit.

use std::path::Path;

use chrono::{DateTime, Local};
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Context, Div, Hsla, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window, div, img, px,
    uniform_list,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::Input;
use gpui_component::menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_component::scroll::Scrollbar;
use gpui_component::spinner::Spinner;
use gpui_component::tooltip::Tooltip;
use gpui_component::{
    ActiveTheme, Colorize, Disableable, Icon, Selectable, Sizable, h_flex, v_flex,
};
use ideuh_core::git::{ALL_BRANCHES, CommitInfo};
use ideuh_core::i18n::Lang;
use ideuh_core::i18n::dates::{full_date_time, relative_time};

use super::{HistoryView, New, Row, graph};
use crate::theme;
use crate::ui::explorer::file_icon;
use crate::ui::git::changes::render::kind;
use crate::ui::git::repo_switch::repo_switch;
use crate::ui::git::{CloseForm, FORM_CONTEXT};
use crate::ui::i18n::{lang, t, t_with};
use crate::ui::icons::IconName;

/// Hauteur d'une ligne : la même pour toutes, condition de la virtualisation et du graphe continu.
pub(super) const ROW_HEIGHT: f32 = 24.;
/// Branches et tags montrés sur une ligne ; les autres sont comptés, et dans l'infobulle.
const MAX_REFS: usize = 3;

/// Date et heure locales.
pub(super) fn date_time(time: i64, lang: Lang) -> String {
    let at = DateTime::from_timestamp(time, 0).unwrap_or_default();
    full_date_time(at.with_timezone(&Local).naive_local(), lang)
}

/// Élément de menu qui agit sur le panneau, pour le commit `id`.
fn item(
    label: SharedString,
    view: &WeakEntity<HistoryView>,
    id: &str,
    action: impl Fn(&mut HistoryView, &str, &mut Window, &mut Context<HistoryView>) + 'static,
) -> PopupMenuItem {
    let (view, id) = (view.clone(), id.to_string());
    PopupMenuItem::new(label).on_click(move |_, window, cx| {
        let _ = view.update(cx, |this, cx| action(this, &id, window, cx));
    })
}

/// Ce que le menu d'un commit propose, selon la branche affichée.
struct Menu {
    view: WeakEntity<HistoryView>,
    id: String,
    tags: Vec<String>,
    /// La liste est celle de la branche courante.
    current: bool,
    /// Elle ne montre que l'historique d'un fichier.
    file: bool,
}

impl Menu {
    fn build(&self, menu: PopupMenu) -> PopupMenu {
        let item = |label, action: fn(&mut HistoryView, &str, &mut Window, &mut Context<_>)| {
            item(label, &self.view, &self.id, action)
        };
        let menu = menu
            .item(item(t("history.copyHash"), |this, id, _, cx| {
                this.copy(id.to_string(), cx)
            }))
            .item(item(t("history.copyMessage"), |this, id, _, cx| {
                if let Some(commit) = this.commit(id) {
                    this.copy(commit.message.clone(), cx);
                }
            }))
            .separator()
            .item(item(t("history.newBranchHere"), |this, id, window, cx| {
                this.start(New::Branch, id, window, cx)
            }))
            .item(item(t("history.newTag"), |this, id, window, cx| {
                this.start(New::Tag, id, window, cx)
            }));
        // Un commit de la branche courante s'annule ; celui d'une autre se reprend.
        let menu = if self.current {
            menu.item(item(t("history.revert"), HistoryView::revert))
        } else {
            menu.item(item(t("history.cherryPick"), HistoryView::cherry_pick))
        };
        let menu = if self.current && !self.file {
            menu.item(item(t("history.rebaseFromHere"), HistoryView::rebase))
        } else {
            menu
        };
        self.tags.iter().fold(menu, |menu, name| {
            let values = [("name", name.as_str())];
            let (pushed, deleted) = (name.clone(), name.clone());
            menu.separator()
                .item(self::item(
                    t_with("history.pushTag", &values),
                    &self.view,
                    &self.id,
                    move |this, _, window, cx| {
                        let name = pushed.clone();
                        this.act(|git, window, cx| git.push_tag(name, window, cx), window, cx);
                    },
                ))
                .item(self::item(
                    t_with("history.deleteTag", &values),
                    &self.view,
                    &self.id,
                    move |this, _, window, cx| {
                        let name = deleted.clone();
                        this.act(
                            |git, window, cx| git.delete_tag(name, window, cx),
                            window,
                            cx,
                        );
                    },
                ))
        })
    }
}

impl HistoryView {
    fn refs(&self, commit: &CommitInfo, cx: &App) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let chip = |color: Hsla| {
            h_flex()
                .flex_none()
                .max_w(px(130.))
                .px_1()
                .gap_0p5()
                .rounded_sm()
                .text_xs()
                .text_color(color)
                .bg(color.opacity(0.15))
        };
        let shown = commit.refs.iter().take(MAX_REFS).map(|name| {
            let remote = self.branches.iter().any(|b| b.remote && b.name == *name);
            let tag = commit.tags.contains(name);
            let color = if tag {
                theme.yellow
            } else if name == "HEAD" {
                theme.green
            } else if remote {
                theme.muted_foreground
            } else {
                theme.blue
            };
            chip(color)
                .children(tag.then(|| Icon::new(IconName::Tag).xsmall()))
                .child(div().min_w_0().truncate().child(name.clone()))
        });
        let more = commit.refs.len().saturating_sub(MAX_REFS);
        h_flex()
            .flex_none()
            .gap_1()
            .children(shown)
            .children((more > 0).then(|| chip(theme.muted_foreground).child(format!("+{more}"))))
    }

    fn commit_row(&self, index: usize, row: usize, cx: &mut Context<Self>) -> AnyElement {
        let commit = &self.commits[index];
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let (hover, active) = (theme.list_hover, theme.list_active);
        let merge = commit.parents.len() > 1;
        let open = self.details.as_ref().is_some_and(|d| d.id == commit.id);
        let mark = if self.shows_graph(cx) {
            graph::commit(&self.graph[index], self.lanes, merge, commit.unpushed).into_any_element()
        } else {
            let color = if commit.unpushed {
                Hsla::parse_hex(theme::palette(cx).git_added).unwrap_or_default()
            } else {
                muted
            };
            Icon::new(IconName::Circle)
                .xsmall()
                .flex_none()
                .text_color(color)
                .into_any_element()
        };
        let mut hint = format!(
            "{} · {} <{}>\n{}\n",
            commit.short,
            commit.author,
            commit.email,
            date_time(commit.time, lang())
        );
        if commit.unpushed {
            hint += &format!("{}\n", t("history.unpushed"));
        }
        if !commit.refs.is_empty() {
            hint += &format!("{}\n", commit.refs.join(", "));
        }
        let hint = SharedString::from(format!("{hint}\n{}", commit.message));
        let menu = Menu {
            view: cx.weak_entity(),
            id: commit.id.clone(),
            tags: commit.tags.clone(),
            current: self.rev.is_none(),
            file: self.file.is_some(),
        };
        let at = DateTime::from_timestamp(commit.time, 0).unwrap_or_default();
        let id = commit.id.clone();
        h_flex()
            .id(("commit", row))
            .h(px(ROW_HEIGHT))
            .w_full()
            .gap_1p5()
            .px_2()
            .cursor_pointer()
            .when(open, |row| row.bg(active))
            .hover(move |row| row.bg(hover))
            .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
            .child(mark)
            .child(
                div()
                    .flex_1()
                    .min_w(px(60.))
                    .truncate()
                    .when(merge, |text| text.text_color(muted))
                    .child(commit.summary.clone()),
            )
            .child(self.refs(commit, cx))
            .child(
                div()
                    .max_w(px(100.))
                    .truncate()
                    .text_xs()
                    .text_color(muted)
                    .child(commit.author.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(muted)
                    .child(relative_time(at, lang())),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.toggle(&id, cx)))
            .context_menu(move |popup, _, _| menu.build(popup))
            .into_any_element()
    }

    /// Ligne du détail d'un commit, à droite des voies du graphe qui continuent.
    fn detail_row(&self, index: usize, cx: &App) -> Div {
        let lanes = self
            .shows_graph(cx)
            .then(|| graph::detail(&self.graph[index], self.lanes));
        h_flex()
            .h(px(ROW_HEIGHT))
            .w_full()
            .gap_1p5()
            .px_2()
            .children(lanes)
    }

    fn file_row(
        &self,
        commit: usize,
        index: usize,
        row: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let files = self.details.as_ref().and_then(|d| d.files.as_ref());
        let Some(file) = files.and_then(|files| files.as_ref().ok()?.get(index)) else {
            return div().into_any_element();
        };
        let theme = cx.theme();
        let (muted, hover) = (theme.muted_foreground, theme.list_hover);
        let (letter, key, color) = kind(file.kind, theme::palette(cx));
        let (dir, name) = file
            .rel_path
            .rsplit_once('/')
            .unwrap_or(("", &file.rel_path));
        let hint = SharedString::from(format!("{} : {}", file.rel_path, t(key)));
        let focused = self.file.as_deref() == Some(&file.path);
        let selected = theme.list_active;
        self.detail_row(commit, cx)
            .id(("fichier-du-commit", row))
            .cursor_pointer()
            .when(focused, |row| row.bg(selected))
            .hover(move |row| row.bg(hover))
            .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
            .child(
                div()
                    .w(px(12.))
                    .flex_none()
                    .text_xs()
                    .text_color(color)
                    .child(letter),
            )
            .child(
                img(file_icon(name, theme.mode.is_dark()))
                    .size_4()
                    .flex_none(),
            )
            .child(div().flex_none().text_color(color).child(name.to_string()))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(muted)
                    .child(dir.to_string()),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.show_diff(index, cx)))
            .into_any_element()
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        match self.rows.get(index) {
            Some(Row::Commit(commit)) => self.commit_row(*commit, index, cx),
            Some(Row::Meta(at)) => {
                let commit = &self.commits[*at];
                let id = commit.id.clone();
                let who = format!("{} · {}", commit.author, date_time(commit.time, lang()));
                self.detail_row(*at, cx)
                    .text_xs()
                    .text_color(muted)
                    .child(
                        Button::new(("hash", index))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Copy)
                            .label(commit.short.clone())
                            .tooltip(t("history.copyHash"))
                            .on_click(cx.listener(move |this, _, _, cx| this.copy(id.clone(), cx))),
                    )
                    .child(div().min_w_0().truncate().child(who))
                    .into_any_element()
            }
            Some(Row::Body(commit, text)) => self
                .detail_row(*commit, cx)
                .child(div().min_w_0().truncate().child(text.clone()))
                .into_any_element(),
            Some(Row::File(commit, file)) => self.file_row(*commit, *file, index, cx),
            Some(Row::Note(commit, text)) => self
                .detail_row(*commit, cx)
                .text_color(muted)
                .child(div().min_w_0().truncate().child(text.clone()))
                .into_any_element(),
            Some(Row::Older) => h_flex()
                .h(px(ROW_HEIGHT))
                .justify_center()
                .child(
                    Button::new("plus-anciens")
                        .ghost()
                        .xsmall()
                        .loading(self.loading)
                        .label(t("history.older"))
                        .on_click(cx.listener(|this, _, _, cx| this.load(true, cx))),
                )
                .into_any_element(),
            None => div().into_any_element(),
        }
    }

    /// Branche dont on montre l'historique.
    fn branch_choice(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let status = self.git.read(cx).status();
        let name = status.branch.as_deref().unwrap_or("HEAD");
        let current = t_with("history.current", &[("name", name)]);
        let mut options = vec![
            (current.clone(), None),
            (t("history.allBranches"), Some(ALL_BRANCHES.to_string())),
        ];
        let others = self.branches.iter().filter(|b| !b.current);
        options.extend(others.map(|b| (b.name.clone().into(), Some(b.name.clone()))));
        let shown = self.rev.clone();
        let label = options.iter().find(|(_, rev)| *rev == shown);
        let label = label.map_or(current, |(label, _)| label.clone());
        let view = cx.weak_entity();
        Button::new("branche-affichee")
            .outline()
            .small()
            .max_w(px(200.))
            .label(label)
            .dropdown_caret(true)
            .tooltip(t("history.branch"))
            .dropdown_menu(move |menu, _, _| {
                let menu = menu.scrollable(true).max_h(px(420.));
                options.iter().fold(menu, |menu, (label, rev)| {
                    let (view, rev) = (view.clone(), rev.clone());
                    let item = PopupMenuItem::new(label.clone()).checked(rev == shown);
                    menu.item(item.on_click(move |_, _, cx| {
                        let rev = rev.clone();
                        let _ = view.update(cx, |this, cx| this.show_branch(rev, cx));
                    }))
                })
            })
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let no_file = self.edited.is_none();
        let blame = self.blame.read(cx);
        let annotated = self
            .edited
            .as_ref()
            .is_some_and(|path| blame.is_shown(path));
        v_flex()
            .gap_1()
            .px_2()
            .py_1()
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_1()
                    .children(repo_switch(&self.git, false, cx))
                    .child(self.branch_button.clone())
                    .child(div().flex_1())
                    .child(
                        Button::new("historique-du-fichier")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Clock)
                            .tooltip(t("history.fileHistoryMenu"))
                            .disabled(no_file)
                            .on_click(cx.listener(|this, _, _, cx| {
                                let file = this.edited.clone();
                                this.show_file(file.as_deref(), cx);
                            })),
                    )
                    .child(
                        Button::new("annoter")
                            .ghost()
                            .xsmall()
                            .icon(IconName::UserPen)
                            .selected(annotated)
                            .tooltip(t(if annotated {
                                "blame.hide"
                            } else {
                                "blame.show"
                            }))
                            .disabled(no_file)
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(file) = this.edited.clone() {
                                    this.annotate(&file, window, cx);
                                }
                            })),
                    )
                    .child(
                        Button::new("actualiser")
                            .ghost()
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .loading(self.loading)
                            .tooltip(t("common.actions.refresh"))
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    ),
            )
            .child(
                h_flex().gap_1().child(self.branch_choice(cx)).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(&self.filter).small()),
                ),
            )
    }

    /// Bandeau de l'historique d'un fichier.
    fn file_banner(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let file = Path::new(self.file.as_ref()?);
        let dir = self.git.read(cx).dir().unwrap_or_default();
        let relative = file.strip_prefix(dir).unwrap_or(file).to_string_lossy();
        let text = t_with("history.fileHistory", &[("path", &relative)]);
        Some(
            h_flex()
                .gap_1()
                .px_2()
                .bg(cx.theme().muted)
                .child(div().flex_1().min_w_0().truncate().child(text))
                .child(
                    Button::new("fermer-le-fichier")
                        .ghost()
                        .xsmall()
                        .icon(IconName::X)
                        .tooltip(t("history.clearFile"))
                        .on_click(cx.listener(|this, _, _, cx| this.show_file(None, cx))),
                ),
        )
    }

    /// Nom de la branche ou du tag à créer.
    fn name_form(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let form = self.form.as_ref()?;
        let (icon, hint) = match form.new {
            New::Branch => (IconName::GitBranch, "history.branchFormHint"),
            New::Tag => (IconName::Tag, "history.tagFormHint"),
        };
        let theme = cx.theme();
        Some(
            v_flex()
                .gap_1()
                .p_2()
                .border_y_1()
                .border_color(theme.border)
                .key_context(FORM_CONTEXT)
                .on_action(cx.listener(|this, _: &CloseForm, window, cx| {
                    this.cancel_form(window, cx);
                }))
                .child(
                    h_flex()
                        .gap_1()
                        .child(Icon::new(icon).small().flex_none())
                        .child(div().flex_none().text_xs().child(form.short.clone()))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&self.name).small()),
                        )
                        .child(
                            Button::new("annuler-la-creation")
                                .ghost()
                                .xsmall()
                                .icon(IconName::X)
                                .tooltip(t("common.actions.cancel"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.cancel_form(window, cx);
                                })),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(t(hint)),
                ),
        )
    }
}

impl Render for HistoryView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let git = self.git.read(cx);
        let theme = cx.theme();
        let body = v_flex().track_focus(&self.focus).size_full().text_sm();
        if !git.is_read() {
            return body.child(div().p_3().child(Spinner::new().small()));
        }
        let muted = theme.muted_foreground;
        if !git.status().is_repo {
            return body
                .child(
                    h_flex()
                        .px_2()
                        .py_1()
                        .children(repo_switch(&self.git, false, cx)),
                )
                .child(div().p_3().text_color(muted).child(t("git.notRepo")));
        }
        let error = self
            .error
            .clone()
            .map(|error| div().p_2().text_color(theme.danger).child(error));
        let empty = self.rows.is_empty().then(|| {
            let text = if self.loading {
                "history.loading"
            } else if self.commits.is_empty() {
                "history.noCommits"
            } else {
                "history.noMatch"
            };
            div().p_3().text_color(muted).child(t(text))
        });
        let list = uniform_list(
            "commits",
            self.rows.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range.map(|index| this.row(index, cx)).collect()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();
        body.child(self.toolbar(cx))
            .children(self.file_banner(cx))
            .children(self.name_form(cx))
            .children(error)
            .children(empty)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(list)
                    .child(Scrollbar::vertical(&self.scroll)),
            )
    }
}
