//! État de l'accueil : les projets récents, leur poids sur le disque et leur nettoyage.
//!
//! Tout passe par l'API `disk` du cœur, celle de l'outil MCP `disk_usage`. Les mesures tournent en
//! arrière-plan : la liste s'affiche tout de suite, puis chaque projet reçoit son poids quand son
//! calcul s'achève.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui::{Context, EventEmitter, SharedString, Task};
use ideuh_core::core::{Core, ProjectEvent, executor};
use ideuh_core::disk::{self, DiskOverview, ProjectDisk, Recoverable};
use ideuh_core::error::Error;
use ideuh_core::{project, tabs};

/// Intervalle entre deux lectures tant qu'une mesure est en cours.
pub const POLL: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Sort {
    /// Dernier usage, le plus récent d'abord.
    #[default]
    Date,
    /// Poids, le plus lourd d'abord.
    Weight,
}

/// Un projet récent et ce qu'on sait de son poids.
#[derive(Debug, Clone)]
pub struct RecentProject {
    pub root: String,
    pub name: String,
    /// `None` tant que la première mesure n'est pas finie.
    pub report: Option<Arc<ProjectDisk>>,
    pub computing: bool,
}

impl RecentProject {
    pub fn total(&self) -> Option<u64> {
        self.report.as_ref().map(|report| report.total)
    }

    fn last_used(&self) -> Option<i64> {
        self.report.as_ref().and_then(|report| report.last_used)
    }
}

/// Catégorie du graphique, dans l'ordre des segments d'une barre.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    Project,
    Ideuh,
    Worktrees,
    Target,
    NodeModules,
    Vendor,
}

impl Category {
    pub const ALL: [Self; 6] = [
        Self::Project,
        Self::Ideuh,
        Self::Worktrees,
        Self::Target,
        Self::NodeModules,
        Self::Vendor,
    ];

    pub fn bytes(self, report: &ProjectDisk) -> u64 {
        let c = &report.categories;
        match self {
            Self::Project => c.project,
            Self::Ideuh => c.ideuh,
            Self::Worktrees => c.worktrees,
            Self::Target => c.target,
            Self::NodeModules => c.node_modules,
            Self::Vendor => c.vendor,
        }
    }
}

/// Les projets récents (ordre du cœur, le dernier ouvert d'abord) avec leur mesure. Un dossier
/// disparu, que [`disk::overview`] écarte, n'est pas listé.
fn merge(recents: Vec<String>, overview: DiskOverview) -> Vec<RecentProject> {
    recents
        .into_iter()
        .filter_map(|root| {
            let entry = overview.projects.iter().find(|p| p.root == root)?;
            Some(RecentProject {
                name: entry.name.clone(),
                report: entry.report.clone(),
                computing: entry.computing,
                root,
            })
        })
        .collect()
}

/// Ordre d'affichage. Le tri est stable : à égalité, et tant que rien n'est mesuré, l'ordre des
/// récents reste.
fn sort(projects: &mut [&RecentProject], by: Sort) {
    match by {
        Sort::Date => projects.sort_by_key(|p| std::cmp::Reverse(p.last_used())),
        Sort::Weight => projects.sort_by_key(|p| std::cmp::Reverse(p.total())),
    }
}

/// Ce qu'un nettoyage confirmé supprimera : exactement cette liste, et seulement ce qui est
/// encore récupérable au moment de le faire.
#[derive(Debug, Clone)]
pub struct CleanupPlan {
    pub root: String,
    pub name: String,
    pub bytes: u64,
    pub items: Vec<Recoverable>,
}

pub enum HomeEvent {
    /// Liste prête : à montrer à l'utilisateur pour confirmation.
    Planned(Arc<CleanupPlan>),
    NothingToClean(String),
    Cleaned {
        name: String,
        freed: u64,
        /// Éléments confirmés mais gardés, avec la raison.
        kept: Vec<String>,
    },
    Failed(SharedString),
}

pub struct Home {
    core: Core,
    /// Dans l'ordre des projets récents.
    projects: Vec<RecentProject>,
    sort: Sort,
    /// Projets dont le nettoyage est préparé ou en cours.
    busy: HashSet<String>,
    reading: Task<()>,
}

impl EventEmitter<HomeEvent> for Home {}

impl Home {
    pub fn new(core: Core) -> Self {
        Self {
            core,
            projects: Vec::new(),
            sort: Sort::default(),
            busy: HashSet::new(),
            reading: Task::ready(()),
        }
    }

    pub fn sort(&self) -> Sort {
        self.sort
    }

    pub fn set_sort(&mut self, sort: Sort, cx: &mut Context<Self>) {
        self.sort = sort;
        cx.notify();
    }

    /// Projets dans l'ordre d'affichage.
    pub fn projects(&self) -> Vec<&RecentProject> {
        let mut projects: Vec<&RecentProject> = self.projects.iter().collect();
        sort(&mut projects, self.sort);
        projects
    }

    pub fn measuring(&self) -> bool {
        self.projects.iter().any(|p| p.computing)
    }

    pub fn is_busy(&self, root: &str) -> bool {
        self.busy.contains(root)
    }

    /// Relit les récents et leur poids, puis suit les mesures en cours. Avec `refresh`, tout est
    /// mesuré à nouveau. Une lecture encore en cours est abandonnée.
    pub fn reload(&mut self, refresh: bool, cx: &mut Context<Self>) {
        let core = self.core.clone();
        self.reading = cx.spawn(async move |this, cx| {
            let mut refresh = refresh;
            loop {
                let (core, again) = (core.clone(), std::mem::take(&mut refresh));
                let read = executor::spawn_blocking(move || {
                    merge(project::recents(&core), disk::overview(&core, again))
                });
                let Ok(projects) = read.await else { return };
                let pending = this.update(cx, |this, cx| {
                    this.projects = projects;
                    cx.notify();
                    this.measuring()
                });
                if !matches!(pending, Ok(true)) {
                    return;
                }
                cx.background_executor().timer(POLL).await;
            }
        });
    }

    /// Mesure à nouveau le projet et annonce ce qu'un nettoyage supprimerait.
    pub fn plan_cleanup(&mut self, root: String, cx: &mut Context<Self>) {
        if !self.busy.insert(root.clone()) {
            return;
        }
        cx.notify();
        let path = PathBuf::from(&root);
        let measuring = executor::spawn_blocking(move || disk::measure(&path, true));
        cx.spawn(async move |this, cx| {
            let report = measuring.await;
            let _ = this.update(cx, |this, cx| {
                this.busy.remove(&root);
                cx.emit(match report {
                    Ok(report) => planned(&report),
                    Err(e) => HomeEvent::Failed(e.to_string().into()),
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// Nettoyage confirmé par l'utilisateur.
    pub fn cleanup(&mut self, plan: Arc<CleanupPlan>, cx: &mut Context<Self>) {
        if !self.busy.insert(plan.root.clone()) {
            return;
        }
        cx.notify();
        let core = self.core.clone();
        let approved: Vec<String> = plan.items.iter().map(|item| item.path.clone()).collect();
        let root = PathBuf::from(&plan.root);
        let cleaning = executor::spawn_blocking(move || {
            let done = disk::cleanup(&root, &approved)?;
            // Les tâches et runs supprimés disparaissent des vues du projet, s'il est ouvert.
            tabs::emit_project(&core, &root, ProjectEvent::TasksQueue);
            Ok::<_, Error>(done)
        });
        cx.spawn(async move |this, cx| {
            let done = cleaning.await;
            let _ = this.update(cx, |this, cx| {
                this.busy.remove(&plan.root);
                cx.emit(match done {
                    Ok(Ok(done)) => HomeEvent::Cleaned {
                        name: plan.name.clone(),
                        freed: done.freed,
                        kept: done.kept,
                    },
                    Ok(Err(e)) => HomeEvent::Failed(e.to_string().into()),
                    Err(e) => HomeEvent::Failed(e.to_string().into()),
                });
                this.reload(false, cx);
            });
        })
        .detach();
    }
}

fn planned(report: &ProjectDisk) -> HomeEvent {
    if let Some(warning) = &report.warning {
        return HomeEvent::Failed(warning.clone().into());
    }
    if report.recoverable.is_empty() {
        return HomeEvent::NothingToClean(report.name.clone());
    }
    HomeEvent::Planned(Arc::new(CleanupPlan {
        root: report.root.clone(),
        name: report.name.clone(),
        bytes: report.recoverable_bytes,
        items: report.recoverable.clone(),
    }))
}
