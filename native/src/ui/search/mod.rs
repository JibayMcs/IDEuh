//! Recherche dans les fichiers du projet (Ctrl+Maj+F) : texte ou expression régulière, par
//! `ideuh_core::search`, résultats cliquables. Une vue par onglet : la saisie et les résultats
//! restent quand on la masque.

use std::collections::HashSet;
use std::ops::Range;
use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FontWeight, HighlightStyle, InteractiveElement,
    IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled,
    StyledText, Subscription, Task, Window, div, px, uniform_list,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Escape, Input, InputEvent, InputState};
use gpui_component::{ActiveTheme, Icon, Selectable, Sizable, h_flex, v_flex};
use ideuh_core::core::executor;
use ideuh_core::platform::Slash;
use ideuh_core::search::{self, SearchMatch, SearchQuery, SearchResult};

use super::i18n::{t, t_with};
use super::icons::IconName;
use super::palette::tools::open_file;
use crate::app::Workspace;
use crate::app::commands::OpenFile;

/// Attente après une frappe, comme la version Tauri.
const DEBOUNCE: Duration = Duration::from_millis(250);

pub enum SearchEvent {
    Close,
}

#[derive(Clone, Copy)]
enum Row {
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
    query: Entity<InputState>,
    include: Entity<InputState>,
    exclude: Entity<InputState>,
    case_sensitive: bool,
    whole_word: bool,
    regex: bool,
    result: Option<SearchResult>,
    error: Option<SharedString>,
    searching: bool,
    /// Fichiers dont les occurrences sont repliées.
    folded: HashSet<String>,
    rows: Vec<Row>,
    /// Recherche en cours : une nouvelle la remplace.
    pending: Option<Task<()>>,
    _inputs: [Subscription; 3],
}

impl EventEmitter<SearchEvent> for SearchView {}

impl SearchView {
    pub fn new(workspace: Entity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut input = |placeholder: &str, cx: &mut Context<Self>| {
            let placeholder = t(placeholder);
            let state = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            let subscription =
                cx.subscribe(&state, |this, _, event: &InputEvent, cx| match event {
                    InputEvent::Change => this.run(DEBOUNCE, cx),
                    InputEvent::PressEnter { .. } => this.run(Duration::ZERO, cx),
                    _ => {}
                });
            (state, subscription)
        };
        let (query, a) = input("search.placeholder", cx);
        let (include, b) = input("search.includePlaceholder", cx);
        let (exclude, c) = input("search.excludePlaceholder", cx);
        Self {
            workspace,
            query,
            include,
            exclude,
            case_sensitive: false,
            whole_word: false,
            regex: false,
            result: None,
            error: None,
            searching: false,
            folded: HashSet::new(),
            rows: Vec::new(),
            pending: None,
            _inputs: [a, b, c],
        }
    }

    pub fn focus_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.query.update(cx, |query, cx| query.focus(window, cx));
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
            replace: None,
        }
    }

    fn run(&mut self, delay: Duration, cx: &mut Context<Self>) {
        let query = self.search_query(cx);
        if query.query.is_empty() {
            self.pending = None;
            self.searching = false;
            self.show(None, None, cx);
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
            let search =
                executor::spawn(async move { search::search_text(&core, &root, query).await });
            let found = search.await;
            let _ = this.update(cx, |this, cx| {
                this.searching = false;
                match found {
                    // Remplacée par une recherche plus récente, d'un autre onglet.
                    Ok(Ok(result)) if result.cancelled => cx.notify(),
                    Ok(Ok(result)) => this.show(Some(result), None, cx),
                    Ok(Err(e)) => this.show(None, Some(e.to_string().into()), cx),
                    Err(e) => this.show(None, Some(e.to_string().into()), cx),
                }
            });
        }));
    }

    fn show(
        &mut self,
        result: Option<SearchResult>,
        error: Option<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.result = result;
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

    fn toggle(&mut self, flag: Flag, cx: &mut Context<Self>) {
        let on = match flag {
            Flag::Case => &mut self.case_sensitive,
            Flag::Word => &mut self.whole_word,
            Flag::Regex => &mut self.regex,
        };
        *on = !*on;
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
            .on_click(cx.listener(move |this, _, _, cx| this.toggle(flag, cx)))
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
        let count = |key: &str, n: usize| {
            let form = if n > 1 { "other" } else { "one" };
            t_with(&format!("{key}_{form}"), &[("count", &n.to_string())])
        };
        let truncated = match result.truncated {
            true => t("search.truncated"),
            false => SharedString::default(),
        };
        format!(
            "{}{}{truncated}",
            count("search.results", result.total),
            count("search.inFiles", result.files.len())
        )
        .into()
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let row = *self.rows.get(index)?;
        let result = self.result.as_ref()?;
        let theme = cx.theme();
        let (muted, hover, found) = (theme.muted_foreground, theme.accent, theme.warning);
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
                            .font_weight(FontWeight::MEDIUM)
                            .child(file.rel_path.clone()),
                    )
                    .child(
                        div()
                            .text_color(muted)
                            .child(file.matches.len().to_string()),
                    )
            }
            Row::Match(i, j) => {
                let matched = &result.files[i].matches[j];
                let style = HighlightStyle {
                    color: Some(found),
                    font_weight: Some(FontWeight::BOLD),
                    ..Default::default()
                };
                let preview = StyledText::new(matched.preview.clone())
                    .with_highlights(vec![(highlight(matched), style)]);
                line.pl_6()
                    .child(
                        div()
                            .w(px(40.))
                            .text_color(muted)
                            .child(matched.line.to_string()),
                    )
                    .child(preview)
            }
        };
        Some(line.into_any_element())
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
        let (muted, border) = (theme.muted_foreground, theme.border);
        let summary = self.summary();
        v_flex()
            .size_full()
            .border_r_1()
            .border_color(border)
            .text_sm()
            .capture_action(cx.listener(|_, _: &Escape, _, cx| {
                cx.stop_propagation();
                cx.emit(SearchEvent::Close);
            }))
            .child(
                v_flex()
                    .p_2()
                    .gap_1()
                    .child(
                        h_flex()
                            .justify_between()
                            .child(t("prefs.keys.cmd.search.files"))
                            .child(
                                Button::new("fermer-recherche")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::X)
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        cx.emit(SearchEvent::Close);
                                    })),
                            ),
                    )
                    .child(Input::new(&self.query).suffix(flags))
                    .child(Input::new(&self.include))
                    .child(Input::new(&self.exclude))
                    .child(div().text_color(muted).child(summary)),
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
mod tests {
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
