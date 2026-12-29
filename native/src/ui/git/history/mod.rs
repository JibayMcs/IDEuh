//! Historique, équivalent de `src/components/History.tsx` : journal paginé avec le graphe des
//! commits (`git_model::commit_graph`), détail d'un commit et de ses fichiers, revert, cherry-pick,
//! branche ou tag depuis un commit, historique d'un fichier et annotations ([`blame`]).
//!
//! Lu seulement quand le panneau est affiché, et relu à chaque changement de l'état Git.

mod actions;
mod blame;
mod commit_diff;
mod graph;
mod render;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};

use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    SharedString, Subscription, UniformListScrollHandle, Window,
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
use crate::editor::EditorView;
use crate::ui::graph::flatten;
use crate::ui::i18n::t;
use blame::BlameMargin;

/// Commits lus à la fois.
const PAGE: usize = 300;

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

/// Commit dont le détail est affiché.
struct Details {
    id: String,
    /// `None` tant qu'ils ne sont pas lus.
    files: Option<std::result::Result<Vec<CommitFile>, SharedString>>,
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
    /// Détail du commit ouvert : hash, auteur et date.
    Meta(usize),
    /// Une ligne de la suite de son message.
    Body(usize, SharedString),
    /// Un de ses fichiers.
    File(usize, usize),
    /// Texte à la place des fichiers.
    Note(usize, SharedString),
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
    /// Le panneau est affiché.
    active: bool,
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
    scroll: UniformListScrollHandle,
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
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    // -----------------------------------------------------------------------
    // Lecture
    // -----------------------------------------------------------------------

    /// Relit la liste si ce qu'elle doit montrer a changé, et seulement si elle est affichée.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let git = self.git.read(cx);
        let Some(dir) = git.dir().filter(|_| self.active).map(String::from) else {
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

    /// Recompose les lignes : commits retenus, détail de celui qui est ouvert.
    fn arrange(&mut self, cx: &mut Context<Self>) {
        let query = self.filter.read(cx).value();
        let mut rows = Vec::new();
        for index in matching(&self.commits, &query) {
            rows.push(Row::Commit(index));
            let commit = &self.commits[index];
            let Some(details) = self.details.as_ref().filter(|d| d.id == commit.id) else {
                continue;
            };
            rows.push(Row::Meta(index));
            let lines = body(&commit.message).lines();
            rows.extend(lines.map(|line| Row::Body(index, line.to_string().into())));
            match &details.files {
                None => rows.push(Row::Note(index, t("history.loading"))),
                Some(Err(error)) => rows.push(Row::Note(index, error.clone())),
                Some(Ok(files)) if files.is_empty() => {
                    rows.push(Row::Note(index, t("history.noFiles")));
                }
                Some(Ok(files)) => {
                    rows.extend((0..files.len()).map(|file| Row::File(index, file)));
                }
            }
        }
        if !self.complete && !self.commits.is_empty() && query.trim().is_empty() {
            rows.push(Row::Older);
        }
        self.rows = rows;
        cx.notify();
    }

    /// Ouvre ou referme le détail d'un commit.
    fn toggle(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.details.take().is_some_and(|d| d.id == id) {
            return self.arrange(cx);
        }
        self.details = Some(Details {
            id: id.to_string(),
            files: None,
        });
        self.arrange(cx);
        let git = self.git.read(cx);
        let Some(dir) = git.dir().map(String::from) else {
            return;
        };
        let (core, id) = (git.core(cx), id.to_string());
        let commit = id.clone();
        let reading = executor::spawn(async move { git_commit_files(&core, &dir, commit).await });
        cx.spawn(async move |this, cx| {
            let files = flatten(reading.await).map_err(SharedString::from);
            let _ = this.update(cx, |this, cx| {
                if let Some(details) = this.details.as_mut().filter(|d| d.id == id) {
                    details.files = Some(files);
                    this.arrange(cx);
                }
            });
        })
        .detach();
    }

    /// Affiche une autre branche ([`ALL_BRANCHES`] : toutes ; `None` : la courante).
    fn show_branch(&mut self, rev: Option<String>, cx: &mut Context<Self>) {
        self.rev = rev;
        self.sync(cx);
    }

    /// Affiche l'historique d'un fichier du projet, dans le dépôt qui le contient ; `None` : retour
    /// à celui de la branche.
    pub fn show_file(&mut self, path: Option<&Path>, cx: &mut Context<Self>) {
        if let Some(path) = path {
            let repo = self.git.read(cx).repo_of(path).map(|repo| repo.id.clone());
            let Some(repo) = repo else {
                return;
            };
            self.git.update(cx, |git, cx| git.select(&repo, cx));
            // Changement refusé pendant une opération.
            if self.git.read(cx).active() != Some(&repo) {
                return;
            }
        }
        self.file = path.map(|path| path.slash());
        self.sync(cx);
        cx.notify();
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

    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.active = active;
        self.sync(cx);
    }
}

impl Panel for HistoryView {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        t("common.views.history")
    }
}
