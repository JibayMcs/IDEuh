//! Dessin du panneau : dépôt et dépôt distant, fichiers, zone de commit.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, Hsla, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window, div, img, px,
    uniform_list,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::Textarea;
use gpui_component::menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_component::scroll::Scrollbar;
use gpui_component::spinner::Spinner;
use gpui_component::tooltip::Tooltip;
use gpui_component::{
    ActiveTheme, Colorize, Disableable, Icon, Selectable, Sizable, h_flex, v_flex,
};
use ideuh_core::git::{ChangeKind, FileChange};
use ideuh_core::git_model::messages::operation_banner;

use super::ChangesView;
use crate::theme::{self, Palette};
use crate::ui::explorer::file_icon;
use crate::ui::git::LastFetch;
use crate::ui::i18n::{lang, t, t_count, t_with};
use crate::ui::icons::IconName;

/// Hauteur d'une ligne : la même pour toutes, condition de la virtualisation.
const ROW_HEIGHT: f32 = 24.;

fn count(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// Lettre, clé du nom et couleur d'un état.
fn kind(kind: ChangeKind, colors: &Palette) -> (&'static str, &'static str, Hsla) {
    let (letter, key, hex) = match kind {
        ChangeKind::Modified => ("M", "git.kinds.modified", colors.git_modified),
        ChangeKind::Added => ("A", "git.kinds.added", colors.git_added),
        ChangeKind::Deleted => ("D", "git.kinds.deleted", colors.git_deleted),
        ChangeKind::Renamed => ("R", "git.kinds.renamed", colors.git_modified),
        ChangeKind::Untracked => ("U", "git.kinds.untracked", colors.git_untracked),
        ChangeKind::Conflicted => ("C", "git.kinds.conflicted", colors.git_conflicted),
    };
    (letter, key, Hsla::parse_hex(hex).unwrap_or_default())
}

/// Élément de menu qui agit sur le panneau.
fn item(
    label: SharedString,
    view: &WeakEntity<ChangesView>,
    action: impl Fn(&mut ChangesView, &mut Window, &mut Context<ChangesView>) + 'static,
) -> PopupMenuItem {
    let view = view.clone();
    PopupMenuItem::new(label).on_click(move |_, window, cx| {
        let _ = view.update(cx, |this, cx| action(this, window, cx));
    })
}

fn file_menu(
    menu: PopupMenu,
    view: &WeakEntity<ChangesView>,
    path: &str,
    rel_path: &str,
    deleted: bool,
) -> PopupMenu {
    let own = || path.to_string();
    let (diff, open, shared, local, undone) = (own(), own(), own(), own(), own());
    let relative = rel_path.to_string();
    let menu = menu.item(item(t("git.changes.showDiff"), view, move |this, w, cx| {
        this.show_diff(&diff, w, cx)
    }));
    // Un fichier supprimé ne s'ouvre pas, et l'ignorer ne changerait rien.
    let menu = if deleted {
        menu
    } else {
        menu.item(item(t("git.changes.openFile"), view, move |this, _, cx| {
            this.open_file(&open, cx)
        }))
        .separator()
        .item(item(t("files.menu.gitignore"), view, move |this, w, cx| {
            this.ignore(&shared, false, w, cx)
        }))
        .item(item(
            t("files.menu.gitExclude"),
            view,
            move |this, w, cx| this.ignore(&local, true, w, cx),
        ))
    };
    menu.separator()
        .item(item(
            t("common.actions.copyRelativePath"),
            view,
            move |this, _, cx| this.copy(relative.clone(), cx),
        ))
        .separator()
        .item(item(t("git.changes.rollback"), view, move |this, w, cx| {
            this.rollback(&undone, w, cx)
        }))
}

/// Infobulle de « Fetch » : ce qu'il fait, et la dernière récupération.
fn fetch_hint(last: Option<&LastFetch>) -> SharedString {
    let title = t("git.branchMenu.fetchTitle");
    let Some(last) = last else {
        return title;
    };
    let when = last.at.format("%H:%M").to_string();
    let last = match &last.error {
        Some(error) => t_with("git.autoFetch.failed", &[("error", error)]),
        None => t_with("git.autoFetch.last", &[("when", &when)]),
    };
    format!("{title}\n{last}").into()
}

impl ChangesView {
    fn repo_label(&self, repo: &str, cx: &Context<Self>) -> SharedString {
        if !repo.is_empty() {
            return repo.to_string().into();
        }
        let root = self.workspace.read(cx).root();
        let name = root.and_then(|root| root.file_name());
        name.map_or_else(
            || ".".into(),
            |name| name.to_string_lossy().into_owned().into(),
        )
    }

    /// Choix du dépôt, si le projet en a plusieurs.
    fn repo_switch(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let git = self.git.read(cx);
        if git.repos().len() < 2 {
            return None;
        }
        let current = git.active().unwrap_or_default().to_string();
        let locked = git.busy().is_some() || self.generating.is_some();
        let options: Vec<(SharedString, String)> = git
            .repos()
            .iter()
            .map(|repo| (self.repo_label(&repo.id, cx), repo.id.clone()))
            .collect();
        let label = self.repo_label(&current, cx);
        let git = self.git.clone();
        Some(
            Button::new("depot")
                .small()
                .outline()
                .icon(IconName::GitFork)
                .label(label)
                .tooltip(t("repos.switchHint"))
                .disabled(locked)
                .dropdown_menu(move |menu, _, _| {
                    options.iter().fold(menu, |menu, (name, repo)| {
                        let (git, repo) = (git.clone(), repo.clone());
                        let item = PopupMenuItem::new(name.clone()).checked(repo == current);
                        menu.item(item.on_click(move |_, _, cx| {
                            git.update(cx, |git, cx| git.select(&repo, cx));
                        }))
                    })
                }),
        )
    }

    /// Branche, écart avec la branche distante, récupérer, tirer, pousser, mettre de côté.
    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let repo_switch = self.repo_switch(cx);
        let git = self.git.read(cx);
        let status = git.status();
        let busy = git.busy().is_some();
        let muted = cx.theme().muted_foreground;
        let branch = status.branch.clone().unwrap_or_default();
        let hint = match &status.upstream {
            _ if status.detached => t_with("git.branchMenu.detached", &[("name", &branch)]),
            Some(upstream) => t_with("git.branchMenu.currentTracking", &[("upstream", upstream)]),
            None => t("git.branchMenu.currentNoUpstream"),
        };
        let gap = |id: &'static str, icon: IconName, key: &str, commits: usize| {
            let hint = t_count(key, count(commits), &[]);
            (commits > 0).then(|| {
                h_flex()
                    .id(id)
                    .gap_0p5()
                    .text_xs()
                    .text_color(muted)
                    .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
                    .child(Icon::new(icon).xsmall())
                    .child(commits.to_string())
            })
        };
        let ahead = gap(
            "avance",
            IconName::ArrowUp,
            "git.branchMenu.ahead",
            status.ahead,
        );
        let behind = gap(
            "retard",
            IconName::ArrowDown,
            "git.branchMenu.behind",
            status.behind,
        );
        let upstream = status.upstream.clone();
        let (pull_hint, push_label, push_hint) = match &upstream {
            Some(upstream) => {
                let values = [("upstream", upstream.as_str())];
                (
                    t_with("git.branchMenu.pullTitle", &values),
                    t("git.branchMenu.push"),
                    t_with("git.branchMenu.pushTitle", &values),
                )
            }
            None => (
                t("git.branchMenu.noUpstream"),
                t("git.branchMenu.publish"),
                t("git.branchMenu.publishTitle"),
            ),
        };
        let button = |id: &'static str, label: SharedString, hint: SharedString| {
            Button::new(id).ghost().xsmall().label(label).tooltip(hint)
        };
        // Branches divergentes (un amend déjà poussé, par exemple) : un push simple serait refusé.
        let diverged = status.ahead > 0 && status.behind > 0;
        let no_branch = status.detached || !status.has_commits;
        let suffix = match status.stashes {
            0 => String::new(),
            stashes => format!(" ({stashes})"),
        };
        h_flex()
            .flex_wrap()
            .gap_1()
            .px_2()
            .py_1()
            .children(repo_switch)
            .child(
                h_flex()
                    .id("branche")
                    .gap_1()
                    .min_w_0()
                    .text_sm()
                    .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
                    .child(Icon::new(IconName::GitBranch).xsmall())
                    .child(div().min_w_0().truncate().child(branch)),
            )
            .children(ahead)
            .children(behind)
            .child(div().flex_1())
            .child(
                button(
                    "fetch",
                    t("git.branchMenu.fetch"),
                    fetch_hint(git.last_fetch()),
                )
                .disabled(busy)
                .on_click(cx.listener(|this, _, window, cx| this.fetch(window, cx))),
            )
            .child(
                button("pull", t("git.branchMenu.pull"), pull_hint)
                    .disabled(busy || upstream.is_none())
                    .on_click(cx.listener(|this, _, window, cx| this.pull(window, cx))),
            )
            .child(
                button("push", push_label, push_hint)
                    .disabled(busy || no_branch)
                    .on_click(cx.listener(|this, _, window, cx| this.push(false, window, cx))),
            )
            .children(diverged.then(|| {
                button(
                    "forcer",
                    t("git.branchMenu.forcePush"),
                    t("git.branchMenu.forcePushTitle"),
                )
                .disabled(busy)
                .on_click(cx.listener(|this, _, window, cx| this.push(true, window, cx)))
            }))
            .child(
                Button::new("mises-de-cote")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Archive)
                    .tooltip(t_with("git.stash.buttonTitle", &[("suffix", &suffix)]))
                    .when(status.stashes > 0, |b| b.label(status.stashes.to_string()))
                    .selected(self.stash.is_some())
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_stash(window, cx))),
            )
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let git = self.git.read(cx);
        let Some(change) = git.changes().get(index) else {
            return div().into_any_element();
        };
        let FileChange { path, rel_path, .. } = change;
        let theme = cx.theme();
        let (muted, hover, dark) = (
            theme.muted_foreground,
            theme.list_hover,
            theme.mode.is_dark(),
        );
        let (letter, kind_key, color) = kind(change.kind, theme::palette(cx));
        let checked = self.is_checked(path);
        let partial = self.excluded_hunks(path).len();
        let (dir, name) = rel_path.rsplit_once('/').unwrap_or(("", rel_path));
        let staged = if change.staged {
            t("git.kinds.staged")
        } else {
            SharedString::default()
        };
        let hint = SharedString::from(format!("{rel_path} : {}{staged}", t(kind_key)));
        let deleted = change.kind == ChangeKind::Deleted;
        let (toggled, shown) = (path.clone(), path.clone());
        let (menu_path, menu_rel) = (path.clone(), rel_path.clone());
        let view = cx.weak_entity();
        let partial = (checked && partial > 0).then(|| {
            let hint = t_count("git.hunks.partial", count(partial), &[]);
            div()
                .id(("partiel", index))
                .flex_none()
                .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
                .child(Icon::new(IconName::CircleDot).xsmall().text_color(muted))
        });
        h_flex()
            .id(("modification", index))
            .h(px(ROW_HEIGHT))
            .w_full()
            .gap_1p5()
            .px_2()
            .cursor_pointer()
            .hover(move |row| row.bg(hover))
            .child(
                // Le clic sur la case ne montre pas le diff.
                div()
                    .id(("choix", index))
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        Checkbox::new(("coche", index))
                            .small()
                            .checked(checked)
                            .disabled(self.draft.is_none())
                            .on_click(cx.listener(move |this, on: &bool, _, cx| {
                                cx.stop_propagation();
                                this.set_checked(&toggled, *on, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .w(px(12.))
                    .flex_none()
                    .text_xs()
                    .text_color(color)
                    .child(letter),
            )
            .child(img(file_icon(name, dark)).size_4().flex_none())
            .child(
                h_flex()
                    .id(("nom", index))
                    .flex_1()
                    .min_w_0()
                    .gap_1p5()
                    .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
                    .child(
                        div()
                            .flex_none()
                            .text_color(if checked { color } else { muted })
                            .child(name.to_string()),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(muted)
                            .child(dir.to_string()),
                    ),
            )
            .children(partial)
            .on_click(cx.listener(move |this, _, window, cx| this.show(&shown, window, cx)))
            .context_menu(move |menu, _, _| file_menu(menu, &view, &menu_path, &menu_rel, deleted))
            .into_any_element()
    }

    fn files(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let total = self.git.read(cx).changes().len();
        let checked = self.checked_count(cx);
        let muted = cx.theme().muted_foreground;
        if total == 0 {
            return v_flex()
                .flex_1()
                .p_3()
                .text_color(muted)
                .child(t("git.changes.noChanges"));
        }
        let title = t_count(
            "git.changes.filesToCommit",
            count(total),
            &[("checked", &checked.to_string())],
        );
        let list = uniform_list(
            "modifications",
            total,
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range.map(|index| this.row(index, cx)).collect()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();
        v_flex()
            .flex_1()
            .min_h_0()
            .child(
                h_flex().px_2().py_1().text_color(muted).child(
                    Checkbox::new("tout")
                        .small()
                        .label(title)
                        .checked(checked == total)
                        .indeterminate(checked > 0 && checked < total)
                        .disabled(self.draft.is_none())
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_all(cx))),
                ),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(list)
                    .child(Scrollbar::vertical(&self.scroll)),
            )
    }

    fn commit_box(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let git = self.git.read(cx);
        let busy = git.busy();
        let has_commits = git.status().has_commits;
        let can_commit = self.can_commit(cx);
        let amend = self.draft.as_ref().is_some_and(|d| d.amend());
        let generating = self.generating.is_some();
        let frozen = self.draft.is_none() || generating || self.committing(cx);
        let theme = cx.theme();
        let generate = if generating {
            Button::new("arreter")
                .ghost()
                .small()
                .loading(true)
                .label(t("common.actions.cancel"))
                .tooltip(t("git.commit.stopGenerating"))
                .on_click(cx.listener(|this, _, window, cx| this.cancel_generation(window, cx)))
        } else {
            Button::new("rediger")
                .ghost()
                .small()
                .icon(IconName::Bot)
                .label(t("git.commit.generate"))
                .tooltip(t("git.commit.generateTitle"))
                .disabled(busy.is_some() || frozen)
                .on_click(cx.listener(|this, _, window, cx| this.generate(window, cx)))
        };
        v_flex()
            .gap_2()
            .p_2()
            .border_t_1()
            .border_color(theme.border)
            .child(
                Textarea::new(&self.message)
                    .small()
                    .h(px(90.))
                    .disabled(frozen),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_1()
                    .child(
                        Checkbox::new("amend")
                            .small()
                            .label(t("git.commit.amend"))
                            .tooltip(t("git.commit.amendTitle"))
                            .checked(amend)
                            .disabled(frozen || !has_commits)
                            .on_click(cx.listener(|this, on: &bool, window, cx| {
                                this.set_amend(*on, window, cx);
                            })),
                    )
                    .child(generate)
                    .child(div().flex_1())
                    .child(
                        Button::new("commit-push")
                            .small()
                            .label(t("git.commit.commitAndPush"))
                            .tooltip(t("git.commit.commitAndPushTitle"))
                            .disabled(!can_commit)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.commit(true, window, cx);
                            })),
                    )
                    .child(
                        Button::new("commit")
                            .small()
                            .primary()
                            .label(t(if amend {
                                "git.commit.amend"
                            } else {
                                "git.commit.commit"
                            }))
                            .disabled(!can_commit)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.commit(false, window, cx);
                            })),
                    ),
            )
            .children(busy.map(|op| {
                h_flex()
                    .gap_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(Spinner::new().xsmall())
                    .child(op.label(lang()))
            }))
    }
}

impl Render for ChangesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let git = self.git.read(cx);
        let theme = cx.theme();
        let error = git
            .error()
            .cloned()
            .map(|error| div().p_2().text_color(theme.danger).child(error));
        let body = v_flex()
            .track_focus(&self.focus)
            .size_full()
            .text_sm()
            .children(error);
        if !git.is_read() {
            return body.child(div().p_3().child(Spinner::new().small()));
        }
        if !git.status().is_repo {
            let muted = theme.muted_foreground;
            return body
                .child(h_flex().px_2().py_1().children(self.repo_switch(cx)))
                .child(div().p_3().text_color(muted).child(t("git.notRepo")));
        }
        let banner = git.status().operation.as_deref().map(|operation| {
            h_flex()
                .gap_2()
                .px_2()
                .py_1()
                .bg(theme.muted)
                .child(
                    Icon::new(IconName::TriangleAlert)
                        .small()
                        .text_color(theme.warning),
                )
                .child(operation_banner(operation, lang()))
        });
        body.child(self.toolbar(cx))
            .children(self.stash.clone())
            .children(banner)
            .child(self.files(cx))
            .child(self.commit_box(cx))
    }
}
