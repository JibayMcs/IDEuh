//! Résolution des conflits, dans un onglet du centre : fichiers en conflit, et pour chacun la
//! version actuelle, le résultat (le fichier lui-même, modifiable) et la version entrante. Un
//! conflit se règle en gardant l'une, l'autre ou les deux, ou à la main ; le fichier sans conflit
//! restant est ensuite marqué résolu.
//!
//! Le découpage et la résolution des blocs sont ceux du cœur (`git_model::conflicts`), le texte est
//! celui de l'éditeur : annulable, et enregistré avant d'être marqué résolu.

mod blocked;
mod ops;
mod render;
#[cfg(all(test, unix))]
pub(super) mod tests;

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{
    App, AppContext, Context, Entity, FocusHandle, Focusable, SharedString, Subscription, Window,
};
use gpui_component::WindowExt;
use gpui_component::input::{EditorState, RopeExt};
use gpui_component::notification::Notification;
use ideuh_core::core::executor;
use ideuh_core::git_cli::{ConflictSides, git_conflict_sides};
use ideuh_core::git_model::conflicts::{
    Choice, ConflictBlock, RegionKind, parse_conflicts, resolve_in,
};
use ideuh_core::git_model::file_diff::unix_lines;

pub use self::blocked::explain;
pub use self::ops::{Side, ask_abort};
pub(in crate::ui::git) use self::ops::{announce, banner, commit_locked};
use self::ops::{ask_side, file_name};
use super::GitProject;
use crate::editor::{EditorEvent, EditorView, Layer, LineMark, SideText};
use crate::ui::git::diff::margins::region_color;
use crate::ui::graph::flatten;
use crate::ui::graph::pages::{ClosePage, OpenPage, RenamePage};
use crate::ui::i18n::{t, t_with};
use crate::ui::icons::IconName;

/// Clé de la page, une par projet.
pub(super) const KEY: &str = "conflits";

/// Page des conflits du projet, sur le fichier `path` s'il est donné.
pub fn page(
    git: &Entity<GitProject>,
    editor: &Entity<EditorView>,
    path: Option<String>,
) -> OpenPage {
    let (git, editor, wanted) = (git.clone(), editor.clone(), path.clone());
    OpenPage {
        key: KEY.into(),
        title: t("conflicts.title"),
        icon: IconName::GitMerge,
        build: Rc::new(move |window, cx| {
            let (git, editor, path) = (git.clone(), editor.clone(), path.clone());
            let view = cx.new(|cx| ConflictsPage::new(git, editor, path, window, cx));
            let focus = view.focus_handle(cx);
            (view.into(), focus)
        }),
        again: Rc::new(move |view, window, cx| {
            if let (Some(path), Ok(view)) = (&wanted, view.clone().downcast::<ConflictsPage>()) {
                view.update(cx, |page, cx| page.select(path.clone(), window, cx));
            }
        }),
    }
}

/// Ouvre l'onglet des conflits.
pub fn open(
    git: &Entity<GitProject>,
    editor: &Entity<EditorView>,
    path: Option<String>,
    cx: &mut App,
) {
    let page = page(git, editor, path);
    let workspace = git.read(cx).workspace().clone();
    workspace.update(cx, |_, cx| cx.emit(page));
}

/// Fichier affiché.
struct Shown {
    path: String,
    /// Supprimé du dossier de travail : il n'y a pas de résultat à écrire.
    missing: bool,
    /// Versions du conflit ; `None` tant qu'elles ne sont pas lues.
    sides: Option<ConflictSides>,
    ours: SideText,
    theirs: SideText,
    /// Nom de la version entrante, lu sur un marqueur.
    incoming: Option<SharedString>,
    /// Conflits qui restent dans le texte de l'éditeur.
    blocks: Vec<ConflictBlock>,
    /// Conflit montré, parmi `blocks`.
    current: usize,
    /// Le conflit courant est à montrer dès que les éditeurs sont dessinés.
    reveal: bool,
}

pub struct ConflictsPage {
    git: Entity<GitProject>,
    editor: Entity<EditorView>,
    shown: Option<Shown>,
    /// Titre de son onglet.
    title: SharedString,
    /// Fichier à marquer résolu une fois enregistré.
    resolving: Option<PathBuf>,
    /// Fichiers en conflit de chaque dossier montré jusqu'ici, à sa dernière lecture : une
    /// résolution commencée dans l'un compte encore quand un autre est affiché.
    conflicted: HashMap<String, Vec<PathBuf>>,
    /// Fichiers montrés ici : tant que l'un d'eux n'est pas enregistré, la page ne se ferme pas
    /// d'elle-même.
    seen: HashSet<PathBuf>,
    /// Dossier où cette page a vu une opération ou un conflit à finir.
    operating: Option<String>,
    revision: u64,
    focus: FocusHandle,
    _subscriptions: [Subscription; 3],
}

impl ConflictsPage {
    pub fn new(
        git: Entity<GitProject>,
        editor: Entity<EditorView>,
        path: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = [
            cx.observe_in(&git, window, |this, _, window, cx| {
                this.git_changed(window, cx);
            }),
            cx.subscribe_in(&editor, window, Self::editor_event),
            cx.on_release(|this, cx| {
                this.git.update(cx, |git, cx| git.resolve_in_page(None, cx));
            }),
        ];
        let revision = git.read(cx).revision();
        let mut this = Self {
            git,
            editor,
            shown: None,
            title: t("conflicts.title"),
            resolving: None,
            conflicted: HashMap::new(),
            seen: HashSet::new(),
            operating: None,
            revision,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        this.note_conflicts(cx);
        match path {
            Some(path) => this.select(path, window, cx),
            None => this.select_next(window, cx),
        }
        this
    }

    /// Fichier affiché.
    pub fn path(&self) -> Option<&str> {
        self.shown.as_ref().map(|shown| shown.path.as_str())
    }

    /// Une résolution est commencée et pas encore marquée, dans le dossier affiché ou un autre :
    /// fermer la page la laisserait en plan.
    pub fn in_progress(&self, cx: &App) -> bool {
        let editor = self.editor.read(cx);
        let mut conflicted = self.conflicted.values().flatten();
        self.resolving.is_some() || conflicted.any(|path| editor.is_dirty(path))
    }

    /// Retient les conflits du dossier affiché, une fois lu, et s'il a quelque chose à finir.
    fn note_conflicts(&mut self, cx: &App) {
        let git = self.git.read(cx);
        if let Some(dir) = git.dir().filter(|_| git.is_read()) {
            let paths: Vec<_> = git.conflicted().map(|c| PathBuf::from(&c.path)).collect();
            if git.status().operation.is_some() || !paths.is_empty() {
                self.operating = Some(dir.to_string());
            }
            self.conflicted.insert(dir.to_string(), paths);
        }
    }

    /// L'opération suivie ici est terminée ou abandonnée.
    fn is_over(&self, cx: &App) -> bool {
        let git = self.git.read(cx);
        git.is_read()
            && git.error().is_none()
            && git.dir().is_some()
            && git.dir() == self.operating.as_deref()
            && git.status().operation.is_none()
            && git.conflicted().next().is_none()
    }

    /// Ferme l'onglet d'une opération finie. Un texte pas enregistré le garde ouvert, jusqu'à ce
    /// qu'il le soit ou qu'il soit abandonné.
    fn close_if_over(&mut self, cx: &mut Context<Self>) {
        if !self.is_over(cx) || self.in_progress(cx) {
            return;
        }
        let editor = self.editor.read(cx);
        if self.seen.iter().any(|path| editor.is_dirty(path)) {
            return;
        }
        // Une seule demande.
        self.operating = None;
        let key = KEY.into();
        let workspace = self.git.read(cx).workspace().clone();
        workspace.update(cx, |_, cx| cx.emit(ClosePage { key }));
    }

    fn is_conflicted(&self, path: &str, cx: &App) -> bool {
        self.git.read(cx).conflicted().any(|c| c.path == path)
    }

    /// Montre le premier fichier encore en conflit, s'il en reste.
    fn select_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = self.git.read(cx).conflicted().next();
        if let Some(path) = next.map(|change| change.path.clone()) {
            self.select(path, window, cx);
        }
    }

    pub fn select(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        self.git
            .update(cx, |git, cx| git.resolve_in_page(Some(&path), cx));
        if self.shown.as_ref().is_some_and(|shown| shown.path == path) {
            // Son onglet a pu être fermé entre-temps.
            return self.load(window, cx);
        }
        self.resolving = None;
        self.seen.insert(PathBuf::from(&path));
        let file = Path::new(&path);
        let missing = !file.exists();
        let [ours, theirs] = self.editor.update(cx, |editor, cx| {
            [(); 2].map(|()| editor.side_text(file, window, cx))
        });
        self.shown = Some(Shown {
            path,
            missing,
            sides: None,
            ours,
            theirs,
            incoming: None,
            blocks: Vec::new(),
            current: 0,
            reveal: true,
        });
        self.retitle(cx);
        self.read_sides(window, cx);
        self.load(window, cx);
        self.count(cx);
    }

    /// Ouvre le fichier dans l'éditeur, sans quitter cette page.
    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shown) = self.shown.as_ref().filter(|shown| !shown.missing) else {
            return;
        };
        let path = PathBuf::from(&shown.path);
        self.editor
            .update(cx, |editor, cx| editor.load(path, window, cx));
    }

    fn read_sides(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let git = self.git.read(cx);
        let (Some(shown), Some(dir)) = (&self.shown, git.dir()) else {
            return;
        };
        let (core, dir, path) = (git.core(cx), dir.to_string(), shown.path.clone());
        let wanted = path.clone();
        let reading = executor::spawn(async move { git_conflict_sides(&core, &dir, path).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = flatten(reading.await);
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(shown) = this.shown.as_mut().filter(|shown| shown.path == wanted) else {
                    return;
                };
                let sides = match result {
                    Ok(sides) => sides,
                    Err(error) => {
                        window.push_notification(Notification::error(error), cx);
                        return;
                    }
                };
                let sides = ConflictSides {
                    base: sides.base,
                    ours: sides.ours.map(unix_lines),
                    theirs: sides.theirs.map(unix_lines),
                };
                // Résolu depuis : les versions lues avant restent affichées.
                let settled = sides.ours.is_none() && sides.theirs.is_none();
                if shown.sides.as_ref() == Some(&sides) || (settled && shown.sides.is_some()) {
                    return;
                }
                for (side, text) in [(&shown.ours, &sides.ours), (&shown.theirs, &sides.theirs)] {
                    let text = text.clone().unwrap_or_default();
                    side.set_text(Path::new(&wanted), text, window, cx);
                }
                shown.sides = Some(sides);
                shown.reveal = true;
                cx.notify();
            });
        })
        .detach();
    }

    fn git_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        let revision = self.git.read(cx).revision();
        if self.revision == revision {
            return;
        }
        self.revision = revision;
        self.note_conflicts(cx);
        let conflicted = match &self.shown {
            Some(shown) => self.is_conflicted(&shown.path, cx),
            None => false,
        };
        if conflicted {
            self.read_sides(window, cx);
        } else {
            // Résolu : au suivant.
            self.select_next(window, cx);
        }
        self.retitle(cx);
        self.close_if_over(cx);
    }

    /// L'onglet nomme le fichier en conflit montré ; résolu, il dit où en est l'opération. Une
    /// opération finie, gardé pour un texte pas enregistré, il nomme ce fichier.
    fn retitle(&mut self, cx: &mut Context<Self>) {
        let shown = self.shown.as_ref().map(|shown| shown.path.as_str());
        let over = self.is_over(cx);
        let title = match shown.filter(|path| over || self.is_conflicted(path, cx)) {
            Some(path) if over => file_name(path).to_string().into(),
            Some(path) => {
                let name = [("name", file_name(path))];
                t_with("native.git.conflicts.tab", &name)
            }
            None => blocked::title(self.git.read(cx)),
        };
        if self.title != title {
            self.title = title.clone();
            let key = KEY.into();
            let workspace = self.git.read(cx).workspace().clone();
            workspace.update(cx, |_, cx| cx.emit(RenamePage { key, title }));
        }
    }

    fn editor_event(
        &mut self,
        _: &Entity<EditorView>,
        event: &EditorEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Enregistré, abandonné ou revenu au texte du disque : la page d'une opération finie n'a
        // peut-être plus rien à garder.
        if matches!(
            event,
            EditorEvent::Saved { .. } | EditorEvent::Closed { .. } | EditorEvent::Edited { .. }
        ) {
            self.close_if_over(cx);
        }
        let Some(shown) = &mut self.shown else { return };
        let file = Path::new(&shown.path);
        match event {
            EditorEvent::Loaded { path } if path == file => {
                shown.reveal = true;
                self.count(cx);
            }
            EditorEvent::Edited { path } if path == file => {
                // Le texte enregistré n'est plus celui que l'on voulait marquer résolu.
                self.resolving = None;
                self.count(cx);
            }
            EditorEvent::Closed { path } if path == file => {
                self.resolving = None;
                self.count(cx);
            }
            EditorEvent::Saved { path } if self.resolving.as_ref() == Some(path) => {
                self.resolving = None;
                let path = shown.path.clone();
                if self.is_here(&path, window, cx) {
                    self.git
                        .update(cx, |git, cx| git.mark_resolved(path, window, cx));
                }
            }
            _ => {}
        }
    }

    /// Éditeur du fichier affiché, une fois lu.
    fn result(&self, cx: &App) -> Option<Entity<EditorState>> {
        let shown = self.shown.as_ref()?;
        self.editor.read(cx).state(Path::new(&shown.path)).cloned()
    }

    /// Relit les conflits qui restent dans le texte.
    fn count(&mut self, cx: &mut Context<Self>) {
        let text = self.result(cx).map(|state| state.read(cx).value());
        if let Some(shown) = &mut self.shown {
            let text = text.unwrap_or_default();
            shown.blocks = parse_conflicts(&text);
            // Gardé une fois le dernier marqueur parti.
            if let Some(name) = incoming(&text, &shown.blocks) {
                shown.incoming = Some(name.into());
            }
            shown.current = shown.current.min(shown.blocks.len().saturating_sub(1));
            // Plus rien à montrer : les deux autres versions perdent leurs couleurs.
            shown.reveal |= shown.blocks.is_empty();
            cx.notify();
        }
    }

    // -----------------------------------------------------------------------
    // Conflits du fichier
    // -----------------------------------------------------------------------

    /// Montre le conflit suivant ou précédent, en boucle.
    fn go(&mut self, next: bool, cx: &mut Context<Self>) {
        let Some(shown) = &mut self.shown else { return };
        let count = shown.blocks.len();
        if count > 0 {
            let step = if next { 1 } else { count - 1 };
            shown.current = (shown.current + step) % count;
            shown.reveal = true;
            cx.notify();
        }
    }

    /// Règle le conflit courant ; Ctrl+Z dans le résultat le ramène.
    pub fn accept(&mut self, choice: Choice, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.result(cx) else { return };
        let Some(shown) = &mut self.shown else { return };
        if shown.blocks.is_empty() {
            return;
        }
        let text = resolve_in(&state.read(cx).value(), shown.current, choice);
        shown.reveal = true;
        let path = PathBuf::from(&shown.path);
        self.editor.update(cx, |editor, cx| {
            editor.replace_text(&path, &text, window, cx);
        });
        self.count(cx);
    }

    /// Sélectionne le conflit courant dans le résultat, pour l'écrire à la main.
    fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.result(cx) else { return };
        let block = self.shown.as_ref().and_then(|s| s.blocks.get(s.current));
        let lines = block.map(|block| block.start..block.end + 1);
        state.update(cx, |state, cx| {
            if let Some(lines) = lines {
                select_lines(state, lines, cx);
            }
            state.focus(window, cx);
        });
    }

    /// Le fichier peut être marqué résolu.
    fn can_resolve(&self, cx: &App) -> bool {
        self.shown.as_ref().is_some_and(|shown| {
            shown.blocks.is_empty()
                && (shown.missing || self.result(cx).is_some())
                && self.resolving.is_none()
                && self.is_conflicted(&shown.path, cx)
        })
    }

    /// Marque le fichier résolu, après l'avoir enregistré s'il le faut.
    pub fn mark_resolved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shown) = self.shown.as_ref().filter(|_| self.can_resolve(cx)) else {
            return;
        };
        let path = shown.path.clone();
        if self.editor.read(cx).is_dirty(Path::new(&path)) {
            self.resolving = Some(path.into());
            self.save(window, cx);
        } else {
            self.git
                .update(cx, |git, cx| git.mark_resolved(path, window, cx));
        }
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shown) = &self.shown else { return };
        let path = Path::new(&shown.path);
        self.editor
            .update(cx, |editor, cx| editor.save_path(path, window, cx));
    }

    /// Le fichier est du dossier affiché, sur lequel portent les commandes ; sinon, c'est dit.
    fn is_here(&self, path: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let git = self.git.read(cx);
        let repo = git.repo_of(Path::new(path)).map(|repo| repo.dir.as_str());
        let here = repo.is_some() && repo == git.dir();
        if !here {
            let note = Notification::warning(t("native.git.folderChanged"));
            window.push_notification(note, cx);
        }
        here
    }

    fn take_all(&mut self, side: Side, window: &mut Window, cx: &mut Context<Self>) {
        // Versions pas encore lues : on ne sait pas si ce côté supprime le fichier.
        if let Some(shown) = &self.shown
            && let Some(sides) = &shown.sides
            && self.is_here(&shown.path, window, cx)
        {
            // Un côté absent n'a pas de version du fichier : il le supprime.
            let deleted = match side {
                Side::Ours => sides.ours.is_none(),
                Side::Theirs => sides.theirs.is_none(),
            };
            ask_side(
                &self.git,
                &self.editor,
                &shown.path,
                side,
                deleted,
                window,
                cx,
            );
        }
    }

    // -----------------------------------------------------------------------
    // Défilement
    // -----------------------------------------------------------------------

    /// Montre le conflit courant dans les trois textes, une fois dessinés : avant, ils ne savent
    /// pas défiler.
    fn reveal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let result = self.result(cx);
        let Some(shown) = self.shown.as_mut().filter(|shown| shown.reveal) else {
            return;
        };
        let (Some(result), Some(sides)) = (result, &shown.sides) else {
            // La lecture en cours redessinera la page.
            return;
        };
        let painted = |state: &Entity<EditorState>| state.read(cx).visible_row_range().is_some();
        let both = [
            (&shown.ours, &sides.ours, RegionKind::Ours),
            (&shown.theirs, &sides.theirs, RegionKind::Theirs),
        ];
        let mut texts = both.iter().filter(|(_, text, _)| text.is_some());
        if !painted(&result) || !texts.all(|(side, ..)| painted(&side.state)) {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
            return;
        }
        let text = result.read(cx).value();
        let lines: Vec<&str> = text.split('\n').collect();
        let block = shown.blocks.get(shown.current);
        let mut targets = Vec::new();
        targets.extend(block.map(|block| (result.clone(), block.start as u32)));
        let mut marked = Vec::new();
        for (side, text, kind) in both {
            let Some(text) = text.as_ref().filter(|_| block.is_some()) else {
                marked.push(Vec::new());
                continue;
            };
            let text: Vec<&str> = text.split('\n').collect();
            let found = side_lines(&lines, &shown.blocks, shown.current, kind, &text);
            targets.push((side.state.clone(), found.start as u32));
            let color = region_color(kind, cx);
            let marks = found.map(|line| LineMark::new(line as u32).background(color));
            marked.push(marks.collect());
        }
        for (side, marks) in [&shown.ours, &shown.theirs].into_iter().zip(marked) {
            side.set_marks(Layer::Conflicts, marks, cx);
        }
        shown.reveal = false;
        let editor = self.editor.clone();
        cx.defer(move |cx| {
            editor.update(cx, |editor, cx| {
                for (state, line) in targets {
                    editor.show_line(&state, line, cx);
                }
            });
        });
    }
}

/// Nom que Git donne à la version entrante, après le marqueur de fin d'un conflit.
fn incoming(text: &str, blocks: &[ConflictBlock]) -> Option<String> {
    let line = text.split('\n').nth(blocks.first()?.end.checked_sub(1)?)?;
    let name = line.trim_start_matches('>').trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// Sélectionne des lignes (à partir de 1, fin exclue), ce qui les montre.
fn select_lines(state: &mut EditorState, lines: Range<usize>, cx: &mut Context<EditorState>) {
    let text = state.text();
    let offset = |line: usize| match line.saturating_sub(1) {
        row if row < text.lines_len() => text.line_start_offset(row),
        _ => text.len(),
    };
    let range = offset(lines.start)..offset(lines.end);
    state.set_selected_range(range, cx);
}

/// Lignes d'un côté (à partir de 1, fin exclue) qui répondent au conflit `index` de `text`. Les
/// conflits déjà réglés à la main ont pu décaler les lignes : on cherche le même texte au plus près
/// de l'endroit attendu.
fn side_lines(
    text: &[&str],
    blocks: &[ConflictBlock],
    index: usize,
    kind: RegionKind,
    side: &[&str],
) -> Range<usize> {
    let region = |block: &ConflictBlock| {
        let mut regions = block.regions().into_iter();
        let found = regions.find(|region| region.kind == kind);
        found.map_or(0..0, |region| region.lines)
    };
    let block = &blocks[index];
    let extra: usize = blocks[..index]
        .iter()
        .map(|block| block.end + 1 - block.start - region(block).len())
        .sum();
    let expected = block.start.saturating_sub(extra).max(1);
    let own = region(block);
    let line = |number: usize| text.get(number - 1).copied().unwrap_or_default();
    // Un côté vide se place après la ligne qui précède le conflit.
    let (wanted, before): (Vec<&str>, usize) = match own.is_empty() {
        true if block.start > 1 => (vec![line(block.start - 1)], 1),
        true => return expected..expected,
        false => (own.clone().map(line).collect(), 0),
    };
    let starts = 0..(side.len() + 1).saturating_sub(wanted.len());
    let start = starts
        .filter(|start| side[*start..].starts_with(&wanted))
        .min_by_key(|start| (start + 1 + before).abs_diff(expected))
        .map_or(expected, |start| start + 1 + before);
    start..start + own.len()
}

impl Focusable for ConflictsPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
