//! L'onglet Historique : la liste des commits, puis le commit actif, ses fichiers et leur diff.
//! L'état est celui de [`HistoryView`], que le volet garde quand l'onglet se ferme.

use std::ops::Range;
use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Context, Entity, FocusHandle, Focusable, FontWeight, Hsla,
    InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, div, px, rems, uniform_list,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::Input;
use gpui_component::resizable::{resizable_panel, v_resizable};
use gpui_component::scroll::Scrollbar;
use gpui_component::spinner::Spinner;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};
use ideuh_core::git::{ALL_BRANCHES, CommitFile};

use super::render::{ROW_HEIGHT, date_time};
use super::{Details, HistoryView, body};
use crate::theme;
use crate::ui::git::changes::render::kind;
use crate::ui::graph::pages::OpenPage;
use crate::ui::i18n::{lang, t, t_count};
use crate::ui::icons::IconName;
use crate::ui::style::{SPACE_LG, SPACE_SM, SPACE_XS};

/// Clé de l'onglet Historique, un par projet.
pub const KEY: &str = "historique";
/// Lignes de la liste montrées à l'ouverture ; la séparation se déplace ensuite.
const ROWS: f32 = 8.;
/// Largeur de la liste des fichiers d'un commit.
const FILES: f32 = 220.;
/// Hauteur d'un fichier, en taille de texte.
const FILE_ROW: f32 = 2.;

/// Bordure d'une ligne : visible quand c'est elle que le clavier fait agir.
pub(super) fn focus_ring(visible: bool, cx: &App) -> Hsla {
    match visible {
        true => theme::color(theme::roles(cx).focus),
        false => gpui::transparent_black(),
    }
}

pub struct HistoryPage {
    history: Entity<HistoryView>,
    _changes: Subscription,
}

impl HistoryPage {
    pub(super) fn new(history: Entity<HistoryView>, cx: &mut Context<Self>) -> Self {
        let changes = cx.observe(&history, |_, _, cx| cx.notify());
        let page = cx.weak_entity();
        history.update(cx, |history, cx| {
            history.page = Some(page);
            history.sync(cx);
        });
        Self {
            history,
            _changes: changes,
        }
    }
}

impl Focusable for HistoryPage {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.history.read(cx).list_focus.clone()
    }
}

impl Render for HistoryPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.history.update(cx, |history, cx| history.page(cx))
    }
}

/// L'onglet des commits.
pub fn tab(history: Entity<HistoryView>) -> OpenPage {
    OpenPage {
        key: KEY.into(),
        title: t("common.views.history"),
        icon: IconName::Clock,
        build: Rc::new(move |_, cx| {
            let history = history.clone();
            let view = cx.new(|cx| HistoryPage::new(history, cx));
            let focus = view.focus_handle(cx);
            (view.into(), focus)
        }),
        again: Rc::new(|_, _, _| {}),
    }
}

impl HistoryView {
    /// L'utilisateur a demandé l'historique : ses commits sont montrés, sauf hors d'un dépôt.
    pub fn show_commits(&mut self, cx: &mut Context<Self>) {
        let git = self.git.read(cx);
        if !git.is_read() || git.status().is_repo {
            self.open_page(cx);
        }
    }

    /// Montre l'onglet des commits.
    pub(super) fn open_page(&mut self, cx: &mut Context<Self>) {
        let page = tab(cx.entity());
        let workspace = self.git.read(cx).workspace().clone();
        workspace.update(cx, |_, cx| cx.emit(page));
    }

    fn page(&self, cx: &mut Context<Self>) -> AnyElement {
        let git = self.git.read(cx);
        let theme = cx.theme();
        let page = v_flex().size_full().text_sm().text_color(theme.foreground);
        if !git.is_read() {
            return page
                .child(div().p_3().child(Spinner::new().small()))
                .into_any_element();
        }
        if !git.status().is_repo {
            let note = div().p_3().text_color(theme.muted_foreground);
            return page.child(note.child(t("git.notRepo"))).into_any_element();
        }
        let error = self.error_note(cx);
        let commits = resizable_panel().size(px(ROW_HEIGHT * ROWS));
        page.child(self.page_toolbar(cx))
            .children(self.file_banner(cx))
            .children(self.name_form(cx))
            .children(error)
            .child(
                div().flex_1().min_h_0().child(
                    v_resizable("historique")
                        .child(commits.child(self.commit_list(cx)))
                        .child(resizable_panel().child(self.active_commit(cx))),
                ),
            )
            .into_any_element()
    }

    /// Pourquoi la dernière lecture a échoué, dans le volet comme dans l'onglet.
    pub(super) fn error_note(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let danger = cx.theme().danger;
        let error = self.error.clone();
        error.map(|error| div().flex_none().p_2().text_color(danger).child(error))
    }

    /// Ce que montre la liste, filtre et relecture.
    fn page_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let shown: SharedString = match self.rev.as_deref() {
            Some(ALL_BRANCHES) => t("native.git.history.allBranches"),
            Some(rev) => rev.to_string().into(),
            None => {
                let branch = self.git.read(cx).status().branch.clone();
                branch.unwrap_or_else(|| "HEAD".into()).into()
            }
        };
        let theme = cx.theme();
        h_flex()
            .flex_none()
            .gap(SPACE_SM)
            .px(SPACE_LG)
            .py(SPACE_XS)
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(t("common.views.history")),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_family(theme.mono_font_family.clone())
                    .text_color(theme.muted_foreground)
                    .child(shown),
            )
            .child(div().flex_1())
            .child(div().w(px(280.)).child(Input::new(&self.filter).small()))
            .child(
                Button::new("actualiser")
                    .ghost()
                    .small()
                    .icon(IconName::RefreshCw)
                    .loading(self.loading)
                    .tooltip(t("common.actions.refresh"))
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
    }

    fn commit_list(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let muted = cx.theme().muted_foreground;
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
            cx.processor(|this, range: Range<usize>, _, cx| {
                range.map(|index| this.row(index, cx)).collect()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();
        v_flex()
            .id("liste-des-commits")
            .track_focus(&self.list_focus)
            .on_key_down(cx.listener(Self::commits_key))
            .size_full()
            .children(empty)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .mx(SPACE_SM)
                    .child(list)
                    .child(Scrollbar::vertical(&self.scroll)),
            )
    }

    /// Le commit actif : message, auteur, date, puis ses fichiers et leur diff.
    fn active_commit(&self, cx: &mut Context<Self>) -> AnyElement {
        let details = self.details.as_ref();
        let shown = details.and_then(|details| Some((details, self.commit(&details.id)?)));
        let Some((details, commit)) = shown else {
            return div().into_any_element();
        };
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let who = format!("{} · {}", commit.author, date_time(commit.time, lang()));
        let text = body(&commit.message).to_string();
        let id = commit.id.clone();
        let has_diff = details.diff.is_some();
        let header = h_flex()
            .flex_none()
            .items_start()
            .gap(SPACE_SM)
            .px(SPACE_LG)
            .pt(SPACE_SM)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(commit.summary.clone()),
                    )
                    .child(div().truncate().text_color(muted).child(who)),
            )
            .child(
                Button::new("hash")
                    .ghost()
                    .small()
                    .icon(IconName::Copy)
                    .label(commit.short.clone())
                    .tooltip(t("history.copyHash"))
                    .on_click(cx.listener(move |this, _, _, cx| this.copy(id.clone(), cx))),
            )
            .when(has_diff, |header| {
                header.child(
                    Button::new("ouvrir-le-diff")
                        .ghost()
                        .small()
                        .icon(IconName::ExternalLink)
                        .tooltip(t("native.git.history.openDiff"))
                        .on_click(cx.listener(|this, _, _, cx| this.open_diff(cx))),
                )
            });
        let text = (!text.is_empty()).then(|| {
            div()
                .id("suite-du-message")
                .flex_none()
                .max_h(rems(8.))
                .overflow_y_scroll()
                .px(SPACE_LG)
                .pt(SPACE_XS)
                .child(text)
        });
        let border = theme.border;
        v_flex()
            .size_full()
            .gap(SPACE_XS)
            .child(header)
            .children(text)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .border_t_1()
                    .border_color(border)
                    .child(self.changed_files(details, cx)),
            )
            .into_any_element()
    }

    fn changed_files(&self, details: &Details, cx: &mut Context<Self>) -> AnyElement {
        let note = |text: SharedString| {
            let muted = cx.theme().muted_foreground;
            let note = div().p_3().text_color(muted).child(text);
            note.into_any_element()
        };
        let files = match &details.files {
            None => return note(t("history.loading")),
            Some(Err(error)) => return note(error.clone()),
            Some(Ok(files)) if files.is_empty() => return note(t("history.noFiles")),
            Some(Ok(files)) => files,
        };
        // Un seul fichier : l'en-tête du diff le nomme déjà.
        let list = (files.len() > 1).then(|| self.file_list(files.len(), cx));
        h_flex()
            .size_full()
            .items_start()
            .children(list)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .children(details.diff.clone()),
            )
            .into_any_element()
    }

    fn file_list(&self, count: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let title = t_count("native.git.history.files", count as i64, &[]);
        let title = div()
            .flex_none()
            .px(SPACE_LG)
            .py(SPACE_XS)
            .text_color(theme.muted_foreground)
            .child(title);
        let border = theme.border;
        let list = uniform_list(
            "fichiers-du-commit",
            count,
            cx.processor(|this, range: Range<usize>, window, cx| {
                let focused = this.files_focus.is_focused(window);
                range
                    .map(|index| this.file_row(index, focused, cx))
                    .collect()
            }),
        )
        .track_scroll(&self.files_scroll)
        .size_full();
        v_flex()
            .id("liste-des-fichiers")
            .track_focus(&self.files_focus)
            .on_key_down(cx.listener(Self::files_key))
            .flex_none()
            .w(px(FILES))
            .h_full()
            .border_r_1()
            .border_color(border)
            .child(title)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .mx(SPACE_SM)
                    .child(list)
                    .child(Scrollbar::vertical(&self.files_scroll)),
            )
    }

    /// Fichier d'indice `index` du commit actif.
    fn changed_file(&self, index: usize) -> Option<(&CommitFile, bool)> {
        let details = self.details.as_ref()?;
        let file = details.files.as_ref()?.as_ref().ok()?.get(index)?;
        Some((file, details.file == index))
    }

    /// `focused` : la liste reçoit les touches, sa ligne active le montre.
    fn file_row(&self, index: usize, focused: bool, cx: &mut Context<Self>) -> AnyElement {
        let Some((file, shown)) = self.changed_file(index) else {
            return div().into_any_element();
        };
        let theme = cx.theme();
        let (hover, selected) = (theme.list_hover, theme.list_active);
        let (letter, key, color) = kind(file.kind, theme::palette(cx));
        let (dir, name) = file
            .rel_path
            .rsplit_once('/')
            .unwrap_or(("", &file.rel_path));
        let hint = SharedString::from(format!("{} : {}", file.rel_path, t(key)));
        h_flex()
            .id(("fichier-du-commit", index))
            .h(rems(FILE_ROW))
            .w_full()
            .gap(SPACE_SM)
            .px(SPACE_SM)
            .rounded(theme.radius)
            .cursor_pointer()
            .border_1()
            .border_color(focus_ring(shown && focused, cx))
            .when(shown, |row| row.bg(selected))
            .when(!shown, |row| row.hover(move |row| row.bg(hover)))
            .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
            .child(div().min_w_0().truncate().child(name.to_string()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(dir.to_string()),
            )
            .child(
                div()
                    .flex_none()
                    .font_family(theme.mono_font_family.clone())
                    .text_xs()
                    .text_color(color)
                    .child(letter),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.files_focus.focus(window, cx);
                this.show_changed(index, cx);
            }))
            .into_any_element()
    }
}
