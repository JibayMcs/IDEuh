//! Historique, équivalent de `src/components/History.tsx` : journal paginé avec le graphe des
//! commits (`git_model::commit_graph`), commit actif avec ses fichiers et son diff, revert,
//! cherry-pick, branche ou tag depuis un commit, historique d'un fichier et annotations ([`blame`]).
//!
//! Le volet ([`refs`]) ne montre que les références : branches et étiquettes. Les commits sont dans
//! un onglet du centre ([`page`]), et nulle part ailleurs. [`HistoryView`] est l'état des deux.
//!
//! Lu seulement quand le volet ou l'onglet existe, et relu à chaque changement de l'état Git.

mod actions;
mod blame;
mod graph;
pub mod page;
mod refs;
mod render;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    KeyDownEvent, ScrollStrategy, SharedString, Subscription, Task, UniformListScrollHandle,
    WeakEntity, Window,
};
use gpui_component::dock::{BasePanel, Panel, PanelEvent};
use gpui_component::input::{InputEvent, InputState};
use ideuh_core::core::executor;
use ideuh_core::error::Result;
use ideuh_core::git::{
    ALL_BRANCHES, BranchInfo, CommitFile, CommitInfo, git_branches, git_commit_files, git_log,
};
use ideuh_core::git_model::commit_graph::{GraphRow, commit_graph, graph_width};
use ideuh_core::platform::Slash;

use super::GitProject;
use super::branches::BranchButton;
use super::diff::DiffPage;
use crate::editor::EditorView;
use crate::ui::graph::flatten;
use crate::ui::i18n::t;
use blame::BlameMargin;
use page::HistoryPage;
use refs::Ref;

/// Commits lus à la fois.
const PAGE: usize = 300;
/// Attente avant de lire un commit : parcourir la liste au clavier ne lit pas chacun d'eux.
const READ_DELAY: Duration = Duration::from_millis(80);

/// Ce que montre la liste ; un changement la fait relire.
#[derive(Debug, Clone, PartialEq)]
struct Source {
    dir: String,
    revision: u64,
    /// Branche, ou [`ALL_BRANCHES`] ; `None` : la courante.
    rev: Option<String>,
    /// Historique de ce fichier seulement.
    file: Option<String>,
}

/// Commit actif, dont le détail est affiché.
struct Details {
    id: String,
    /// Choisi par l'utilisateur ; sinon c'est le premier de la liste, et il la suit.
    chosen: bool,
    /// `None` tant qu'ils ne sont pas lus.
    files: Option<std::result::Result<Vec<CommitFile>, SharedString>>,
    /// Fichier montré, et son diff.
    file: usize,
    diff: Option<Entity<DiffPage>>,
    /// Lecture des fichiers ; un autre commit choisi l'abandonne.
    _reading: Option<Task<()>>,
}

/// Ce que l'on crée sur un commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum New {
    Branch,
    Tag,
}

struct Form {
    new: New,
    commit: String,
    short: String,
}

/// Ligne de la liste ; les commits sont donnés par leur indice.
#[derive(Debug, Clone, PartialEq)]
enum Row {
    Commit(usize),
    /// Lire les commits plus anciens.
    Older,
}

/// Commits retenus par le filtre : message, auteur, début du hash, branche ou tag.
fn matching(commits: &[CommitInfo], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    let contains = |text: &str| text.to_lowercase().contains(&query);
    let keep = |c: &CommitInfo| {
        contains(&c.summary)
            || contains(&c.author)
            || c.id.starts_with(&query)
            || c.refs.iter().any(|r| contains(r))
    };
    let all = commits.iter().enumerate();
    all.filter(|(_, c)| query.is_empty() || keep(c))
        .map(|(index, _)| index)
        .collect()
}

/// Message sans son titre.
fn body(message: &str) -> &str {
    message.split_once('\n').map_or("", |(_, rest)| rest.trim())
}

pub struct HistoryView {
    git: Entity<GitProject>,
    blame: Entity<BlameMargin>,
    /// Fichier affiché dans l'éditeur.
    edited: Option<PathBuf>,
    branch_button: Entity<BranchButton>,
    /// Le volet est affiché.
    active: bool,
    /// Onglet des commits, tant qu'il est ouvert.
    page: Option<WeakEntity<HistoryPage>>,
    rev: Option<String>,
    file: Option<String>,
    /// Ce que montre la dernière lecture lancée, et son numéro : une plus ancienne est ignorée.
    source: Option<Source>,
    ticket: u64,
    loading: bool,
    error: Option<SharedString>,
    branches: Vec<BranchInfo>,
    commits: Vec<CommitInfo>,
    /// Une ligne par commit lu.
    graph: Vec<GraphRow>,
    lanes: usize,
    /// Tout l'historique est lu.
    complete: bool,
    filter: Entity<InputState>,
    rows: Vec<Row>,
    details: Option<Details>,
    form: Option<Form>,
    name: Entity<InputState>,
    /// Liste des commits : son défilement, et le focus qui la fait parcourir au clavier.
    scroll: UniformListScrollHandle,
    list_focus: FocusHandle,
    files_scroll: UniformListScrollHandle,
    files_focus: FocusHandle,
    refs_scroll: UniformListScrollHandle,
    /// Référence atteinte au clavier ; `None` : celle dont les commits sont affichés.
    ref_cursor: Option<Ref>,
    /// Focus du volet, donc de la liste des références.
    focus: FocusHandle,
    _subscriptions: [Subscription; 5],
}

impl HistoryView {
    pub fn new(
        git: Entity<GitProject>,
        editor: Entity<EditorView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter =
            cx.new(|cx| InputState::new(window, cx).placeholder(t("history.filterPlaceholder")));
        let name = cx.new(|cx| InputState::new(window, cx));
        let blame = cx.new(|cx| BlameMargin::new(git.clone(), editor.clone(), window, cx));
        let subscriptions = [
            cx.observe(&git, |this, _, cx| {
                this.sync(cx);
                cx.notify();
            }),
            cx.observe(&editor, |this, editor, cx| {
                // Observé à chaque déplacement du curseur : seul le fichier compte.
                let edited = editor.read(cx).path();
                if this.edited.as_deref() != edited {
                    this.edited = edited.map(Path::to_path_buf);
                    cx.notify();
                }
            }),
            cx.observe(&blame, |_, _, cx| cx.notify()),
            cx.subscribe(&filter, |this, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.arrange(cx);
                }
            }),
            cx.subscribe_in(&name, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit(window, cx);
                }
            }),
        ];
        let edited = editor.read(cx).path().map(Path::to_path_buf);
        let branch_button = cx.new(|cx| BranchButton::new(git.clone(), cx));
        Self {
            git,
            blame,
            edited,
            branch_button,
            active: false,
            page: None,
            rev: None,
            file: None,
            source: None,
            ticket: 0,
            loading: false,
            error: None,
            branches: Vec::new(),
            commits: Vec::new(),
            graph: Vec::new(),
            lanes: 0,
            complete: false,
            filter,
            rows: Vec::new(),
            details: None,
            form: None,
            name,
            scroll: UniformListScrollHandle::new(),
            list_focus: cx.focus_handle().tab_stop(true),
            files_scroll: UniformListScrollHandle::new(),
            files_focus: cx.focus_handle().tab_stop(true),
            refs_scroll: UniformListScrollHandle::new(),
            ref_cursor: None,
            focus: cx.focus_handle().tab_stop(true),
            _subscriptions: subscriptions,
        }
    }

    // -----------------------------------------------------------------------
    // Lecture
    // -----------------------------------------------------------------------

    /// Le volet est affiché, ou l'onglet ouvert.
    fn is_watched(&self) -> bool {
        let page = self.page.as_ref();
        self.active || page.is_some_and(|page| page.upgrade().is_some())
    }

    /// Relit la liste si ce qu'elle doit montrer a changé, et seulement si on la regarde.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let git = self.git.read(cx);
        let watched = self.is_watched();
        let Some(dir) = git.dir().filter(|_| watched).map(String::from) else {
            return;
        };
        let (revision, is_repo) = (git.revision(), git.status().is_repo);
        if self.source.as_ref().is_some_and(|s| s.dir != dir) {
            // Autre dépôt : rien de ce qui est affiché ne vaut pour lui.
            self.rev = None;
            self.details = None;
            self.form = None;
            let inside = |file: &String| Path::new(file).starts_with(&dir);
            self.file = self.file.take().filter(inside);
            self.clear();
        }
        let wanted = Source {
            dir,
            revision,
            rev: self.rev.clone(),
            file: self.file.clone(),
        };
        if self.source.as_ref() == Some(&wanted) {
            return;
        }
        // Une autre branche ou un autre fichier : on repart de la première page.
        let same = |s: &Source| s.rev == wanted.rev && s.file == wanted.file;
        if !self.source.as_ref().is_some_and(same) {
            self.clear();
            self.details = None;
        }
        self.source = Some(wanted);
        if is_repo {
            self.load(false, cx);
        } else {
            self.ticket += 1;
            self.loading = false;
            self.clear();
        }
        self.arrange(cx);
    }

    fn clear(&mut self) {
        self.commits.clear();
        self.graph.clear();
        self.lanes = 0;
        self.complete = false;
        self.error = None;
    }

    /// Relit l'état Git, dont chaque lecture fait relire la liste.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.git.update(cx, |git, cx| git.refresh(cx));
    }

    /// Lit la suite de la liste (`more`), ou la relit en gardant au moins ce qui est affiché.
    fn load(&mut self, more: bool, cx: &mut Context<Self>) {
        let Some(source) = self.source.clone() else {
            return;
        };
        if more && self.loading {
            return;
        }
        self.ticket += 1;
        self.loading = true;
        let ticket = self.ticket;
        let (skip, limit) = if more {
            (self.commits.len(), PAGE)
        } else {
            (0, self.commits.len().max(PAGE))
        };
        let core = self.git.read(cx).core(cx);
        let reading = executor::spawn(async move {
            let Source { dir, rev, file, .. } = source;
            let branches = git_branches(&core, &dir).await?;
            // La branche affichée a pu être supprimée ou renommée : retour à la courante.
            let known =
                |rev: &String| rev == ALL_BRANCHES || branches.iter().any(|b| b.name == *rev);
            let rev = rev.filter(known);
            let commits = git_log(&core, &dir, skip, limit, file, rev.clone()).await?;
            Result::Ok((branches, rev, commits))
        });
        cx.spawn(async move |this, cx| {
            let result = flatten(reading.await);
            let _ = this.update(cx, |this, cx| {
                // Une lecture plus récente est partie.
                if this.ticket != ticket {
                    return;
                }
                this.loading = false;
                match result {
                    Ok((branches, rev, page)) => {
                        this.error = None;
                        this.branches = branches;
                        let same = rev == this.rev;
                        this.rev = rev;
                        if more && !same {
                            // Suite d'une autre branche que celle affichée.
                            return this.sync(cx);
                        }
                        if let Some(source) = &mut this.source {
                            source.rev = this.rev.clone();
                        }
                        this.complete = page.len() < limit;
                        if more {
                            this.commits.extend(page);
                        } else {
                            this.commits = page;
                        }
                        this.graph = commit_graph(&this.commits);
                        this.lanes = graph_width(&this.graph);
                    }
                    Err(error) => this.error = Some(error.into()),
                }
                this.arrange(cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// Le graphe n'a de sens que sur la liste entière.
    fn shows_graph(&self, cx: &App) -> bool {
        self.file.is_none() && self.filter.read(cx).value().trim().is_empty()
    }

    /// Recompose les lignes. Sans commit choisi, le premier est actif.
    fn arrange(&mut self, cx: &mut Context<Self>) {
        let query = self.filter.read(cx).value();
        let shown = matching(&self.commits, &query);
        let first = shown.first().map(|index| self.commits[*index].id.clone());
        self.rows = shown.into_iter().map(Row::Commit).collect();
        if !self.complete && !self.commits.is_empty() && query.trim().is_empty() {
            self.rows.push(Row::Older);
        }
        // Un commit choisi reste actif tant qu'il existe : une réécriture a pu l'emporter.
        let kept = |details: &Details| {
            details.id == *first.as_ref().unwrap_or(&details.id)
                || (details.chosen && self.commit(&details.id).is_some())
        };
        if let Some(first) = first.clone()
            && !self.details.as_ref().is_some_and(kept)
        {
            self.read_details(first, false, cx);
        }
        cx.notify();
    }

    /// Rend un commit actif : ses fichiers, et le diff du premier.
    fn choose(&mut self, id: &str, cx: &mut Context<Self>) {
        match &mut self.details {
            Some(details) if details.id == id => details.chosen = true,
            _ => self.read_details(id.to_string(), true, cx),
        }
        cx.notify();
    }

    fn read_details(&mut self, id: String, chosen: bool, cx: &mut Context<Self>) {
        let git = self.git.read(cx);
        let Some(dir) = git.dir().map(String::from) else {
            return;
        };
        let (core, commit) = (git.core(cx), id.clone());
        let reading = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(READ_DELAY).await;
            let reading =
                executor::spawn(async move { git_commit_files(&core, &dir, commit).await });
            let files = flatten(reading.await).map_err(SharedString::from);
            let _ = this.update(cx, |this, cx| {
                if let Some(details) = &mut this.details {
                    details.files = Some(files);
                    this.show_changed(this.wanted_file(), cx);
                }
            });
        });
        self.details = Some(Details {
            id,
            chosen,
            files: None,
            file: 0,
            diff: None,
            _reading: Some(reading),
        });
    }

    /// Ligne du commit actif, s'il est dans la liste.
    fn active_row(&self) -> Option<usize> {
        let id = &self.details.as_ref()?.id;
        let is_it = |row: &Row| matches!(row, Row::Commit(at) if self.commits[*at].id == *id);
        self.rows.iter().position(is_it)
    }

    /// Rend actif le commit atteint par une touche.
    fn commits_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let count = self.rows.iter().filter(|row| **row != Row::Older).count();
        let key = event.keystroke.key.as_str();
        let current = self.active_row();
        // Descendre depuis le dernier commit lu lit la suite.
        let below = matches!(key, "down" | "pagedown" | "end") && current == count.checked_sub(1);
        if below && self.rows.last() == Some(&Row::Older) {
            cx.stop_propagation();
            self.scroll.scroll_to_item(count, ScrollStrategy::Nearest);
            self.load(true, cx);
            return;
        }
        let Some(row) = reached(key, current, count) else {
            return;
        };
        cx.stop_propagation();
        self.choose_row(row, cx);
    }

    /// Montre le fichier du commit actif atteint par une touche ; Entrée ouvre son diff à part.
    fn files_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let details = self.details.as_ref();
        let Some((Some(Ok(files)), shown)) = details.map(|d| (d.files.as_ref(), d.file)) else {
            return;
        };
        if event.keystroke.key == "enter" {
            cx.stop_propagation();
            self.open_diff(cx);
        } else if let Some(at) = reached(&event.keystroke.key, Some(shown), files.len()) {
            cx.stop_propagation();
            if at != shown {
                self.show_changed(at, cx);
            }
        }
    }

    fn choose_row(&mut self, row: usize, cx: &mut Context<Self>) {
        if let Some(Row::Commit(at)) = self.rows.get(row) {
            let id = self.commits[*at].id.clone();
            self.choose(&id, cx);
            self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
    }

    /// Affiche une autre branche ([`ALL_BRANCHES`] : toutes ; `None` : la courante).
    fn show_branch(&mut self, rev: Option<String>, cx: &mut Context<Self>) {
        self.rev = rev;
        self.sync(cx);
        cx.notify();
    }

    /// Affiche l'historique d'un fichier du projet, dans le dépôt qui le contient ; `None` : retour
    /// à celui de la branche.
    pub fn show_file(&mut self, path: Option<&Path>, cx: &mut Context<Self>) {
        if let Some(path) = path {
            // Changement refusé pendant une opération.
            if !self.git.update(cx, |git, cx| git.show_repo_of(path, cx)) {
                return;
            }
        }
        self.file = path.map(|path| path.slash());
        self.sync(cx);
        cx.notify();
    }
}

/// Ligne atteinte par une touche, depuis la ligne `current` d'une liste de `count` lignes.
fn reached(key: &str, current: Option<usize>, count: usize) -> Option<usize> {
    const STEP: usize = 10;
    let last = count.checked_sub(1)?;
    match key {
        "down" => Some(current.map_or(0, |row| (row + 1).min(last))),
        "up" => Some(current.map_or(last, |row| row.saturating_sub(1))),
        "home" => Some(0),
        "end" => Some(last),
        "pagedown" => Some(current.map_or(0, |row| (row + STEP).min(last))),
        "pageup" => Some(current.map_or(0, |row| row.saturating_sub(STEP))),
        _ => None,
    }
}

impl EventEmitter<PanelEvent> for HistoryView {}

impl Focusable for HistoryView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl BasePanel for HistoryView {
    /// Nom enregistré dans une disposition : à ne plus changer.
    fn panel_name(&self) -> &'static str {
        "ideuh.history"
    }

    fn closable(&self, _: &App) -> bool {
        false
    }

    /// N'ouvre pas l'onglet des commits : le dock appelle aussi ceci quand la zone se rouvre ou que
    /// le projet s'ouvre. Voir [`HistoryView::show_commits`].
    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.active = active;
        self.sync(cx);
    }
}

impl Panel for HistoryView {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        t("native.git.history.references")
    }
}
