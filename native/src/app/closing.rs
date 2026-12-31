//! Fermeture protégée : tant qu'un graphe, une vérification, une intégration, une fusion ou une
//! planification tourne, ni la fenêtre ni l'onglet du projet ne se ferment sans un choix explicite.
//!
//! [`AppState::request_close`] est le seul chemin vers la fermeture ; la boîte (`ui/close/`)
//! affiche [`Closing`] et renvoie le choix de l'utilisateur.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{App, Context, SharedString};
use ideuh_core::core::{Confirm, Core, WorkspaceId, executor};
use ideuh_core::orchestrator::activity::{self, ProjectActivity};
use ideuh_core::platform::Slash;
use ideuh_core::tabs;

use super::state::AppState;
use crate::ui::i18n::t;

/// Délai entre deux vérifications que les pauses sont effectives.
pub const POLL: Duration = Duration::from_millis(500);

/// Ce qu'on veut fermer.
#[derive(Debug, Clone, PartialEq)]
pub enum CloseTarget {
    /// La fenêtre, donc l'application.
    Application,
    /// L'application, relancée ensuite dans la version installée (voir [`super::updates`]).
    Restart,
    /// Un onglet de projet.
    Tab(WorkspaceId),
}

impl CloseTarget {
    /// Toute l'application se ferme, et non un onglet.
    pub fn is_application(&self) -> bool {
        matches!(self, Self::Application | Self::Restart)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ClosePhase {
    /// Les trois choix : aller à l'onglet, mettre en pause, forcer.
    Choosing,
    /// Forcer demande une seconde confirmation.
    ConfirmingForce,
    /// Pauses demandées : la fermeture attend qu'elles soient effectives.
    Pausing,
}

/// Une fermeture refusée.
#[derive(Debug, Clone)]
pub struct Closing {
    pub target: CloseTarget,
    /// Projets où quelque chose tourne.
    pub projects: Vec<ProjectActivity>,
    /// Ce qui s'arrêtera avec la fermeture : terminaux (onglet et redémarrage) et débogages.
    pub terminals: Vec<String>,
    pub phase: ClosePhase,
    /// Échec de la dernière mise en pause.
    pub error: Option<SharedString>,
}

/// La décision : fermeture refusée dès qu'un projet visé travaille.
pub fn decide(
    target: CloseTarget,
    projects: Vec<ProjectActivity>,
    terminals: Vec<String>,
) -> Option<Closing> {
    let projects: Vec<_> = projects.into_iter().filter(|p| !p.is_idle()).collect();
    (!projects.is_empty()).then_some(Closing {
        target,
        projects,
        terminals,
        phase: ClosePhase::Choosing,
        error: None,
    })
}

/// Les projets visés par la fermeture où quelque chose tourne.
fn busy_projects(core: &Core, target: &CloseTarget) -> Vec<ProjectActivity> {
    match target {
        CloseTarget::Application | CloseTarget::Restart => activity::running(core),
        CloseTarget::Tab(id) => tabs::root_of(core, id)
            .map(|root| activity::of_project(&root))
            .filter(|project| !project.is_idle())
            .into_iter()
            .collect(),
    }
}

enum Verdict {
    Refused(Closing),
    Allowed,
    /// L'utilisateur a renoncé (fichiers non enregistrés, terminaux d'un onglet).
    Abandoned,
}

/// Interroge le cœur. Bloquant : des fichiers non enregistrés, puis un onglet sans graphe mais aux
/// terminaux occupés, demandent confirmation ici.
fn examine(core: &Core, target: &CloseTarget, unsaved: &[PathBuf]) -> Verdict {
    // D'abord : une fois un graphe en cours signalé, forcer ou mettre en pause ferme sans repasser
    // par ici.
    if !unsaved.is_empty() {
        let files: Vec<String> = unsaved.iter().map(|path| path.slash()).collect();
        let agreed = core.host.confirm(Confirm {
            title: t("editor.unsaved.title").into(),
            message: format!(
                "{}\n\n{}",
                t("native.editor.unsavedFiles"),
                files.join("\n")
            ),
            accept: t("editor.unsaved.ok").into(),
            cancel: t("common.actions.cancel").into(),
        });
        if !agreed {
            return Verdict::Abandoned;
        }
    }
    let busy_in = |id: &WorkspaceId| {
        let names = core.pty.busy(id).into_iter();
        names.map(|name| core.assistants.session_label(&name).unwrap_or(name))
    };
    let mut terminals: Vec<String> = match target {
        CloseTarget::Application => Vec::new(),
        // Quitter est un geste de l'utilisateur ; un redémarrage dit ce qu'il va couper.
        CloseTarget::Restart => {
            let tabs = tabs::loaded_labels(core);
            tabs.iter().flat_map(busy_in).collect()
        }
        CloseTarget::Tab(id) => busy_in(id).collect(),
    };
    // Une session de débogage s'arrête aussi en quittant : toujours citée.
    let owner = match target {
        CloseTarget::Tab(id) => Some(id),
        _ => None,
    };
    terminals.extend(core.projects.pending_before_close(owner));
    let projects = busy_projects(core, target);
    if let Some(closing) = decide(target.clone(), projects, terminals.clone()) {
        return Verdict::Refused(closing);
    }
    let (title, accept) = match target {
        CloseTarget::Restart => (t("native.update.restartBusy"), t("native.update.restart")),
        CloseTarget::Application => (t("native.close.quit_busy"), t("native.close.quit")),
        _ => (t("native.tab.close_busy"), t("native.tab.close")),
    };
    let agreed = terminals.is_empty()
        || core.host.confirm(Confirm {
            title: title.into(),
            message: terminals.join("\n"),
            accept: accept.into(),
            cancel: t("common.actions.cancel").into(),
        });
    if agreed {
        Verdict::Allowed
    } else {
        Verdict::Abandoned
    }
}

impl AppState {
    /// La fermeture refusée à afficher.
    pub fn closing(&self) -> Option<&Closing> {
        self.closing.as_ref()
    }

    /// Demande à fermer la fenêtre ou un onglet : fait, ou refusé avec [`Closing`].
    pub fn request_close(&mut self, target: CloseTarget, cx: &mut Context<Self>) {
        // La même demande, redite pendant l'attente des pauses, ne l'interrompt pas.
        let pausing = |c: &Closing| c.phase == ClosePhase::Pausing && c.target == target;
        if self.closing.as_ref().is_some_and(pausing) {
            return;
        }
        self.close_ticket += 1;
        let ticket = self.close_ticket;
        let asked = target.clone();
        let unsaved = self.unsaved(&target, cx);
        self.background(cx, move |core| Ok(examine(core, &asked, &unsaved)))
            .on_done(cx, move |this, verdict, cx| {
                if this.close_ticket != ticket {
                    return;
                }
                match verdict {
                    Verdict::Refused(closing) => {
                        this.closing = Some(closing);
                        cx.notify();
                    }
                    Verdict::Allowed => this.close_now(target, cx),
                    Verdict::Abandoned => this.cancel_close(cx),
                }
            });
    }

    /// Fichiers non enregistrés que la fermeture perdrait.
    pub fn unsaved(&self, target: &CloseTarget, cx: &App) -> Vec<PathBuf> {
        let concerned = self.workspaces().map(|workspace| workspace.read(cx));
        let concerned = concerned.filter(|workspace| match target {
            CloseTarget::Application | CloseTarget::Restart => true,
            CloseTarget::Tab(id) => workspace.id() == id,
        });
        let mut files: Vec<PathBuf> = concerned
            .flat_map(|w| {
                let draft = w.draft().map(Path::to_path_buf);
                w.unsaved().iter().cloned().chain(draft)
            })
            .collect();
        files.sort();
        files
    }

    /// Ferme un onglet, sauf si son projet travaille.
    pub fn close_tab(&mut self, id: WorkspaceId, cx: &mut Context<Self>) {
        self.request_close(CloseTarget::Tab(id), cx);
    }

    /// Renonce à fermer. Les pauses déjà demandées restent.
    pub fn cancel_close(&mut self, cx: &mut Context<Self>) {
        self.close_ticket += 1;
        if self.closing.take().is_some() {
            cx.notify();
        }
    }

    /// Renonce à fermer et montre le projet `root`, dans un onglet rouvert au besoin.
    pub fn go_to_busy(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        self.cancel_close(cx);
        let tab = self
            .tabs()
            .tabs
            .iter()
            .find(|t| t.root.as_ref().is_some_and(|r| root == Path::new(r)))
            .map(|t| t.label.clone());
        match tab {
            Some(id) => self.activate(id, cx),
            None => self.open_folder(root, cx),
        }
    }

    /// Premier temps de la fermeture forcée, ou retour aux choix.
    pub fn ask_force(&mut self, asking: bool, cx: &mut Context<Self>) {
        let Some(closing) = &mut self.closing else {
            return;
        };
        closing.phase = if asking {
            ClosePhase::ConfirmingForce
        } else {
            ClosePhase::Choosing
        };
        // Une attente de pause en cours s'arrête.
        self.close_ticket += 1;
        cx.notify();
    }

    /// Ferme malgré tout, une fois confirmé.
    pub fn force_close(&mut self, cx: &mut Context<Self>) {
        let confirmed = self
            .closing
            .as_ref()
            .filter(|c| c.phase == ClosePhase::ConfirmingForce)
            .map(|c| c.target.clone());
        if let Some(target) = confirmed {
            self.close_now(target, cx);
        }
    }

    /// Met les graphes concernés en pause, puis ferme quand plus rien ne tourne.
    pub fn pause_and_close(&mut self, cx: &mut Context<Self>) {
        let Some(closing) = &mut self.closing else {
            return;
        };
        if closing.phase != ClosePhase::Choosing {
            return;
        }
        closing.phase = ClosePhase::Pausing;
        closing.error = None;
        let target = closing.target.clone();
        self.close_ticket += 1;
        let ticket = self.close_ticket;
        let core = self.core().clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let mut asked = HashSet::new();
            loop {
                let (core, scope) = (core.clone(), target.clone());
                let mut known = std::mem::take(&mut asked);
                // Hors du fil principal : une pause attend la sortie des vérifications.
                let round = executor::spawn_blocking(move || {
                    let paused =
                        activity::pause_graphs(&core, &busy_projects(&core, &scope), &mut known);
                    (busy_projects(&core, &scope), known, paused)
                })
                .await;
                let again = this.update(cx, |this, cx| {
                    if this.close_ticket != ticket {
                        return false;
                    }
                    let (projects, known, error) = match round {
                        Ok((projects, known, paused)) => {
                            (projects, known, paused.err().map(|e| e.to_string()))
                        }
                        Err(e) => (Vec::new(), HashSet::new(), Some(e.to_string())),
                    };
                    asked = known;
                    if let Some(closing) = &mut this.closing {
                        if let Some(error) = error {
                            closing.phase = ClosePhase::Choosing;
                            closing.error = Some(error.into());
                            cx.notify();
                            return false;
                        }
                        closing.projects = projects;
                        cx.notify();
                        if closing.projects.is_empty() {
                            let target = closing.target.clone();
                            this.close_now(target, cx);
                            return false;
                        }
                    }
                    true
                });
                if !matches!(again, Ok(true)) {
                    break;
                }
                cx.background_executor().timer(POLL).await;
            }
        })
        .detach();
    }

    /// La fermeture elle-même, une fois permise.
    fn close_now(&mut self, target: CloseTarget, cx: &mut Context<Self>) {
        self.cancel_close(cx);
        // La fenêtre va disparaître : les réglages se ferment d'abord, ce qui enregistre la saisie
        // en cours.
        if target.is_application() {
            self.show_settings(false, cx);
        }
        match target {
            // Les programmes débogués et le Planner s'arrêtent d'abord, fenêtre encore ouverte : la retirer
            // ferme l'application, qui tue les adaptateurs.
            CloseTarget::Application | CloseTarget::Restart => self
                .background(cx, |core| {
                    core.projects.run_before_close(None);
                    Ok(())
                })
                .on_done(cx, move |this, (), cx| {
                    if target == CloseTarget::Restart {
                        this.arm_restart();
                    }
                    this.remove_window(cx)
                }),
            // `tabs::close` fait de même pour ce qui tourne dans l'onglet.
            CloseTarget::Tab(ref id) => {
                let id = id.clone();
                self.background(cx, move |core| tabs::close(core, &id))
                    .on_done(cx, |_, _, _| {});
            }
        }
    }
    fn remove_window(&self, cx: &mut Context<Self>) {
        match self.window {
            // La dernière fenêtre retirée, l'application se ferme et arrête ses services.
            // Différé : la fenêtre redessine des vues qui lisent cet état.
            Some(window) => cx.defer(move |cx| {
                if let Err(e) = window.update(cx, |_, window, _| window.remove_window()) {
                    eprintln!("[ideuh] fermeture de la fenêtre impossible : {e}");
                    cx.quit();
                }
            }),
            None => cx.quit(),
        }
    }
}
