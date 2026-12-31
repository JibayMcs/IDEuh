//! Palier 2 : vérification d'une tâche par les gates (gates.rs) dans son worktree, rapports,
//! et boucle de réparation (rapport transmis à l'agent, tentatives limitées, puis décision
//! humaine).

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};

use git2::{Repository, StatusOptions};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::*;
use crate::core::Core;
use crate::error::{Error, Result, blocking};
use crate::gates::{self, GateCause, GateResult, Slots};
use crate::guard;
use crate::platform::Slash;
use crate::process::Cancel;

pub(crate) struct Verification {
    pub(crate) at: i64,
    pub(crate) fingerprint: String,
    pub(crate) passed: bool,
    pub(crate) results: Vec<GateResult>,
}

pub(crate) fn last_verification(db: &Connection, task_id: &str) -> Result<Option<Verification>> {
    db.query_row(
        "SELECT at, fingerprint, passed, results FROM verifications WHERE task_id = ?1 ORDER BY id DESC LIMIT 1",
        [task_id],
        |r| {
            Ok(Verification {
                at: r.get(0)?,
                fingerprint: r.get(1)?,
                passed: r.get(2)?,
                results: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default(),
            })
        },
    )
    .optional()
    .map_err(sql)
}

/// Empreinte de l'état du worktree (HEAD, et chemin, taille et date des fichiers modifiés) :
/// une vérification automatique est inutile tant qu'elle ne change pas.
pub(crate) fn fingerprint(worktree: &Path) -> Option<String> {
    scan(worktree).map(|(_, print)| print)
}

/// Nombre de fichiers modifiés du worktree (non suivis compris) et empreinte, en un
/// seul `git status` : c'est l'essentiel du coût de la liste des tâches.
pub(crate) fn scan(worktree: &Path) -> Option<(usize, String)> {
    let repo = Repository::open(worktree).ok()?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    repo.head()
        .ok()
        .and_then(|h| h.target())
        .map(|o| o.to_string())
        .hash(&mut hasher);
    let mut opts = StatusOptions::new();
    opts.include_untracked(true).recurse_untracked_dirs(true);
    // Checkout partiel : les fichiers exclus ne sont pas supprimés.
    let hidden = super::sparse::hidden(&repo);
    let statuses = repo.statuses(Some(&mut opts)).ok()?;
    let changed =
        |e: &git2::StatusEntry| e.status() != git2::Status::WT_DELETED || !e.path().is_ok_and(|p| hidden.contains(p));
    // Fichiers modifiés, non suivis compris (un par fichier, même dans un dossier nouveau).
    let count = statuses.iter().filter(|e| changed(e)).count();
    let mut entries: Vec<(String, u64, u128)> = statuses
        .iter()
        .filter(changed)
        .filter_map(|e| {
            let path = e.path().ok()?.to_string();
            let meta = std::fs::metadata(worktree.join(&path)).ok();
            let modified = meta
                .as_ref()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            Some((path, meta.map_or(0, |m| m.len()), modified))
        })
        .collect();
    entries.sort();
    entries.hash(&mut hasher);
    Some((count, format!("{:016x}", hasher.finish())))
}

/// Une vérification (ou un calcul de référence) d'une tâche : son jeton et de quoi l'annuler.
struct Entry {
    token: u64,
    cancel: Arc<Cancel>,
}

/// Vérifications en cours, annulables par tâche. Une liste par tâche, dans l'ordre d'arrivée :
/// chaque vérification y a sa propre entrée, que seule elle retire.
static RUNNING: LazyLock<Mutex<HashMap<String, Vec<Entry>>>> = LazyLock::new(Default::default);
/// Prévenu à chaque sortie d'une vérification (attente de la précédente, attente d'un arrêt).
static EXITED: Condvar = Condvar::new();
static TOKENS: AtomicU64 = AtomicU64::new(1);

/// Clé, dans le registre, des gates d'un nœud de vérification ou de tests d'un graphe : elles
/// sont annulées et attendues comme celles d'une tâche (voir [`cancel_and_wait`]).
/// Propre au projet : chaque base numérote ses graphes à partir de 1, le registre est commun, et
/// deux projets ont souvent un nœud de même nom.
pub(crate) fn node_gate_key(root: &Path, graph: i64, node: &str) -> String {
    format!("{}#graphe-{graph}-noeud-{node}", root.slash())
}

/// Clé, dans le registre, des gates de l'intégration (dans le run) d'une tâche d'un graphe :
/// l'annulation du graphe les annule et les attend ; la pause les laisse finir et le dit.
/// Propre au projet, comme [`node_gate_key`].
pub(crate) fn integration_key(root: &Path, graph: i64) -> String {
    format!("{}#graphe-{graph}-integration", root.slash())
}

/// Une vérification inscrite sous l'une de ces clés tourne-t-elle encore (ou une gate confiée
/// en arrière-plan, scope encore inscrit) ?
pub(crate) fn is_running(ids: &[String]) -> bool {
    let running = RUNNING.lock().unwrap();
    ids.iter().any(|id| running.contains_key(id)) || crate::platform::any_live_scope_for(ids)
}

/// Place d'une vérification dans le registre ; rendue à la sortie (même sur erreur ou panique).
pub(crate) struct Registration {
    id: String,
    token: u64,
    /// Annulation de la vérification : visée par [`cancel_and_wait`] comme par l'annulation de la tâche.
    pub(crate) cancel: Arc<Cancel>,
}

impl Registration {
    /// S'inscrit, puis attend que les vérifications précédentes de la même tâche soient sorties :
    /// deux vérifications d'une tâche ne tournent jamais en même temps. Inscrite dès l'attente,
    /// l'annulation de la tâche la vise aussi (et est gardée jusqu'au premier lancement).
    fn new(id: &str) -> Self {
        Self::with(id, Cancel::new())
    }

    /// Comme [`Registration::new`], avec une annulation propre (qui peut aussi abandonner ses
    /// attentes, voir [`Cancel::abandoning_when`]).
    pub(crate) fn with(id: &str, cancel: Cancel) -> Self {
        let cancel = Arc::new(cancel);
        // Armé : une annulation reçue pendant l'attente n'est pas perdue.
        cancel.wait(|_| ());
        let (me, mut running) = Self::enter(id, cancel);
        while !me.first(&running) {
            running = EXITED.wait(running).unwrap();
        }
        drop(running);
        me
    }

    /// Comme [`Registration::with`], avec une annulation déjà partagée (celle de la file
    /// d'intégration, par exemple) : l'annulation de la clé la vise aussi. L'attente des
    /// vérifications précédentes de la clé est bornée par `timeout` et abandonnée sur
    /// annulation : `None` alors, l'inscription est déjà rendue. Le lancement reste armé au
    /// retour ; l'appelant qui ne lance rien appelle [`Cancel::finished`].
    pub(crate) fn sharing(id: &str, cancel: Arc<Cancel>, timeout: Duration) -> Option<Self> {
        let deadline = Instant::now() + timeout;
        cancel.clone().wait(|give_up| {
            let (me, mut running) = Self::enter(id, cancel);
            while !me.first(&running) {
                if give_up() || Instant::now() >= deadline {
                    // Le registre est relâché avant que `me` ne retire son entrée.
                    drop(running);
                    return None;
                }
                running = EXITED.wait_timeout(running, Duration::from_millis(200)).unwrap().0;
            }
            drop(running);
            Some(me)
        })
    }

    /// Inscrit une entrée sous `id` ; rend le registre encore verrouillé.
    fn enter(id: &str, cancel: Arc<Cancel>) -> (Self, std::sync::MutexGuard<'static, HashMap<String, Vec<Entry>>>) {
        let token = TOKENS.fetch_add(1, Ordering::SeqCst);
        let mut running = RUNNING.lock().unwrap();
        running.entry(id.to_string()).or_default().push(Entry {
            token,
            cancel: cancel.clone(),
        });
        let me = Self {
            id: id.to_string(),
            token,
            cancel,
        };
        (me, running)
    }

    /// Première inscrite de sa clé : plus aucune vérification précédente ne tourne.
    fn first(&self, running: &HashMap<String, Vec<Entry>>) -> bool {
        running
            .get(&self.id)
            .and_then(|l| l.first())
            .is_none_or(|e| e.token == self.token)
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        let mut running = RUNNING.lock().unwrap();
        if let Some(list) = running.get_mut(&self.id) {
            list.retain(|e| e.token != self.token);
            if list.is_empty() {
                running.remove(&self.id);
            }
        }
        EXITED.notify_all();
    }
}

/// Annule toutes les vérifications en cours des tâches `ids` (ou des nœuds, voir
/// [`node_gate_key`]), puis attend (au plus `timeout`) qu'elles soient réellement sorties.
/// `true` : plus aucune ne tourne, ni aucune gate confiée en arrière-plan (scope encore inscrit
/// faute d'arrêt prouvé de son arbre). L'attente bloque le fil appelant ; elle ne tient aucun
/// verrou pendant son attente (le registre est relâché entre deux réveils).
pub(crate) fn cancel_and_wait(ids: &[String], timeout: Duration) -> bool {
    for id in ids {
        cancel_key(id);
    }
    let deadline = Instant::now() + timeout;
    let mut running = RUNNING.lock().unwrap();
    loop {
        if !ids.iter().any(|id| running.contains_key(id)) && !crate::platform::any_live_scope_for(ids) {
            return true;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        // Le retrait d'un scope ne réveille personne : on revérifie à intervalle court.
        running = EXITED
            .wait_timeout(running, left.min(Duration::from_millis(50)))
            .unwrap()
            .0;
    }
}
/// Vérifications simultanées, toutes tâches confondues.
pub(crate) static SLOTS: Slots = Slots::new();

/// Ce qu'une vérification réussie a prouvé : repris à l'intégration si rien n'a bougé. En
/// mémoire seulement : après un redémarrage, les gates sont relancées.
#[derive(Clone)]
pub(crate) struct Verified {
    /// [`fingerprint`] du worktree, identique avant et après les gates.
    pub(crate) fingerprint: String,
    /// Gates du projet lancées (telles que lues dans gates.toml).
    pub(crate) gates: Vec<gates::Gate>,
    pub(crate) results: Vec<GateResult>,
}

type VerifiedTasks = HashMap<(PathBuf, String), Verified>;
static VERIFIED: LazyLock<Mutex<VerifiedTasks>> = LazyLock::new(Default::default);

pub(crate) fn verified(root: &Path, id: &str) -> Option<Verified> {
    VERIFIED
        .lock()
        .unwrap()
        .get(&(root.to_path_buf(), id.to_string()))
        .cloned()
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyOptions {
    /// Lancée automatiquement (fin de tour de l'agent) : ignorée si rien n'a changé.
    pub auto: bool,
    /// En cas d'échec, préparer le rapport pour l'agent (dans la limite des tentatives).
    pub repair: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyOutcome {
    /// Rien n'a changé depuis la dernière vérification : résultat repris tel quel.
    pub skipped: bool,
    pub passed: bool,
    pub results: Vec<GateResult>,
    pub attempts: u32,
    pub max_attempts: u32,
    /// Message pour l'agent : corriger d'après le rapport écrit dans son worktree.
    pub repair: Option<String>,
    pub needs_human: bool,
    /// Une gate n'a pas pu tourner (commande introuvable…) : pas de réparation par l'agent.
    #[serde(default)]
    pub env_error: bool,
}

/// Annule toutes les vérifications inscrites sous `id` (tâche ou nœud), y compris celles qui
/// attendent la précédente.
fn cancel_key(id: &str) {
    if let Some(list) = RUNNING.lock().unwrap().get(id) {
        for e in list {
            e.cancel.cancel();
        }
    }
}

pub fn task_verify_cancel(id: String) {
    cancel_key(&id);
}

pub fn verify(
    root: &Path,
    id: &str,
    opts: &VerifyOptions,
    cfg: &crate::settings::Tasks,
    progress: impl FnMut(&str),
) -> Result<VerifyOutcome> {
    verify_with(root, id, opts, cfg, &[], gates::Owner::task(id), progress)
}

/// Comme [`verify`], avec des vérifications propres à la tâche après celles du projet
/// (commandes prévues par le Planner).
pub fn verify_with(
    root: &Path,
    id: &str,
    opts: &VerifyOptions,
    cfg: &crate::settings::Tasks,
    extra: &[gates::Gate],
    owner: gates::Owner,
    progress: impl FnMut(&str),
) -> Result<VerifyOutcome> {
    let db = open_db(root)?;
    let row = find(&db, id)?;
    let (workdir, sub) = repo_paths(root, &row.repo)?;
    let task = info(&db, root, (&workdir, &sub), &row);
    if !task.exists {
        return Err(Error::msg(format!(
            "le worktree de la tâche « {} » n'existe plus",
            row.title
        )));
    }
    let worktree = PathBuf::from(&task.worktree);
    let print = fingerprint(&worktree).unwrap_or_default();
    let max_attempts = cfg.max_attempts;
    if opts.auto
        && let Some(last) = last_verification(&db, id)?
        && last.fingerprint == print
    {
        let env_error = last.results.iter().any(|r| r.env_error);
        return Ok(VerifyOutcome {
            skipped: true,
            passed: last.passed,
            results: last.results,
            attempts: row.attempts,
            max_attempts,
            repair: None,
            needs_human: row.needs_human,
            env_error,
        });
    }

    let vars = task_vars(root, &row, &task);
    let dir = super::repo_dir(root, &row.repo);
    super::ensure_prepared(&dir, &worktree, Path::new(&task.cwd), &vars, cfg)?;
    let project = gates::load(&dir)?.gates;
    let mut all = project.clone();
    all.extend_from_slice(extra);
    // Attend la fin de la vérification précédente de la tâche (annulée ou non).
    let reg = Registration::new(id);
    let proof = (root.to_path_buf(), id.to_string());
    VERIFIED.lock().unwrap().remove(&proof);
    let cancel = reg.cancel.clone();
    let base = super::baseline::baseline_sha(root, &row.repo, &row.base_sha);
    let live = super::live_log(root, &format!("task-{id}"));
    gates::live_phase(Some(&live), "verify");
    // État réellement vérifié : la préparation et l'attente ont pu passer depuis la première lecture.
    let mut checked = None;
    let results = {
        let mut progress = progress;
        // Annulée pendant l'attente d'une place : elle renonce sans prendre la file.
        match SLOTS.acquire_unless(
            cfg.test_slots(),
            owner,
            || {
                gates::stop_unowned_scopes();
            },
            |holders| {
                gates::live_mark(
                    Some(&live),
                    serde_json::json!({ "note": "waiting", "resource": holders }),
                );
                progress(&gates::waiting_message(holders))
            },
            || cancel.requested(),
        ) {
            Some(_slot) => {
                checked = fingerprint(&worktree);
                super::baseline::run_gates(
                    root,
                    Path::new(&task.cwd),
                    &all,
                    &vars,
                    cfg,
                    &cancel,
                    &base,
                    Some(&live),
                    progress,
                )
            }
            None => {
                cancel.finished();
                Err(Error::Cancelled)
            }
        }
    };
    drop(reg);
    let results = results?;
    let passed = results.iter().all(|r| r.passed);
    let env_error = results.iter().any(|r| r.env_error);
    // Gates qui ont modifié le worktree : on ne sait plus quel état a réussi.
    if passed
        && let Some(checked) = checked
        && fingerprint(&worktree).as_ref() == Some(&checked)
    {
        VERIFIED.lock().unwrap().insert(
            proof,
            Verified {
                fingerprint: checked,
                gates: project,
                results: results.clone(),
            },
        );
    }
    db.execute(
        "INSERT INTO verifications (task_id, at, fingerprint, passed, results) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            id,
            chrono::Utc::now().timestamp(),
            print,
            passed,
            serde_json::to_string(&results)?
        ],
    )
    .map_err(sql)?;

    let (mut attempts, mut needs_human, mut repair) = (row.attempts, row.needs_human, None);
    if passed {
        (attempts, needs_human) = (0, false);
    } else if env_error {
        // L'agent ne peut rien y faire : la décision revient à l'utilisateur.
        needs_human = true;
    } else if opts.repair {
        match next_attempt(&row, max_attempts) {
            Some(label) => {
                attempts += 1;
                repair = Some(write_report(&task, &results, &label)?);
            }
            None => needs_human = true,
        }
    }
    set_attempts(&db, id, attempts, needs_human)?;
    Ok(VerifyOutcome {
        skipped: false,
        passed,
        results,
        attempts,
        max_attempts,
        repair,
        needs_human,
        env_error,
    })
}

/// Variables du worktree d'une tâche.
/// Variables d'un worktree de tâche ; `{root}` est le dossier du dépôt de la tâche.
pub(crate) fn task_vars(root: &Path, row: &TaskRow, task: &TaskInfo) -> super::WorktreeVars {
    super::WorktreeVars::new(
        Path::new(&task.cwd),
        &row.slug,
        &row.id,
        &super::repo_dir(root, &row.repo),
    )
}

/// Message pour l'utilisateur quand des gates n'ont pas pu tourner.
pub(crate) fn env_error_message(results: &[GateResult]) -> String {
    let broken: Vec<String> = results
        .iter()
        .filter(|r| r.env_error)
        .map(|r| {
            if let Some(why) = r.interruption() {
                return format!("« {} » (`{}`) : {why}", r.name, r.command);
            }
            let line = gates::env_failure_line(&r.output);
            let why = match r.code {
                _ if gates::command_usage_error(&r.output) => format!(
                    "la commande de vérification est fautive (erreur d'usage : {}), aucun test n'a tourné",
                    line.unwrap_or("arguments refusés")
                ),
                Some(127) => "commande introuvable (code 127)".to_string(),
                Some(126) => "commande non exécutable (code 126)".to_string(),
                _ => line
                    .or_else(|| r.output.lines().last())
                    .unwrap_or("lancement impossible")
                    .to_string(),
            };
            format!("« {} » (`{}`) : {why}", r.name, r.command)
        })
        .collect();
    // Toutes arrêtées par IDEuh (délai, inactivité, processus survivants) : ce n'est ni un
    // échec de test ni une panne d'environnement, et le message le dit.
    if results
        .iter()
        .filter(|r| r.env_error)
        .all(|r| r.interruption().is_some())
    {
        let advice = if results.iter().any(|r| r.cause == GateCause::CleanupFailed) {
            "Arrêtez les processus restants"
        } else {
            "Corrigez le blocage ou allongez `timeout` / `idle_timeout` dans .ideuh/gates.toml"
        };
        return format!(
            "Vérification interrompue : {}. {advice}, puis relancez.",
            broken.join(" ; ")
        );
    }
    let advice = if results
        .iter()
        .any(|r| r.env_error && gates::command_usage_error(&r.output))
    {
        "Corrigez la commande de vérification (.ideuh/gates.toml ou la vérification du nœud)"
    } else {
        "Vérifiez la préparation des worktrees (.ideuh/worktree.toml : dépendances, .env…), la \
         machine (Node, limites inotify, espace disque) ou les commandes des gates (.ideuh/gates.toml)"
    };
    format!(
        "Environnement cassé, l'agent ne peut pas le corriger : {}. {advice}, puis relancez.",
        broken.join(" ; ")
    )
}

/// Signature de l'échec d'environnement d'un nœud (gate et message d'erreur), pour reconnaître
/// le même échec d'un nœud à l'autre. `None` : pas d'échec d'environnement.
pub(crate) fn env_signature(results: &[GateResult]) -> Option<String> {
    let r = results.iter().find(|r| r.env_error)?;
    let why = match (gates::env_failure_line(&r.output), r.code) {
        (Some(line), _) => line.to_string(),
        (None, Some(c @ (126 | 127))) => format!("code {c}"),
        (None, _) => r.output.lines().last().unwrap_or("").trim().to_string(),
    };
    // Chemins, nombres et guillemets varient d'un worktree à l'autre : seuls les mots comptent.
    let words: Vec<&str> = why
        .split_whitespace()
        .filter(|t| !t.contains(['/', '\\']))
        .flat_map(|t| t.split(|c: char| !c.is_alphabetic() && c != '_' && c != '-'))
        .filter(|w| !w.is_empty())
        .collect();
    Some(format!("{}\u{1f}{}", gate_key(&r.name), words.join(" ").to_lowercase()))
}

/// Nom d'une gate sans le préfixe du nœud des vérifications propres (« n1 : vérification 2 »
/// et « n2 : vérification 2 » sont la même vérification).
fn gate_key(name: &str) -> &str {
    name.split_once(" : ").map_or(name, |(_, rest)| rest)
}

/// Un nœud de plus touché par l'échec `sig` : renvoie le nombre de nœuds distincts touchés.
pub(crate) fn record_env_failure(
    seen: &mut HashMap<String, std::collections::BTreeSet<String>>,
    sig: &str,
    node: &str,
) -> usize {
    let nodes = seen.entry(sig.to_string()).or_default();
    nodes.insert(node.to_string());
    nodes.len()
}

/// Décision « échec aussi sur la base » : toutes les gates en échec de la tâche échouent aussi
/// sur la base du run, avec les mêmes tests s'ils sont connus. Alors ce n'est pas l'agent.
pub(crate) fn failing_on_base(failed: &[GateResult], base: &HashMap<String, super::baseline::Baseline>) -> bool {
    !failed.is_empty()
        && failed.iter().all(|r| {
            let mut r = r.clone();
            r.passed = false;
            base.get(&r.name).is_some_and(|b| {
                super::baseline::apply(&mut r, b);
                r.passed
            })
        })
}

/// Gates à relancer sur la base pour les gates en échec ; `None` si l'une d'elles est inconnue
/// ou désactivée (pas de référence possible : l'agent reste en cause).
fn reference_gates<'a>(all: &'a [gates::Gate], failed: &[GateResult]) -> Option<Vec<&'a gates::Gate>> {
    let wanted: Vec<&gates::Gate> = all
        .iter()
        .filter(|g| g.enabled && failed.iter().any(|r| r.name == g.name))
        .collect();
    (wanted.len() >= failed.len()).then_some(wanted)
}

/// Relance sur la base du run les gates qui échouent encore dans le worktree de la tâche, juste
/// avant d'escalader. `true` : elles échouent aussi sur la base (environnement ou test instable),
/// l'agent n'y est pour rien. Toute erreur (référence indisponible…) donne `false`.
pub(crate) fn also_failing_on_base(
    root: &Path,
    id: &str,
    results: &[GateResult],
    extra: &[gates::Gate],
    owner: gates::Owner,
    cfg: &crate::settings::Tasks,
) -> bool {
    let failed: Vec<GateResult> = results.iter().filter(|r| !r.passed).cloned().collect();
    if failed.is_empty() {
        return false;
    }
    let run = || -> Result<bool> {
        let db = open_db(root)?;
        let row = find(&db, id)?;
        let (workdir, sub) = repo_paths(root, &row.repo)?;
        let task = info(&db, root, (&workdir, &sub), &row);
        let mut all = gates::load(&super::repo_dir(root, &row.repo))?.gates;
        all.extend_from_slice(extra);
        let base_sha = super::baseline::baseline_sha(root, &row.repo, &row.base_sha);
        let Some(wanted) = reference_gates(&all, &failed) else {
            return Ok(false);
        };
        if base_sha.is_empty() {
            return Ok(false);
        }
        // Enregistré comme la vérification de la tâche : l'annulation (graphe en pause ou annulé)
        // interrompt aussi le calcul de la référence.
        let reg = Registration::new(id);
        let cancel = reg.cancel.clone();
        let base = match SLOTS.acquire_unless(
            cfg.test_slots(),
            owner,
            || {
                gates::stop_unowned_scopes();
            },
            |_| {},
            || cancel.requested(),
        ) {
            Some(_slot) => super::baseline::reference(root, Path::new(&task.cwd), &base_sha, &wanted, cfg, &cancel),
            None => Err(Error::Cancelled),
        };
        drop(reg);
        Ok(failing_on_base(&failed, &base?))
    };
    run().unwrap_or(false)
}

/// Tentative de réparation suivante (« tentative 2/3 »), ou `None` si elles sont épuisées.
pub(crate) fn next_attempt(row: &TaskRow, max: u32) -> Option<String> {
    (row.attempts < max).then(|| format!("tentative {}/{max}", row.attempts + 1))
}

pub(crate) fn set_attempts(db: &Connection, id: &str, attempts: u32, needs_human: bool) -> Result<()> {
    db.execute(
        "UPDATE tasks SET attempts = ?1, needs_human = ?2 WHERE id = ?3",
        params![attempts, needs_human, id],
    )
    .map_err(sql)?;
    Ok(())
}

/// Environnement des gates : cache de compilation Rust partagé s'il est disponible.
/// Écrit un rapport (`gates`, `review`…) dans le worktree, sous `.ideuh/` (hors Git), et renvoie son chemin
/// tel que l'agent le voit (relatif au dossier de sa session quand c'est possible).
pub(crate) fn save_report(task: &TaskInfo, kind: &str, content: &str) -> Result<PathBuf> {
    let worktree = Path::new(&task.worktree);
    // `.ideuh/.gitignore` du worktree (liste blanche) couvre le dossier des rapports.
    super::ensure_state_dir(worktree)?;
    let dir = worktree.join(REPORTS_DIR);
    std::fs::create_dir_all(&dir)?;
    let file = dir.join(format!("{kind}-{}.md", chrono::Local::now().format("%Y%m%d-%H%M%S")));
    std::fs::write(&file, content)?;
    Ok(file
        .strip_prefix(&task.cwd)
        .map(Path::to_path_buf)
        .unwrap_or(file.clone()))
}

/// Écrit le rapport des gates dans le worktree et renvoie le message pour l'agent.
fn write_report(task: &TaskInfo, results: &[GateResult], label: &str) -> Result<String> {
    let shown = save_report(task, "gates", &gates::report(&task.title, results))?;
    Ok(format!(
        "Les vérifications d'IDEuh ont échoué ({label}) : {}. Le rapport complet est dans {}. \
         Corrige la cause sans désactiver ni contourner les vérifications, relance les commandes \
         en échec pour confirmer, puis committe.",
        gates::failed_summary(results),
        shown.slash()
    ))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerificationDetails {
    pub at: i64,
    pub passed: bool,
    pub results: Vec<GateResult>,
}

/// Résultats complets de la dernière vérification (sorties comprises).
pub async fn task_verification(core: &Core, root: &str, id: String) -> Result<Option<VerificationDetails>> {
    let root = guard::check(core, root)?;
    blocking(move || {
        let db = open_db(&root)?;
        Ok(last_verification(&db, &id)?.map(|v| VerificationDetails {
            at: v.at,
            passed: v.passed,
            results: v.results,
        }))
    })
    .await
}

/// Rapport de la dernière vérification en échec, transmis à la demande de l'utilisateur
/// (hors du compte des tentatives automatiques).
pub async fn task_repair_message(core: &Core, root: &str, id: String) -> Result<String> {
    let root = guard::check(core, root)?;
    blocking(move || {
        let db = open_db(&root)?;
        let row = find(&db, &id)?;
        let (workdir, sub) = repo_paths(&root, &row.repo)?;
        let task = info(&db, &root, (&workdir, &sub), &row);
        let last = last_verification(&db, &id)?
            .filter(|v| !v.passed)
            .ok_or_else(|| Error::msg("aucune vérification en échec"))?;
        write_report(&task, &last.results, "à la demande")
    })
    .await
}

/// Remet à zéro les tentatives : la réparation automatique reprend.
pub async fn task_retry(core: &Core, root: &str, id: String) -> Result<()> {
    let root = guard::check(core, root)?;
    blocking(move || {
        open_db(&root)?
            .execute("UPDATE tasks SET attempts = 0, needs_human = 0 WHERE id = ?1", [&id])
            .map_err(sql)?;
        Ok(())
    })
    .await
}

pub async fn gates_config(core: &Core, root: &str) -> Result<gates::GatesConfig> {
    let root = guard::check(core, root)?;
    blocking(move || gates::load(&root)).await
}

/// Crée `.ideuh/gates.toml` d'après la détection s'il n'existe pas, et renvoie son chemin.
pub async fn gates_edit(core: &Core, root: &str) -> Result<String> {
    let root = guard::check(core, root)?;
    blocking(move || edit_gates(&root).map(|p| p.slash())).await
}

/// Créer `gates.toml` écrit la configuration de l'orchestrateur : refusé sans le bail. Un fichier
/// existant s'ouvre sans rien écrire.
fn edit_gates(root: &Path) -> Result<PathBuf> {
    let _lease = if root.join(crate::tasks::STATE_DIR).join(gates::GATES_FILE).exists() {
        None
    } else {
        Some(crate::lease::ensure(root)?)
    };
    gates::ensure_file(root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::baseline::Baseline;

    #[test]
    fn gates_file_is_not_written_without_the_lease() {
        let root = std::env::temp_dir().join(format!("ideuh-gates-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let theirs = crate::lease::tests::other_instance(&root);
        let e = edit_gates(&root).unwrap_err().to_string();
        assert!(e.contains("autre instance"), "{e}");
        assert!(!root.join(".ideuh/gates.toml").exists());
        drop(theirs);
        assert!(edit_gates(&root).unwrap().is_file());
        crate::lease::tests::forget(&root);
        crate::test_util::remove_dir(root);
    }

    fn pending(id: &str) -> usize {
        RUNNING.lock().unwrap().get(id).map_or(0, Vec::len)
    }

    /// Attend (échéance large) qu'une condition soit vraie ; faux si elle ne l'est jamais.
    fn wait_until(what: impl Fn() -> bool) -> bool {
        let t0 = Instant::now();
        while !what() && t0.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(5));
        }
        what()
    }

    #[test]
    fn overlapping_verifications_of_a_task_are_cancelled_together_and_never_run_together() {
        let id = "t-chevauchement";
        let first = Registration::new(id);
        let (tx, rx) = std::sync::mpsc::channel();
        // La seconde garde son inscription jusqu'à ce que le test la libère (pas de délai).
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let second = std::thread::spawn(move || {
            let reg = Registration::new(id);
            tx.send(()).unwrap();
            let _ = release_rx.recv();
            reg.cancel.requested()
        });
        // La seconde est inscrite (annulable) mais attend la fin de la première : elle n'a
        // pas encore démarré, ce qui ne dépend d'aucun délai (elle n'envoie qu'après la sienne).
        assert!(wait_until(|| pending(id) == 2), "seconde inscrite");
        assert!(rx.try_recv().is_err(), "double lancement");

        task_verify_cancel(id.to_string());
        assert!(first.cancel.requested());

        // La fin de la première ne retire que sa propre entrée.
        drop(first);
        rx.recv_timeout(Duration::from_secs(30))
            .expect("la seconde démarre après la première");
        assert_eq!(pending(id), 1);
        // L'annulation de la tâche vise encore la seconde, et l'arrêt n'est confirmé qu'à sa sortie.
        assert!(!cancel_and_wait(&[id.to_string()], Duration::from_millis(50)));
        release_tx.send(()).unwrap();
        assert!(second.join().unwrap(), "annulation gardée pendant l'attente");
        assert!(cancel_and_wait(&[id.to_string()], Duration::from_secs(30)));
        assert_eq!(pending(id), 0);
    }

    #[test]
    fn a_node_gate_is_cancelled_and_awaited_like_a_task_verification() {
        let key = node_gate_key(Path::new("/projet"), 7, "verif");
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
        let k = key.clone();
        let gate = std::thread::spawn(move || {
            let reg = Registration::with(&k, Cancel::new());
            started_tx.send(()).unwrap();
            // Une gate en cours : elle ne sort qu'une fois l'annulation reçue et la main rendue.
            let _ = release_rx.recv();
            reg.cancel.requested()
        });
        started_rx.recv_timeout(Duration::from_secs(30)).expect("gate inscrite");
        assert_eq!(pending(&key), 1);
        // Tant que la gate tourne, l'arrêt n'est pas confirmé : pas de faux « sorties ».
        assert!(!cancel_and_wait(std::slice::from_ref(&key), Duration::from_millis(50)));
        release_tx.send(()).unwrap();
        assert!(gate.join().unwrap(), "la gate de nœud reçoit l'annulation");
        assert!(cancel_and_wait(std::slice::from_ref(&key), Duration::from_secs(30)));
        assert_eq!(pending(&key), 0);
    }

    /// Une inscription partagée (intégration) qui attend une précédente restée inscrite renonce
    /// sur annulation comme au bout de son délai, et rend aussitôt son entrée.
    #[test]
    fn a_shared_registration_gives_up_on_cancel_or_timeout() {
        let key = format!("integration-partagee-{}", uuid::Uuid::new_v4());
        let stuck = Registration::with(&key, Cancel::new());
        assert!(
            Registration::sharing(&key, Arc::new(Cancel::new()), Duration::from_millis(100)).is_none(),
            "attente bornée"
        );
        assert_eq!(pending(&key), 1, "l'entrée de l'attente abandonnée est rendue");

        let cancel = Arc::new(Cancel::new());
        let (k, c) = (key.clone(), cancel.clone());
        // Délai très long : seule l'annulation peut faire sortir l'attente avant la fin du test.
        let patience = Duration::from_secs(600);
        let waiting = std::thread::spawn(move || {
            let t0 = Instant::now();
            let gave_up = Registration::sharing(&k, c, patience).is_none();
            (gave_up, t0.elapsed())
        });
        assert!(wait_until(|| pending(&key) == 2), "seconde inscrite");
        cancel.cancel();
        let (gave_up, waited) = waiting.join().unwrap();
        assert!(gave_up, "l'annulation abandonne l'attente");
        assert!(
            waited < patience,
            "sortie par l'annulation, pas par le délai : {waited:?}"
        );
        assert_eq!(pending(&key), 1);
        drop(stuck);
        assert_eq!(pending(&key), 0);
    }

    fn gate(name: &str, output: &str, env_error: bool, failures: &[&str]) -> GateResult {
        GateResult {
            name: name.into(),
            command: "cmd".into(),
            passed: false,
            code: Some(1),
            duration_ms: 0,
            output: output.into(),
            env_error,
            failures: failures.iter().map(|s| s.to_string()).collect(),
            note: None,
            cause: Default::default(),
            cleanup_confirmed: true,
            process: None,
        }
    }

    #[test]
    fn names_the_faulty_check_command() {
        let r = gate(
            "tests",
            "error: unexpected argument 'project' found\nUsage: cargo test",
            true,
            &[],
        );
        let msg = env_error_message(&[r]);
        assert!(msg.contains("commande de vérification est fautive"), "{msg}");
        assert!(msg.contains("unexpected argument 'project'"), "{msg}");
        let r = gate("vitest", "Error: Cannot find native binding.\nfoo", true, &[]);
        let msg = env_error_message(&[r]);
        assert!(
            msg.contains("Cannot find native binding") && !msg.contains("fautive"),
            "{msg}"
        );
    }

    #[test]
    fn recognises_the_same_env_failure_across_nodes() {
        let a = gate(
            "n1 : vérification 1",
            "Error: OS file watch limit reached (/tmp/a/x)",
            true,
            &[],
        );
        let b = gate(
            "n2 : vérification 1",
            "Error: OS file watch limit reached (/tmp/b/y)",
            true,
            &[],
        );
        let c = gate("n2 : vérification 1", "No space left on device", true, &[]);
        assert_eq!(env_signature(std::slice::from_ref(&a)), env_signature(&[b]));
        assert_ne!(env_signature(std::slice::from_ref(&a)), env_signature(&[c]));
        assert_eq!(env_signature(&[gate("t", "boom", false, &[])]), None);
        let sig = env_signature(&[a]).unwrap();
        let mut seen = HashMap::new();
        assert_eq!(record_env_failure(&mut seen, &sig, "n1"), 1);
        assert_eq!(record_env_failure(&mut seen, &sig, "n1"), 1);
        assert_eq!(record_env_failure(&mut seen, &sig, "n2"), 2);
    }

    #[test]
    fn reference_needs_every_failed_gate_to_be_known() {
        let all = vec![
            gates::Gate::new("tests", "true", ""),
            gates::Gate::new("lint", "true", ""),
        ];
        let failed = |names: &[&str]| names.iter().map(|n| gate(n, "", false, &[])).collect::<Vec<_>>();
        assert_eq!(reference_gates(&all, &failed(&["tests"])).map(|w| w.len()), Some(1));
        assert_eq!(
            reference_gates(&all, &failed(&["tests", "lint"])).map(|w| w.len()),
            Some(2)
        );
        // Gate inconnue de la référence : pas de décision, donc pas de « échoue aussi sur la base ».
        assert!(reference_gates(&all, &failed(&["tests", "autre"])).is_none());
    }

    #[test]
    fn decides_when_gates_also_fail_on_the_base() {
        let base = |failed, failures: &[&str]| Baseline {
            failed,
            failures: failures.iter().map(|s| s.to_string()).collect(),
        };
        let mut map = HashMap::new();
        map.insert("tests".to_string(), base(true, &["A::a"]));
        map.insert("lint".to_string(), base(false, &[]));
        // Même échec sur la base : pas l'agent.
        assert!(failing_on_base(&[gate("tests", "", false, &["A::a"])], &map));
        assert!(failing_on_base(&[gate("tests", "", false, &[])], &map));
        // Nouvel échec, gate qui passait sur la base, gate inconnue, rien en échec : l'agent est en cause.
        assert!(!failing_on_base(&[gate("tests", "", false, &["A::a", "B::b"])], &map));
        assert!(!failing_on_base(&[gate("lint", "", false, &[])], &map));
        assert!(!failing_on_base(&[gate("autre", "", false, &[])], &map));
        assert!(!failing_on_base(&[], &map));
        // Une seule gate propre à l'agent suffit à l'incriminer.
        assert!(!failing_on_base(
            &[gate("tests", "", false, &[]), gate("lint", "", false, &[])],
            &map
        ));
    }
}
