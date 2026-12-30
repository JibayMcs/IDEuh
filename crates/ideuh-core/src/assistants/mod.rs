//! Assistants d'IA qu'IDEuh sait piloter : le trait [`Assistant`], ses implémentations (Claude
//! Code, Codex CLI, modèle local) et leur registre. Le reste du code ne connaît qu'un
//! [`AssistantId`] et passe par le trait. Rôle des méthodes, ajout d'un assistant : `README.md`.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;

use crate::claude_cli::Oneshot;
use crate::context;
use crate::conversations::TailMessage;
use crate::core::Core;
use crate::error::{Error, Result};
use crate::hooks::HookOutcome;
use crate::settings::{Assistants, Rung, Settings};
use crate::tasks::{Autonomy, TaskInfo, TaskRow};

mod chat;
pub(crate) mod claude;
pub(crate) mod codex;
mod declared;
mod id;
mod local;
mod registry;

pub use chat::{Chat, ChatEntry};
pub use claude::Claude;
pub use codex::Codex;
pub use declared::{CAPABILITIES, Declaration, Declared, STREAMS};
pub(crate) use declared::{mcp_config, refusals};
pub use id::{AssistantId, stored_id};
pub use local::Local;
#[cfg(test)]
pub(crate) use registry::test_lock as registry_lock;
pub use registry::{AssistantRegistry, Refused};

/// Ce qu'un assistant sait faire.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Capabilities {
    /// Reprend une session d'un tour à l'autre.
    pub resume: bool,
    /// Annonce son activité par des hooks.
    pub hooks: bool,
    /// Accepte des serveurs MCP propres à une conversation.
    pub mcp: bool,
    /// Donne l'état de son quota ([`Assistant::quota`]).
    pub quotas: bool,
    /// Effort de raisonnement réglable.
    pub effort: bool,
    /// Son autonomie « auto » repose sur bubblewrap, à vérifier avant de lancer un graphe.
    pub bubblewrap: bool,
    /// Donne le coût équivalent API de ses tours dans son flux (sinon, seuls les jetons sont notés).
    pub reports_cost: bool,
    /// Applique les verrous d'écriture des autres tâches ([`HeadlessTurn::denied`]). Limites :
    /// `README.md`, « Verrous des autres tâches ».
    pub write_locks: bool,
    /// Commandes slash de l'outil : listées et insérées dans le terminal d'une conversation.
    pub slash_commands: bool,
}

/// Un tour d'agent sans interface, dans le worktree d'une tâche.
pub struct HeadlessTurn<'a> {
    pub settings: &'a Settings,
    /// Racine du projet (le worktree de la tâche est dans `.ideuh/worktrees/`).
    pub root: &'a Path,
    /// Tâche : modèle (palier d'escalade appliqué), autonomie, sessions.
    pub(crate) row: &'a TaskRow,
    /// État de la tâche : dossier de travail (`cwd`), session déjà commencée (`started`).
    pub task: &'a TaskInfo,
    pub prompt: &'a str,
    /// Effort de raisonnement ; `None` : celui par défaut de l'outil.
    pub effort: Option<&'a str>,
    /// Complément de la consigne système (règles du graphe).
    pub system_extra: &'a str,
    /// Dossiers ouverts en lecture seule.
    pub read_only: &'a [String],
    /// Fichiers interdits en écriture (verrous des autres tâches) ; sans effet pour un assistant
    /// qui n'a pas la capacité [`Capabilities::write_locks`].
    pub denied: &'a [String],
    /// Socket d'IDEuh, pour les hooks de l'agent.
    pub hook_socket: Option<&'a Path>,
    /// Environnement du worktree, posé par [`Assistant::headless_command`].
    pub env: &'a [(String, String)],
    /// Serveur MCP d'IDEuh pour ce projet (contenu de `--mcp-config`), pour un assistant qui
    /// accepte la configuration MCP.
    pub mcp: Option<&'a str>,
}

/// Ce qu'un tour d'agent produit, lu ligne à ligne.
#[derive(Debug, PartialEq)]
pub enum TurnEvent {
    /// Outil appelé ou message de l'agent (activité affichée sur le nœud).
    Activity(String),
    /// Session à reprendre au tour suivant, quand l'outil choisit son identifiant.
    Session(String),
    /// Une commande de l'agent a buté sur le bac à sable du système : première ligne de l'erreur.
    SandboxFailure(String),
    /// Fin du tour : réussite, dernier message, consommation.
    Done {
        ok: bool,
        text: String,
        usage: crate::turns::Usage,
    },
}

/// Lecteur du flux d'un tour (une ligne JSON par événement).
pub trait TurnReader: Send {
    fn feed(&mut self, line: &Value) -> Vec<TurnEvent>;

    /// Ligne brute de la sortie ; par défaut, une ligne qui n'est pas du JSON est ignorée.
    fn feed_line(&mut self, line: &str) -> Vec<TurnEvent> {
        serde_json::from_str(line).map(|v| self.feed(&v)).unwrap_or_default()
    }

    /// Événements ajoutés une fois le programme sorti ; `success` : code de sortie nul.
    fn finish(&mut self, _success: bool) -> Vec<TurnEvent> {
        vec![]
    }

    /// Ligne à écrire au journal du nœud.
    fn journal<'a>(&self, line: &'a str) -> Cow<'a, str> {
        Cow::Borrowed(line)
    }

    /// Dernière erreur signalée en cours de route, si le tour s'arrête sans fin propre.
    fn last_error(&self) -> Option<&str> {
        None
    }
}

/// Une étape du journal d'un agent, pour le détail du nœud.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogEntry {
    /// `tool`, `text`, `result` ou `error`.
    pub kind: String,
    pub text: String,
}

impl LogEntry {
    fn new(kind: &str, text: String) -> Self {
        Self {
            kind: kind.into(),
            text,
        }
    }
}

/// Conversation à ouvrir (ou à reprendre) dans un terminal.
pub struct ConversationSession<'a> {
    pub settings: &'a Settings,
    /// Racine du projet, dossier de la session.
    pub root: &'a Path,
    /// Identifiant de la conversation, choisi par IDEuh.
    pub id: &'a str,
    /// Session de l'outil à reprendre ([`Assistant::tool_session`]) ; `None` : pas encore connue.
    pub resume: Option<&'a str>,
    /// Sans restriction (réglage de sécurité).
    pub bypass: bool,
}

/// Session d'une tâche à ouvrir (ou à reprendre) dans un terminal, dans son worktree.
pub struct TaskSession<'a> {
    pub settings: &'a Settings,
    /// Racine du projet.
    pub root: &'a Path,
    pub(crate) row: &'a TaskRow,
    pub task: &'a TaskInfo,
    /// Dossiers ouverts en lecture seule.
    pub read_only: &'a [String],
}

/// Commande d'une session interactive.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionCommand {
    pub program: String,
    pub args: Vec<String>,
    /// Variables propres à la session, en plus de celles du terminal.
    pub env: Vec<(String, String)>,
    /// Le plugin intégré d'IDEuh (passation, reprise) est chargé.
    pub plugin: bool,
}

/// Session enregistrée par l'outil pour un projet, lancée par IDEuh ou non.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredSession {
    /// Identifiant de la session chez l'outil.
    pub id: String,
    /// Transcript ou journal.
    pub path: PathBuf,
    /// Début de la session, s'il est connu.
    pub started: Option<DateTime<Utc>>,
}

/// Met un fichier ou un dossier à la corbeille.
pub type Trash<'a> = dyn Fn(&Path) -> Result<()> + 'a;

/// Identifiant de session utilisable dans un nom de fichier : ni vide, ni séparateur, ni `..`.
fn valid_session(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Un assistant d'IA. Les méthodes sans implémentation par défaut suffisent à faire tourner les
/// nœuds d'un graphe.
pub trait Assistant: Send + Sync {
    /// Identifiant stable, enregistré en base et dans les réglages.
    fn id(&self) -> AssistantId;

    /// Nom affiché.
    fn name(&self) -> &str;

    fn capabilities(&self) -> Capabilities;

    /// Déclaré par les réglages (`[[assistants.custom]]`), et non intégré.
    fn declared(&self) -> bool {
        false
    }

    /// Pourquoi l'assistant ne peut pas être choisi (déclaration invalide ou retirée).
    fn problem(&self) -> Option<&str> {
        None
    }

    // -- Tours sans interface ------------------------------------------------

    /// Options qui traduisent l'autonomie d'un tour sans interface. `shared` : dossier de build
    /// partagé, à garder ouvert en écriture.
    fn autonomy_args(&self, settings: &Settings, autonomy: Autonomy, shared: Option<&Path>) -> Result<Vec<String>>;

    /// Programme, options et variables propres à l'assistant pour ce tour. L'ordonnanceur appelle
    /// [`Assistant::headless_command`], qui la complète.
    fn turn_command(&self, turn: &HeadlessTurn) -> Result<Command>;

    /// Commande complète du tour : celle de l'assistant, avec les tubes et l'environnement du
    /// worktree.
    fn headless_command(&self, turn: &HeadlessTurn) -> Result<Command> {
        let mut cmd = self.turn_command(turn)?;
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        cmd.envs(turn.env.iter().map(|(k, v)| (k, v)));
        Ok(cmd)
    }

    /// Lecteur neuf pour le flux d'un tour.
    fn reader(&self) -> Box<dyn TurnReader>;

    /// Étapes lisibles d'une ligne du journal d'un tour (vide si elle n'est pas à lui).
    fn log_entries(&self, line: &Value) -> Vec<LogEntry>;

    /// Range une ligne du journal d'un tour dans la conversation détaillée du nœud ; `false` si
    /// elle n'est pas à lui. Par défaut, les étapes résumées de [`Assistant::log_entries`].
    fn read_chat(&self, line: &Value, chat: &mut Chat) -> bool {
        chat.push_steps(self.log_entries(line))
    }

    /// La tâche a déjà une session à reprendre. `session` : identifiant choisi par IDEuh ;
    /// `own` : identifiant annoncé par l'outil ([`TurnEvent::Session`]).
    fn session_started(&self, cwd: &Path, session: &str, own: Option<&str>) -> bool;

    // -- Appels ponctuels et modèles -------------------------------------------

    /// Appel ponctuel en lecture seule (Planner, relecture, exploration), rendu au format de
    /// `claude -p` (voir `claude_cli::reply_text` et `reply_structured`) et noté à l'historique.
    fn oneshot(&self, call: &Oneshot, settings: &Settings, cwd: &Path, prompt: &str) -> Result<String> {
        call.run(settings, cwd, prompt)
    }

    /// L'appel lui-même, rendu au format de `claude -p` (voir `claude_cli::reply_text` et
    /// `reply_structured`). Appelé par [`Oneshot::run`].
    fn run_oneshot(&self, call: &Oneshot, settings: &Settings, cwd: &Path, prompt: &str) -> Result<String>;

    /// Modèle noté dans l'historique d'un appel ponctuel : `used`, celui demandé à l'outil ;
    /// `noted`, celui déjà porté par l'appel.
    fn recorded_model(&self, used: Option<String>, _noted: Option<String>) -> Option<String> {
        used
    }

    /// Modèle à donner à un agent ; `None` : celui par défaut de l'outil.
    fn agent_model(&self, model: &str) -> Option<String> {
        some_model(model)
    }

    /// Modèle d'un appel ponctuel ; `default` : celui des réglages, pour un outil qui ne connaît
    /// pas `model`.
    fn oneshot_model(&self, model: &str, default: &str) -> Option<String> {
        some_model(model).or_else(|| some_model(default))
    }

    /// Échelle d'escalade des agents, du modèle le plus économique au plus puissant.
    fn ladder<'a>(&'a self, _settings: &'a Assistants) -> &'a [Rung] {
        &[]
    }

    /// L'échelle est à montrer, même vide.
    fn has_ladder(&self, settings: &Assistants) -> bool {
        !self.ladder(settings).is_empty()
    }

    /// Modèles proposés à l'utilisateur : par défaut, ceux de l'échelle.
    fn models(&self, settings: &Assistants) -> Vec<String> {
        ladder_models(self.ladder(settings))
    }

    /// Son outil est sur la machine (bloquant). Sans moyen de le savoir : oui.
    fn installed(&self, _settings: &Settings) -> bool {
        true
    }

    /// Quota de l'abonnement (bloquant) ; `None` : l'assistant n'en a pas.
    fn quota(&self, _settings: &Settings) -> Option<Result<crate::claude_cli::Usage>> {
        None
    }

    // -- Sessions interactives -------------------------------------------------

    /// Peut mener les conversations et les sessions de tâches.
    fn interactive(&self) -> bool {
        true
    }

    /// Nom du processus de ses sessions de terminal, pour les reconnaître ; `None` : elles sont
    /// désignées comme une commande quelconque.
    fn process_name(&self) -> Option<String> {
        None
    }

    /// Assistant qui mène les conversations demandées à celui-ci.
    fn conversation_engine(&self) -> AssistantId {
        self.id()
    }

    /// Commande d'une conversation dans un terminal, neuve ou reprise (bloquant).
    fn interactive_command(&self, _core: &Core, _session: &ConversationSession) -> Result<SessionCommand> {
        Err(Error::msg(format!("{} : pas de session interactive", self.name())))
    }

    /// Commande de la session d'une tâche dans un terminal, neuve ou reprise.
    fn task_command(&self, _session: &TaskSession) -> Result<SessionCommand> {
        Err(Error::msg(format!("{} : pas de session interactive", self.name())))
    }

    /// Suit une session qui vient d'être lancée dans `cwd` pour la conversation ou la tâche `id` :
    /// `bind` reçoit l'identifiant choisi par l'outil, son état est annoncé comme par des hooks.
    /// `known` : session déjà rattachée. Rien pour un outil qui a des hooks et prend
    /// l'identifiant d'IDEuh.
    fn follow_session(
        &self,
        _core: &Core,
        _id: &str,
        _cwd: &Path,
        _known: Option<String>,
        _bind: Box<dyn Fn(&str) + Send>,
    ) {
    }

    // -- Sessions enregistrées par l'outil --------------------------------------

    /// Identifiant, chez l'outil, de la conversation `id` ; `recorded` : celui rattaché après
    /// coup. Par défaut l'outil prend celui d'IDEuh.
    fn tool_session<'a>(&self, id: &'a str, _recorded: Option<&'a str>) -> Option<&'a str> {
        Some(id)
    }

    /// Session de l'outil déjà rattachée : le suivi ne la donnera pas à une autre.
    fn claim_session(&self, _id: &str) {}

    /// Sessions interactives du projet, lancées par IDEuh ou non.
    fn stored_sessions(&self, _root: &Path) -> Vec<StoredSession> {
        vec![]
    }

    /// Dossier à surveiller : les sessions du projet y apparaissent.
    fn sessions_dir(&self, _root: &Path) -> Option<PathBuf> {
        None
    }

    /// Transcript ou journal d'une session (identifiant de l'outil).
    fn session_journal(&self, _root: &Path, _id: &str) -> Option<PathBuf> {
        None
    }

    /// Titre tiré d'un journal ; `None` : session sans aucun message.
    fn session_title(&self, _path: &Path) -> Option<String> {
        None
    }

    /// Derniers messages d'un journal, pour l'aperçu.
    fn session_messages(&self, _path: &Path, _limit: usize) -> Vec<TailMessage> {
        vec![]
    }

    /// Contexte au dernier tour d'un journal.
    fn session_context(&self, _path: &Path) -> Option<context::Turn> {
        None
    }

    /// Dossier qui accompagne un journal, compté dans son poids.
    fn session_companion(&self, _path: &Path) -> Option<PathBuf> {
        None
    }

    /// Supprime une session et ses fichiers, et eux seuls, en les confiant à `trash` (la corbeille
    /// du système). `id` : identifiant de l'outil, `None` si la conversation n'a jamais eu de
    /// session. L'appelant a vérifié qu'elle n'est pas ouverte
    /// ([`crate::conversations::delete`]). Par défaut : refus, rien n'est touché.
    fn delete_session(&self, _root: &Path, _id: Option<&str>, _trash: &Trash) -> Result<()> {
        Err(Error::msg(format!(
            "{} : IDEuh ne sait pas supprimer les sessions de cet assistant",
            self.name()
        )))
    }

    // -- Hooks et MCP -----------------------------------------------------------

    /// Installe les hooks qui annoncent l'activité d'une session : options à ajouter à sa
    /// commande.
    fn install_hooks(&self) -> Result<Vec<String>> {
        Ok(vec![])
    }

    /// Entrée reçue par le relais `ideuh --hook` : décision et événement. `deny` : motifs de
    /// fichiers verrouillés ; `allow_mcp` : outils MCP permis d'office.
    fn hook(&self, _input: &str, _deny: Option<&str>, _allow_mcp: bool) -> HookOutcome {
        HookOutcome::default()
    }

    /// Options qui branchent le serveur MCP d'IDEuh sur une conversation du projet `root`.
    fn mcp_args(&self, _core: &Core, _root: &Path) -> Result<Vec<String>> {
        Ok(vec![])
    }
}

/// Modèles d'une échelle, sans doublon.
fn ladder_models(ladder: &[Rung]) -> Vec<String> {
    let mut models: Vec<String> = Vec::new();
    for rung in ladder {
        if !rung.model.trim().is_empty() && !models.contains(&rung.model) {
            models.push(rung.model.clone());
        }
    }
    models
}

/// Type d'une ligne de journal venue d'une sortie en texte brut.
pub(crate) const TEXT_LINE: &str = "ideuh.text";

/// Un assistant tel que l'interface le liste.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantInfo {
    /// Celui de la déclaration, même refusé (en double, mal formé).
    pub id: String,
    pub name: String,
    pub declared: bool,
    pub quotas: bool,
    pub effort: bool,
    /// Ouvre des sessions dans un terminal.
    pub interactive: bool,
    pub models: Vec<String>,
    pub ladder: Vec<Rung>,
    /// Pourquoi sa déclaration est refusée : montré, mais pas proposé.
    pub problem: Option<String>,
}

/// Assistants dans l'ordre d'affichage, puis déclarations sans place au registre. Ceux qui ont un
/// `problem` ne peuvent pas être choisis.
pub fn list(core: &Core) -> Vec<AssistantInfo> {
    list_with(&core.assistants, &core.settings.get().assistants)
}

fn list_with(registry: &AssistantRegistry, settings: &Assistants) -> Vec<AssistantInfo> {
    let refused = registry.refused().into_iter().map(|r| AssistantInfo {
        id: r.id,
        name: r.name,
        declared: true,
        quotas: false,
        effort: false,
        interactive: false,
        models: vec![],
        ladder: vec![],
        problem: Some(r.problem),
    });
    registry
        .iter()
        .map(|a| AssistantInfo {
            id: a.id().to_string(),
            name: a.name().to_string(),
            declared: a.declared(),
            quotas: a.capabilities().quotas,
            effort: a.capabilities().effort,
            interactive: a.interactive(),
            models: a.models(settings),
            ladder: a.ladder(settings).to_vec(),
            problem: a.problem().map(String::from),
        })
        .chain(refused)
        .collect()
}

/// Assistants proposés pour une nouvelle conversation, déclarés compris, avec leur nom. Sans ceux
/// qui la confieraient à un autre (le modèle local, mené par Codex).
pub fn for_conversations(registry: &AssistantRegistry) -> Vec<(AssistantId, String)> {
    registry
        .iter()
        .filter(|a| a.interactive() && a.problem().is_none() && a.conversation_engine() == a.id())
        .map(|a| (a.id(), a.name().to_string()))
        .collect()
}

/// L'outil d'un assistant est sur la machine.
pub async fn installed(core: &Core, id: AssistantId) -> Result<bool> {
    let settings = core.settings.get();
    let assistant = core.assistants.of(id);
    crate::error::blocking(move || Ok(assistant.installed(&settings))).await
}

/// Quota de l'abonnement d'un assistant.
pub async fn usage(core: &Core, id: AssistantId) -> Result<crate::claude_cli::Usage> {
    let settings = core.settings.get();
    let assistant = core.assistants.of(id);
    crate::error::blocking(move || {
        assistant
            .quota(&settings)
            .unwrap_or_else(|| Err(Error::msg(format!("{} : pas de quota", assistant.name()))))
    })
    .await
}

/// Modèle sans espaces autour, s'il est renseigné.
fn some_model(model: &str) -> Option<String> {
    Some(model.trim().to_string()).filter(|m| !m.is_empty())
}

/// Première ligne d'un texte, limitée à `max` caractères.
fn first_line(text: &str, max: usize) -> String {
    text.trim().lines().next().unwrap_or("").chars().take(max).collect()
}

/// Tâche factice, pour les commandes des sessions et des tours.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    pub(crate) struct TaskFixture {
        pub settings: Settings,
        pub row: TaskRow,
        pub task: TaskInfo,
    }

    impl TaskFixture {
        pub fn new(prompt: &str) -> Self {
            let cwd = std::env::temp_dir().to_string_lossy().into_owned();
            let row = TaskRow {
                id: "t".into(),
                slug: "t".into(),
                title: "Tâche".into(),
                prompt: prompt.into(),
                base_branch: None,
                base_sha: String::new(),
                model: None,
                autonomy: Autonomy::Edits,
                session_id: "s-1".into(),
                created_at: 0,
                attempts: 0,
                needs_human: false,
                executor: AssistantId::LOCAL,
                executor_session: None,
                repo: String::new(),
            };
            let task = TaskInfo {
                id: row.id.clone(),
                repo: String::new(),
                slug: row.slug.clone(),
                title: row.title.clone(),
                prompt: row.prompt.clone(),
                branch: "agent/t".into(),
                cwd: cwd.clone(),
                worktree: cwd,
                base_branch: None,
                base_sha: String::new(),
                model: None,
                autonomy: row.autonomy,
                session_id: row.session_id.clone(),
                created_at: 0,
                exists: true,
                uncommitted: 0,
                ahead: 0,
                merged: false,
                unmerged: false,
                started: false,
                attempts: 0,
                needs_human: false,
                verification: None,
                review: None,
                graph: None,
                executor: row.executor,
            };
            Self {
                settings: Settings::default(),
                row,
                task,
            }
        }

        pub fn session(&self) -> TaskSession<'_> {
            TaskSession {
                settings: &self.settings,
                root: Path::new(&self.task.worktree),
                row: &self.row,
                task: &self.task,
                read_only: &[],
            }
        }
    }
}
