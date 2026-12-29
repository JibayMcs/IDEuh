//! L'éditeur et les serveurs de langage du projet (`ui::lsp::LspProject`) : diagnostics soulignés
//! et dans la marge, éditions rendues par un serveur, formatage. Les demandes au fil de la frappe
//! (complétion, survol…) sont dans `providers.rs`.

use std::ops::Range;
use std::path::{Path, PathBuf};

use gpui::{App, Context, Entity, SharedString, Window};
use gpui_component::WindowExt;
use gpui_component::highlighter::{Diagnostic as Underline, DiagnosticSeverity};
use gpui_component::input::{InputEditsEvent, Rope, RopeExt};
use gpui_component::notification::Notification;
use ideuh_core::lsp_client::FormatOptions;
use ideuh_core::lsp_client::position::TextEdit;
use ideuh_core::lsp_client::types::{Diagnostic, Severity};

use super::area::{EditorEvent, EditorView, Target};
use super::gutter::{Layer, LineMark};
use super::sliding::{Slide, Sliding};
use super::{columns, providers, text};
use crate::ui::i18n::t;
use crate::ui::lsp::{LspProject, LspUpdate};
use crate::ui::problems::severity_mark;

/// Lignes soulignées de part et d'autre de celles affichées.
const UNDERLINED_AROUND: usize = 200;

/// Diagnostic d'un fichier ouvert. Le composant efface les siens à chaque modification : ceux-ci
/// suivent la frappe et y sont reposés, en attendant ceux que le serveur recalcule.
#[derive(Clone)]
pub(super) struct Problem {
    range: Range<usize>,
    severity: Severity,
    message: SharedString,
    code: Option<SharedString>,
    source: Option<SharedString>,
}

impl Problem {
    fn new(diagnostic: &Diagnostic, text: &Rope) -> Self {
        Self {
            range: columns::span(text, diagnostic.range),
            severity: diagnostic.severity,
            message: diagnostic.message.clone().into(),
            code: diagnostic.code.clone().map(Into::into),
            source: diagnostic.source.clone().map(Into::into),
        }
    }

    /// Ce que l'éditeur souligne : au moins un caractère, pour qu'une plage vide se voie.
    fn underline(&self, text: &Rope) -> Underline {
        let len = text.len();
        let (mut start, mut end) = (self.range.start.min(len), self.range.end.min(len));
        if start == end {
            let row = text.offset_to_point(start).row;
            let line = text.line_start_offset(row);
            let content = text.slice_line(row).to_string();
            let content = content.trim_end_matches(['\n', '\r']);
            let at = content.floor_char_boundary(start - line);
            match content[at..].chars().next() {
                Some(next) => end = start + next.len_utf8(),
                // En fin de ligne : le dernier caractère.
                None => start -= content.chars().last().map_or(0, char::len_utf8),
            }
        }
        let range = text.offset_to_position(start)..text.offset_to_position(end);
        let severity = match self.severity {
            Severity::Error => DiagnosticSeverity::Error,
            Severity::Warning => DiagnosticSeverity::Warning,
            Severity::Info => DiagnosticSeverity::Info,
            Severity::Hint => DiagnosticSeverity::Hint,
        };
        let mut shown = Underline::new(range, self.message.clone()).with_severity(severity);
        shown.code = self.code.clone();
        shown.source = self.source.clone();
        shown
    }
}

impl Slide for Problem {
    fn at(&self) -> usize {
        self.range.start
    }

    fn slide(&mut self, by: isize) {
        let Range { start, end } = self.range;
        self.range = start.wrapping_add_signed(by)..end.wrapping_add_signed(by);
    }
}

/// Diagnostics d'un fichier ouvert, à leur place dans son texte.
#[derive(Default)]
pub(super) struct Problems {
    list: Sliding<Problem>,
    /// Au moins la longueur du plus long : dit jusqu'où chercher ceux qui commencent avant une
    /// plage et la touchent.
    longest: usize,
    /// Lignes dont les diagnostics sont soulignés.
    underlined: Range<usize>,
}

impl Problems {
    fn new(list: Vec<Problem>) -> Self {
        Self {
            longest: list.iter().map(|p| p.range.len()).max().unwrap_or(0),
            list: Sliding::new(list),
            underlined: 0..0,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Lignes soulignées, à refaire quand l'affichage en sort.
    pub fn underlined(&self) -> Range<usize> {
        self.underlined.clone()
    }

    /// `replaced` est devenue `len` octets : ceux d'après glissent d'un bloc.
    fn follow(&mut self, replaced: &Range<usize>, len: usize) {
        let first = self
            .list
            .before(replaced.start.saturating_sub(self.longest));
        let after = self.list.before(replaced.end.max(replaced.start + 1));
        let by = len as isize - replaced.len() as isize;
        self.list.push_from(after, by);
        let longest = &mut self.longest;
        self.list.change(first..after, |problem| {
            let start = text::moved(problem.range.start, replaced, len);
            let end = text::moved(problem.range.end, replaced, len);
            problem.range = start..end.max(start);
            *longest = (*longest).max(problem.range.len());
        });
    }

    /// Diagnostics qui touchent ces octets.
    fn touching(&self, bytes: Range<usize>) -> impl Iterator<Item = Problem> + '_ {
        let first = self.list.before(bytes.start.saturating_sub(self.longest));
        let found = self.list.get(first..self.list.before(bytes.end));
        found.filter(move |problem| problem.range.end >= bytes.start)
    }
}

/// Une icône par ligne signalée, celle du plus grave ; les suggestions n'en ont pas.
fn marks(problems: &[Problem], text: &Rope, cx: &App) -> Vec<LineMark> {
    let mut lines = std::collections::BTreeMap::<u32, Severity>::new();
    for problem in problems.iter().filter(|p| p.severity != Severity::Hint) {
        let line = text
            .offset_to_point(problem.range.start.min(text.len()))
            .row as u32
            + 1;
        let worst = lines.entry(line).or_insert(problem.severity);
        if (problem.severity as u8) < *worst as u8 {
            *worst = problem.severity;
        }
    }
    let mark = |(line, severity)| {
        let (icon, color) = severity_mark(severity, cx);
        LineMark::new(line).icon(icon.path(), color)
    };
    lines.into_iter().map(mark).collect()
}

/// Où se retrouve `at` après des éditions triées et disjointes : le curseur reste dans le mot
/// renommé, et suit le code reformaté.
fn follow(at: usize, edits: &[(Range<usize>, String)]) -> usize {
    let mut shift = 0isize;
    for (range, new) in edits {
        if at < range.start {
            break;
        }
        if at <= range.end {
            let inside = new.floor_char_boundary(at - range.start);
            return range.start.saturating_add_signed(shift) + inside;
        }
        shift += new.len() as isize - range.len() as isize;
    }
    at.saturating_add_signed(shift)
}

impl EditorView {
    /// Serveurs de langage du projet, partagés avec les autres vues.
    pub fn lsp(&self) -> &Entity<LspProject> {
        &self.lsp
    }

    pub(super) fn lsp_updated(
        &mut self,
        update: &LspUpdate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match update {
            LspUpdate::Started => {
                let open: Vec<(PathBuf, bool)> = self
                    .tabs
                    .iter()
                    .map(|tab| (tab.path.clone(), tab.data.asked))
                    .collect();
                for (path, asked) in open {
                    self.declare_open(&path, asked, cx);
                }
            }
            LspUpdate::Diagnostics(path) => self.show_diagnostics(path, cx),
            LspUpdate::Notice(message) => {
                window.push_notification(Notification::info(message.clone()), cx);
            }
            LspUpdate::OpenAt { path, range } => {
                self.open_at(path.clone(), range.map(Target::from_lsp), window, cx);
            }
            // Pour `RefactorView`, qui a l'aperçu.
            LspUpdate::Apply(_) => {}
        }
    }

    /// Donne aux serveurs un fichier dont le texte est lu.
    pub(super) fn declare_open(&self, path: &Path, by_user: bool, cx: &App) {
        if let Some(state) = self.state(path) {
            let text = state.read(cx).text().to_string();
            self.lsp.read(cx).opened(path, &text, by_user);
        }
    }

    /// Clic ou frappe dans le texte affiché : son serveur peut démarrer.
    pub(super) fn interacted(&self, cx: &App) {
        if let Some(path) = self.path() {
            self.lsp.read(cx).interacted(path);
        }
    }

    // -----------------------------------------------------------------------
    // Diagnostics
    // -----------------------------------------------------------------------

    /// Reprend les diagnostics d'un fichier s'il est ouvert.
    pub(super) fn show_diagnostics(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(text) = self.state(path).map(|state| state.read(cx).text().clone()) else {
            return;
        };
        let found = self.lsp.read(cx).diagnostics(path);
        let problems: Vec<Problem> = found.map(|d| Problem::new(d, &text)).collect();
        let marks = marks(&problems, &text, cx);
        if let Some(tab) = self.tabs.find_mut(path) {
            tab.data.problems = Problems::new(problems);
        }
        self.underline(path, cx);
        self.set_marks(path, Layer::Diagnostics, marks, cx);
    }

    /// Souligne les diagnostics autour des lignes affichées : l'éditeur les perd à chaque frappe, et
    /// un fichier peut en avoir des milliers.
    pub(super) fn underline(&mut self, path: &Path, cx: &mut App) {
        let Some(tab) = self.tabs.find_mut(path) else {
            return;
        };
        let problems = &mut tab.data.problems;
        tab.data.state.update(cx, |state, cx| {
            let text = state.text().clone();
            // Pas encore dessiné : autour du curseur, là où il s'ouvrira.
            let shown = state.visible_row_range().unwrap_or_else(|| {
                let row = text.offset_to_point(state.cursor()).row;
                row..row + 1
            });
            let lines = text.lines_len();
            let rows = shown.start.saturating_sub(UNDERLINED_AROUND)
                ..(shown.end + UNDERLINED_AROUND).min(lines);
            let bytes = match rows.end < lines {
                true => text.line_start_offset(rows.start)..text.line_start_offset(rows.end),
                false => text.line_start_offset(rows.start.min(lines))..text.len() + 1,
            };
            if let Some(shown) = state.diagnostics_mut() {
                shown.reset(&text);
                shown.extend(problems.touching(bytes).map(|p| p.underline(&text)));
            }
            // Toutes les lignes du texte : aucune autre n'est à attendre.
            problems.underlined = match rows.end < lines {
                true => rows,
                false => rows.start..usize::MAX,
            };
            cx.notify();
        });
    }

    /// Transmet une modification au serveur, et déplace les diagnostics avec le texte.
    pub(super) fn follow_lsp(
        &mut self,
        path: &Path,
        event: &InputEditsEvent,
        cx: &mut Context<Self>,
    ) {
        self.lsp.read(cx).edited(path, event.edits());
        let Some(tab) = self.tabs.find_mut(path) else {
            return;
        };
        let problems = &mut tab.data.problems;
        if problems.is_empty() {
            return;
        }
        for (edit, _) in event.edits() {
            let len = edit.new_end_byte - edit.start_byte;
            problems.follow(&(edit.start_byte..edit.old_end_byte), len);
        }
        self.underline(path, cx);
    }

    // -----------------------------------------------------------------------
    // Éditions
    // -----------------------------------------------------------------------

    /// Applique à un fichier ouvert des éditions exprimées sur son texte actuel, en une seule
    /// étape d'annulation. La sélection et le défilement restent en place. `false` s'il n'est pas
    /// dans l'éditeur ou si des éditions se recouvrent.
    pub fn apply_edits(
        &mut self,
        path: &Path,
        edits: &[TextEdit],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(state) = self.state(path).cloned() else {
            return false;
        };
        let applied = state.update(cx, |state, cx| {
            let content = state.text().clone();
            let mut changes: Vec<(Range<usize>, String)> = Vec::new();
            for edit in edits {
                let range = columns::span(&content, edit.range);
                // Un serveur peut rendre le fichier entier : ne toucher qu'à ce qui change.
                let old = content.slice(range.clone()).to_string();
                let (changed, new) = text::difference(&old, &edit.new_text);
                if !changed.is_empty() || !new.is_empty() {
                    let start = range.start + changed.start;
                    changes.push((start..range.start + changed.end, new.to_string()));
                }
            }
            changes.sort_by_key(|(range, _)| (range.start, range.end));
            if changes.windows(2).any(|w| w[0].0.end > w[1].0.start) {
                return false;
            }
            if changes.is_empty() {
                return true;
            }
            let selection = state.selected_range();
            let scroll = state.scroll_offset();
            let selection = follow(selection.start, &changes)..follow(selection.end, &changes);
            state.replace_ranges(changes, window, cx);
            state.set_selected_range(selection, cx);
            state.set_scroll_offset(scroll, cx);
            true
        });
        if applied {
            self.edited(&state, window, cx);
        }
        applied
    }

    /// Formate le fichier affiché avec son serveur de langage.
    pub fn format(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, state)) = self
            .path()
            .and_then(|path| Some((path.to_path_buf(), self.state(path)?.clone())))
        else {
            return;
        };
        let lsp = self.lsp.read(cx);
        let client = lsp.client_for(&path);
        let Some(client) = client.filter(|c| c.supports("documentFormattingProvider")) else {
            // Le prochain essai aboutira peut-être.
            lsp.interacted(&path);
            let message = t("native.lsp.noFormatter");
            window.push_notification(Notification::info(message), cx);
            return;
        };
        let content = state.read(cx).text().clone();
        let indentation = text::indentation(&content.to_string(), self.options.tab_size());
        let options = FormatOptions {
            tab_size: indentation.tab_size as u32,
            insert_spaces: !indentation.hard_tabs,
        };
        cx.spawn_in(window, async move |this, cx| {
            let formatted = client.format(&path, options).await;
            let _ = this.update_in(cx, |this, window, cx| {
                let current = this.state(&path).map(|state| state.read(cx).text().clone());
                let failure = match formatted {
                    // Modifié pendant le calcul : les positions ne valent plus rien.
                    Ok(_) if current.is_none_or(|current| current != content) => {
                        t("native.lsp.stale")
                    }
                    Ok(edits) if this.apply_edits(&path, &edits, window, cx) => return,
                    Ok(_) => t("native.lsp.stale"),
                    Err(error) => providers::failure(&error),
                };
                window.push_notification(Notification::error(failure), cx);
            });
        })
        .detach();
    }

    /// Suit la vie des fichiers pour les serveurs, d'après les événements de l'éditeur.
    pub(super) fn tell_lsp(&mut self, event: &EditorEvent, cx: &mut Context<Self>) {
        match event {
            EditorEvent::Loaded { path } => {
                let asked = self.tabs.find(path).is_some_and(|tab| tab.data.asked);
                self.declare_open(path, asked, cx);
                self.show_diagnostics(path, cx);
            }
            EditorEvent::Saved { path } => self.lsp.read(cx).saved(path),
            EditorEvent::Closed { path } => {
                self.lsp.read(cx).closed(path);
                self.set_marks(path, Layer::Diagnostics, Vec::new(), cx);
            }
            EditorEvent::Renamed { from, to } => {
                self.lsp.read(cx).closed(from);
                self.move_marks(from, to, cx);
                self.declare_open(to, false, cx);
                self.show_diagnostics(to, cx);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cursor_follows_edits() {
        // « ab vieux cd vieux » : le nom raccourcit deux fois.
        let edits = vec![(3..8, "neuf".to_string()), (12..17, "neuf".to_string())];
        assert_eq!(follow(1, &edits), 1);
        assert_eq!(follow(5, &edits), 5);
        assert_eq!(follow(8, &edits), 7);
        assert_eq!(follow(10, &edits), 9);
        assert_eq!(follow(14, &edits), 13);
        assert_eq!(follow(18, &edits), 16);
    }

    fn problem(range: Range<usize>) -> Problem {
        Problem {
            range,
            severity: Severity::Error,
            message: "x".into(),
            code: None,
            source: None,
        }
    }

    #[test]
    fn problems_follow_the_text() {
        let ranges = [0..200, 10..14, 20..20, 30..34, 90..95];
        let mut problems = Problems::new(ranges.into_iter().map(problem).collect());
        let read = |problems: &Problems| {
            let found = problems.list.iter().map(|p| p.range);
            found.collect::<Vec<_>>()
        };
        // Une lettre dans le deuxième.
        problems.follow(&(12..12), 1);
        assert_eq!(read(&problems), [0..201, 10..15, 21..21, 31..35, 91..96]);
        // Une insertion au début du troisième, vide : il reste devant.
        problems.follow(&(21..21), 5);
        assert_eq!(read(&problems), [0..206, 10..15, 21..21, 36..40, 96..101]);
        // Une suppression qui en avale un, plus haut que la précédente.
        problems.follow(&(8..22), 0);
        assert_eq!(read(&problems), [0..192, 8..8, 8..8, 22..26, 82..87]);
        let touching = |bytes| problems.touching(bytes).map(|p| p.range.start);
        assert_eq!(touching(23..50).collect::<Vec<_>>(), [0, 22]);
        assert_eq!(touching(195..300).count(), 0);
    }

    #[test]
    fn an_empty_range_is_still_visible() {
        let text = Rope::from("été\n\nfin");
        let shown = |at: usize| {
            let range = problem(at..at).underline(&text).range;
            (range.start.character, range.end.character)
        };
        assert_eq!(shown(0), (0, 1));
        // Fin de ligne : la dernière lettre.
        assert_eq!(shown(5), (2, 3));
        // Ligne vide : rien à souligner, mais rien ne casse.
        assert_eq!(shown(6), (0, 0));
    }
}
