//! Pseudo-terminal lancé et suivi par le cœur (`ideuh_core::pty`) : même identifiant, même
//! environnement et mêmes règles que la version Tauri, sans son décodage ni son regroupement de la
//! sortie. Il appartient à l'onglet du projet, et s'arrête avec lui.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use ideuh_core::conversations;
use ideuh_core::core::{Closed, Core, Sink, WorkspaceId, executor};
use ideuh_core::error::{Result, blocking};
use ideuh_core::pty::{self, PtyEvent, SpawnRequest};
use ideuh_core::tasks;
use smol::channel::{Receiver, Sender};

use super::session::{Ended, Feed, GridSize, Msg, Prepared, Pty, Session, Setup};

/// Ce qu'un terminal lance, et relance après la fin du programme.
#[derive(Debug, Clone, PartialEq)]
pub enum Launch {
    /// Le shell de l'utilisateur.
    Shell { cwd: String },
    /// Un programme préparé par le cœur (conversation, par exemple).
    Command {
        program: String,
        args: Vec<String>,
        cwd: String,
        env: Vec<(String, String)>,
    },
    /// Une ligne de commande lancée par le shell de l'utilisateur (configuration d'exécution).
    Line {
        line: String,
        cwd: String,
        env: Vec<(String, String)>,
    },
    /// La session d'une tâche ou d'un nœud de graphe, dans son worktree. Sa commande est
    /// redemandée au cœur à chaque lancement.
    Task {
        root: String,
        id: String,
        /// Son dossier, pour les liens : celui du lancement vient du cœur.
        cwd: String,
    },
    /// Une conversation du projet. Sa commande est redemandée au cœur à chaque lancement :
    /// permissions et options des réglages du moment, reprise de la session si elle existe.
    Conversation { root: String, id: String },
}

impl Launch {
    /// Ce que le cœur doit lancer ; `prepared` reçoit les options d'une conversation.
    async fn request(
        self,
        core: &Core,
        size: GridSize,
        prepared: impl FnOnce(Prepared),
    ) -> Result<SpawnRequest> {
        let mut shell_command = None;
        let (program, args, cwd, env) = match self {
            Self::Shell { cwd } => (None, Vec::new(), cwd, Vec::new()),
            Self::Command {
                program,
                args,
                cwd,
                env,
            } => (Some(program), args, cwd, env),
            Self::Line { line, cwd, env } => {
                shell_command = Some(line);
                (None, Vec::new(), cwd, env)
            }
            Self::Task { root, id, .. } => {
                let task = tasks::task_launch(core, &root, id).await?;
                (Some(task.program), task.args, task.cwd, task.env)
            }
            Self::Conversation { root, id } => {
                // Lues avant le cœur : changées entre-temps, la session sera dite à relancer.
                let options = core.settings.get().claude.args;
                let spec = conversations::launch(core, &root, id).await?;
                prepared(Prepared {
                    bypass: spec.bypass,
                    options,
                });
                (Some(spec.program), spec.args, root, spec.env)
            }
        };
        Ok(SpawnRequest {
            program,
            args,
            cwd,
            cols: size.columns,
            rows: size.lines,
            env,
            shell_command,
        })
    }
}

struct State {
    /// Identifiant donné par le cœur ; absent tant que le programme n'est pas lancé.
    id: Option<u32>,
    /// Frappes et réponses de l'émulateur arrivées avant l'identifiant.
    pending: Vec<u8>,
    size: GridSize,
    killed: bool,
}

struct HostedPty {
    core: Core,
    state: Mutex<State>,
    ended: Ended,
}

impl HostedPty {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Le programme tourne sous `id`, lancé à la taille `size` : rattrape ce qui a été demandé
    /// entre-temps.
    fn started(&self, id: u32, size: GridSize) {
        let mut state = self.state();
        if state.killed {
            self.core.pty.kill(id);
            return;
        }
        state.id = Some(id);
        // Le programme a pu finir déjà : ses erreurs n'intéressent personne.
        if !state.pending.is_empty() {
            let pending = std::mem::take(&mut state.pending);
            let _ = self.core.pty.write_bytes(id, pending);
        }
        if state.size != size {
            let _ = self
                .core
                .pty
                .resize(id, state.size.columns, state.size.lines);
        }
    }
}

impl Pty for HostedPty {
    fn write(&self, bytes: Vec<u8>) {
        let mut state = self.state();
        match state.id {
            Some(id) => {
                let _ = self.core.pty.write_bytes(id, bytes);
            }
            None => state.pending.extend(bytes),
        }
    }

    fn resize(&self, size: GridSize) {
        let mut state = self.state();
        state.size = size;
        if let Some(id) = state.id {
            let _ = self.core.pty.resize(id, size.columns, size.lines);
        }
    }

    fn kill(&self) {
        let mut state = self.state();
        state.killed = true;
        if let Some(id) = state.id {
            self.core.pty.kill(id);
        }
    }

    fn ended(&self) -> Option<Ended> {
        Some(self.ended.clone())
    }

    fn cwd(&self) -> Option<PathBuf> {
        let id = self.state().id?;
        self.core.pty.cwd(id)
    }
}

/// Sortie du programme. Lâchée sans fin annoncée (lancement impossible ou abandonné), elle ferme
/// aussi `alive`.
struct Output {
    feed: Arc<Feed>,
    alive: Sender<()>,
}

impl Sink<PtyEvent> for Output {
    fn send(&self, event: PtyEvent) -> std::result::Result<(), Closed> {
        match event {
            PtyEvent::Output(bytes) => self.feed.output(&bytes).then_some(()).ok_or(Closed),
            PtyEvent::Exit { code } => {
                self.alive.close();
                self.feed.tell(Msg::Exited(code));
                Ok(())
            }
        }
    }
}

/// Lance `launch` pour l'onglet `owner`, hors du fil principal : la session est rendue aussitôt,
/// un échec arrive en [`Msg::Failed`].
pub fn spawn(
    core: &Core,
    owner: &WorkspaceId,
    launch: Launch,
    setup: Setup,
) -> (Session, Receiver<Msg>) {
    let (alive, ended) = smol::channel::bounded(1);
    let pty = Arc::new(HostedPty {
        core: core.clone(),
        state: Mutex::new(State {
            id: None,
            pending: Vec::new(),
            size: setup.size,
            killed: false,
        }),
        ended,
    });
    let (session, feed, messages) = Session::new(pty.clone(), setup);
    let feed = Arc::new(feed);
    let (core, owner) = (core.clone(), owner.clone());
    executor::spawn(async move {
        let output = Arc::new(Output {
            feed: feed.clone(),
            alive,
        });
        let launched = async {
            let prepared = |prepared| feed.tell(Msg::Prepared(prepared));
            let request = launch.request(&core, setup.size, prepared).await?;
            // Arrêté ou fermé pendant la préparation : rien à lancer.
            if pty.state().killed {
                feed.tell(Msg::Exited(None));
                return Ok(());
            }
            blocking(move || {
                let id = pty::spawn(&core, request, output, &owner)?;
                pty.started(id, setup.size);
                Ok(())
            })
            .await
        };
        if let Err(error) = launched.await {
            feed.tell(Msg::Failed(error.to_string()));
        }
    });
    (session, messages)
}

#[cfg(test)]
mod tests;
