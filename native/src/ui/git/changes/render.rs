//! Dessin du panneau : dépôt et dépôt distant, fichiers, zone de commit.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window, div, img, px, rems,
    uniform_list,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::Textarea;
use gpui_component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_component::scroll::Scrollbar;
use gpui_component::spinner::Spinner;
use gpui_component::tooltip::Tooltip;
use gpui_component::{
    ActiveTheme, Colorize, Disableable, Icon, Selectable, Sizable, h_flex, v_flex,
};
use ideuh_core::git::{ChangeKind, FileChange};
use ideuh_core::git_model::messages::Refusal;

use super::ChangesView;
use super::filter::Kept;
use crate::theme::{self, Palette};
use crate::ui::commands::{CommitAndPush, keymap};
use crate::ui::conversations::mention::Mention;
use crate::ui::explorer::file_icon;
use crate::ui::git::repo_switch::repo_switch;
use crate::ui::git::{LastFetch, MESSAGE_CONTEXT, conflicts, focus};
use crate::ui::i18n::{lang, t, t_count, t_with};
use crate::ui::icons::IconName;
use crate::ui::style::{SPACE_LG, SPACE_SM, SPACE_XS};

/// Hauteur d'une ligne, en taille de texte : la même pour toutes, condition de la virtualisation.
const ROW: f32 = 2.;
/// Lignes gardées quand le volet manque de place : il défile alors en entier.
const FLOOR: usize = 3;

fn count(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// Lettre, clé du nom et couleur d'un état.
pub(in crate::ui) fn kind(
    kind: ChangeKind,
    colors: &Palette,
) -> (&'static str, &'static str, Hsla) {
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
    let mentioned = own();
    let relative = rel_path.to_string();
    let menu = menu.item(item(t("git.changes.showDiff"), view, move |this, _, cx| {
        this.show_diff(&diff, cx)
    }));
    // Un fichier supprimé ne s'ouvre pas, et l'ignorer ne changerait rien.
    let menu = if deleted {
        menu
    } else {
        menu.item(item(t("git.changes.openFile"), view, move |this, _, cx| {
            this.open_file(&open, cx)
        }))
        .item(item(
            t("git.changes.sendToClaude"),
            view,
            move |this, _, cx| {
                let mention = Mention::file(mentioned.as_str());
                this.workspace.update(cx, |_, cx| cx.emit(mention));
            },
        ))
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
    /// Branche, écart avec la branche distante, récupérer, tirer, pousser, mettre de côté.
    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let repo_switch = repo_switch(&self.git, self.generating.is_some(), cx);
        let filter = self.filter_button(cx);
        let git = self.git.read(cx);
        let status = git.status();
        let busy = git.busy().is_some();
        let muted = cx.theme().muted_foreground;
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
        let branch = h_flex()
            .flex_wrap()
            .gap(SPACE_XS)
            .children(repo_switch)
            .child(self.branches.clone())
            .child(div().flex_1())
            .children(ahead)
            .children(behind);
        let remote = h_flex()
            .flex_wrap()
            .gap(SPACE_XS)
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
            .child(div().flex_1())
            .child(filter)
            .child(
                Button::new("rebase")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ListOrdered)
                    .tooltip(t("native.git.rebase.open"))
                    .disabled(busy || no_branch || status.operation.is_some())
                    .on_click(cx.listener(|this, _, window, cx| this.rebase(window, cx))),
            )
            .child(
                Button::new("mises-de-cote")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Archive)
                    .tooltip(t_with("git.stash.buttonTitle", &[("suffix", &suffix)]))
                    .when(status.stashes > 0, |b| b.label(status.stashes.to_string()))
                    .selected(self.stash.is_some())
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_stash(window, cx))),
            );
        v_flex()
            .flex_none()
            .gap(SPACE_XS)
            .px(SPACE_SM)
            .py(SPACE_XS)
            .child(branch)
            .child(remote)
    }

    fn filter_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let hint = match self.filter_title(cx) {
            Some(title) => t_with("git.changes.filterConversation", &[("title", &title)]),
            None => t("git.changes.filterNoConversation"),
        };
        Button::new("filtre-conversation")
            .ghost()
            .xsmall()
            .icon(IconName::Bot)
            .tooltip(hint)
            .selected(self.is_filtered())
            .on_click(cx.listener(|this, _, _, cx| this.toggle_filter(cx)))
    }

    /// Fichiers cochés que le filtre masque : le commit les prendra aussi.
    fn hidden_note(&self, hidden: usize, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        (hidden > 0).then(|| {
            div()
                .px_2()
                .pb_1()
                .text_xs()
                .text_color(cx.theme().warning)
                .child(t_count("native.git.changes.hidden", count(hidden), &[]))
        })
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let git = self.git.read(cx);
        let Some(change) = git.changes().get(index) else {
            return div().into_any_element();
        };
        let FileChange { path, rel_path, .. } = change;
        let conflicted = change.kind == ChangeKind::Conflicted;
        let viewed = git.viewed() == Some(path);
        let theme = cx.theme();
        let (muted, hover, selected) =
            (theme.muted_foreground, theme.list_hover, theme.list_active);
        let dark = theme.mode.is_dark();
        let (letter, kind_key, color) = kind(change.kind, theme::palette(cx));
        // Un conflit se dit en toutes lettres : c'est lui qui attend l'utilisateur.
        let state = if conflicted {
            let attention = theme::color(theme::roles(cx).attention);
            div()
                .text_color(attention)
                .child(t("native.git.changes.conflict"))
        } else {
            div()
                .font_family(theme.mono_font_family.clone())
                .text_color(color)
                .child(letter)
        };
        let checked = self.is_checked(path);
        let partial = self.excluded_hunks(path).len();
        let (dir, name) = rel_path.rsplit_once('/').unwrap_or(("", rel_path));
        let staged = change.staged && !conflicted;
        let suffix = if staged {
            t("git.kinds.staged")
        } else {
            SharedString::default()
        };
        let hint = SharedString::from(format!("{rel_path} : {}{suffix}", t(kind_key)));
        let staged = staged.then(|| {
            div()
                .flex_none()
                .text_xs()
                .text_color(muted)
                .child(t("native.git.changes.staged"))
        });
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
            .h(rems(ROW))
            .w_full()
            .gap_1p5()
            .px(SPACE_SM)
            .rounded(theme.radius)
            .cursor_pointer()
            .when(viewed, |row| row.bg(selected))
            .when(!viewed, |row| row.hover(move |row| row.bg(hover)))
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
                            .min_w_0()
                            .truncate()
                            .when(!checked && !conflicted, |name| name.text_color(muted))
                            .child(name.to_string()),
                    )
                    .child(
                        // Le dossier ne prend que la place que le nom laisse.
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(muted)
                            .child(dir.to_string()),
                    ),
            )
            .children(partial)
            .children(staged)
            .child(state.flex_none().text_xs())
            .on_click(cx.listener(move |this, _, _, cx| this.show(&shown, cx)))
            .context_menu(move |menu, _, _| file_menu(menu, &view, &menu_path, &menu_rel, deleted))
            .into_any_element()
    }

    fn files(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let shown = self.shown(cx);
        let total = shown.len();
        let (checked, hidden) = self.checked_count(cx);
        let hidden = self.hidden_note(hidden, cx);
        let muted = cx.theme().muted_foreground;
        if total == 0 {
            let empty = self.git.read(cx).changes().is_empty();
            let body = v_flex().flex_none().p_3().text_color(muted);
            return match self.kept(cx) {
                _ if empty => body.child(t("git.changes.noChanges")),
                Kept::Loading => body.child(Spinner::new().small()),
                Kept::Failed(error) => body.child(error),
                _ => body.child(t("git.changes.noChangesInConversation")),
            }
            .children(hidden);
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
                let shown = this.shown(cx);
                let shown = shown.get(range).unwrap_or_default().iter();
                shown.map(|index| this.row(*index, cx)).collect()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();
        let heading = h_flex()
            .flex_none()
            .px(SPACE_SM)
            .gap(SPACE_XS)
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(muted)
            .child(div().flex_1().child(t("native.git.changes.title")))
            .child(
                div()
                    .px_1p5()
                    .rounded(cx.theme().radius)
                    .bg(cx.theme().secondary)
                    .child(total.to_string()),
            );
        // La liste prend la hauteur de ses lignes, le commit la suit ; à l'étroit, elle défile.
        v_flex()
            .flex_initial()
            .min_h(rems(ROW * (total.min(FLOOR) + 2) as f32))
            .gap(SPACE_XS)
            .pt(SPACE_XS)
            .child(heading)
            .child(
                h_flex().flex_none().px(SPACE_LG).text_color(muted).child(
                    Checkbox::new("tout")
                        .small()
                        .label(title)
                        .checked(checked == total)
                        .indeterminate(checked > 0 && checked < total)
                        .disabled(self.draft.is_none())
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_all(cx))),
                ),
            )
            .children(hidden)
            .child(
                div()
                    .relative()
                    .flex_initial()
                    .h(rems(ROW * total as f32))
                    .min_h_0()
                    .mx(SPACE_SM)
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
        let push_hint = t("native.git.changes.pushHint");
        let push_hint = match keymap(cx).combos("git.commitAndPush").first() {
            Some(combo) => format!("{push_hint} ({combo})").into(),
            None => push_hint,
        };
        let theme = cx.theme();
        let refusal = self.blocked(cx);
        let locked = refusal.is_some();
        let blocked = refusal.map(|refusal| {
            let text = match refusal {
                Refusal::OperationPending => conflicts::commit_locked(git),
                _ => None,
            };
            let text = text.unwrap_or_else(|| refusal.message(lang()).into());
            h_flex()
                .items_start()
                .gap(SPACE_SM)
                .text_color(theme::color(theme::roles(cx).attention))
                .child(
                    Icon::new(IconName::LockKeyhole)
                        .small()
                        .flex_none()
                        .mt_0p5(),
                )
                .child(div().flex_1().min_w_0().child(text))
        });
        let why = locked.then(|| {
            h_flex()
                .pt(SPACE_XS)
                .border_t_1()
                .border_color(theme.border)
                .child(
                    Button::new("pourquoi")
                        .link()
                        .small()
                        .label(t("native.git.operation.why"))
                        .on_click(cx.listener(|this, _, _, cx| this.explain(cx))),
                )
        });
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
            .flex_none()
            .gap(SPACE_SM)
            .p(SPACE_SM)
            .mt(SPACE_SM)
            .border_t_1()
            .border_color(theme.border)
            .child(
                div()
                    .key_context(MESSAGE_CONTEXT)
                    .on_action(cx.listener(|this, _: &CommitAndPush, window, cx| {
                        this.commit(true, window, cx);
                    }))
                    .child(
                        Textarea::new(&self.message)
                            .small()
                            .h(px(90.))
                            .disabled(frozen),
                    ),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .gap(SPACE_XS)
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
                    .child(div().flex_1())
                    .child(generate),
            )
            .children(blocked)
            .child(
                Button::new("commit")
                    .small()
                    .primary()
                    .w_full()
                    .icon(IconName::GitCommitHorizontal)
                    .label(t(if amend {
                        "native.git.changes.amend"
                    } else {
                        "native.git.changes.create"
                    }))
                    .disabled(!can_commit)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.commit(false, window, cx);
                    })),
            )
            .child(
                Button::new("commit-push")
                    .small()
                    .outline()
                    .w_full()
                    .label(t("git.commit.commitAndPush"))
                    .tooltip(push_hint)
                    .disabled(!can_commit)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.commit(true, window, cx);
                    })),
            )
            .children(why)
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
            .id("modifications-et-commit")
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
                .children(focus::banner(&self.git, cx))
                .child(
                    h_flex()
                        .px_2()
                        .py_1()
                        .children(repo_switch(&self.git, false, cx)),
                )
                .child(div().p_3().text_color(muted).child(t("git.notRepo")));
        }
        let banner = conflicts::banner(&self.git, &self.editor, cx);
        body.overflow_y_scroll()
            .child(self.toolbar(cx))
            .children(focus::banner(&self.git, cx))
            .children(self.stash.clone())
            .children(banner)
            .child(self.files(cx))
            .child(self.commit_box(cx))
    }
}
