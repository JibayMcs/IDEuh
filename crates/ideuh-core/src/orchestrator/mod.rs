//! Orchestrateur (palier 3) : des objectifs en langage naturel, un Planner (Claude en
//! lecture seule, sortie imposée par `--json-schema`) qui produit un graphe de tâches,
//! validé par Rust (dépendances, cycles, chemins) puis approuvé par l'utilisateur avant
//! exécution par l'ordonnanceur (scheduler/).
//!
//! Ce module : le modèle (tâches planifiées, nœuds, graphes) et la validation. Le Planner
//! est dans planner.rs, l'enregistrement et l'édition des graphes dans store.rs, la prise en main
//! d'un agent par l'utilisateur dans takeover.rs.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::assistants::AssistantId;
use crate::error::{Error, Result};
use crate::platform::{Canonicalize, Slash};
use crate::tasks::Autonomy;

pub mod activity;
pub mod planner;
pub mod store;
pub mod takeover;

pub use store::{NodeEdit, NodeWarning, Planned};
pub(crate) use store::{create_graph, load_graph, save_graph, save_held};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum NodeKind {
    /// Un agent Claude dans sa branche et son worktree.
    Agent,
    /// Une commande déterministe (installation, génération de code…).
    Shell,
    /// Une décision ou une action de l'utilisateur.
    Human,
    /// Validation par l'utilisateur des changements intégrés jusque-là (accepter ou refuser).
    Approval,
    /// Vérifications sur l'état intégré (`checks`, sinon les gates du projet) : un jalon de CI.
    Check,
    /// Suite de tests lourde sur l'état intégré (`checks`, sinon `command`, sinon les gates du
    /// projet) : les tests passent un par un, jamais en même temps que d'autres vérifications.
    Test,
    /// Relecture de tout le travail intégré par un Claude en lecture seule (`goal` : ce qu'il
    /// doit regarder en priorité).
    Review,
    /// Relecture de sécurité du travail intégré : `/security-review` de Claude Code, en lecture
    /// seule (`goal` : ce qu'il doit regarder en priorité). Voir `security.rs`.
    Security,
    /// Exploration en lecture seule (`goal` : la question) : le rapport est transmis aux
    /// nœuds qui en dépendent.
    Explore,
    /// Alerte de bureau (`goal` : le message), puis le graphe continue.
    Notify,
    /// Éteint la machine (`power_off` : quand). Rien n'en dépend, et le graphe se termine sans
    /// l'attendre : voir [`crate::power`].
    Shutdown,
}

impl NodeKind {
    /// Le nœud rend une relecture : des points à corriger, écarter ou valider.
    pub fn is_review(self) -> bool {
        matches!(self, NodeKind::Review | NodeKind::Security)
    }

    /// Le nœud travaille dans un dépôt (worktree d'une tâche ou du run) ; les autres (décision,
    /// validation, alerte) n'en ont pas besoin.
    pub fn uses_repo(self) -> bool {
        !matches!(
            self,
            NodeKind::Human | NodeKind::Approval | NodeKind::Notify | NodeKind::Shutdown
        )
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LockMode {
    /// Écriture : aucune autre tâche active sur la zone.
    Exclusive,
    /// Lecture d'une zone sensible : compatible avec d'autres lectures.
    Shared,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Lock {
    /// Motif de chemins relatif au projet (`src/lib/**`, `Cargo.toml`).
    pub pattern: String,
    pub mode: LockMode,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Risk {
    Low,
    Medium,
    High,
}

/// Tâche telle que décrite par le Planner.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlannedTask {
    pub id: String,
    pub title: String,
    /// Objectif détaillé : la consigne donnée à l'agent.
    pub goal: String,
    pub kind: NodeKind,
    /// Dépôt où travaille le nœud, relatif à la racine du projet (`""` : le dépôt racine).
    #[serde(default)]
    pub repo: String,
    /// Nœud greffé par l'escalade : palier et nœud qu'il prend en relais.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub climb: Option<Climb>,
    /// Effort de raisonnement propre au nœud (low, medium, high…), avec son modèle à lui ;
    /// sinon celui du palier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Palier de départ dans l'échelle quand le graphe escalade (0 = le plus économique) :
    /// une tâche difficile démarre plus haut.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<u32>,
    /// Commande d'un nœud `shell`.
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub depends: Vec<String>,
    /// Fichiers ou motifs que la tâche prévoit de créer ou modifier.
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub locks: Vec<Lock>,
    /// Critères d'acceptation vérifiables.
    #[serde(default)]
    pub acceptance: Vec<String>,
    /// Commandes de vérification propres à la tâche (en plus des gates du projet).
    #[serde(default)]
    pub checks: Vec<String>,
    /// Dossiers en lecture seule pour l'agent (absolus, ou `~/…`), en plus de ceux du graphe.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read_only_paths: Vec<String>,
    /// Quand éteindre, pour un nœud `shutdown`.
    #[serde(default, skip_serializing_if = "crate::power::PowerOff::is_default")]
    pub power_off: crate::power::PowerOff,
    pub risk: Risk,
}

/// Montée d'un palier (orchestration en escalade).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Climb {
    /// Palier de l'échelle de l'exécuteur (0 = le plus économique).
    pub rung: u32,
    /// Nœud qui a buté, pris en relais (même tâche, même session).
    pub from: String,
    /// Ce qui a déclenché la montée (vérifications, relecture, intégration).
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    /// Titre court du graphe.
    pub title: String,
    /// Approche retenue, en quelques phrases.
    pub summary: String,
    pub tasks: Vec<PlannedTask>,
}

// ---------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------

/// Chemin ou motif relatif au projet, sans remontée (`..`) ni chemin absolu.
fn valid_pattern(p: &str) -> bool {
    let p = p.trim();
    !p.is_empty()
        && !Path::new(p).is_absolute()
        // Sous Windows, `/etc` ou `C:x` ne sont pas « absolus » mais sortent quand même du projet.
        && !Path::new(p)
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
}

/// Séparateurs acceptés après `~` : `/`, et aussi `\` sous Windows (`~\projet`).
#[cfg(windows)]
const HOME_SEPARATORS: &[char] = &['/', '\\'];
#[cfg(not(windows))]
const HOME_SEPARATORS: &[char] = &['/'];

/// Caractères de motif des règles de permission (`Edit(//chemin/**)`) : dans un nom de dossier,
/// ils seraient lus comme un motif et la règle pourrait ne plus couvrir le dossier.
const PATTERN_CHARS: &[char] = &['*', '?', '[', ']', '{', '}'];

/// Dossier en lecture seule tel qu'il est donné à l'agent : `~` développé, absolu, existant,
/// canonique (liens symboliques et `..` résolus), sans caractère de motif, et hors du projet
/// `root` (dépôt, worktrees des tâches, dossier de build partagé).
pub fn resolve_read_only(path: &str, root: &Path) -> std::result::Result<PathBuf, String> {
    let p = path.trim();
    let dir = match p
        .strip_prefix('~')
        .filter(|r| r.is_empty() || r.starts_with(HOME_SEPARATORS))
    {
        Some(rest) => dirs::home_dir()
            .ok_or_else(|| format!("« {p} » : dossier personnel introuvable"))?
            .join(rest.trim_start_matches(HOME_SEPARATORS)),
        None => PathBuf::from(p),
    };
    if !dir.is_absolute() {
        return Err(format!("« {p} » : chemin absolu attendu (ou ~/…)"));
    }
    if !dir.is_dir() {
        return Err(format!("dossier en lecture seule introuvable : « {p} »"));
    }
    let dir = dir
        .canonical()
        .map_err(|e| format!("« {p} » : chemin illisible ({e})"))?;
    let name = format!("{p} {}", dir.display());
    if let Some(c) = name.chars().find(|c| PATTERN_CHARS.contains(c)) {
        return Err(format!(
            "« {p} » : le caractère « {c} » est un caractère de motif (* ? [ ] {{ }}) dans les règles \
             d'écriture, la lecture seule ne serait pas garantie ; renommez le dossier"
        ));
    }
    if let Some(why) = inside_project(&dir, root) {
        return Err(format!(
            "« {p} » {why} : un dossier en lecture seule doit rester hors du dépôt du projet, des \
             worktrees des tâches et du dossier de build partagé"
        ));
    }
    Ok(dir)
}

/// Lien du dossier canonique `dir` avec le projet `root` (racine du dépôt, dossier des
/// worktrees, worktree d'une tâche, dossier de build partagé), ou rien s'il en est séparé.
fn inside_project(dir: &Path, root: &Path) -> Option<String> {
    use crate::tasks::storage::SHARED_TARGET;
    let root = root.canonical().unwrap_or_else(|_| root.to_path_buf());
    // Ancien dossier compris tant que la migration y a laissé des worktrees.
    let found = crate::tasks::worktree_dirs(&root)
        .into_iter()
        .find_map(|w| dir.strip_prefix(&w).ok().map(|rest| (w, rest.to_path_buf())));
    if let Some((worktrees, rest)) = found {
        let mut parts = rest.components();
        return Some(match (parts.next(), parts.next()) {
            (None, _) => format!(
                "est le dossier des worktrees des tâches ({})",
                worktrees.strip_prefix(&root).unwrap_or(&worktrees).slash()
            ),
            (Some(first), deeper) => {
                let what = if first.as_os_str() == SHARED_TARGET {
                    "le dossier de build partagé"
                } else {
                    "le worktree d'une tâche"
                };
                format!("{} {what}", if deeper.is_some() { "se trouve dans" } else { "est" })
            }
        });
    }
    let why = if dir == root {
        "est la racine du dépôt du projet"
    } else if root.starts_with(dir) {
        "contient le dépôt du projet et les worktrees de ses tâches"
    } else if dir.starts_with(&root) {
        "se trouve dans le dépôt du projet"
    } else {
        return None;
    };
    Some(why.into())
}

/// Dossiers en lecture seule d'un agent du projet `root` : ceux du graphe, puis ceux du nœud,
/// cumulés sans doublon et résolus. Erreur explicite pour un dossier absent ou refusé.
pub fn read_only_dirs(root: &Path, graph: &[String], node: &[String]) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for p in graph.iter().chain(node).filter(|p| !p.trim().is_empty()) {
        let dir = resolve_read_only(p, root).map_err(Error::msg)?.slash();
        if !out.contains(&dir) {
            out.push(dir);
        }
    }
    Ok(out)
}

/// Dossiers en lecture seule du nœud `node` d'un graphe du projet `root` (réglages du graphe compris).
pub fn read_only_of(root: &Path, graph: &Graph, node: &str) -> Result<Vec<String>> {
    let own = graph
        .nodes
        .iter()
        .find(|n| n.id == node)
        .map_or(&[][..], |n| n.read_only_paths.as_slice());
    read_only_dirs(root, &graph.config.read_only_paths, own)
}

/// La lecture seule est garantie : autonomie « auto », hors Windows. En « auto », la protection
/// est réelle : règles d'écriture et bac à sable de Claude ; bac à sable workspace-write de
/// Codex, qui n'écrit que dans le worktree et le dossier de build partagé. En « bypass » ou
/// « edits », elle ne repose que sur la consigne et sur les règles d'écriture. Sous Windows
/// natif, Claude Code n'a pas de bac à sable (« On native Windows, Claude Code runs commands
/// unsandboxed ») : ses commandes peuvent écrire même en « auto ».
pub fn read_only_guaranteed(autonomy: Autonomy) -> bool {
    autonomy == Autonomy::Auto && !cfg!(windows)
}

/// Avertissement des dossiers en lecture seule quand elle n'est pas garantie (rien sinon).
pub fn read_only_warning(autonomy: Autonomy) -> Option<&'static str> {
    if read_only_guaranteed(autonomy) {
        return None;
    }
    #[cfg(windows)]
    let warning = "Dossiers en lecture seule : sous Windows, Claude Code n'a pas de bac à sable, la \
                   lecture seule n'est pas garantie pour les commandes des agents, même en autonomie \
                   « auto » : elle ne repose que sur leur consigne et sur leurs règles d'écriture.";
    #[cfg(not(windows))]
    let warning = "Dossiers en lecture seule : hors autonomie « auto », la lecture seule ne repose que \
                   sur la consigne de l'agent et sur ses règles d'écriture, sans garantie. Seule \
                   l'autonomie « auto » la garantit.";
    Some(warning)
}

/// Problèmes du plan (vide = valide) : identifiants, dépendances, cycles, chemins, nœuds shell,
/// dépôts (`repos` : ceux du projet `root`).
pub fn validate(plan: &Plan, root: &Path, repos: &[String]) -> Vec<String> {
    let mut errors = Vec::new();
    if plan.tasks.is_empty() {
        errors.push("le plan ne contient aucune tâche".into());
    }
    let mut ids = HashSet::new();
    for t in &plan.tasks {
        if t.id.trim().is_empty() || !ids.insert(t.id.as_str()) {
            errors.push(format!("identifiant de tâche vide ou en double : « {} »", t.id));
        }
        if t.title.trim().is_empty() {
            errors.push(format!("{} : titre vide", t.id));
        }
        if t.title.contains(crate::templates::PLACEHOLDER) || t.goal.contains(crate::templates::PLACEHOLDER) {
            errors.push(format!(
                "{} : {} à remplacer (saisissez l'objectif du graphe)",
                t.id,
                crate::templates::PLACEHOLDER
            ));
        }
        if t.kind.uses_repo() && !repos.contains(&t.repo) {
            errors.push(if t.repo.is_empty() {
                format!(
                    "{} : dépôt à choisir (le projet en contient plusieurs : {})",
                    t.id,
                    repos.join(", ")
                )
            } else {
                format!("{} : dépôt inconnu « {} »", t.id, t.repo)
            });
        }
        if t.kind == NodeKind::Shell && t.command.as_deref().is_none_or(|c| c.trim().is_empty()) {
            errors.push(format!("{} : tâche shell sans commande", t.id));
        }
        if t.kind == NodeKind::Shutdown && t.depends.is_empty() && t.power_off.is_default() {
            errors.push(format!(
                "{} : dire quand éteindre (une heure, après la fusion, ou un lien depuis un nœud)",
                t.id
            ));
        }
        for p in t.paths.iter().chain(t.locks.iter().map(|l| &l.pattern)) {
            if !valid_pattern(p) {
                errors.push(format!(
                    "{} : chemin invalide « {p} » (relatif au projet, sans ..)",
                    t.id
                ));
            }
        }
        // Un verrou invalide ferait refuser toutes les écritures des autres tâches (hook) :
        // refusé dès la création du plan.
        for l in &t.locks {
            if let Err(e) = globset::Glob::new(&l.pattern) {
                errors.push(format!(
                    "{} : verrou « {} » n'est pas un motif valide ({e})",
                    t.id, l.pattern
                ));
            }
        }
        for p in &t.read_only_paths {
            if let Err(e) = resolve_read_only(p, root) {
                errors.push(format!("{} : {e}", t.id));
            }
        }
    }
    for t in &plan.tasks {
        for d in &t.depends {
            if d == &t.id {
                errors.push(format!("{} dépend d'elle-même", t.id));
            } else if !ids.contains(d.as_str()) {
                errors.push(format!("{} dépend d'une tâche inconnue « {d} »", t.id));
            } else if plan.tasks.iter().any(|o| o.id == *d && o.kind == NodeKind::Shutdown) {
                errors.push(format!(
                    "{} dépend de l'extinction « {d} » : rien ne vient après elle",
                    t.id
                ));
            }
        }
    }
    if let Some(cycle) = find_cycle(&plan.tasks) {
        errors.push(format!("dépendances circulaires : {}", cycle.join(" → ")));
    }
    errors
}

/// Projet à un seul dépôt : tous les nœuds y travaillent (y compris quand ce dépôt est dans un
/// sous-dossier, ou quand le Planner a rempli `repo` sans objet, ce que la sortie stricte de
/// Codex l'oblige à faire).
pub(crate) fn default_repo(tasks: &mut [PlannedTask], repos: &[String]) {
    if let [only] = repos {
        for t in tasks.iter_mut() {
            t.repo = only.clone();
        }
    }
}

/// Un cycle de dépendances, s'il y en a un (parcours en profondeur).
fn find_cycle(tasks: &[PlannedTask]) -> Option<Vec<String>> {
    let deps: HashMap<&str, Vec<&str>> = tasks
        .iter()
        .map(|t| (t.id.as_str(), t.depends.iter().map(String::as_str).collect()))
        .collect();
    // 0 = non visité, 1 = en cours, 2 = terminé.
    let mut state: HashMap<&str, u8> = HashMap::new();
    let mut path: Vec<&str> = Vec::new();
    fn visit<'a>(
        n: &'a str,
        deps: &HashMap<&'a str, Vec<&'a str>>,
        state: &mut HashMap<&'a str, u8>,
        path: &mut Vec<&'a str>,
    ) -> Option<Vec<String>> {
        match state.get(n) {
            Some(2) => return None,
            Some(1) => {
                let start = path.iter().position(|p| *p == n).unwrap_or(0);
                let mut cycle: Vec<String> = path[start..].iter().map(|s| s.to_string()).collect();
                cycle.push(n.to_string());
                return Some(cycle);
            }
            _ => {}
        }
        state.insert(n, 1);
        path.push(n);
        for d in deps.get(n).into_iter().flatten() {
            if deps.contains_key(d)
                && let Some(c) = visit(d, deps, state, path)
            {
                return Some(c);
            }
        }
        path.pop();
        state.insert(n, 2);
        None
    }
    for t in tasks {
        if let Some(c) = visit(&t.id, &deps, &mut state, &mut path) {
            return Some(c);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Planner
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Graphes
// ---------------------------------------------------------------------------

/// Qui vérifie le travail des agents.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum VerifyMode {
    /// Chaque agent vérifie ce qu'il touche pendant son tour ; IDEuh ne relance rien derrière lui
    /// ni à l'intégration : la suite complète tourne dans un nœud final.
    Final,
    /// IDEuh vérifie chaque nœud, puis l'état intégré. Mode des graphes enregistrés sans ce champ.
    Each,
}

/// Réglages d'exécution, choisis sur l'écran d'approbation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct GraphConfig {
    pub planner_model: String,
    /// Modèle des agents (chaque tâche peut le remplacer).
    pub agent_model: String,
    /// Tâches menées de front.
    pub parallelism: u32,
    pub autonomy: Autonomy,
    /// Pause automatique quand une limite du quota Claude atteint ce pourcentage (0 = jamais).
    pub pause_at: u32,
    /// Exécuteur des agents (chaque tâche peut le remplacer).
    #[serde(deserialize_with = "crate::assistants::stored_id")]
    pub executor: AssistantId,
    /// Assistant du Planner (replanification).
    #[serde(deserialize_with = "crate::assistants::stored_id")]
    pub planner_executor: AssistantId,
    /// Escalade des agents (échelle de modèles des préférences).
    pub escalate: bool,
    pub verify: VerifyMode,
    /// Dossiers en lecture seule pour tous les agents du graphe (absolus, ou `~/…`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read_only_paths: Vec<String>,
    /// Relecture de sécurité ajoutée au lancement s'il n'y en a pas (nœud `security`).
    pub security_review: bool,
}

impl GraphConfig {
    /// Réglages d'un nouveau graphe : modèles et autonomie des préférences (`[tasks]`).
    pub fn defaults() -> Self {
        #[cfg(not(test))]
        if let Ok(s) = crate::settings::load_or_create() {
            let pick = |v: &str, d: &str| {
                if v.trim().is_empty() {
                    d.to_string()
                } else {
                    v.trim().to_string()
                }
            };
            let d = Self::default();
            return Self {
                agent_model: pick(&s.tasks.agent_model, &d.agent_model),
                planner_model: pick(&s.tasks.planner_model, &d.planner_model),
                autonomy: s.tasks.autonomy,
                executor: s.assistants.agents,
                planner_executor: s.assistants.planner,
                escalate: s.assistants.escalation,
                verify: VerifyMode::Final,
                ..d
            };
        }
        Self {
            verify: VerifyMode::Final,
            ..Self::default()
        }
    }
}

impl Default for GraphConfig {
    fn default() -> Self {
        Self {
            planner_model: "opus".into(),
            agent_model: "sonnet".into(),
            parallelism: 2,
            autonomy: Autonomy::Auto,
            pause_at: 90,
            executor: AssistantId::default(),
            planner_executor: AssistantId::default(),
            escalate: false,
            // Sert aux champs absents d'un graphe enregistré : comportement d'avant.
            verify: VerifyMode::Each,
            read_only_paths: vec![],
            security_review: false,
        }
    }
}

crate::sql_enum::sql_enum! {
    /// État d'exécution d'un nœud.
    pub enum NodeState {
        /// Dépendances pas encore intégrées.
        Pending = "pending",
        Ready = "ready",
        Running = "running",
        Verifying = "verifying",
        Repairing = "repairing",
        Reviewing = "reviewing",
        /// Dans la file d'intégration.
        Queued = "queued",
        Integrating = "integrating",
        /// Intégré à la branche du run (ou terminé, pour un nœud sans code).
        Merged = "merged",
        /// Refusé par l'utilisateur.
        Failed = "failed",
        /// Arrêté en attente de l'utilisateur.
        Blocked = "blocked",
        Skipped = "skipped",
        /// A buté : un nœud greffé (palier supérieur) a pris le relais.
        Escalated = "escalated",
    }
}

impl NodeState {
    /// États qui occupent une place : un fil est en cours pour le nœud.
    pub const ACTIVE: [NodeState; 6] = [
        NodeState::Running,
        NodeState::Verifying,
        NodeState::Repairing,
        NodeState::Reviewing,
        NodeState::Queued,
        NodeState::Integrating,
    ];

    pub fn is_active(self) -> bool {
        Self::ACTIVE.contains(&self)
    }

    /// Occupe une place de parallélisme d'agent, pour un nœud dont le fil tourne : pas quand le
    /// travail rendu attend les gates ou la file d'intégration.
    pub fn holds_slot(self) -> bool {
        !matches!(self, NodeState::Verifying | NodeState::Queued | NodeState::Integrating)
    }

    /// Libère les dépendants.
    pub fn is_done(self) -> bool {
        matches!(self, NodeState::Merged | NodeState::Skipped | NodeState::Escalated)
    }

    /// Pas encore démarré : modifiable et supprimable.
    pub fn is_editable(self) -> bool {
        matches!(self, NodeState::Pending | NodeState::Ready)
    }

    /// Compté comme fusionné dans l'avancement d'un graphe (liste des graphes et en-tête du
    /// natif). Un nœud ignoré ne retient plus rien. La requête SQL de `list_graphs` suit la même
    /// règle : la modifier ici impose de la modifier aussi là.
    pub fn counts_as_merged(self) -> bool {
        matches!(self, NodeState::Merged | NodeState::Skipped)
    }
}

crate::sql_enum::sql_enum! {
    /// État d'un graphe.
    pub enum GraphStatus {
        Draft = "draft",
        Running = "running",
        Paused = "paused",
        Done = "done",
        Cancelled = "cancelled",
        /// Supprimé (masqué, ses tâches restent).
        Deleted = "deleted",
    }
}

impl GraphStatus {
    /// Le graphe se modifie : en entier en brouillon, ses nœuds pas encore démarrés quand il
    /// tourne ou qu'il est en pause.
    pub fn is_editable(self) -> bool {
        matches!(self, GraphStatus::Draft | GraphStatus::Running | GraphStatus::Paused)
    }

    /// Le plan peut avoir des problèmes à montrer. Un graphe qui tourne n'en a pas : le lancement
    /// et chaque modification à chaud les refusent.
    pub fn may_be_invalid(self) -> bool {
        matches!(self, GraphStatus::Draft | GraphStatus::Paused)
    }
}

/// Nœud du graphe : la tâche planifiée et son exécution.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphNode {
    #[serde(flatten)]
    pub task: PlannedTask,
    /// Modèle propre à ce nœud (sinon celui du graphe).
    pub model: Option<String>,
    /// Exécuteur propre à ce nœud (sinon celui du graphe).
    pub executor: Option<AssistantId>,
    pub state: NodeState,
    pub attempts: u32,
    pub message: Option<String>,
    /// Tâche parallèle créée pour l'exécuter (palier 1).
    pub task_id: Option<String>,
    /// Résultat du nœud : rapport d'exploration, de relecture, de vérification.
    pub output: Option<String>,
    /// Position choisie dans l'éditeur (sinon disposition automatique).
    pub x: Option<f64>,
    pub y: Option<f64>,
    /// Relecture structurée d'un nœud `review` (points à cocher pour la correction).
    pub review: Option<crate::reviewer::Review>,
    /// Consigne de l'utilisateur, transmise à l'agent au prochain lancement du nœud.
    pub instruction: Option<String>,
    /// Point de pause : le graphe se met en pause quand ce nœud se termine.
    pub pause_after: bool,
    /// L'ordonnanceur a lancé son fil : démarré, même si `state` est encore « prêt ». Rempli pour
    /// l'interface ; toujours faux dans un graphe lu de la base seule.
    pub launched: bool,
    /// Dernier changement d'état (secondes Unix) : chronos de l'interface.
    pub since: Option<i64>,
}

impl GraphNode {
    /// Exécuteur de l'agent du nœud.
    pub fn executor_in(&self, config: &GraphConfig) -> AssistantId {
        self.executor.unwrap_or(config.executor)
    }

    /// Palier du nœud dans l'échelle de son exécuteur, et ce palier : celui de sa montée, sinon
    /// le premier quand le graphe escalade (un modèle choisi pour le nœud n'escalade pas).
    pub fn rung_in(
        &self,
        config: &GraphConfig,
        assistants: &crate::settings::Assistants,
    ) -> Option<(u32, crate::settings::Rung)> {
        let assistant = self.executor_in(config).assistant();
        let ladder = assistant.ladder(assistants);
        let index = match &self.climb {
            Some(c) => c.rung,
            // Palier de départ demandé, borné à l'échelle (le dernier attend toujours un accord :
            // on ne démarre jamais dessus).
            None if config.escalate && self.model.is_none() && self.kind.uses_repo() => {
                // Avec un seul palier (le dernier), rien ne démarre sans accord : pas de départ.
                let last_free = ladder.len().checked_sub(2)? as u32;
                self.tier.unwrap_or(0).min(last_free)
            }
            None => return None,
        };
        ladder.get(index as usize).map(|r| (index, r.clone()))
    }

    /// Modèle de l'agent du nœud ; `None` : celui par défaut de l'exécuteur (un alias de
    /// Claude ne veut rien dire pour Codex ou un modèle local).
    pub fn agent_model(&self, config: &GraphConfig) -> Option<String> {
        let model = self.model.as_deref().unwrap_or(&config.agent_model);
        self.executor_in(config).assistant().agent_model(model)
    }
}

impl std::ops::Deref for GraphNode {
    type Target = PlannedTask;
    fn deref(&self) -> &PlannedTask {
        &self.task
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Graph {
    pub id: i64,
    pub title: String,
    pub objective: String,
    pub summary: String,
    pub status: GraphStatus,
    pub config: GraphConfig,
    pub created_at: i64,
    pub message: Option<String>,
    pub nodes: Vec<GraphNode>,
    /// Points de relecture écartés par l'utilisateur : les relectures suivantes ne les
    /// relèvent plus.
    pub dismissed: Vec<Dismissed>,
    /// Runs où ses tâches ont été intégrées (le dernier par dépôt), et ce qu'ils sont devenus
    /// (ouverts, fusionnés…).
    pub landings: Vec<Landing>,
}

/// Devenir du travail d'un graphe dans un dépôt : le dernier run où ses tâches ont été intégrées.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Landing {
    /// Dépôt du run.
    pub repo: String,
    pub run: i64,
    pub status: crate::integration::RunStatus,
    pub target: String,
}

/// Point de relecture écarté (faux positif, hors du dépôt, déjà fait…).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Dismissed {
    pub title: String,
    pub file: String,
    pub reason: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphSummary {
    pub id: i64,
    pub title: String,
    pub status: GraphStatus,
    pub created_at: i64,
    pub nodes: usize,
    pub merged: usize,
    /// Coût des appels aux agents (équivalent API, quand l'exécuteur le donne).
    pub cost_usd: f64,
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    #[test]
    fn saved_graphs_verify_each_node_and_new_ones_at_the_end() {
        let saved: GraphConfig = serde_json::from_str(r#"{ "parallelism": 3 }"#).unwrap();
        assert_eq!(saved.verify, VerifyMode::Each);
        assert_eq!(GraphConfig::defaults().verify, VerifyMode::Final);
        let json = serde_json::to_string(&GraphConfig::defaults()).unwrap();
        assert!(json.contains(r#""verify":"final""#), "{json}");
        assert_eq!(
            serde_json::from_str::<GraphConfig>(&json).unwrap().verify,
            VerifyMode::Final
        );
    }

    pub(super) fn task(id: &str, deps: &[&str]) -> PlannedTask {
        PlannedTask {
            id: id.into(),
            title: format!("Tâche {id}"),
            goal: "faire".into(),
            kind: NodeKind::Agent,
            repo: String::new(),
            climb: None,
            effort: None,
            tier: None,
            command: None,
            depends: deps.iter().map(|d| d.to_string()).collect(),
            paths: vec!["src/**".into()],
            locks: vec![Lock {
                pattern: "src/a.ts".into(),
                mode: LockMode::Exclusive,
            }],
            acceptance: vec![],
            checks: vec![],
            read_only_paths: vec![],
            power_off: Default::default(),
            risk: Risk::Low,
        }
    }

    pub(super) fn plan(tasks: Vec<PlannedTask>) -> Plan {
        Plan {
            title: "t".into(),
            summary: "s".into(),
            tasks,
        }
    }

    fn root() -> Vec<String> {
        vec![String::new()]
    }

    /// Projet fictif des plans sans dossier en lecture seule.
    fn project() -> &'static Path {
        Path::new("/projet")
    }

    #[test]
    fn rung_in_never_starts_on_the_last_rung() {
        use crate::settings::Assistants;
        let node = |tier: Option<u32>| GraphNode {
            task: PlannedTask { tier, ..task("a", &[]) },
            model: None,
            executor: None,
            state: NodeState::Pending,
            attempts: 0,
            message: None,
            task_id: None,
            output: None,
            x: None,
            y: None,
            review: None,
            instruction: None,
            pause_after: false,
            launched: false,
            since: None,
        };
        let config = GraphConfig {
            escalate: true,
            ..Default::default()
        };
        let rung = |m: &str| crate::settings::Rung {
            model: m.into(),
            ..Default::default()
        };
        // Un seul palier, c'est le dernier : il attend l'accord, on ne démarre donc pas dessus.
        let one = Assistants {
            claude_ladder: vec![rung("opus")],
            ..Default::default()
        };
        assert!(node(None).rung_in(&config, &one).is_none());
        assert!(node(Some(3)).rung_in(&config, &one).is_none());
        // Deux paliers : le départ reste sur le premier, même demandé plus haut.
        let two = Assistants {
            claude_ladder: vec![rung("haiku"), rung("opus")],
            ..Default::default()
        };
        assert_eq!(
            node(Some(5)).rung_in(&config, &two).map(|(i, r)| (i, r.model)),
            Some((0, "haiku".into()))
        );
        // Trois paliers : le départ demandé est borné au deuxième (le dernier reste réservé).
        let three = Assistants {
            claude_ladder: vec![rung("haiku"), rung("sonnet"), rung("opus")],
            ..Default::default()
        };
        assert_eq!(node(Some(5)).rung_in(&config, &three).map(|(i, _)| i), Some(1));
    }

    #[test]
    fn validates_dependencies_and_paths() {
        assert!(validate(&plan(vec![task("t1", &[]), task("t2", &["t1"])]), project(), &root()).is_empty());
        let errs = validate(&plan(vec![task("t1", &["t9"]), task("t1", &[])]), project(), &root());
        assert!(errs.iter().any(|e| e.contains("inconnue « t9 »")), "{errs:?}");
        assert!(errs.iter().any(|e| e.contains("en double")), "{errs:?}");
        let errs = validate(
            &plan(vec![task("a", &["c"]), task("b", &["a"]), task("c", &["b"])]),
            project(),
            &root(),
        );
        assert!(
            errs.iter().any(|e| e.contains("circulaires : a → c → b → a")),
            "{errs:?}"
        );
        let mut bad = task("t1", &[]);
        bad.paths = vec!["../secret".into(), "/etc/passwd".into()];
        bad.kind = NodeKind::Shell;
        let errs = validate(&plan(vec![bad]), project(), &root());
        assert_eq!(errs.len(), 3, "{errs:?}");
    }

    #[test]
    fn refuses_locks_that_are_not_patterns() {
        let mut t = task("t1", &[]);
        t.locks = vec![Lock {
            pattern: "src/[".into(),
            mode: LockMode::Exclusive,
        }];
        let errs = validate(&plan(vec![t]), project(), &root());
        assert!(errs.iter().any(|e| e.contains("verrou « src/[ »")), "{errs:?}");
    }

    #[test]
    fn validates_repositories() {
        let repos = vec!["api".to_string(), "front".to_string()];
        let mut a = task("t1", &[]);
        a.repo = "api".into();
        let mut human = task("h", &["t1"]);
        human.kind = NodeKind::Human;
        assert!(validate(&plan(vec![a.clone(), human.clone()]), project(), &repos).is_empty());
        // Sans dépôt racine : à choisir ; dépôt inexistant : refusé ; un nœud humain n'en a pas.
        let errs = validate(&plan(vec![task("t1", &[]), human]), project(), &repos);
        assert!(errs.len() == 1 && errs[0].contains("dépôt à choisir"), "{errs:?}");
        a.repo = "docs".into();
        let errs = validate(&plan(vec![a]), project(), &repos);
        assert!(errs.iter().any(|e| e.contains("dépôt inconnu « docs »")), "{errs:?}");
    }

    #[test]
    fn read_only_paths_accumulate_and_expand() {
        let base = std::env::temp_dir().join(format!("ideuh-ro-{}", std::process::id()));
        let (a, b) = (base.join("a"), base.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        // Réglages du graphe puis du nœud, cumulés ; un doublon (avec une barre finale) ne compte qu'une fois.
        let graph = vec![a.to_string_lossy().into_owned(), format!("{}/", a.display())];
        let node = vec![b.to_string_lossy().into_owned(), "  ".into()];
        let (a, b) = (a.canonical().unwrap(), b.canonical().unwrap());
        assert_eq!(
            read_only_dirs(project(), &graph, &node).unwrap(),
            vec![a.slash(), b.slash()]
        );
        // `~` désigne le dossier personnel.
        if let Some(home) = dirs::home_dir().and_then(|h| h.canonical().ok()) {
            assert_eq!(resolve_read_only("~", project()).unwrap(), home);
            assert_eq!(resolve_read_only("~/", project()).unwrap(), home);
            // `~\` : accepté sous Windows seulement (ailleurs, `\` est un caractère de nom).
            assert_eq!(resolve_read_only(r"~\", project()).is_ok(), cfg!(windows));
        }
        // Un dossier absent est refusé explicitement, comme un chemin relatif.
        let missing = base.join("absent").to_string_lossy().into_owned();
        let err = read_only_dirs(project(), &[], &[missing]).unwrap_err().to_string();
        assert!(err.contains("introuvable"), "{err}");
        assert!(read_only_dirs(project(), &["relatif".into()], &[]).is_err());
        // Avertissement : seule l'autonomie auto garantit la lecture seule, et jamais sous Windows.
        assert_eq!(read_only_warning(Autonomy::Auto).is_some(), cfg!(windows));
        assert!(read_only_warning(Autonomy::Bypass).is_some_and(|w| w.contains("auto")));
        assert!(read_only_warning(Autonomy::Edits).is_some());
        // La validation du plan le signale par nœud.
        let mut t = task("t1", &[]);
        t.read_only_paths = vec![base.join("absent").to_string_lossy().into_owned()];
        let errs = validate(&plan(vec![t]), project(), &root());
        assert!(
            errs.iter()
                .any(|e| e.starts_with("t1 : dossier en lecture seule introuvable")),
            "{errs:?}"
        );
        crate::test_util::remove_dir(base);
    }

    #[test]
    fn read_only_paths_are_canonical() {
        let base = std::env::temp_dir().join(format!("ideuh-ro-canon-{}", std::process::id()));
        let (a, b) = (base.join("a"), base.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        // « .. » résolu : `a/../b` désigne `b`, et la règle d'écriture porte sur le chemin réel.
        let dotted = a.join("..").join("b").to_string_lossy().into_owned();
        let b = b.canonical().unwrap();
        assert_eq!(resolve_read_only(&dotted, project()).unwrap(), b);
        let dirs = read_only_dirs(project(), &[dotted], &[]).unwrap();
        assert!(!dirs[0].contains(".."), "{dirs:?}");
        // Lien symbolique résolu vers sa cible.
        #[cfg(unix)]
        {
            let link = base.join("lien");
            std::os::unix::fs::symlink(&b, &link).unwrap();
            assert_eq!(resolve_read_only(&link.to_string_lossy(), project()).unwrap(), b);
        }
        crate::test_util::remove_dir(base);
    }

    #[test]
    fn read_only_paths_refuse_pattern_characters() {
        let base = std::env::temp_dir().join(format!("ideuh-ro-glob-{}", std::process::id()));
        // `?` et `*` sont interdits dans les noms de fichiers sous Windows.
        let names: &[&str] = if cfg!(windows) {
            &["a[b]", "a{b}"]
        } else {
            &["a*b", "a?b", "a[b]", "a{b}"]
        };
        for name in names {
            let dir = base.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            let err = resolve_read_only(&dir.to_string_lossy(), project()).unwrap_err();
            assert!(err.contains("caractère de motif") && err.contains("renommez"), "{err}");
        }
        crate::test_util::remove_dir(base);
    }

    #[test]
    fn read_only_paths_stay_out_of_the_project() {
        use crate::tasks::{WORKTREES_DIR, storage::SHARED_TARGET};
        let base = std::env::temp_dir().join(format!("ideuh-ro-proj-{}", std::process::id()));
        let root = base.join("projet");
        let worktrees = root.join(WORKTREES_DIR);
        let task_dir = worktrees.join("tache");
        let target = worktrees.join(SHARED_TARGET);
        for d in [task_dir.join("src"), target.join("debug"), root.join("docs")] {
            std::fs::create_dir_all(d).unwrap();
        }
        let refused = |dir: &Path, why: &str| {
            let err = resolve_read_only(&dir.to_string_lossy(), &root).unwrap_err();
            assert!(err.contains(why) && err.contains("hors du dépôt du projet"), "{err}");
        };
        refused(&root, "est la racine du dépôt du projet");
        refused(&base, "contient le dépôt du projet");
        refused(&root.join("docs"), "se trouve dans le dépôt du projet");
        refused(&worktrees, "est le dossier des worktrees");
        refused(&task_dir, "est le worktree d'une tâche");
        refused(&task_dir.join("src"), "se trouve dans le worktree d'une tâche");
        refused(&target, "est le dossier de build partagé");
        refused(&target.join("debug"), "se trouve dans le dossier de build partagé");
        // Même par un détour (« .. ») : le chemin est d'abord résolu.
        refused(&root.join("docs").join(".."), "est la racine du dépôt du projet");
        // Le refus remonte par la validation du plan comme par les réglages du graphe.
        let mut t = task("t1", &[]);
        t.read_only_paths = vec![root.to_string_lossy().into_owned()];
        let errs = validate(&plan(vec![t]), &root, &[String::new()]);
        assert!(
            errs.iter()
                .any(|e| e.starts_with("t1 : ") && e.contains("racine du dépôt")),
            "{errs:?}"
        );
        assert!(read_only_dirs(&root, &[task_dir.to_string_lossy().into_owned()], &[]).is_err());
        // Un dossier voisin du projet, lui, est accepté.
        let other = base.join("autre");
        std::fs::create_dir_all(&other).unwrap();
        assert!(resolve_read_only(&other.to_string_lossy(), &root).is_ok());
        crate::test_util::remove_dir(base);
    }
}
