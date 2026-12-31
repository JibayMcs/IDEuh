//! Tâches parallèles (palier 1 de l'orchestrateur) : une tâche réunit une branche
//! `agent/<slug>`, un worktree `.ideuh/worktrees/<slug>`, une session Claude et son environnement.
//! Plusieurs Claude travaillent ainsi en même temps sans jamais partager de dossier de
//! travail (index Git, fichiers générés, verrous de dépendances…).
//!
//! Palier 2 : vérification par les gates (gates.rs) dans le worktree, et boucle de
//! réparation (rapport transmis à l'agent, tentatives limitées, puis décision humaine).
//!
//! État persisté dans `.ideuh/ideuh.db` (SQLite). les worktrees et les conversations
//! y vivent aussi. `.ideuh/` porte son propre `.gitignore` qui ne garde que les réglages partagés.
//!
//! Ce module : modèle, base de données, liste et état des tâches. Création, fusion et
//! suppression dans worktree.rs, vérification dans verify.rs, session Claude dans session.rs.

use std::path::{Path, PathBuf};
use std::time::Duration;

use git2::{BranchType, Delta, DiffOptions, Oid, Repository};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::assistants::AssistantId;
use crate::core::Core;
use crate::error::{Error, Result, blocking};
use crate::git::{ChangeKind, CommitFile};
use crate::guard;
use crate::platform::Slash;

/// Dossier des worktrees des agents, relatif à la racine du projet (dans `.ideuh/`, donc
/// ignoré par Git d'office). Contient aussi le dossier de build partagé et les copies de run.
pub const WORKTREES_DIR: &str = ".ideuh/worktrees";
/// Conversations de l'IDE (index des sessions), relatif à la racine du projet.
pub const CONVERSATIONS_DIR: &str = ".ideuh/conversations";
/// Anciens emplacements (avant `.ideuh/`), déplacés par [`migrate`].
pub(crate) const LEGACY_WORKTREES_DIR: &str = ".agent-worktrees";
pub(crate) const LEGACY_CONVERSATIONS_DIR: &str = ".conversations";

/// Dossier des worktrees des agents d'un projet.
pub fn worktrees_dir(root: &Path) -> PathBuf {
    root.join(WORKTREES_DIR)
}

/// Dossiers de worktrees qui existent : le nouveau, puis l'ancien tant que la migration y a
/// laissé quelque chose (un processus y travaillait encore).
pub fn worktree_dirs(root: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![worktrees_dir(root)];
    let old = root.join(LEGACY_WORKTREES_DIR);
    if old.exists() {
        dirs.push(old);
    }
    dirs
}

/// Dossier d'un worktree (tâche, copie de run) par son nom. Un élément que la migration vers
/// `.ideuh/` n'a pas pu déplacer reste à l'ancien emplacement, qui prime tant qu'il existe
/// (un nouveau nom ne peut pas le recouvrir : `unique_slug` regarde les deux).
pub fn worktree_path(root: &Path, name: impl AsRef<std::ffi::OsStr>) -> PathBuf {
    let old = root.join(LEGACY_WORKTREES_DIR).join(name.as_ref());
    if old.exists() {
        old
    } else {
        worktrees_dir(root).join(name.as_ref())
    }
}

/// Dossier des conversations d'un projet.
pub fn conversations_dir(root: &Path) -> PathBuf {
    root.join(CONVERSATIONS_DIR)
}

/// Journal de suivi en direct des vérifications (sortie des gates, étapes) : `key` vaut
/// `task-<id>` pour une tâche, `<graphe>-<nœud>` pour un nœud sans tâche.
pub fn live_log(root: &Path, key: &str) -> PathBuf {
    root.join(STATE_DIR).join("logs").join(format!("gates-{key}.log"))
}
/// Dossier d'état d'IDEuh dans le projet (base SQLite, gates…).
pub const STATE_DIR: &str = ".ideuh";
const BRANCH_PREFIX: &str = "agent/";
/// Rapports de vérification lus par l'agent, dans son worktree (sous `.ideuh/`, couvert par
/// la liste blanche de `.ideuh/.gitignore`).
pub(crate) const REPORTS_DIR: &str = ".ideuh/reports";
/// Ancien dossier des rapports, à la racine des worktrees (retiré de `.git/info/exclude`).
pub(crate) const LEGACY_REPORTS_DIR: &str = ".ideuh-reports";

/// Niveau d'autonomie de la session Claude d'une tâche.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Autonomy {
    /// `--permission-mode auto` + bac à sable de Claude Code (fichiers limités au worktree).
    Auto,
    /// `--permission-mode acceptEdits` : les commandes restent soumises à accord.
    Edits,
    /// Options du mode Bypass des réglages : aucune restriction.
    Bypass,
}

impl Autonomy {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Autonomy::Auto => "auto",
            Autonomy::Edits => "edits",
            Autonomy::Bypass => "bypass",
        }
    }
    fn parse(s: &str) -> Self {
        match s {
            "edits" => Autonomy::Edits,
            "bypass" => Autonomy::Bypass,
            _ => Autonomy::Auto,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct TaskRow {
    pub(crate) id: String,
    pub(crate) slug: String,
    pub(crate) title: String,
    pub(crate) prompt: String,
    pub(crate) base_branch: Option<String>,
    pub(crate) base_sha: String,
    pub(crate) model: Option<String>,
    pub(crate) autonomy: Autonomy,
    pub(crate) session_id: String,
    pub(crate) created_at: i64,
    /// Tentatives de réparation après une vérification en échec.
    pub(crate) attempts: u32,
    /// Tentatives épuisées : la suite revient à l'utilisateur.
    pub(crate) needs_human: bool,
    /// Outil de l'agent (une tâche de graphe peut tourner sous Codex ou un modèle local).
    pub(crate) executor: AssistantId,
    /// Session de cet outil quand ce n'est pas Claude (fil de Codex), pour la reprendre.
    pub(crate) executor_session: Option<String>,
    /// Dépôt de la tâche, relatif à la racine du projet (`""` : le dépôt racine).
    pub(crate) repo: String,
}

/// Dernière vérification d'une tâche.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifySummary {
    pub at: i64,
    pub passed: bool,
    /// Gates en échec.
    pub failed: Vec<String>,
    /// Le worktree n'a pas bougé depuis : le résultat vaut toujours.
    pub current: bool,
}

/// Tâche et son état Git du moment, pour l'interface.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskInfo {
    pub id: String,
    /// Dépôt de la tâche, relatif à la racine du projet (`""` : le dépôt racine).
    pub repo: String,
    pub slug: String,
    pub title: String,
    pub prompt: String,
    pub branch: String,
    /// Dossier de travail de la session (le worktree, ou le sous-dossier du projet dedans).
    pub cwd: String,
    pub worktree: String,
    pub base_branch: Option<String>,
    pub base_sha: String,
    pub model: Option<String>,
    pub autonomy: Autonomy,
    pub session_id: String,
    pub created_at: i64,
    /// Le worktree existe toujours sur le disque.
    pub exists: bool,
    /// Fichiers modifiés et non commités dans le worktree.
    pub uncommitted: usize,
    /// Commits de la branche depuis la base.
    pub ahead: usize,
    /// La branche est entièrement intégrée à la branche courante du projet.
    pub merged: bool,
    /// Il reste du travail non fusionné (fichiers ou commits) : supprimer la tâche le perdrait.
    pub unmerged: bool,
    /// Claude a déjà enregistré un transcript (la session sera reprise).
    pub started: bool,
    pub attempts: u32,
    pub needs_human: bool,
    pub verification: Option<VerifySummary>,
    pub review: Option<crate::reviewer::ReviewSummary>,
    /// Graphe de l'orchestrateur qui pilote la tâche, et son nœud (état compris).
    pub graph: Option<GraphLink>,
    pub executor: AssistantId,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphLink {
    pub graph_id: i64,
    pub node_id: String,
    pub state: crate::orchestrator::NodeState,
}

pub(crate) mod auto;
pub(crate) mod baseline;
mod cargo_base;
mod deps;
pub(crate) mod lifecycle;
#[cfg(test)]
mod merge_tests;
pub(crate) mod migrate;
pub(crate) mod session;
pub(crate) mod setup;
pub(crate) mod sparse;
pub(crate) mod storage;
pub(crate) mod verify;
pub(crate) mod worktree;

pub use auto::*;
pub use session::*;
pub(crate) use setup::{WorktreeVars, ensure_prepared, worktree_env};
pub(crate) use storage::build_env;
pub use verify::*;
pub use worktree::*;

// ---------------------------------------------------------------------------
// Base de données
// ---------------------------------------------------------------------------

/// Racine du dépôt et chemin du projet dans le dépôt (vide si le projet est la racine).
/// Dossier du dépôt `repo` du projet : sa configuration (`.ideuh/gates.toml`,
/// `worktree.toml`) et ses dépendances à partager s'y trouvent. `""` : la racine du projet.
pub(crate) fn repo_dir(root: &Path, repo: &str) -> PathBuf {
    if repo.is_empty() {
        root.to_path_buf()
    } else {
        root.join(repo)
    }
}

/// Copie de travail du dépôt `repo` du projet (voir repos.rs) et sous-dossier visé dans
/// celle-ci (projet situé dans un dépôt).
pub(crate) fn repo_paths(root: &Path, repo: &str) -> Result<(PathBuf, PathBuf)> {
    let c = crate::repos::ctx(root, repo)?;
    Ok((c.workdir, c.sub))
}

/// Fichier servant de verrou, créé au besoin. Ouvert en lecture et en écriture : Windows refuse de
/// verrouiller un fichier ouvert en ajout seul.
fn open_lock(path: &Path) -> Result<std::fs::File> {
    Ok(std::fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?)
}

/// Crée `.ideuh/` avec son `.gitignore` : tout y est local sauf `gates.toml`.
pub fn ensure_state_dir(root: &Path) -> Result<PathBuf> {
    let dir = root.join(STATE_DIR);
    std::fs::create_dir_all(&dir)?;
    let ignore = dir.join(".gitignore");
    match std::fs::read_to_string(&ignore) {
        Err(_) => std::fs::write(
            &ignore,
            "# État local d'IDEuh (base des tâches, journaux) : seuls gates.toml, run.toml et les\n\
             # modèles de graphes (templates/) sont versionnés.\n*\n!gates.toml\n!run.toml\n!worktree.toml\n!handoff.toml\n!templates/\n!templates/*.json\n",
        )?,
        // Fichier d'une version précédente : modèles de graphes et configurations d'exécution
        // deviennent versionnables.
        Ok(text) => {
            let mut next = text.clone();
            if !next.contains("templates") {
                next += "!templates/\n!templates/*.json\n";
            }
            if !next.contains("run.toml") {
                next += "!run.toml\n";
            }
            if !next.contains("worktree.toml") {
                next += "!worktree.toml\n";
            }
            if !next.contains("handoff.toml") {
                next += "!handoff.toml\n";
            }
            // Réécrit seulement si besoin : appelé à chaque ouverture de la base.
            if next != text {
                std::fs::write(&ignore, next)?
            }
        }
    }
    Ok(dir)
}

/// Schéma de la base, par version (`PRAGMA user_version`) : chaque étape part de la précédente.
const MIGRATIONS: [&str; 15] = [
    "CREATE TABLE IF NOT EXISTS tasks (
             id TEXT PRIMARY KEY,
             slug TEXT NOT NULL UNIQUE,
             title TEXT NOT NULL,
             prompt TEXT NOT NULL,
             base_branch TEXT,
             base_sha TEXT NOT NULL,
             model TEXT,
             autonomy TEXT NOT NULL,
             session_id TEXT NOT NULL,
             created_at INTEGER NOT NULL,
             removed_at INTEGER
     );",
    "ALTER TABLE tasks ADD COLUMN attempts INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE tasks ADD COLUMN needs_human INTEGER NOT NULL DEFAULT 0;
     CREATE TABLE verifications (
         id INTEGER PRIMARY KEY AUTOINCREMENT,
         task_id TEXT NOT NULL,
         at INTEGER NOT NULL,
         fingerprint TEXT NOT NULL,
         passed INTEGER NOT NULL,
         results TEXT NOT NULL
     );
     CREATE INDEX verifications_task ON verifications (task_id, id);",
    "CREATE TABLE reviews (
         id INTEGER PRIMARY KEY AUTOINCREMENT,
         task_id TEXT NOT NULL,
         at INTEGER NOT NULL,
         fingerprint TEXT NOT NULL,
         model TEXT NOT NULL,
         review TEXT NOT NULL
     );
     CREATE INDEX reviews_task ON reviews (task_id, id);",
    "CREATE TABLE runs (
         id INTEGER PRIMARY KEY AUTOINCREMENT,
         number INTEGER NOT NULL,
         branch TEXT NOT NULL,
         target TEXT NOT NULL,
         base_sha TEXT NOT NULL,
         status TEXT NOT NULL,
         created_at INTEGER NOT NULL,
         closed_at INTEGER
     );
     CREATE TABLE run_items (
         run_id INTEGER NOT NULL,
         task_id TEXT NOT NULL,
         position INTEGER NOT NULL,
         status TEXT NOT NULL,
         message TEXT,
         results TEXT,
         sha TEXT,
         updated_at INTEGER NOT NULL,
         PRIMARY KEY (run_id, task_id)
     );",
    "CREATE TABLE graphs (
         id INTEGER PRIMARY KEY AUTOINCREMENT,
         title TEXT NOT NULL,
         objective TEXT NOT NULL,
         summary TEXT NOT NULL,
         status TEXT NOT NULL,
         config TEXT NOT NULL,
         created_at INTEGER NOT NULL,
         message TEXT
     );
     CREATE TABLE graph_nodes (
         graph_id INTEGER NOT NULL,
         node_id TEXT NOT NULL,
         position INTEGER NOT NULL,
         spec TEXT NOT NULL,
         model TEXT,
         state TEXT NOT NULL,
         attempts INTEGER NOT NULL DEFAULT 0,
         message TEXT,
         task_id TEXT,
         PRIMARY KEY (graph_id, node_id)
     );
     CREATE TABLE graph_events (
         id INTEGER PRIMARY KEY AUTOINCREMENT,
         graph_id INTEGER NOT NULL,
         node_id TEXT,
         at INTEGER NOT NULL,
         kind TEXT NOT NULL,
         text TEXT NOT NULL
     );
     CREATE INDEX graph_events_graph ON graph_events (graph_id, id);",
    "ALTER TABLE graph_nodes ADD COLUMN output TEXT;
     ALTER TABLE graph_nodes ADD COLUMN x REAL;
     ALTER TABLE graph_nodes ADD COLUMN y REAL;",
    "ALTER TABLE graph_nodes ADD COLUMN pid INTEGER;
     CREATE TABLE turns (
         id INTEGER PRIMARY KEY AUTOINCREMENT,
         kind TEXT NOT NULL,
         graph_id INTEGER,
         node_id TEXT,
         task_id TEXT,
         executor TEXT NOT NULL,
         model TEXT,
         started_at INTEGER NOT NULL,
         ended_at INTEGER,
         outcome TEXT,
         cost_usd REAL,
         input_tokens INTEGER,
         output_tokens INTEGER,
         num_turns INTEGER
     );
     CREATE INDEX turns_graph ON turns (graph_id, node_id);
     CREATE INDEX turns_task ON turns (task_id);",
    "ALTER TABLE graph_nodes ADD COLUMN executor TEXT;
     ALTER TABLE tasks ADD COLUMN executor TEXT NOT NULL DEFAULT 'claude';
     ALTER TABLE tasks ADD COLUMN executor_session TEXT;",
    // Interactivité des nœuds : relecture structurée (points à cocher), consigne de
    // l'utilisateur en attente pour un agent, points écartés (relectures suivantes).
    "ALTER TABLE graph_nodes ADD COLUMN review TEXT;
     ALTER TABLE graph_nodes ADD COLUMN instruction TEXT;
     ALTER TABLE graphs ADD COLUMN dismissed TEXT NOT NULL DEFAULT '[]';",
    // Médias des agents (captures d'écran…), copiés dans .ideuh/media (media.rs).
    "CREATE TABLE graph_media (
         id INTEGER PRIMARY KEY AUTOINCREMENT,
         graph_id INTEGER NOT NULL,
         node_id TEXT NOT NULL,
         at INTEGER NOT NULL,
         file TEXT NOT NULL,
         source TEXT NOT NULL,
         tool TEXT NOT NULL,
         size INTEGER NOT NULL,
         hash TEXT NOT NULL,
         read INTEGER NOT NULL DEFAULT 0,
         written INTEGER NOT NULL DEFAULT 0,
         received INTEGER NOT NULL DEFAULT 0,
         seen INTEGER NOT NULL DEFAULT 0
     );
     CREATE INDEX graph_media_graph ON graph_media (graph_id, node_id);",
    // Gates sur la base d'un run : échecs déjà présents, tolérés ensuite (`baseline`).
    "CREATE TABLE gate_baselines (
         sha TEXT NOT NULL,
         gate TEXT NOT NULL,
         command TEXT NOT NULL,
         failed INTEGER NOT NULL,
         failures TEXT NOT NULL,
         at INTEGER NOT NULL,
         PRIMARY KEY (sha, gate)
     );",
    // Projets à plusieurs dépôts : dépôt de chaque tâche et de chaque run (`""` : la racine).
    "ALTER TABLE tasks ADD COLUMN repo TEXT NOT NULL DEFAULT '';
     ALTER TABLE runs ADD COLUMN repo TEXT NOT NULL DEFAULT '';
     CREATE INDEX runs_repo_status ON runs (repo, status);",
    // Point de pause à la fin d'un nœud : 0 aucun, 1 posé, 2 posé sur un nœud déjà arrêté
    // (scheduler/pause_point.rs).
    "ALTER TABLE graph_nodes ADD COLUMN pause_after INTEGER NOT NULL DEFAULT 0;",
    // Arbres d'un run qui ont passé les gates activées (`gates`), exigés pour le fusionner
    // (integration/verified.rs).
    "CREATE TABLE run_verifications (
         run_id INTEGER NOT NULL,
         tree TEXT NOT NULL,
         gates TEXT NOT NULL,
         at INTEGER NOT NULL,
         PRIMARY KEY (run_id, tree)
     );",
    // Tête du run juste avant la fusion de chaque tâche (integration.rs) : la reprise après une
    // fermeture en pleine fusion y revient.
    "ALTER TABLE run_items ADD COLUMN base TEXT;",
];

/// Nombre de sauvegardes d'avant migration conservées à côté de la base.
const BACKUPS_KEPT: usize = 2;

/// Début du nom des sauvegardes, suivi de la version du schéma sauvegardé.
const BACKUP_PREFIX: &str = "ideuh.db.bak-v";

/// Attente du verrou d'écriture par une commande de l'interface ou un outil MCP.
pub(crate) const BUSY_WAIT: Duration = Duration::from_secs(5);

/// Attente du même verrou par un fil de fond de l'orchestrateur ([`patient`]).
///
/// En WAL avec `synchronous = FULL`, une écriture tient le verrou pendant ses `fsync` : disque
/// saturé (plusieurs compilations), chacun prend des secondes. SQLite attend par sondage, sans file :
/// avec quelques connexions en concurrence, l'une d'elles dépasse [`BUSY_WAIT`] alors qu'aucune n'est
/// bloquée. Personne n'attend devant un fil de fond : il patiente, sans que ce soit sans limite.
pub(crate) const BACKGROUND_BUSY_WAIT: Duration = Duration::from_secs(120);

thread_local! {
    static WAIT: std::cell::Cell<Duration> = const { std::cell::Cell::new(BUSY_WAIT) };
}

/// Tant que ce garde vit, les connexions ouvertes par ce fil ([`open_db`]) attendent le verrou
/// d'écriture jusqu'à [`BACKGROUND_BUSY_WAIT`]. SQLite attend avant d'exécuter l'instruction : rien
/// n'est rejoué, une opération non idempotente ne se fait donc jamais deux fois. Réservé aux fils de
/// fond, jamais une commande de l'interface.
#[must_use]
pub(crate) fn patient() -> Patient {
    Patient(WAIT.replace(BACKGROUND_BUSY_WAIT), std::marker::PhantomData)
}

/// Garde de [`patient`], propre à son fil (ni `Send` ni `Sync`).
pub(crate) struct Patient(Duration, std::marker::PhantomData<*const ()>);

impl Drop for Patient {
    fn drop(&mut self) {
        WAIT.set(self.0);
    }
}

/// Exécute `f` dans une transaction qui prend le verrou d'écriture dès le début : tout est écrit ou
/// rien, avec un seul `fsync` de validation. Dans une transaction déjà ouverte par l'appelant, `f`
/// en fait simplement partie.
pub(crate) fn atomic<T>(db: &Connection, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    if !db.is_autocommit() {
        return f(db);
    }
    let tx = rusqlite::Transaction::new_unchecked(db, rusqlite::TransactionBehavior::Immediate).map_err(sql)?;
    let value = f(&tx)?;
    tx.commit().map_err(sql)?;
    Ok(value)
}

pub(crate) fn open_db(root: &Path) -> Result<Connection> {
    let dir = ensure_state_dir(root)?;
    let path = dir.join("ideuh.db");
    let mut db = Connection::open(&path).map_err(sql)?;
    db.busy_timeout(WAIT.get()).map_err(sql)?;
    // Une connexion est ouverte par opération : sans ceci, la fermeture de la dernière recopie le
    // journal WAL dans la base et le supprime, `fsync` compris, sous un verrou exclusif qui arrête
    // aussi les lectures. Le journal reste sur le disque, aussi sûr, et se vide au fil des écritures
    // (point de contrôle automatique, qui ne retient pas les autres).
    db.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
        .map_err(sql)?;
    // Refus avant toute écriture, changement de journal compris : une base d'un schéma plus
    // récent reste telle quelle.
    let version = schema_version(&db)?;
    db.execute_batch("PRAGMA journal_mode = WAL;").map_err(sql)?;
    if version < MIGRATIONS.len() {
        // Plusieurs connexions s'ouvrent en même temps (onglets, commandes en parallèle) :
        // la version se relit sous le verrou d'écriture, sinon deux migrations se doublent.
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(sql)?;
        let version = schema_version(&tx)?;
        if version < MIGRATIONS.len() {
            backup(&path, version)?;
            for step in MIGRATIONS.iter().skip(version) {
                tx.execute_batch(step).map_err(sql)?;
            }
            tx.execute_batch(&format!("PRAGMA user_version = {}", MIGRATIONS.len()))
                .map_err(sql)?;
        }
        tx.commit().map_err(sql)?;
    }
    Ok(db)
}

/// Version du schéma de cette version d'IDEuh.
pub(crate) fn schema() -> usize {
    MIGRATIONS.len()
}

/// Version du schéma de la base ; erreur si elle dépasse les migrations connues.
fn schema_version(db: &Connection) -> Result<usize> {
    let version = db
        .query_row("PRAGMA user_version", [], |r| r.get::<_, usize>(0))
        .map_err(sql)?;
    if version > MIGRATIONS.len() {
        return Err(Error::NewerDatabase {
            version,
            known: MIGRATIONS.len(),
        });
    }
    Ok(version)
}

/// Copie la base d'avant migration dans `ideuh.db.bak-v<version>`, sauf si elle est neuve.
/// Appelée sous le verrou d'écriture : la copie passe par une seconde connexion, qui lit le
/// dernier état validé (journal WAL compris).
fn backup(path: &Path, version: usize) -> Result<()> {
    let db = Connection::open(path).map_err(sql)?;
    db.execute_batch("PRAGMA busy_timeout = 5000;").map_err(sql)?;
    // Les bases d'avant `user_version` sont en version 0 mais ont déjà des tables.
    let tables: i64 = db
        .query_row("SELECT count(*) FROM sqlite_master WHERE type = 'table'", [], |r| {
            r.get(0)
        })
        .map_err(sql)?;
    if tables == 0 {
        return Ok(());
    }
    let target = path.with_file_name(format!("{BACKUP_PREFIX}{version}"));
    // Copie complète avant de prendre le nom définitif : jamais de sauvegarde tronquée.
    let partial = path.with_file_name(format!("{BACKUP_PREFIX}{version}.tmp"));
    if partial.exists() {
        std::fs::remove_file(&partial)?;
    }
    let partial_name = partial
        .to_str()
        .ok_or_else(|| Error::msg("sauvegarde de la base : chemin non UTF-8"))?;
    db.execute("VACUUM INTO ?1", [partial_name])
        .map_err(|e| Error::msg(format!("sauvegarde de la base avant migration : {e}")))?;
    std::fs::rename(&partial, &target)?;
    prune_backups(path, version)
}

/// Ne garde que la sauvegarde qui vient d'être faite et les plus récentes des autres.
fn prune_backups(path: &Path, current: usize) -> Result<()> {
    let Some(dir) = path.parent() else { return Ok(()) };
    let mut others: Vec<(usize, PathBuf)> = std::fs::read_dir(dir)?
        .flatten()
        .filter_map(|entry| {
            let version = entry.file_name().to_str()?.strip_prefix(BACKUP_PREFIX)?.parse().ok()?;
            (version != current).then(|| (version, entry.path()))
        })
        .collect();
    others.sort_by_key(|(version, _)| std::cmp::Reverse(*version));
    for (_, old) in others.into_iter().skip(BACKUPS_KEPT - 1) {
        std::fs::remove_file(old)?;
    }
    Ok(())
}

pub(crate) fn sql(e: rusqlite::Error) -> Error {
    Error::Db(e)
}

fn read_row(r: &rusqlite::Row) -> rusqlite::Result<TaskRow> {
    Ok(TaskRow {
        id: r.get("id")?,
        slug: r.get("slug")?,
        title: r.get("title")?,
        prompt: r.get("prompt")?,
        base_branch: r.get("base_branch")?,
        base_sha: r.get("base_sha")?,
        model: r.get("model")?,
        autonomy: Autonomy::parse(&r.get::<_, String>("autonomy")?),
        session_id: r.get("session_id")?,
        created_at: r.get("created_at")?,
        attempts: r.get("attempts")?,
        needs_human: r.get("needs_human")?,
        executor: r.get("executor")?,
        executor_session: r.get("executor_session")?,
        repo: r.get("repo")?,
    })
}

pub(crate) fn find(db: &Connection, id: &str) -> Result<TaskRow> {
    db.query_row(
        "SELECT * FROM tasks WHERE id = ?1 AND removed_at IS NULL",
        [id],
        read_row,
    )
    .optional()
    .map_err(sql)?
    .ok_or_else(|| Error::msg("tâche introuvable"))
}

// ---------------------------------------------------------------------------
// Liste et état
// ---------------------------------------------------------------------------

pub async fn task_list(core: &Core, root: &str) -> Result<Vec<TaskInfo>> {
    let root = guard::check(core, root)?;
    blocking(move || list(&root)).await
}

pub fn list(root: &Path) -> Result<Vec<TaskInfo>> {
    // Pas encore de base (ni de tâche) : rien à créer pour une simple lecture.
    if !root.join(STATE_DIR).join("ideuh.db").exists() {
        return Ok(vec![]);
    }
    let db = open_db(root)?;
    let mut stmt = db
        .prepare("SELECT * FROM tasks WHERE removed_at IS NULL ORDER BY created_at")
        .map_err(sql)?;
    let rows = stmt
        .query_map([], read_row)
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
        .map_err(sql)?;
    // Chaque dépôt ouvert une fois pour toute la liste (une ouverture par tâche coûtait cher) ;
    // une tâche dont le dépôt a disparu du projet est omise.
    let mut repos: std::collections::HashMap<String, Option<(PathBuf, PathBuf, Repository)>> =
        std::collections::HashMap::new();
    Ok(rows
        .iter()
        .filter_map(|row| {
            let opened = repos.entry(row.repo.clone()).or_insert_with(|| {
                let (workdir, sub) = repo_paths(root, &row.repo).ok()?;
                let repo = Repository::open(&workdir).ok()?;
                Some((workdir, sub, repo))
            });
            let (workdir, sub, repo) = opened.as_ref()?;
            Some(task_info(&db, root, (workdir, sub), row, Some(repo)))
        })
        .collect())
}

/// État complet d'une tâche, recalculé (pour décider d'une action).
pub(crate) fn info(db: &Connection, root: &Path, paths: (&Path, &Path), row: &TaskRow) -> TaskInfo {
    task_info(db, root, paths, row, None)
}

/// `listed` : dépôt déjà ouvert pour une liste affichée, dont l'état des worktrees peut venir
/// du cache (voir storage.rs) ; sans lui, tout est recalculé (pour décider d'une action).
fn task_info(
    db: &Connection,
    root: &Path,
    (workdir, sub): (&Path, &Path),
    row: &TaskRow,
    listed: Option<&Repository>,
) -> TaskInfo {
    let cached = listed.is_some();
    let worktree = worktree_path(root, &row.slug);
    // Pas de `/` final quand le projet est la racine du dépôt : Claude range ses transcripts
    // sous le chemin exact du dossier, une barre en trop et la session ne serait pas retrouvée.
    let cwd = if sub.as_os_str().is_empty() {
        worktree.clone()
    } else {
        worktree.join(sub)
    };
    let branch = format!("{BRANCH_PREFIX}{}", row.slug);
    let (mut ahead, mut merged) = (0, false);
    let storage::WorktreeState {
        uncommitted,
        fingerprint: print,
    } = storage::worktree_state(root, &worktree, cached);
    let opened = if listed.is_none() {
        Repository::open(workdir).ok()
    } else {
        None
    };
    if let (Some(repo), Ok(base)) = (listed.or(opened.as_ref()), Oid::from_str(&row.base_sha))
        && let Some(tip) = repo
            .find_branch(&branch, BranchType::Local)
            .ok()
            .and_then(|b| b.get().target())
    {
        ahead = repo.graph_ahead_behind(tip, base).map(|(a, _)| a).unwrap_or(0);
        let head = repo.head().ok().and_then(|h| h.target());
        merged = ahead > 0 && head.is_some_and(|h| h == tip || repo.graph_descendant_of(h, tip).unwrap_or(false));
    }
    let started = row
        .executor
        .assistant()
        .session_started(&cwd, &row.session_id, row.executor_session.as_deref());
    let verification = last_verification(db, &row.id).ok().flatten().map(|v| VerifySummary {
        at: v.at,
        passed: v.passed,
        failed: v.results.iter().filter(|r| !r.passed).map(|r| r.name.clone()).collect(),
        current: print.as_ref().is_some_and(|f| *f == v.fingerprint),
    });
    let review = crate::reviewer::summary(db, &row.id, print.as_deref());
    let graph = db
        .query_row(
            "SELECT graph_id, node_id, state FROM graph_nodes WHERE task_id = ?1",
            [&row.id],
            |r| {
                Ok(GraphLink {
                    graph_id: r.get(0)?,
                    node_id: r.get(1)?,
                    state: r.get(2)?,
                })
            },
        )
        .optional()
        .ok()
        .flatten();
    TaskInfo {
        id: row.id.clone(),
        repo: row.repo.clone(),
        slug: row.slug.clone(),
        title: row.title.clone(),
        prompt: row.prompt.clone(),
        branch,
        cwd: cwd.slash(),
        worktree: worktree.slash(),
        base_branch: row.base_branch.clone(),
        base_sha: row.base_sha.clone(),
        model: row.model.clone(),
        autonomy: row.autonomy,
        session_id: row.session_id.clone(),
        created_at: row.created_at,
        exists: worktree.is_dir(),
        uncommitted,
        ahead,
        merged,
        unmerged: uncommitted > 0 || (ahead > 0 && !merged),
        started,
        attempts: row.attempts,
        needs_human: row.needs_human,
        verification,
        review,
        graph,
        executor: row.executor,
    }
}

/// Fichiers modifiés par la tâche depuis sa base : commits de la branche et travail en
/// cours (non commité, nouveaux fichiers compris).
pub async fn task_files(core: &Core, root: &str, id: String) -> Result<Vec<CommitFile>> {
    let root = guard::check(core, root)?;
    blocking(move || files(&root, &id)).await
}

pub fn files(root: &Path, id: &str) -> Result<Vec<CommitFile>> {
    let db = open_db(root)?;
    let row = find(&db, id)?;
    changed_files(&worktree_path(root, &row.slug), &row.base_sha)
}

/// Fichiers d'un worktree modifiés depuis une révision (commits et travail en cours).
pub(crate) fn changed_files(worktree: &Path, base_sha: &str) -> Result<Vec<CommitFile>> {
    let wt = Repository::open(worktree)?;
    let base = wt.find_commit(Oid::from_str(base_sha)?)?.tree()?;
    let mut opts = DiffOptions::new();
    opts.include_untracked(true).recurse_untracked_dirs(true);
    let mut diff = sparse::diff_to_work(&wt, &base, &mut opts)?;
    diff.find_similar(Some(git2::DiffFindOptions::new().renames(true)))?;
    let abs = |p: &Path| worktree.join(p).slash();
    let mut out: Vec<CommitFile> = diff
        .deltas()
        .filter_map(|d| {
            let path = d.new_file().path().or(d.old_file().path())?;
            let kind = match d.status() {
                Delta::Added | Delta::Untracked | Delta::Copied => ChangeKind::Added,
                Delta::Deleted => ChangeKind::Deleted,
                Delta::Renamed => ChangeKind::Renamed,
                _ => ChangeKind::Modified,
            };
            Some(CommitFile {
                path: abs(path),
                rel_path: path.slash(),
                old_path: (kind == ChangeKind::Renamed)
                    .then(|| d.old_file().path().map(abs))
                    .flatten(),
                kind,
            })
        })
        .collect();
    out.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gates;
    use crate::git_cli::{LOCAL_TIMEOUT, git};

    fn repo() -> PathBuf {
        let tmp = std::env::temp_dir().join(format!("ideuh-tasks-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        let repo = Repository::init(&tmp).unwrap();
        let mut cfg = repo.config().unwrap();
        cfg.set_str("user.name", "Test").unwrap();
        cfg.set_str("user.email", "t@t").unwrap();
        cfg.set_bool("commit.gpgsign", false).unwrap();
        // Fins de ligne telles quelles (Git pour Windows convertit par défaut).
        cfg.set_bool("core.autocrlf", false).unwrap();
        std::fs::write(tmp.join("a.txt"), "a\n").unwrap();
        std::fs::write(tmp.join("package-lock.json"), "{}").unwrap();
        std::fs::create_dir_all(tmp.join("node_modules/dep")).unwrap();
        std::fs::write(tmp.join("node_modules/dep/index.js"), "x").unwrap();
        std::fs::write(tmp.join(".gitignore"), "node_modules/\n").unwrap();
        git(&tmp, &["add", "-A"], LOCAL_TIMEOUT).unwrap();
        git(&tmp, &["commit", "-qm", "init"], LOCAL_TIMEOUT).unwrap();
        tmp
    }

    fn new(title: &str) -> NewTask {
        NewTask {
            title: title.into(),
            prompt: "Fais quelque chose".into(),
            base: None,
            model: None,
            autonomy: Autonomy::Auto,
            executor: None,
            repo: None,
            paths: Vec::new(),
        }
    }

    #[test]
    fn task_in_a_nested_repository() {
        // Racine sans dépôt, dépôt dans `api/` : la tâche y crée son worktree et sa branche.
        let root = std::env::temp_dir().join(format!("ideuh-nested-{}", uuid::Uuid::new_v4()));
        let api = root.join("api");
        std::fs::create_dir_all(&api).unwrap();
        let g = |args: &[&str]| crate::git_cli::git(&api, args, crate::git_cli::LOCAL_TIMEOUT).unwrap();
        g(&["init", "-q", "-b", "main"]);
        g(&["config", "user.email", "t@t"]);
        g(&["config", "user.name", "T"]);
        g(&["config", "commit.gpgsign", "false"]);
        std::fs::write(api.join("a.txt"), "a").unwrap();
        g(&["add", "-A"]);
        g(&["commit", "-qm", "init"]);
        let root = crate::platform::Canonicalize::canonical(root.as_path()).unwrap();

        // Sans dépôt précisé : la racine n'en est pas un.
        assert!(create(&root, new("Racine")).is_err());
        let t = create(
            &root,
            NewTask {
                repo: Some("api".into()),
                ..new("Dans l'API")
            },
        )
        .unwrap()
        .task;
        assert_eq!(t.repo, "api");
        assert_eq!(t.base_branch.as_deref(), Some("main"));
        assert!(Path::new(&t.worktree).join("a.txt").exists());
        let listed = list(&root).unwrap();
        assert_eq!(listed.iter().map(|x| x.repo.as_str()).collect::<Vec<_>>(), ["api"]);
        let branches = g(&["branch", "--list", "agent/*"]);
        assert!(branches.contains(&t.branch), "{branches}");
        remove(&root, &t.id, true).unwrap();
        assert!(list(&root).unwrap().is_empty());
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn slugs() {
        assert_eq!(
            slugify("Corriger le défilement de l'éditeur !"),
            "corriger-le-defilement-de-l-editeur"
        );
        assert_eq!(slugify("  ***  "), "tache");
        assert!(slugify(&"x".repeat(100)).len() <= 40);
    }

    #[test]
    fn task_lifecycle() {
        let root = repo();
        let created = create(&root, new("Recherche globale")).unwrap();
        let t = created.task;
        assert_eq!(t.slug, "recherche-globale");
        assert_eq!(t.branch, "agent/recherche-globale");
        assert!(Path::new(&t.worktree).join("a.txt").exists());
        // Dépendances partagées (verrou identique), sans être vues comme des modifications.
        assert!(Path::new(&t.worktree).join("node_modules/dep/index.js").exists());
        assert!(created.notes.iter().any(|n| n.contains("partagé")));
        assert_eq!((t.uncommitted, t.ahead, t.merged), (0, 0, false));

        // Le projet principal ne voit ni le worktree ni l'état d'IDEuh.
        let st = crate::git::status(&root).unwrap();
        assert!(
            st.changes.is_empty(),
            "{:?}",
            st.changes.iter().map(|c| &c.rel_path).collect::<Vec<_>>()
        );

        // Même titre : nouveau slug.
        let second = create(&root, new("Recherche globale")).unwrap().task;
        assert_eq!(second.slug, "recherche-globale-2");

        // Travail dans le worktree : visible, puis fusionné (commit automatique du reste).
        std::fs::write(Path::new(&t.worktree).join("a.txt"), "a\nb\n").unwrap();
        std::fs::write(Path::new(&t.worktree).join("neuf.txt"), "n\n").unwrap();
        let files = files(&root, &t.id).unwrap();
        let names: Vec<_> = files.iter().map(|f| (f.rel_path.as_str(), f.kind)).collect();
        assert_eq!(
            names,
            [("a.txt", ChangeKind::Modified), ("neuf.txt", ChangeKind::Added)]
        );
        assert_eq!(list(&root).unwrap()[0].uncommitted, 2);

        // Une tâche non fusionnée ne se supprime pas sans forcer.
        assert!(remove(&root, &t.id, false).is_err());
        let summary = merge(&root, &t.id).unwrap();
        assert!(summary.contains("Tâche : Recherche globale"), "{summary}");
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "a\nb\n");
        let after = list(&root).unwrap().into_iter().find(|x| x.id == t.id).unwrap();
        assert!(after.merged && after.uncommitted == 0, "{after:?}");

        // Fusionnée : suppression sans forcer ; worktree et branche disparaissent.
        remove(&root, &t.id, false).unwrap();
        assert!(!Path::new(&t.worktree).exists());
        let repo = Repository::open(&root).unwrap();
        assert!(repo.find_branch("agent/recherche-globale", BranchType::Local).is_err());
        assert_eq!(list(&root).unwrap().len(), 1);
        remove(&root, &second.id, true).unwrap();
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn verify_and_repair() {
        let root = repo();
        std::fs::create_dir_all(root.join(STATE_DIR)).unwrap();
        // Gate qui échoue tant que l'agent n'a pas créé `ok.txt`.
        std::fs::write(
            gates::gates_path(&root),
            "[[gate]]\nname = \"présence\"\ncommand = \"echo vérifie; test -f ok.txt\"\n",
        )
        .unwrap();
        let t = create(&root, new("Réparer")).unwrap().task;
        let cfg = crate::settings::Tasks::default();
        let repair = VerifyOptions {
            auto: true,
            repair: true,
        };
        let mut seen = Vec::new();
        let out = verify(&root, &t.id, &repair, &cfg, |g| seen.push(g.to_string())).unwrap();
        // Attente d'une place dans la file (autre test en parallèle) : pas une gate.
        seen.retain(|g| !crate::gates::is_queue_waiting(g) && !crate::resources::is_waiting(g));
        assert_eq!(seen, ["présence"]);
        assert!(!out.passed && !out.skipped && out.attempts == 1);
        let msg = out.repair.unwrap();
        assert!(
            msg.contains("tentative 1/3") && msg.contains(".ideuh/reports/gates-"),
            "{msg}"
        );
        // Le rapport est dans le worktree mais hors de Git.
        let listed = list(&root).unwrap();
        let info = listed.iter().find(|x| x.id == t.id).unwrap();
        assert_eq!(info.uncommitted, 0);
        let v = info.verification.as_ref().unwrap();
        assert!(!v.passed && v.current && v.failed == ["présence"]);

        // Rien n'a changé : la vérification automatique est sautée.
        let again = verify(&root, &t.id, &repair, &cfg, |_| {}).unwrap();
        assert!(again.skipped && again.attempts == 1);

        // L'agent corrige : vérification réussie, tentatives remises à zéro.
        std::fs::write(Path::new(&t.worktree).join("ok.txt"), "").unwrap();
        let fixed = verify(&root, &t.id, &repair, &cfg, |_| {}).unwrap();
        assert!(fixed.passed && fixed.attempts == 0 && fixed.repair.is_none());

        // Tentatives épuisées : la main revient à l'utilisateur.
        std::fs::remove_file(Path::new(&t.worktree).join("ok.txt")).unwrap();
        let cfg1 = crate::settings::Tasks { max_attempts: 1, ..cfg };
        let first = verify(&root, &t.id, &repair, &cfg1, |_| {}).unwrap();
        assert!(first.repair.is_some() && !first.needs_human);
        std::fs::write(Path::new(&t.worktree).join("autre.txt"), "").unwrap();
        let second = verify(&root, &t.id, &repair, &cfg1, |_| {}).unwrap();
        assert!(second.repair.is_none() && second.needs_human);

        remove(&root, &t.id, true).unwrap();
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn launch_command() {
        let root = repo();
        let t = create(
            &root,
            NewTask {
                model: Some("sonnet".into()),
                ..new("Clavier")
            },
        )
        .unwrap()
        .task;
        let mut settings = crate::settings::Settings::default();
        // Binaire existant : la CI n'a pas Claude Code.
        let existing = if cfg!(windows) {
            std::env::current_exe().unwrap().slash()
        } else {
            "/bin/sh".to_string()
        };
        settings.claude.binary = existing.clone();
        let l = launch(&root, &t.id, &settings).unwrap();
        assert_eq!(l.program, existing);
        settings.claude.binary = "/nulle/part/claude".into();
        let err = launch(&root, &t.id, &settings).unwrap_err().to_string();
        assert!(err.contains("claude introuvable"), "{err}");
        settings.claude.binary = existing;
        let l = launch(&root, &t.id, &settings).unwrap();
        assert_eq!(l.cwd, t.cwd);
        assert_eq!(
            t.cwd, t.worktree,
            "pas de / final : le transcript ne serait pas retrouvé"
        );
        assert_eq!(l.args[..2], ["--session-id".to_string(), t.session_id.clone()]);
        let joined = l.args.join(" ");
        assert!(joined.contains("--model sonnet"), "{joined}");
        assert!(joined.contains("--permission-mode auto"), "{joined}");
        // Réglages (bac à sable compris) dans un fichier propre à la tâche, pas en JSON.
        let file = &l.args[l.args.iter().position(|a| a == "--settings").unwrap() + 1];
        assert!(file.ends_with(&format!("task-{}.json", t.id)), "{file}");
        assert!(std::fs::read_to_string(file).unwrap().contains("\"sandbox\""));
        assert_eq!(l.args.last().unwrap(), "Fais quelque chose");
        assert!(!l.bypass);
        remove(&root, &t.id, true).unwrap();
        crate::test_util::remove_dir(root);
    }
}

#[cfg(test)]
mod db_tests {
    use super::*;
    use crate::i18n::{Lang, catalog};

    fn project() -> PathBuf {
        let root = std::env::temp_dir().join(format!("ideuh-db-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    /// Base telle que l'aurait laissée une version d'IDEuh au schéma `version`.
    fn base_at(root: &Path, version: usize) {
        let dir = ensure_state_dir(root).unwrap();
        let db = Connection::open(dir.join("ideuh.db")).unwrap();
        db.execute_batch("PRAGMA journal_mode = WAL;").unwrap();
        for step in &MIGRATIONS[..version] {
            db.execute_batch(step).unwrap();
        }
        db.execute_batch(&format!("PRAGMA user_version = {version}")).unwrap();
    }

    fn user_version(path: &Path) -> usize {
        Connection::open(path)
            .unwrap()
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap()
    }

    fn backups(root: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(root.join(STATE_DIR))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.starts_with(BACKUP_PREFIX))
            .collect();
        names.sort();
        names
    }

    #[test]
    fn newer_schema_is_refused_and_left_untouched() {
        let root = project();
        let dir = ensure_state_dir(&root).unwrap();
        let path = dir.join("ideuh.db");
        let newer = MIGRATIONS.len() + 1;
        Connection::open(&path)
            .unwrap()
            .execute_batch(&format!("CREATE TABLE futur (id); PRAGMA user_version = {newer}"))
            .unwrap();
        let before = std::fs::read(&path).unwrap();
        let errors = [open_db(&root).unwrap_err(), list(&root).unwrap_err()];
        for error in &errors {
            assert!(
                matches!(error, Error::NewerDatabase { version, .. } if *version == newer),
                "{error:?}"
            );
        }
        // Seul test qui déclare une langue d'interface : elle est commune au processus. Sans elle,
        // le texte d'origine ; avec elle, `app.newerDatabase`.
        let [error, _] = errors;
        assert!(
            error
                .to_string()
                .contains("version plus récente d'IDEuh, mettez IDEuh à jour")
        );
        for lang in [Lang::En, Lang::Fr] {
            crate::i18n::set_ui_lang(lang);
            let expected = catalog().translate(lang, "app.newerDatabase", &[]);
            assert_ne!(expected, "app.newerDatabase");
            assert_eq!(error.to_string(), expected);
        }
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(backups(&root).is_empty());
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn only_a_patient_thread_waits_longer() {
        let root = project();
        let wait = || -> u128 {
            open_db(&root)
                .unwrap()
                .query_row("PRAGMA busy_timeout", [], |r| r.get::<_, i64>(0))
                .unwrap() as u128
        };
        assert_eq!(wait(), BUSY_WAIT.as_millis());
        {
            let _patient = patient();
            assert_eq!(wait(), BACKGROUND_BUSY_WAIT.as_millis());
            // Les autres fils gardent leur délai.
            std::thread::scope(|s| assert_eq!(s.spawn(wait).join().unwrap(), BUSY_WAIT.as_millis()));
        }
        assert_eq!(wait(), BUSY_WAIT.as_millis());
        crate::test_util::remove_dir(root);
    }

    /// Fermer la dernière connexion ne recopie pas le journal (verrou exclusif) et ne perd rien.
    #[test]
    fn closing_the_last_connection_keeps_the_journal() {
        let root = project();
        let db = open_db(&root).unwrap();
        db.execute_batch("CREATE TABLE essai (a); INSERT INTO essai VALUES (7);")
            .unwrap();
        drop(db);
        let wal = std::fs::metadata(root.join(STATE_DIR).join("ideuh.db-wal")).unwrap();
        assert!(wal.len() > 0);
        let value: i64 = open_db(&root)
            .unwrap()
            .query_row("SELECT a FROM essai", [], |r| r.get(0))
            .unwrap();
        assert_eq!(value, 7);
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn an_atomic_write_is_all_or_nothing_and_joins_the_callers_transaction() {
        let root = project();
        let db = open_db(&root).unwrap();
        db.execute_batch("CREATE TABLE essai (a)").unwrap();
        let count = || -> i64 { db.query_row("SELECT count(*) FROM essai", [], |r| r.get(0)).unwrap() };
        let insert = |db: &Connection| db.execute("INSERT INTO essai VALUES (1)", []).map_err(sql);
        let failed = atomic(&db, |db| {
            insert(db)?;
            Err::<(), _>(Error::msg("refusé"))
        });
        assert!(failed.is_err());
        assert_eq!(count(), 0);
        atomic(&db, insert).unwrap();
        assert_eq!(count(), 1);
        // Transaction de l'appelant : c'est lui qui valide ou annule.
        db.execute_batch("BEGIN").unwrap();
        atomic(&db, insert).unwrap();
        db.execute_batch("ROLLBACK").unwrap();
        assert_eq!(count(), 1);
        drop(db);
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn new_base_is_not_backed_up() {
        let root = project();
        drop(open_db(&root).unwrap());
        drop(open_db(&root).unwrap());
        assert!(backups(&root).is_empty());
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn existing_base_is_backed_up_before_migration_two_kept() {
        let root = project();
        let dir = root.join(STATE_DIR);
        base_at(&root, 1);
        // Une ligne encore dans le journal WAL doit se retrouver dans la sauvegarde.
        let writer = Connection::open(dir.join("ideuh.db")).unwrap();
        writer
            .execute_batch(
                "INSERT INTO tasks (id, slug, title, prompt, base_sha, autonomy, session_id, created_at)
                 VALUES ('a', 'a', 'A', '', '', '', '', 0)",
            )
            .unwrap();
        drop(open_db(&root).unwrap());
        drop(writer);
        assert_eq!(backups(&root), ["ideuh.db.bak-v1"]);
        let copy = dir.join("ideuh.db.bak-v1");
        assert_eq!(user_version(&copy), 1);
        let tasks: i64 = Connection::open(&copy)
            .unwrap()
            .query_row("SELECT count(*) FROM tasks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(tasks, 1);
        assert_eq!(user_version(&dir.join("ideuh.db")), MIGRATIONS.len());

        for version in [2, 10] {
            for file in ["ideuh.db", "ideuh.db-wal", "ideuh.db-shm"] {
                let _ = std::fs::remove_file(dir.join(file));
            }
            base_at(&root, version);
            drop(open_db(&root).unwrap());
        }
        // Tri par numéro de version et non par nom : v10 est plus récente que v2.
        assert_eq!(backups(&root), ["ideuh.db.bak-v10", "ideuh.db.bak-v2"]);
        crate::test_util::remove_dir(root);
    }
}
