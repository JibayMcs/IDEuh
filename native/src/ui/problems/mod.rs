//! Panneau Problèmes, équivalent de `src/components/Problems.tsx` : les diagnostics des serveurs de
//! langage, par fichier. Un clic ouvre le fichier à l'endroit signalé.

#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, Hsla,
    InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, div, img, px, uniform_list,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::dock::{BasePanel, Panel, PanelEvent};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Icon, Selectable, Sizable, h_flex, v_flex};
use ideuh_core::lsp_client::types::{Diagnostic, Severity};
use ideuh_core::platform::Slash;
use ideuh_core::settings::AnalysisMode;

use super::explorer::file_icon;
use super::i18n::t;
use super::icons::IconName;
use super::lsp::LspProject;
use crate::app::Workspace;
use crate::editor::{EditorView, Target};

/// Hauteur d'une ligne : la même pour toutes, condition de la virtualisation.
const ROW_HEIGHT: f32 = 24.;

/// Icône et couleur d'une gravité.
pub fn severity_mark(severity: Severity, cx: &App) -> (IconName, Hsla) {
    let theme = cx.theme();
    match severity {
        Severity::Error => (IconName::CircleX, theme.danger),
        Severity::Warning => (IconName::TriangleAlert, theme.warning),
        Severity::Info => (IconName::Info, theme.info),
        Severity::Hint => (IconName::Lightbulb, theme.muted_foreground),
    }
}

/// Gravités affichées ; les informations et suggestions sont masquées au départ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Filters {
    errors: bool,
    warnings: bool,
    infos: bool,
}

impl Default for Filters {
    fn default() -> Self {
        Self {
            errors: true,
            warnings: true,
            infos: false,
        }
    }
}

impl Filters {
    fn accept(self, severity: Severity) -> bool {
        match severity {
            Severity::Error => self.errors,
            Severity::Warning => self.warnings,
            Severity::Info | Severity::Hint => self.infos,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Item {
    severity: Severity,
    message: SharedString,
    /// `serveur(code) [ligne, colonne]`.
    origin: SharedString,
    target: Target,
}

impl Item {
    fn new(problem: &Diagnostic) -> Self {
        let start = problem.range.start;
        let source = problem.source.as_ref().map(|source| {
            let code = problem.code.as_ref();
            let code = code.map_or(String::new(), |code| format!("({code})"));
            format!("{source}{code} ")
        });
        Self {
            severity: problem.severity,
            message: problem.message.clone().into(),
            origin: format!(
                "{}[{}, {}]",
                source.unwrap_or_default(),
                start.line + 1,
                start.column + 1
            )
            .into(),
            target: Target::from_lsp(problem.range),
        }
    }

    fn line(&self) -> u32 {
        self.target.start.0
    }
}

#[derive(Debug, Clone, PartialEq)]
struct FileGroup {
    path: PathBuf,
    items: Vec<Item>,
}

/// Fichiers à montrer : ceux qui ont des erreurs d'abord, puis par chemin ; dans un fichier, par
/// gravité puis par ligne.
fn groups(files: Vec<(PathBuf, Vec<Item>)>, filters: Filters) -> Vec<FileGroup> {
    let mut groups: Vec<(bool, FileGroup)> = files
        .into_iter()
        .filter_map(|(path, mut items)| {
            let errors = items.iter().any(|item| item.severity == Severity::Error);
            items.retain(|item| filters.accept(item.severity));
            items.sort_by_key(|item| (item.severity as u8, item.line()));
            (!items.is_empty()).then_some((!errors, FileGroup { path, items }))
        })
        .collect();
    groups.sort_by(|a, b| (a.0, &a.1.path).cmp(&(b.0, &b.1.path)));
    groups.into_iter().map(|(_, group)| group).collect()
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Row {
    File(usize),
    Item(usize, usize),
}

pub struct ProblemsView {
    workspace: Entity<Workspace>,
    editor: Entity<EditorView>,
    lsp: Entity<LspProject>,
    filters: Filters,
    folded: HashSet<PathBuf>,
    groups: Vec<FileGroup>,
    rows: Vec<Row>,
    focus: FocusHandle,
    _changes: Subscription,
}

impl EventEmitter<PanelEvent> for ProblemsView {}

impl Focusable for ProblemsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl BasePanel for ProblemsView {
    /// Nom enregistré dans une disposition : à ne plus changer.
    fn panel_name(&self) -> &'static str {
        "ideuh.problems"
    }

    fn closable(&self, _: &App) -> bool {
        false
    }
}

impl Panel for ProblemsView {
    /// Le nom, et le nombre d'erreurs et d'avertissements.
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let counts = self.lsp.read(cx).counts();
        let color = match counts.errors {
            0 => cx.theme().warning,
            _ => cx.theme().danger,
        };
        let count = counts.errors + counts.warnings;
        h_flex()
            .gap_1p5()
            .child(t("common.views.problems"))
            .children((count > 0).then(|| div().text_color(color).child(count.to_string())))
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl ProblemsView {
    pub fn new(
        workspace: Entity<Workspace>,
        editor: Entity<EditorView>,
        cx: &mut Context<Self>,
    ) -> Self {
        let lsp = editor.read(cx).lsp().clone();
        let changes = cx.observe(&lsp, |this, _, cx| this.reload(cx));
        let mut this = Self {
            workspace,
            editor,
            lsp,
            filters: Filters::default(),
            folded: HashSet::new(),
            groups: Vec::new(),
            rows: Vec::new(),
            focus: cx.focus_handle(),
            _changes: changes,
        };
        this.reload(cx);
        this
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let lsp = self.lsp.read(cx);
        let files = lsp.files_with_problems().map(|path| {
            let items = lsp.diagnostics(path).map(Item::new).collect();
            (path.to_path_buf(), items)
        });
        self.groups = groups(files.collect(), self.filters);
        self.flatten(cx);
    }

    fn flatten(&mut self, cx: &mut Context<Self>) {
        self.rows.clear();
        for (i, group) in self.groups.iter().enumerate() {
            self.rows.push(Row::File(i));
            if !self.folded.contains(&group.path) {
                self.rows
                    .extend((0..group.items.len()).map(|j| Row::Item(i, j)));
            }
        }
        cx.notify();
    }

    fn fold(&mut self, file: usize, cx: &mut Context<Self>) {
        let Some(group) = self.groups.get(file) else {
            return;
        };
        if !self.folded.remove(&group.path) {
            self.folded.insert(group.path.clone());
        }
        self.flatten(cx);
    }

    fn filter(&mut self, change: impl FnOnce(&mut Filters), cx: &mut Context<Self>) {
        change(&mut self.filters);
        self.reload(cx);
    }

    fn open(&self, file: usize, item: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(group) = self.groups.get(file) else {
            return;
        };
        let target = group.items.get(item).map(|item| item.target);
        let path = group.path.clone();
        self.editor
            .update(cx, |editor, cx| editor.open_at(path, target, window, cx));
    }

    fn relative(&self, path: &Path, cx: &App) -> PathBuf {
        let root = self.workspace.read(cx).root();
        let relative = root.and_then(|root| path.strip_prefix(root).ok());
        relative.unwrap_or(path).to_path_buf()
    }

    fn filter_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        type Toggle = fn(&mut Filters);
        let counts = self.lsp.read(cx).counts();
        let filters = self.filters;
        let buttons: [(&str, &str, Severity, usize, bool, Toggle); 3] = [
            (
                "filtre-erreurs",
                "problems.filters.errors",
                Severity::Error,
                counts.errors,
                filters.errors,
                |filters| filters.errors = !filters.errors,
            ),
            (
                "filtre-avertissements",
                "problems.filters.warnings",
                Severity::Warning,
                counts.warnings,
                filters.warnings,
                |filters| filters.warnings = !filters.warnings,
            ),
            (
                "filtre-informations",
                "problems.filters.infos",
                Severity::Info,
                counts.infos,
                filters.infos,
                |filters| filters.infos = !filters.infos,
            ),
        ];
        let buttons = buttons.map(|(id, tooltip, severity, count, on, toggle)| {
            let (icon, color) = severity_mark(severity, cx);
            Button::new(SharedString::from(id.to_string()))
                .ghost()
                .xsmall()
                .icon(Icon::new(icon).text_color(color))
                .label(count.to_string())
                .selected(on)
                .tooltip(t(tooltip))
                .on_click(cx.listener(move |this, _, _, cx| this.filter(toggle, cx)))
        });
        h_flex()
            .flex_none()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .children(buttons)
    }

    /// Liste vide : pourquoi.
    fn empty_text(&self, cx: &App) -> SharedString {
        let lsp = self.lsp.read(cx);
        let settings = self.workspace.read(cx).core().settings.get();
        if settings.analysis.mode == AnalysisMode::Off {
            t("problems.empty.off")
        } else if !lsp.is_running() {
            t("problems.empty.noServer")
        } else {
            t("problems.empty.none")
        }
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let (muted, hover) = (theme.muted_foreground, theme.list_hover);
        let line = h_flex()
            .id(("probleme", index))
            .w_full()
            .h(px(ROW_HEIGHT))
            .gap_2()
            .px_2()
            .overflow_hidden()
            .whitespace_nowrap()
            .cursor_pointer()
            .hover(move |line| line.bg(hover));
        let dim = |text: SharedString| div().flex_none().text_color(muted).child(text);
        let tooltip = |text: SharedString| {
            move |window: &mut Window, cx: &mut App| Tooltip::new(text.clone()).build(window, cx)
        };
        Some(match *self.rows.get(index)? {
            Row::File(i) => {
                let group = self.groups.get(i)?;
                let name = group.path.file_name().unwrap_or_default().to_string_lossy();
                let relative = self.relative(&group.path, cx);
                let folder = relative.parent().map(|p| p.slash()).unwrap_or_default();
                let chevron = match self.folded.contains(&group.path) {
                    true => IconName::ChevronRight,
                    false => IconName::ChevronDown,
                };
                line.child(Icon::new(chevron).text_color(muted))
                    .child(img(file_icon(&name, theme.is_dark())).size(px(14.)))
                    .child(name.into_owned())
                    .child(dim(folder.into()))
                    .child(dim(group.items.len().to_string().into()))
                    .tooltip(tooltip(group.path.slash().into()))
                    .on_click(cx.listener(move |this, _, _, cx| this.fold(i, cx)))
                    .into_any_element()
            }
            Row::Item(i, j) => {
                let item = self.groups.get(i)?.items.get(j)?;
                let (icon, color) = severity_mark(item.severity, cx);
                let first = item.message.lines().next().unwrap_or_default().to_string();
                line.pl_8()
                    .child(Icon::new(icon).text_color(color))
                    .child(div().min_w_0().truncate().child(first))
                    .child(dim(item.origin.clone()))
                    .tooltip(tooltip(item.message.clone()))
                    .on_click(cx.listener(move |this, _, window, cx| this.open(i, j, window, cx)))
                    .into_any_element()
            }
        })
    }
}

impl Render for ProblemsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match self.rows.is_empty() {
            true => div()
                .p_3()
                .text_color(cx.theme().muted_foreground)
                .child(self.empty_text(cx))
                .into_any_element(),
            false => uniform_list(
                "problemes",
                self.rows.len(),
                cx.processor(|this, range: Range<usize>, _, cx| {
                    range.filter_map(|index| this.row(index, cx)).collect()
                }),
            )
            .size_full()
            .into_any_element(),
        };
        v_flex()
            .track_focus(&self.focus)
            .size_full()
            .text_sm()
            .child(self.filter_bar(cx))
            .child(div().flex_1().min_h_0().child(body))
    }
}
