//! Le volet Historique : branches locales et distantes, étiquettes. En choisir une montre ses
//! commits dans l'onglet du centre.

use std::ops::Range;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, KeyDownEvent, ParentElement,
    Render, ScrollStrategy, SharedString, StatefulInteractiveElement, Styled, Window, div, rems,
    uniform_list,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::scroll::Scrollbar;
use gpui_component::spinner::Spinner;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Disableable, Icon, Selectable, Sizable, h_flex, v_flex};
use ideuh_core::git::{ALL_BRANCHES, BranchInfo, CommitInfo};

use super::page::focus_ring;
use super::{HistoryView, reached};
use crate::ui::git::repo_switch::repo_switch;
use crate::ui::i18n::{t, t_with};
use crate::ui::icons::IconName;
use crate::ui::style::{SPACE_SM, SPACE_XS};

/// Hauteur d'une ligne, en taille de texte : la même pour toutes, condition de la virtualisation.
const ROW: f32 = 2.;

/// Ligne du volet.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Ref {
    /// Clé du titre d'un groupe.
    Title(&'static str),
    All,
    /// Aucune branche n'est courante : HEAD détachée.
    Head,
    Branch(String),
    Tag(String),
}

/// Lignes du volet. Les étiquettes sont celles des commits lus ; `complete` : ils le sont tous.
pub(super) fn refs(branches: &[BranchInfo], commits: &[CommitInfo], complete: bool) -> Vec<Ref> {
    let group = |remote: bool| {
        let all = branches.iter();
        all.filter(move |branch| branch.remote == remote)
            .map(|branch| Ref::Branch(branch.name.clone()))
    };
    let mut rows = vec![Ref::All, Ref::Title("native.git.history.local")];
    if !branches.iter().any(|branch| branch.current) {
        rows.push(Ref::Head);
    }
    rows.extend(group(false));
    if branches.iter().any(|branch| branch.remote) {
        rows.push(Ref::Title("native.git.history.remote"));
        rows.extend(group(true));
    }
    let mut tags = commits.iter().flat_map(|commit| &commit.tags).peekable();
    if tags.peek().is_some() {
        rows.push(Ref::Title(if complete {
            "native.git.history.tags"
        } else {
            "native.git.history.tagsRead"
        }));
        rows.extend(tags.cloned().map(Ref::Tag));
    }
    rows
}

impl HistoryView {
    /// Lignes affichées. Une branche ou un fichier seuls n'ont pas toutes les étiquettes du dépôt,
    /// même lus en entier.
    pub(super) fn shown_refs(&self) -> Vec<Ref> {
        let all = self.rev.as_deref() == Some(ALL_BRANCHES) && self.file.is_none();
        refs(&self.branches, &self.commits, self.complete && all)
    }

    /// Valeur de `rev` qui montre les commits de cette ligne ; `None` : un titre ou une étiquette.
    fn rev_of(&self, row: &Ref) -> Option<Option<String>> {
        match row {
            Ref::Title(_) | Ref::Tag(_) => None,
            Ref::All => Some(Some(ALL_BRANCHES.to_string())),
            Ref::Head => Some(None),
            // La courante se lit sans `rev` : ses commits pas encore poussés sont marqués.
            Ref::Branch(name) => {
                let current = self.branches.iter().any(|b| b.current && b.name == *name);
                Some((!current).then(|| name.clone()))
            }
        }
    }

    fn is_shown_ref(&self, row: &Ref) -> bool {
        self.rev_of(row).is_some_and(|rev| rev == self.rev)
    }

    /// Ligne que le clavier fait agir.
    fn cursor(&self, rows: &[Ref]) -> Option<usize> {
        let reached = self.ref_cursor.as_ref();
        let reached = reached.and_then(|at| rows.iter().position(|row| row == at));
        reached.or_else(|| rows.iter().position(|row| self.is_shown_ref(row)))
    }

    /// Montre les commits d'une branche, ou celui d'une étiquette.
    fn choose_ref(&mut self, row: &Ref, cx: &mut Context<Self>) {
        self.ref_cursor = Some(row.clone());
        if let Ref::Tag(name) = row {
            self.open_tag(name, cx);
        } else if let Some(rev) = self.rev_of(row) {
            self.open_branch(rev, cx);
        }
    }

    /// Les flèches parcourent les références, Entrée montre les commits de celle atteinte.
    fn refs_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let rows = self.shown_refs();
        let cursor = self.cursor(&rows);
        let key = event.keystroke.key.as_str();
        if matches!(key, "enter" | "space") {
            if let Some(at) = cursor {
                cx.stop_propagation();
                self.choose_ref(&rows[at], cx);
            }
            return;
        }
        let lines = rows.iter().enumerate();
        let lines = lines.filter(|(_, row)| !matches!(row, Ref::Title(_)));
        let lines: Vec<usize> = lines.map(|(at, _)| at).collect();
        let current = lines.iter().position(|at| Some(*at) == cursor);
        if let Some(line) = reached(key, current, lines.len()) {
            cx.stop_propagation();
            self.refs_scroll
                .scroll_to_item(lines[line], ScrollStrategy::Nearest);
            self.ref_cursor = Some(rows[lines[line]].clone());
            cx.notify();
        }
    }

    /// Montre les commits d'une branche ([`ALL_BRANCHES`] : toutes ; `None` : la courante).
    fn open_branch(&mut self, rev: Option<String>, cx: &mut Context<Self>) {
        self.show_branch(rev, cx);
        self.open_page(cx);
    }

    /// Rend actif le commit d'une étiquette, dans la liste affichée.
    pub(super) fn open_tag(&mut self, name: &str, cx: &mut Context<Self>) {
        let tagged = |commit: &&CommitInfo| commit.tags.iter().any(|tag| tag == name);
        let id = self.commits.iter().find(tagged).map(|c| c.id.clone());
        if let Some(id) = id {
            self.choose(&id, cx);
            if let Some(row) = self.active_row() {
                self.choose_row(row, cx);
            }
            self.open_page(cx);
        }
    }

    /// `ring` : le clavier fait agir cette ligne.
    fn ref_row(&self, index: usize, row: &Ref, ring: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let (icon, name, current, hint): (_, SharedString, _, SharedString) = match row {
            Ref::Title(key) => {
                return h_flex()
                    .h(rems(ROW))
                    .px(SPACE_SM)
                    .items_end()
                    .pb_1()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(muted)
                    .child(div().truncate().child(t(key)))
                    .into_any_element();
            }
            Ref::All => {
                let name = t("native.git.history.allBranches");
                (IconName::Network, name.clone(), false, name)
            }
            Ref::Head => {
                let name = t_with("history.current", &[("name", "HEAD")]);
                (IconName::GitBranch, name.clone(), true, name)
            }
            Ref::Branch(name) => {
                let Some(branch) = self.branches.iter().find(|b| b.name == *name) else {
                    return div().into_any_element();
                };
                let hint = format!("{}\n{}", branch.name, branch.summary);
                let name = branch.name.clone().into();
                (IconName::GitBranch, name, branch.current, hint.into())
            }
            Ref::Tag(name) => {
                let name = SharedString::from(name.clone());
                (IconName::Tag, name.clone(), false, name)
            }
        };
        let (selected, chosen) = (self.is_shown_ref(row), row.clone());
        let (hover, active) = (theme.list_hover, theme.list_active);
        h_flex()
            .id(("reference", index))
            .h(rems(ROW))
            .w_full()
            .gap(SPACE_SM)
            .px(SPACE_SM)
            .rounded(theme.radius)
            .cursor_pointer()
            .border_1()
            .border_color(focus_ring(ring, cx))
            .when(selected, |row| row.bg(active))
            .when(!selected, |row| row.hover(move |row| row.bg(hover)))
            .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
            .child(Icon::new(icon).small().flex_none().text_color(muted))
            .child(div().flex_1().min_w_0().truncate().child(name))
            .children(current.then(|| {
                Icon::new(IconName::Check)
                    .small()
                    .flex_none()
                    .text_color(theme.link)
            }))
            .on_click(cx.listener(move |this, _, _, cx| this.choose_ref(&chosen, cx)))
            .into_any_element()
    }

    /// Branche courante et son menu, puis ce qui porte sur le fichier de l'éditeur.
    fn refs_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let no_file = self.edited.is_none();
        let blame = self.blame.read(cx);
        let edited = self.edited.as_ref();
        let annotated = edited.is_some_and(|path| blame.is_shown(path));
        h_flex()
            .flex_none()
            .flex_wrap()
            .gap(SPACE_XS)
            .px(SPACE_SM)
            .py(SPACE_XS)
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
                        this.open_page(cx);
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
    }
}

impl Render for HistoryView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let git = self.git.read(cx);
        let body = v_flex().size_full().text_sm();
        if !git.is_read() {
            return body
                .track_focus(&self.focus)
                .child(div().p_3().child(Spinner::new().small()));
        }
        let muted = cx.theme().muted_foreground;
        if !git.status().is_repo {
            return body
                .track_focus(&self.focus)
                .child(
                    h_flex()
                        .px(SPACE_SM)
                        .py(SPACE_XS)
                        .children(repo_switch(&self.git, false, cx)),
                )
                .child(div().p_3().text_color(muted).child(t("git.notRepo")));
        }
        let rows = self.shown_refs();
        let list = uniform_list(
            "references",
            rows.len(),
            cx.processor(move |this, range: Range<usize>, window, cx| {
                let focused = this.focus.is_focused(window);
                let cursor = this.cursor(&rows).filter(|_| focused);
                let shown = range.filter_map(|index| Some((index, rows.get(index)?)));
                shown
                    .map(|(index, row)| this.ref_row(index, row, cursor == Some(index), cx))
                    .collect()
            }),
        )
        .track_scroll(&self.refs_scroll)
        .size_full();
        body.child(self.refs_toolbar(cx))
            .children(self.error_note(cx))
            .child(
                div()
                    .id("liste-des-references")
                    .track_focus(&self.focus)
                    .on_key_down(cx.listener(Self::refs_key))
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .mx(SPACE_SM)
                    .child(list)
                    .child(Scrollbar::vertical(&self.refs_scroll)),
            )
    }
}
