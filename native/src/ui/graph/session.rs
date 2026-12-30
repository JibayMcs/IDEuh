//! Onglets du centre retrouvés à la réouverture du projet : graphes, diffs, conflits et historique,
//! dans la session qu'écrivait aussi la version Tauri (`ideuh_core::local_store`). Les pages web n'ont pas
//! d'onglet ici : elles restent dans la session, comme tout ce qui n'est pas reconnu.
//!
//! Rouvrir un graphe ne fait que le lire : aucun agent ne repart.

use std::path::Path;

use gpui::{App, Context, Entity, WeakEntity, Window};
use ideuh_core::conversations;
use ideuh_core::core::{Core, executor};
use ideuh_core::error::{Error, Result};
use ideuh_core::git::{self, ChangeKind};
use ideuh_core::local_store::{self, CenterTabs as Saved, SessionTab};
use ideuh_core::orchestrator::store::graph_list;
use ideuh_core::platform::Slash;
use ideuh_core::{repos, tasks};

use super::pages::Page;
use super::tabs::{CenterTabs, Reopened};
use crate::app::Status;
use crate::app::saver::Saver;
use crate::ui::git::changes::ChangesView;
use crate::ui::git::conflicts::{self, ConflictsPage};
use crate::ui::git::diff::{self, DiffPage, Rev, Source};
use crate::ui::git::history::{HistoryView, page as history_page};

/// Ce que montrait un onglet, vérifié : son sujet existe encore.
enum Subject {
    Graph(i64),
    Diff(Source),
    Conflict(String),
    History,
}

#[derive(Default)]
pub(super) struct Session {
    reading: bool,
    /// Derniers onglets enregistrés ; `None` tant que ceux d'avant ne sont pas lus.
    saved: Option<Saved>,
    saver: Option<Saver<Saved>>,
}

/// Dossiers où un fichier du projet peut être suivi : dépôts, et worktrees des tâches.
struct Places {
    dirs: Vec<String>,
    tasks: Vec<(String, String)>,
}

impl Places {
    /// Dossier le plus profond qui contient ce fichier.
    fn holding(&self, path: &str) -> Option<String> {
        let holds = |dir: &&String| Path::new(path).starts_with(dir);
        self.dirs
            .iter()
            .filter(holds)
            .max_by_key(|dir| dir.len())
            .cloned()
    }

    fn worktree(&self, task: &str) -> Option<String> {
        let found = self.tasks.iter().find(|(id, _)| id == task);
        found.map(|(_, worktree)| worktree.clone())
    }
}

/// Onglets de la dernière session dont le sujet existe encore, et le rang de celui affiché.
async fn read(core: Core, root: String) -> Result<(Vec<Subject>, Option<usize>)> {
    let (reader, asked) = (core.clone(), root.clone());
    let saved = blocking(move || local_store::center_tabs(&reader, &asked)).await??;
    let has = |kind: &str| saved.tabs.iter().any(|tab| tab.kind == kind);
    if saved.tabs.is_empty() {
        return Ok((Vec::new(), None));
    }
    let graphs: Vec<i64> = match has("graph") {
        true => graph_list(&core, &root)
            .await?
            .iter()
            .map(|g| g.id)
            .collect(),
        false => Vec::new(),
    };
    let conversations: Vec<String> = match has("review") {
        true => {
            let list = conversations::conversations(&core, &root).await?;
            list.into_iter().map(|c| c.id).collect()
        }
        false => Vec::new(),
    };
    let tasks = tasks::task_list(&core, &root).await?;
    let tasks: Vec<_> = tasks.into_iter().map(|t| (t.id, t.worktree)).collect();
    blocking(move || {
        let found = repos::discover(Path::new(&root)).into_iter();
        let trees = tasks.iter().map(|(_, worktree)| worktree.clone());
        let places = Places {
            dirs: found.map(|repo| repo.dir).chain(trees).collect(),
            tasks,
        };
        let mut subjects = Vec::new();
        let mut shown = None;
        for tab in saved.tabs {
            let active = saved.active.as_ref() == Some(&tab.id);
            let subject = subject(tab, &root, &graphs, &conversations, &places);
            if active && subject.is_some() {
                shown = Some(subjects.len());
            }
            subjects.extend(subject);
        }
        (subjects, shown)
    })
    .await
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    let work = executor::spawn_blocking(work).await;
    work.map_err(|e| Error::msg(e.to_string()))
}

fn subject(
    tab: SessionTab,
    root: &str,
    graphs: &[i64],
    conversations: &[String],
    places: &Places,
) -> Option<Subject> {
    let SessionTab {
        kind,
        path,
        conv,
        rev,
        task,
        wt,
        old_path,
        ..
    } = tab;
    Some(match kind.as_str() {
        "graph" => Subject::Graph(path.parse().ok().filter(|id| graphs.contains(id))?),
        "history" => Subject::History,
        "diff" => Subject::Diff(Source::working(places.holding(&path)?, path, old_path)),
        "commit" => {
            let rev = rev.filter(|rev| !rev.is_empty())?;
            let short: String = rev.chars().take(7).collect();
            let dir = places.holding(&path)?;
            Subject::Diff(Source::commit(dir, &rev, &short, path, old_path))
        }
        "review" => {
            let conv = conv.filter(|conv| conversations.contains(conv))?;
            let dir = places.holding(&path).unwrap_or_else(|| root.to_string());
            Subject::Diff(Source::conversation(dir, root.to_string(), conv, path))
        }
        // Par la tâche, ou par le worktree d'une exécution de graphe.
        "task" => {
            let base = rev.filter(|rev| !rev.is_empty())?;
            let tree = wt.or_else(|| places.worktree(&task?))?;
            if !Path::new(&tree).is_dir() {
                return None;
            }
            Subject::Diff(Source::task(tree, &base, path, old_path))
        }
        // Résolu depuis : plus rien à y faire.
        "merge" => {
            let status = git::status(Path::new(&places.holding(&path)?)).ok()?;
            let mut changes = status.changes.iter();
            changes.find(|c| c.path == path && c.kind == ChangeKind::Conflicted)?;
            Subject::Conflict(path)
        }
        _ => return None,
    })
}

/// Onglet à enregistrer pour un graphe.
fn graph_tab(id: i64) -> SessionTab {
    SessionTab {
        id: format!("graph:{id}"),
        kind: "graph".into(),
        path: id.to_string(),
        ..SessionTab::default()
    }
}

/// Onglet à enregistrer pour une page, au format de la version Tauri ; `None` : elle ne revient pas
/// à la réouverture.
fn page_tab(page: &Page, cx: &App) -> Option<SessionTab> {
    if page.key == history_page::KEY {
        return Some(SessionTab {
            id: "history".into(),
            kind: "history".into(),
            ..SessionTab::default()
        });
    }
    if let Ok(conflicts) = page.view.clone().downcast::<ConflictsPage>() {
        let path = conflicts.read(cx).path()?.to_string();
        return Some(SessionTab {
            id: format!("merge:{path}"),
            kind: "merge".into(),
            path,
            ..SessionTab::default()
        });
    }
    let page = page.view.clone().downcast::<DiffPage>().ok()?;
    diff_tab(page.read(cx).source())
}

fn diff_tab(source: &Source) -> Option<SessionTab> {
    let path = source.path.clone();
    let tab = |kind: &str, id: String| SessionTab {
        id,
        kind: kind.into(),
        path: path.clone(),
        old_path: source.old_path.clone(),
        ..SessionTab::default()
    };
    Some(match (&source.from, &source.to) {
        (Rev::Head, Rev::Disk) => tab("diff", format!("diff:{path}")),
        (Rev::Conversation { id, .. }, Rev::Disk) => SessionTab {
            conv: Some(id.clone()),
            ..tab("review", format!("review:{id}:{path}"))
        },
        (Rev::Commit { id, .. }, Rev::Disk) => SessionTab {
            rev: Some(id.clone()),
            wt: Some(source.dir.clone()),
            ..tab("task", format!("task:{path}"))
        },
        (_, Rev::Commit { id, .. }) => SessionTab {
            rev: Some(id.clone()),
            ..tab("commit", format!("commit:{id}:{path}"))
        },
        _ => return None,
    })
}

impl CenterTabs {
    /// Rouvre les onglets de la dernière session une fois le projet prêt, puis enregistre leurs
    /// changements. `changes` et `history` : les panneaux dont viennent les pages.
    pub fn follow_session(
        &mut self,
        changes: &Entity<ChangesView>,
        history: &Entity<HistoryView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (changes, history) = (changes.downgrade(), history.downgrade());
        let workspace = self.workspace().clone();
        self.restore(&changes, &history, window, cx);
        cx.observe_in(&workspace, window, move |this, _, window, cx| {
            this.restore(&changes, &history, window, cx);
        })
        .detach();
        cx.observe_self(Self::save_session).detach();
    }

    fn restore(
        &mut self,
        changes: &WeakEntity<ChangesView>,
        history: &WeakEntity<HistoryView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let workspace = self.workspace().read(cx);
        if self.session.reading || *workspace.status() != Status::Ready {
            return;
        }
        let Some(root) = workspace.root().map(Slash::slash) else {
            return;
        };
        self.session.reading = true;
        let core = workspace.core().clone();
        let (keeper, project) = (core.clone(), root.clone());
        let reading = executor::spawn(read(core, root));
        let (changes, history) = (changes.clone(), history.clone());
        cx.spawn_in(window, async move |this, cx| {
            let (subjects, active) = match reading.await {
                Ok(Ok(found)) => found,
                // Rien n'est alors enregistré : les onglets d'avant restent dans la session.
                Ok(Err(e)) => return eprintln!("[ideuh] onglets du centre non retrouvés : {e}"),
                Err(_) => return,
            };
            let _ = this.update_in(cx, |this, window, cx| {
                let (Some(changes), Some(history)) = (changes.upgrade(), history.upgrade()) else {
                    return;
                };
                let early = this.has_tabs();
                for (index, subject) in subjects.into_iter().enumerate() {
                    let tab = this.tab_for(subject, &changes, &history, cx);
                    this.reopen(tab, active == Some(index), window, cx);
                }
                this.session.saver = Some(Saver::new("onglets du centre", move |tabs: Saved| {
                    local_store::save_center_tabs(&keeper, &project, &tabs)
                }));
                // Un onglet ouvert entre-temps est à enregistrer.
                this.session.saved = Some(match early {
                    true => Saved::default(),
                    false => this.session_tabs(cx),
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn tab_for(
        &self,
        subject: Subject,
        changes: &Entity<ChangesView>,
        history: &Entity<HistoryView>,
        cx: &App,
    ) -> Reopened {
        let git = changes.read(cx).git();
        Reopened::Page(match subject {
            Subject::Graph(id) => return Reopened::Graph(id),
            Subject::Diff(source) => {
                let panel = (source.from == Rev::Head).then(|| changes.downgrade());
                diff::page(git, panel, source)
            }
            Subject::Conflict(path) => conflicts::page(git, self.editor(), Some(path)),
            Subject::History => history_page::tab(history.clone()),
        })
    }

    fn session_tabs(&self, cx: &App) -> Saved {
        let (graphs, pages, shown) = self.opened();
        let graphs = graphs.into_iter().map(|g| Some(graph_tab(g.read(cx).id())));
        let all = graphs.chain(pages.iter().map(|page| page_tab(page, cx)));
        let mut tabs = Vec::new();
        let mut active = None;
        for (index, tab) in all.enumerate() {
            if shown == Some(index) {
                active = tab.as_ref().map(|tab: &SessionTab| tab.id.clone());
            }
            tabs.extend(tab);
        }
        Saved { tabs, active }
    }

    fn save_session(&mut self, cx: &mut Context<Self>) {
        if self.session.saved.is_none() {
            return;
        }
        let tabs = self.session_tabs(cx);
        if let (Some(saved), Some(saver)) = (&mut self.session.saved, &self.session.saver)
            && *saved != tabs
        {
            saved.clone_from(&tabs);
            saver.save(tabs);
        }
    }
}
