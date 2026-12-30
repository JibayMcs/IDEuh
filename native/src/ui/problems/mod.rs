//! Panneau Problèmes, équivalent de `src/components/Problems.tsx` : les diagnostics des serveurs de
//! langage, par fichier. Un clic ouvre le fichier à l'endroit signalé.

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, Hsla,
    InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Task, Window, div, img, px, uniform_list,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::dock::{BasePanel, Panel, PanelEvent};
use gpui_component::input::{Rope, RopeExt};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Icon, Selectable, Sizable, StyledExt, h_flex, v_flex};
use ideuh_core::core::executor;
use ideuh_core::lsp_client::position::{Encoding, Position, Text};
use ideuh_core::lsp_client::types::{Diagnostic, Severity};
use ideuh_core::platform::Slash;
use ideuh_core::toolchain::Language;

use super::commands::OpenSettings;
use super::explorer::file_icon;
use super::i18n::{t, t_with};
use super::icons::IconName;
use super::lsp::{self, Health, LspProject, language_of};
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

/// Icône, couleur, titre et précision d'un état de l'analyse.
pub(super) fn describe(health: &Health, cx: &App) -> (IconName, Hsla, SharedString, SharedString) {
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    match health {
        Health::Off => (
            IconName::CircleQuestionMark,
            muted,
            t("problems.state.offTitle"),
            t("problems.state.offDetail"),
        ),
        Health::Starting(progress) => (
            IconName::LoaderCircle,
            theme.info,
            t("problems.state.startingTitle"),
            progress
                .clone()
                .unwrap_or_else(|| t("problems.state.startingDetail")),
        ),
        Health::Analyzing(progress) => (
            IconName::LoaderCircle,
            theme.info,
            t("problems.state.analyzingTitle"),
            progress.clone(),
        ),
        Health::Missing(language) => (
            IconName::CircleQuestionMark,
            theme.warning,
            t_with("problems.state.missingTitle", &[("name", language.name)]),
            t("problems.state.missingDetail"),
        ),
        Health::Failed {
            language, reason, ..
        } => (
            IconName::CircleX,
            theme.danger,
            t_with("problems.state.failedTitle", &[("name", language.name)]),
            reason
                .clone()
                .unwrap_or_else(|| t("problems.state.failedDetail")),
        ),
        Health::Idle(_) => (
            IconName::CircleQuestionMark,
            theme.warning,
            t("problems.state.idleTitle"),
            t("problems.state.idleDetail"),
        ),
        Health::Ready(servers) => (
            IconName::CircleCheck,
            theme.success,
            t("problems.state.readyTitle"),
            t_with(
                "problems.state.readyDetail",
                &[("servers", &servers.join(", "))],
            ),
        ),
    }
}

/// Un serveur répond pour ce qui est affiché, au travail ou non : la liste se suffit.
pub(super) fn answering(health: &Health) -> bool {
    matches!(health, Health::Ready(_) | Health::Analyzing(_))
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
    /// `column` : celle du début, en unités UTF-16 comme dans la version Tauri.
    fn new(problem: &Diagnostic, column: u32) -> Self {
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
                column + 1
            )
            .into(),
            target: Target::from_lsp(problem.range),
        }
    }

    fn line(&self) -> u32 {
        self.target.start.0
    }
}

/// Débuts des diagnostics d'un fichier, et leurs colonnes en unités UTF-16.
type Columns = (Vec<Position>, Vec<u32>);

/// Colonnes d'un fichier que l'éditeur n'a pas ouvert ; illisible, elles restent en octets.
fn columns_on_disk(path: &Path, starts: &[Position]) -> Vec<u32> {
    let text = std::fs::read_to_string(path).map(Text::new);
    let column = |at: &Position| match &text {
        Ok(text) => text.column_in(*at, Encoding::Utf16),
        Err(_) => at.column,
    };
    starts.iter().map(column).collect()
}

fn columns_in(text: &Rope, starts: &[Position]) -> Vec<u32> {
    let column = |at: &Position| {
        if at.line as usize >= text.lines_len() {
            return at.column;
        }
        let line = text.slice_line(at.line as usize).to_string();
        let end = line.floor_char_boundary(at.column as usize);
        Encoding::Utf16.len(&line[..end]) as u32
    };
    starts.iter().map(column).collect()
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
    /// Version des diagnostics dans `groups` ; `None` : à relire (filtres changés).
    shown: Option<u64>,
    /// Colonnes des fichiers pas ouverts, lus hors du fil principal.
    columns: HashMap<PathBuf, Columns>,
    reading: Option<Task<()>>,
    focus: FocusHandle,
    /// État de l'analyse au dernier dessin demandé, et fichier dont il parle.
    health: Option<(Health, Option<PathBuf>)>,
    _changes: [Subscription; 2],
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
        let changes = [
            cx.observe(&lsp, |this, lsp, cx| {
                // Le journal des serveurs ne se voit pas ici : seuls les diagnostics et l'état de
                // l'analyse demandent un dessin.
                let changed = this.shown != Some(lsp.read(cx).problems_version());
                if this.follow_health(cx) || changed {
                    cx.notify();
                }
            }),
            // L'état dépend aussi du fichier affiché.
            cx.observe(&editor, |this, _, cx| {
                if this.follow_health(cx) {
                    cx.notify();
                }
            }),
        ];
        Self {
            workspace,
            editor,
            lsp,
            filters: Filters::default(),
            folded: HashSet::new(),
            groups: Vec::new(),
            rows: Vec::new(),
            shown: None,
            columns: HashMap::new(),
            reading: None,
            focus: cx.focus_handle(),
            health: None,
            _changes: changes,
        }
    }

    /// Relit les diagnostics s'ils ont changé. Fait au dessin : une rafale ne les relit qu'une fois,
    /// et un panneau caché, jamais.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let lsp = self.lsp.read(cx);
        let version = Some(lsp.problems_version());
        if self.shown == version {
            return;
        }
        self.shown = version;
        let editor = self.editor.read(cx);
        let mut known = std::mem::take(&mut self.columns);
        let mut unread = Vec::new();
        let mut files = Vec::new();
        for path in lsp.files_with_problems() {
            let starts: Vec<Position> = lsp.diagnostics(path).map(|d| d.range.start).collect();
            let columns = if let Some(state) = editor.state(path) {
                columns_in(state.read(cx).text(), &starts)
            } else if let Some(read) = known.remove(path).filter(|read| read.0 == starts) {
                let columns = read.1.clone();
                self.columns.insert(path.to_path_buf(), read);
                columns
            } else {
                // En octets en attendant : la même chose tant que la ligne n'a pas d'accent.
                let columns = starts.iter().map(|at| at.column).collect();
                unread.push((path.to_path_buf(), starts));
                columns
            };
            let items = lsp.diagnostics(path).zip(columns);
            let items = items.map(|(problem, column)| Item::new(problem, column));
            files.push((path.to_path_buf(), items.collect()));
        }
        self.groups = groups(files, self.filters);
        self.flatten();
        self.read_columns(unread, cx);
    }

    fn read_columns(&mut self, files: Vec<(PathBuf, Vec<Position>)>, cx: &mut Context<Self>) {
        if files.is_empty() {
            self.reading = None;
            return;
        }
        let reading = executor::spawn_blocking(move || {
            let read = files.into_iter().map(|(path, starts)| {
                let columns = columns_on_disk(&path, &starts);
                (path, (starts, columns))
            });
            read.collect::<Vec<_>>()
        });
        self.reading = Some(cx.spawn(async move |this, cx| {
            let Ok(read) = reading.await else { return };
            let _ = this.update(cx, |this, cx| {
                this.columns.extend(read);
                this.shown = None;
                cx.notify();
            });
        }));
    }

    fn flatten(&mut self) {
        self.rows.clear();
        for (i, group) in self.groups.iter().enumerate() {
            self.rows.push(Row::File(i));
            if !self.folded.contains(&group.path) {
                self.rows
                    .extend((0..group.items.len()).map(|j| Row::Item(i, j)));
            }
        }
    }

    fn fold(&mut self, file: usize, cx: &mut Context<Self>) {
        let Some(group) = self.groups.get(file) else {
            return;
        };
        if !self.folded.remove(&group.path) {
            self.folded.insert(group.path.clone());
        }
        self.flatten();
        cx.notify();
    }

    fn filter(&mut self, change: impl FnOnce(&mut Filters), cx: &mut Context<Self>) {
        change(&mut self.filters);
        self.shown = None;
        cx.notify();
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

    /// Fichier dont parle l'état de l'analyse : celui affiché s'il a un langage servi, sinon un
    /// fichier ouvert que rien n'analyse.
    fn subject(&self, cx: &App) -> Option<PathBuf> {
        let editor = self.editor.read(cx);
        let lsp = self.lsp.read(cx);
        let shown = editor.path().filter(|path| language_of(path).is_some());
        let shown = shown.or_else(|| editor.paths().find(|path| lsp.missing(path).is_some()));
        shown.map(Path::to_path_buf)
    }

    fn health(&self, cx: &App) -> (Health, Option<PathBuf>) {
        let subject = self.subject(cx);
        let mode = self.workspace.read(cx).core().settings.get().analysis.mode;
        let health = self.lsp.read(cx).health(subject.as_deref(), mode);
        (health, subject)
    }

    /// L'état de l'analyse a changé depuis la dernière fois.
    fn follow_health(&mut self, cx: &App) -> bool {
        let health = Some(self.health(cx));
        let changed = self.health != health;
        self.health = health;
        changed
    }

    /// Propose à nouveau l'installation et montre le fichier, où son bandeau l'attend.
    fn configure(&mut self, id: &str, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.lsp.update(cx, |lsp, cx| lsp.restore_offer(id, cx));
        self.editor
            .update(cx, |editor, cx| editor.open_at(path, None, window, cx));
    }

    /// Gestes possibles depuis un état. Aucun n'installe : le bandeau du fichier le fait.
    fn actions(
        &self,
        health: &Health,
        subject: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) -> Vec<Button> {
        let configure = |language: &'static Language, path: PathBuf, cx: &mut Context<Self>| {
            let label = t_with("problems.actions.configure", &[("name", language.name)]);
            Button::new("configurer-langage")
                .outline()
                .small()
                .label(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.configure(language.id, path.clone(), window, cx)
                }))
        };
        match *health {
            Health::Off => vec![
                Button::new("preferences-analyse")
                    .outline()
                    .small()
                    .label(t("problems.actions.preferences"))
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenSettings), cx)),
            ],
            Health::Missing(language) => subject
                .map(|path| configure(language, path, cx))
                .into_iter()
                .collect(),
            Health::Failed {
                language,
                install: true,
                ..
            } => subject
                .map(|path| configure(language, path, cx))
                .into_iter()
                .collect(),
            Health::Failed { language, .. } => {
                let restart = Button::new("redemarrer-serveur")
                    .outline()
                    .small()
                    .label(t("problems.actions.restart"))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.lsp.read(cx).restart(language.id)),
                    );
                let log = Button::new("journal-serveur")
                    .ghost()
                    .small()
                    .label(t("problems.actions.log"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        lsp::show_log(&this.lsp, language, window, cx)
                    }));
                vec![restart, log]
            }
            Health::Idle(Some(language)) => vec![
                Button::new("demarrer-analyse")
                    .outline()
                    .small()
                    .label(t("problems.actions.start"))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.lsp.read(cx).start_now(language)),
                    ),
            ],
            Health::Idle(None) | Health::Starting(_) | Health::Analyzing(_) | Health::Ready(_) => {
                Vec::new()
            }
        }
    }

    /// Liste vide : pourquoi, et quoi faire.
    fn empty(&self, cx: &mut Context<Self>) -> AnyElement {
        let (health, subject) = self.health(cx);
        let counts = self.lsp.read(cx).counts();
        let hidden = counts.errors + counts.warnings + counts.infos > 0;
        let actions = self.actions(&health, subject, cx);
        let theme = cx.theme();
        let (icon, color, title, detail) = describe(&health, cx);
        let (title, detail) = match hidden && answering(&health) {
            true => (t("problems.state.filtered"), None),
            false => (title, Some(detail)),
        };
        v_flex()
            .id("etat-analyse")
            .debug_selector(|| "etat-analyse".into())
            .size_full()
            .overflow_y_scroll()
            .items_center()
            .justify_center()
            .gap_2()
            .p_3()
            .text_center()
            .child(Icon::new(icon).large().text_color(color))
            .child(div().font_semibold().child(title))
            .children(detail.map(|detail| {
                let muted = theme.muted_foreground;
                div().max_w_full().text_color(muted).child(detail)
            }))
            .children((!actions.is_empty()).then(|| h_flex().gap_2().children(actions)))
            .into_any_element()
    }

    /// Au-dessus d'une liste que rien ne complète : d'autres problèmes peuvent exister.
    fn notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (health, subject) = self.health(cx);
        if answering(&health) {
            return None;
        }
        let actions = self.actions(&health, subject, cx);
        let (icon, color, title, _) = describe(&health, cx);
        Some(
            h_flex()
                .flex_none()
                .gap_2()
                .px_2()
                .py_1()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(Icon::new(icon).text_color(color))
                .child(div().flex_1().min_w_0().truncate().child(title))
                .children(actions)
                .into_any_element(),
        )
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
        self.refresh(cx);
        let body = match self.rows.is_empty() {
            true => self.empty(cx),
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
        let counts = self.lsp.read(cx).counts();
        let found = counts.errors + counts.warnings + counts.infos > 0;
        // Des compteurs à zéro ne sont montrés que s'il y a de quoi filtrer : sans serveur, ils
        // passeraient pour un projet sain.
        let filters = found.then(|| self.filter_bar(cx));
        let notice = (!self.rows.is_empty()).then(|| self.notice(cx)).flatten();
        v_flex()
            .track_focus(&self.focus)
            .size_full()
            .text_sm()
            .children(filters)
            .children(notice)
            .child(div().flex_1().min_h_0().child(body))
    }
}
