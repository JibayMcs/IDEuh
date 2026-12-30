//! Recherche dans les fichiers du projet (Ctrl+Maj+F) : texte ou expression régulière, par
//! `ideuh_core::search`, résultats cliquables, et remplacement avec aperçu de chaque occurrence.
//! Une vue par projet, dans son dock : la saisie et les résultats restent quand une autre prend sa
//! place.

mod excluded;
#[cfg(test)]
pub(crate) mod tests;

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    HighlightStyle, InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, StrikethroughStyle, Styled, StyledText, Subscription, Task, Window,
    div, prelude::FluentBuilder, px, uniform_list,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::dock::{BasePanel, Panel, PanelEvent};
use gpui_component::input::{Escape, Input, InputEvent, InputState};
use gpui_component::{ActiveTheme, Disableable, Icon, Selectable, Sizable, h_flex, v_flex};
use ideuh_core::core::executor;
use ideuh_core::platform::Slash;
use ideuh_core::search::{self, FileMatches, ReplaceFile, SearchMatch, SearchQuery, SearchResult};

use self::excluded::{Excluded, Replaced};
use super::i18n::{t, t_count, t_with};
use super::icons::IconName;
use super::palette::tools::open_file;
use crate::app::Workspace;
use crate::app::commands::OpenFile;
use crate::editor::EditorView;

/// Attente après une frappe, comme la version Tauri.
const DEBOUNCE: Duration = Duration::from_millis(250);

#[derive(Clone, Copy)]
enum Row {
    File(usize),
    Match(usize, usize),
}

/// Ce qu'un remplacement vise parmi les résultats affichés.
#[derive(Clone, Copy)]
enum Scope {
    All,
    File(usize),
    Match(usize, usize),
}

#[derive(Clone, Copy)]
enum Flag {
    Case,
    Word,
    Regex,
}

pub struct SearchView {
    workspace: Entity<Workspace>,
    /// Ses modifications non enregistrées ne sont pas écrasées.
    editor: Entity<EditorView>,
    query: Entity<InputState>,
    replace: Entity<InputState>,
    include: Entity<InputState>,
    exclude: Entity<InputState>,
    case_sensitive: bool,
    whole_word: bool,
    regex: bool,
    result: Option<SearchResult>,
    /// Demande qui a donné les résultats affichés : c'est elle que le remplacement applique.
    shown: Option<SearchQuery>,
    replace_open: bool,
    excluded: Excluded,
    /// « Tout remplacer » attend une confirmation.
    confirming: bool,
    replacing: bool,
    /// Bilan du dernier remplacement.
    notice: Option<SharedString>,
    error: Option<SharedString>,
    searching: bool,
    /// Fichiers dont les occurrences sont repliées.
    folded: HashSet<String>,
    rows: Vec<Row>,
    focus: FocusHandle,
    /// Élément d'où l'on est venu, à qui Échap rend le focus.
    previous: Option<FocusHandle>,
    /// Recherche en cours : une nouvelle la remplace.
    pending: Option<Task<()>>,
    _inputs: [Subscription; 4],
}

impl EventEmitter<PanelEvent> for SearchView {}

/// Le champ de recherche : montrer la vue, c'est vouloir y écrire.
impl Focusable for SearchView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.query.focus_handle(cx)
    }
}

impl BasePanel for SearchView {
    /// Nom enregistré dans une disposition : à ne plus changer.
    fn panel_name(&self) -> &'static str {
        "ideuh.search"
    }

    fn closable(&self, _: &App) -> bool {
        false
    }
}

impl Panel for SearchView {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        t("common.views.search")
    }

    fn toolbar_buttons(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Option<Vec<Button>> {
        let rerun = Button::new("relancer")
            .icon(IconName::RefreshCw)
            .tooltip(t("search.rerun"))
            .on_click(cx.listener(|this, _, _, cx| {
                this.notice = None;
                this.run(Duration::ZERO, cx);
            }));
        let fold = Button::new("replier-resultats")
            .icon(IconName::ListChevronsDownUp)
            .tooltip(t("search.toggleFold"))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_fold(cx)));
        Some(vec![rerun, fold])
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl SearchView {
    pub fn new(
        workspace: Entity<Workspace>,
        editor: Entity<EditorView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut input = |placeholder: &str, cx: &mut Context<Self>| {
            let placeholder = t(placeholder);
            let state = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            let subscription =
                cx.subscribe(&state, |this, _, event: &InputEvent, cx| match event {
                    InputEvent::Change => {
                        this.notice = None;
                        this.run(DEBOUNCE, cx);
                    }
                    // Ctrl+Entrée : tout remplacer (après confirmation).
                    InputEvent::PressEnter {
                        secondary: true, ..
                    } if this.replace_open => this.ask_replace_all(cx),
                    InputEvent::PressEnter { .. } => this.run(Duration::ZERO, cx),
                    _ => {}
                });
            (state, subscription)
        };
        let (query, a) = input("search.placeholder", cx);
        let (include, b) = input("search.includePlaceholder", cx);
        let (exclude, c) = input("search.excludePlaceholder", cx);
        let (replace, d) = input("search.replace.placeholder", cx);
        Self {
            workspace,
            editor,
            query,
            replace,
            include,
            exclude,
            case_sensitive: false,
            whole_word: false,
            regex: false,
            result: None,
            shown: None,
            replace_open: false,
            excluded: Excluded::default(),
            confirming: false,
            replacing: false,
            notice: None,
            error: None,
            searching: false,
            folded: HashSet::new(),
            rows: Vec::new(),
            focus: cx.focus_handle(),
            previous: None,
            pending: None,
            _inputs: [a, b, c, d],
        }
    }

    /// Place le curseur dans la recherche.
    pub fn focus_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.contains_focused(window, cx) {
            self.previous = window.focused(cx);
        }
        self.query.update(cx, |query, cx| query.focus(window, cx));
    }

    /// Rend le focus d'où l'on vient, sinon à l'éditeur. La vue reste, comme les autres.
    fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let previous = self.previous.take();
        previous
            .unwrap_or_else(|| self.editor.focus_handle(cx))
            .focus(window, cx);
    }

    pub fn set_query(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.query
            .update(cx, |query, cx| query.set_value(text, window, cx));
        self.run(Duration::ZERO, cx);
    }

    /// Montre ou cache le champ de remplacement : l'aperçu suit.
    pub fn toggle_replace(&mut self, cx: &mut Context<Self>) {
        self.replace_open = !self.replace_open;
        self.notice = None;
        self.run(Duration::ZERO, cx);
        cx.notify();
    }

    /// Bilan du dernier remplacement.
    pub fn notice(&self) -> Option<&SharedString> {
        self.notice.as_ref()
    }

    /// Résultats affichés.
    pub fn result(&self) -> Option<&SearchResult> {
        self.result.as_ref()
    }

    fn search_query(&self, cx: &App) -> SearchQuery {
        let text = |input: &Entity<InputState>| input.read(cx).value().to_string();
        SearchQuery {
            query: text(&self.query),
            regex: self.regex,
            case_sensitive: self.case_sensitive,
            whole_word: self.whole_word,
            include: text(&self.include),
            exclude: text(&self.exclude),
            replace: self.replace_open.then(|| text(&self.replace)),
        }
    }

    fn run(&mut self, delay: Duration, cx: &mut Context<Self>) {
        let query = self.search_query(cx);
        if query.query.is_empty() {
            self.pending = None;
            self.searching = false;
            self.show(None, None, None, cx);
            return;
        }
        let workspace = self.workspace.read(cx);
        let Some(root) = workspace.root().map(|root| root.slash()) else {
            return;
        };
        let core = workspace.core().clone();
        self.pending = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |this, cx| {
                this.searching = true;
                cx.notify();
            });
            let asked = query.clone();
            let search =
                executor::spawn(async move { search::search_text(&core, &root, query).await });
            let found = search.await;
            let _ = this.update(cx, |this, cx| {
                this.searching = false;
                match found {
                    // Remplacée par une recherche plus récente, d'un autre onglet.
                    Ok(Ok(result)) if result.cancelled => cx.notify(),
                    Ok(Ok(result)) => this.show(Some(result), Some(asked), None, cx),
                    Ok(Err(e)) => this.show(None, None, Some(e.to_string().into()), cx),
                    Err(e) => this.show(None, None, Some(e.to_string().into()), cx),
                }
            });
        }));
    }

    fn show(
        &mut self,
        result: Option<SearchResult>,
        shown: Option<SearchQuery>,
        error: Option<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.result = result;
        self.shown = shown;
        // Pendant un remplacement, ces résultats sont ceux d'avant ou d'après : la recherche qui le
        // suit tranchera.
        if let Some(result) = self.result.as_ref().filter(|_| !self.replacing) {
            self.excluded.follow(result);
        }
        self.confirming = false;
        self.error = error;
        self.flatten();
        cx.notify();
    }

    fn flatten(&mut self) {
        self.rows.clear();
        let Some(result) = &self.result else { return };
        for (i, file) in result.files.iter().enumerate() {
            self.rows.push(Row::File(i));
            if !self.folded.contains(&file.path) {
                let matches = (0..file.matches.len()).map(|j| Row::Match(i, j));
                self.rows.extend(matches);
            }
        }
    }

    fn click(&mut self, row: Row, cx: &mut Context<Self>) {
        let Some(result) = &self.result else { return };
        match row {
            Row::File(i) => {
                let path = result.files[i].path.clone();
                if !self.folded.remove(&path) {
                    self.folded.insert(path);
                }
                self.flatten();
                cx.notify();
            }
            Row::Match(i, j) => {
                let file = &result.files[i];
                let found = &file.matches[j];
                let request = OpenFile {
                    path: PathBuf::from(&file.path),
                    position: Some((found.line, found.column)),
                };
                open_file(&self.workspace, request, cx);
            }
        }
    }

    /// Replie tous les fichiers, ou les déplie s'ils le sont tous.
    fn toggle_fold(&mut self, cx: &mut Context<Self>) {
        let Some(result) = &self.result else { return };
        if result.files.iter().all(|f| self.folded.contains(&f.path)) {
            self.folded.clear();
        } else {
            self.folded
                .extend(result.files.iter().map(|f| f.path.clone()));
        }
        self.flatten();
        cx.notify();
    }

    /// Écarte une occurrence du remplacement, ou l'y remet.
    pub fn toggle_excluded(&mut self, file: usize, found: usize, cx: &mut Context<Self>) {
        let Some(result) = self.result.as_ref().filter(|_| !self.replacing) else {
            return;
        };
        let file = &result.files[file];
        self.excluded.toggle(file, &file.matches[found]);
        cx.notify();
    }

    /// Fichiers et occurrences à remplacer, et les fichiers laissés de côté parce que
    /// l'éditeur les a modifiés sans les enregistrer.
    fn targets(&self, scope: Scope, cx: &App) -> (Vec<ReplaceFile>, Vec<String>) {
        let (mut targets, mut skipped) = (Vec::new(), Vec::new());
        let Some(result) = &self.result else {
            return (targets, skipped);
        };
        let editor = self.editor.read(cx);
        for (i, file) in result.files.iter().enumerate() {
            let kept = |found| !self.excluded.contains(file, found);
            let matches: Vec<(u32, u32)> = file
                .matches
                .iter()
                .enumerate()
                .filter(|&(j, found)| match scope {
                    Scope::All => kept(found),
                    Scope::File(f) => f == i && kept(found),
                    Scope::Match(f, m) => f == i && m == j,
                })
                .map(|(_, found)| (found.line, found.column))
                .collect();
            if matches.is_empty() {
                continue;
            }
            if editor.is_dirty(Path::new(&file.path)) {
                skipped.push(file.rel_path.clone());
            } else {
                targets.push(ReplaceFile {
                    path: file.path.clone(),
                    matches,
                });
            }
        }
        (targets, skipped)
    }

    /// Ce qui sera remplacé dans chaque fichier : la place des autres occurrences en dépend.
    fn replaced(&self, targets: &[ReplaceFile]) -> Vec<(String, Vec<Replaced>)> {
        let files = self.result.iter().flat_map(|result| &result.files);
        let files: HashMap<&str, &FileMatches> = files.map(|f| (f.path.as_str(), f)).collect();
        let of = |target: &ReplaceFile| {
            let places: HashSet<(u32, u32)> = target.matches.iter().copied().collect();
            let matches = files.get(target.path.as_str()).map(|file| &file.matches);
            let matches = matches.into_iter().flatten();
            let replaced = matches.filter(|found| places.contains(&(found.line, found.column)));
            (
                target.path.clone(),
                replaced.map(Replaced::new).collect::<Vec<_>>(),
            )
        };
        targets.iter().map(of).collect()
    }

    /// Demande confirmation avant de remplacer toutes les occurrences affichées.
    pub fn ask_replace_all(&mut self, cx: &mut Context<Self>) {
        let ready = self.shown.as_ref().is_some_and(|q| q.replace.is_some());
        if ready && !self.replacing && self.result.as_ref().is_some_and(|r| r.total > 0) {
            self.confirming = true;
            cx.notify();
        }
    }

    /// Remplace toutes les occurrences retenues, la confirmation acquise.
    pub fn replace_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.confirming {
            self.replace_in(Scope::All, window, cx);
        }
    }

    /// Écrit les remplacements, puis relance la recherche.
    fn replace_in(&mut self, scope: Scope, window: &mut Window, cx: &mut Context<Self>) {
        self.confirming = false;
        cx.notify();
        let Some(query) = self.shown.clone().filter(|q| q.replace.is_some()) else {
            return;
        };
        if self.replacing {
            return;
        }
        let (targets, dirty) = self.targets(scope, cx);
        let skipped = (!dirty.is_empty()).then(|| {
            let files = dirty.join(", ");
            t_with("search.replace.skippedDirty", &[("files", &files)])
        });
        let workspace = self.workspace.read(cx);
        let Some(root) = workspace.root().map(|root| root.slash()) else {
            return;
        };
        if targets.is_empty() {
            self.notice = skipped;
            return;
        }
        let core = workspace.core().clone();
        let mut written = self.replaced(&targets);
        self.replacing = true;
        let replacing =
            executor::spawn(
                async move { search::replace_text(&core, &root, query, targets).await },
            );
        cx.spawn_in(window, async move |this, cx| {
            let done = replacing.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.replacing = false;
                this.notice = Some(match done {
                    Ok(Ok(done)) => {
                        for (path, matches) in &mut written {
                            if !done.skipped.contains(path) {
                                this.excluded.replaced(path, matches);
                            }
                        }
                        let files = done.files.to_string();
                        let count = done.replaced as i64;
                        let mut notice =
                            t_count("search.replace.done", count, &[("files", &files)]).to_string();
                        if let Some(skipped) = skipped {
                            notice = format!("{notice} {skipped}");
                        }
                        notice.into()
                    }
                    Ok(Err(e)) => e.to_string().into(),
                    Err(e) => e.to_string().into(),
                });
                let written: Vec<String> = written.into_iter().map(|(path, _)| path).collect();
                // Sans attendre la surveillance des fichiers, qui en ignore certains.
                this.editor
                    .update(cx, |editor, cx| editor.disk_changed(&written, window, cx));
                this.run(Duration::ZERO, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle(&mut self, flag: Flag, window: &mut Window, cx: &mut Context<Self>) {
        let on = match flag {
            Flag::Case => &mut self.case_sensitive,
            Flag::Word => &mut self.whole_word,
            Flag::Regex => &mut self.regex,
        };
        *on = !*on;
        // En mode expression régulière, le remplacement accepte les groupes.
        let placeholder = t(match self.regex {
            true => "search.replace.placeholderRegex",
            false => "search.replace.placeholder",
        });
        self.replace.update(cx, |replace, cx| {
            replace.set_placeholder(placeholder, window, cx)
        });
        self.run(Duration::ZERO, cx);
        cx.notify();
    }

    fn flag_button(
        &self,
        flag: Flag,
        icon: IconName,
        tooltip: &str,
        on: bool,
        cx: &mut Context<Self>,
    ) -> Button {
        Button::new(SharedString::from(tooltip.to_string()))
            .ghost()
            .xsmall()
            .icon(icon)
            .tooltip(t(tooltip))
            .selected(on)
            .on_click(cx.listener(move |this, _, window, cx| this.toggle(flag, window, cx)))
    }

    fn summary(&self) -> SharedString {
        if let Some(error) = &self.error {
            return error.clone();
        }
        if self.searching {
            return t("search.searching");
        }
        let Some(result) = &self.result else {
            return t("search.hint");
        };
        if result.files.is_empty() {
            return t("search.noResults");
        }
        let truncated = match result.truncated {
            true => t("search.truncated"),
            false => SharedString::default(),
        };
        format!(
            "{}{}{truncated}",
            t_count("search.results", result.total as i64, &[]),
            t_count("search.inFiles", result.files.len() as i64, &[])
        )
        .into()
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let row = *self.rows.get(index)?;
        let result = self.result.as_ref()?;
        let theme = cx.theme();
        let (muted, hover, found) = (theme.muted_foreground, theme.accent, theme.warning);
        let (removed, added) = (theme.danger, theme.success);
        let line = h_flex()
            .id(("resultat", index))
            .w_full()
            .h(px(24.))
            .gap_1()
            .px_2()
            .overflow_hidden()
            .whitespace_nowrap()
            .cursor_pointer()
            .hover(|line| line.bg(hover))
            .on_click(cx.listener(move |this, _, _, cx| this.click(row, cx)));
        // Le remplacement proposé est celui de la demande qui a donné les résultats.
        let replacing = self.shown.as_ref().is_some_and(|q| q.replace.is_some());
        let action = |id: &'static str, icon: IconName, tooltip: &str| {
            Button::new((id, index))
                .ghost()
                .xsmall()
                .icon(icon)
                .tooltip(t(tooltip))
                .disabled(self.replacing)
        };
        let line = match row {
            Row::File(i) => {
                let file = &result.files[i];
                let chevron = match self.folded.contains(&file.path) {
                    true => IconName::ChevronRight,
                    false => IconName::ChevronDown,
                };
                line.child(Icon::new(chevron).text_color(muted))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(file.rel_path.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_color(muted)
                            .child(file.matches.len().to_string()),
                    )
                    .children(replacing.then(|| {
                        action(
                            "remplacer-fichier",
                            IconName::Replace,
                            "search.replace.file",
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.replace_in(Scope::File(i), window, cx);
                            },
                        ))
                    }))
            }
            Row::Match(i, j) => {
                let file = &result.files[i];
                let matched = &file.matches[j];
                let excluded = self.excluded.contains(file, matched);
                let range = highlight(matched);
                let mut text = matched.preview.clone();
                let mut styles = vec![(
                    range.clone(),
                    HighlightStyle {
                        color: Some(found),
                        font_weight: Some(FontWeight::BOLD),
                        ..Default::default()
                    },
                )];
                if let Some(replacement) = matched.replacement.as_ref().filter(|_| !excluded) {
                    // L'ancien texte barré, suivi du nouveau.
                    text.insert_str(range.end, replacement);
                    styles[0].1 = HighlightStyle {
                        color: Some(removed),
                        strikethrough: Some(StrikethroughStyle {
                            thickness: px(1.),
                            color: Some(removed),
                        }),
                        ..Default::default()
                    };
                    let style = HighlightStyle {
                        color: Some(added),
                        font_weight: Some(FontWeight::BOLD),
                        ..Default::default()
                    };
                    if !replacement.is_empty() {
                        styles.push((range.end..range.end + replacement.len(), style));
                    }
                }
                let preview = StyledText::new(text).with_highlights(styles);
                line.pl_6()
                    .child(
                        div()
                            .w(px(40.))
                            .flex_none()
                            .text_color(muted)
                            .child(matched.line.to_string()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .when(excluded, |preview| preview.text_color(muted))
                            .child(preview),
                    )
                    .children(replacing.then(|| {
                        action("remplacer", IconName::Replace, "search.replace.one").on_click(
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.replace_in(Scope::Match(i, j), window, cx);
                            }),
                        )
                    }))
                    .children(replacing.then(|| {
                        let (icon, tooltip) = match excluded {
                            true => (IconName::Undo2, "search.replace.include"),
                            false => (IconName::X, "search.replace.exclude"),
                        };
                        action("ecarter", icon, tooltip).on_click(cx.listener(
                            move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle_excluded(i, j, cx);
                            },
                        ))
                    }))
            }
        };
        Some(line.into_any_element())
    }

    /// Confirmation de « Tout remplacer », avec ce qui sera écrit.
    fn confirmation(&self, cx: &mut Context<Self>) -> gpui::Div {
        let (targets, _) = self.targets(Scope::All, cx);
        let count: usize = targets.iter().map(|f| f.matches.len()).sum();
        let files = targets.len().to_string();
        let question = t_count("search.replace.confirm", count as i64, &[("files", &files)]);
        v_flex()
            .gap_1()
            .child(div().text_color(cx.theme().warning).child(question))
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("abandonner-remplacement")
                            .xsmall()
                            .label(t("common.actions.cancel"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirming = false;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("confirmer-remplacement")
                            .xsmall()
                            .danger()
                            .label(t("search.replace.all"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.replace_all(window, cx)),
                            ),
                    ),
            )
    }
}

/// Octets de l'occurrence dans son extrait (le cœur les donne en unités UTF-16).
fn highlight(found: &SearchMatch) -> Range<usize> {
    let byte = |units: u32| {
        let mut seen = 0;
        found
            .preview
            .char_indices()
            .find(|(_, c)| {
                let reached = seen >= units;
                seen += c.len_utf16() as u32;
                reached
            })
            .map_or(found.preview.len(), |(at, _)| at)
    };
    byte(found.preview_start)..byte(found.preview_end)
}

impl Render for SearchView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let flags = h_flex()
            .flex_none()
            .child(self.flag_button(
                Flag::Case,
                IconName::CaseSensitive,
                "search.matchCase",
                self.case_sensitive,
                cx,
            ))
            .child(self.flag_button(
                Flag::Word,
                IconName::WholeWord,
                "search.wholeWord",
                self.whole_word,
                cx,
            ))
            .child(self.flag_button(Flag::Regex, IconName::Regex, "search.regex", self.regex, cx));
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let summary = self.summary();
        let total = self.result.as_ref().map_or(0, |r| r.total);
        let confirmation = self.confirming.then(|| self.confirmation(cx));
        let tool = |id: &'static str, icon: IconName, tooltip: &str| {
            Button::new(id)
                .ghost()
                .xsmall()
                .icon(icon)
                .tooltip(t(tooltip))
        };
        let chevron = match self.replace_open {
            true => IconName::ChevronDown,
            false => IconName::ChevronRight,
        };
        let open_replace = tool("ouvrir-remplacer", chevron, "search.replace.toggle")
            .on_click(cx.listener(|this, _, _, cx| this.toggle_replace(cx)));
        let replace_row = self.replace_open.then(|| {
            h_flex()
                .gap_1()
                .child(div().flex_1().min_w_0().child(Input::new(&self.replace)))
                .child(
                    tool("tout-remplacer", IconName::ReplaceAll, "search.replace.all")
                        .disabled(total == 0 || self.replacing)
                        .on_click(cx.listener(|this, _, _, cx| this.ask_replace_all(cx))),
                )
        });
        v_flex()
            .size_full()
            .track_focus(&self.focus)
            .text_sm()
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                cx.stop_propagation();
                this.leave(window, cx);
            }))
            .child(
                v_flex()
                    .p_2()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_1()
                            .child(open_replace)
                            .child(div().flex_1().min_w_0().child(Input::new(&self.query))),
                    )
                    .children(replace_row)
                    // Hors du champ : dans un volet étroit, il ne resterait pas de quoi écrire.
                    .child(
                        h_flex()
                            .items_start()
                            .justify_between()
                            .gap_2()
                            .child(div().flex_1().min_w_0().text_color(muted).child(summary))
                            .child(flags),
                    )
                    .child(Input::new(&self.include))
                    .child(Input::new(&self.exclude))
                    .children(self.notice.clone().map(|notice| div().child(notice)))
                    .children(confirmation),
            )
            .child(
                uniform_list(
                    "resultats",
                    self.rows.len(),
                    cx.processor(|this, range: Range<usize>, _, cx| {
                        range.filter_map(|index| this.row(index, cx)).collect()
                    }),
                )
                .flex_1()
                .min_h_0(),
            )
    }
}

#[cfg(test)]
mod highlight_tests {
    use super::*;

    #[test]
    fn highlights_utf16_columns_as_bytes() {
        let found = SearchMatch {
            line: 1,
            column: 8,
            end_column: 12,
            preview: "été 🎉 Café crème".into(),
            preview_start: 7,
            preview_end: 11,
            replacement: None,
        };
        assert_eq!(&found.preview[highlight(&found)], "Café");
    }
}
