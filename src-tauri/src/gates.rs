//! Gates : vérifications déterministes d'une tâche (typage, lint, tests…), lancées par IDEuh
//! dans le worktree de la tâche. Détectées d'après le projet, ajustables dans
//! `.ideuh/gates.toml` (versionnable : le reste de `.ideuh/` est ignoré).

use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::platform::Slash;
use crate::process::{Cancel, Run, child_env};

pub const GATES_FILE: &str = "gates.toml";
const DEFAULT_TIMEOUT: u64 = 900;
/// Fin de sortie conservée par gate : l'essentiel d'une erreur de compilation ou de test.
const OUTPUT_LINES: usize = 400;
const OUTPUT_BYTES: usize = 40_000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Gate {
    pub name: String,
    /// Commande lancée par `sh -c`.
    pub command: String,
    /// Sous-dossier du projet où la lancer (vide = racine du projet).
    #[serde(default)]
    pub dir: String,
    /// Délai maximal, en secondes.
    #[serde(default = "default_timeout")]
    pub timeout: u64,
    #[serde(default = "enabled")]
    pub enabled: bool,
    /// Tests qui échouent déjà sur la base du run : seuls les nouveaux échecs comptent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub baseline: bool,
    /// Rapport JUnit écrit par la commande (relatif au dossier de la gate) : avec `baseline`,
    /// la comparaison se fait test par test.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub junit: String,
}

fn default_timeout() -> u64 {
    DEFAULT_TIMEOUT
}
fn enabled() -> bool {
    true
}

impl Gate {
    pub fn new(name: &str, command: &str, dir: &str) -> Self {
        Self {
            name: name.into(),
            command: command.into(),
            dir: dir.into(),
            timeout: DEFAULT_TIMEOUT,
            enabled: true,
            baseline: false,
            junit: String::new(),
        }
    }

    /// Commande avec les variables du worktree remplacées (`{worktree}`, `{slug}`…).
    pub fn expanded(&self, vars: &crate::tasks::WorktreeVars) -> Self {
        Self {
            command: vars.expand(&self.command),
            junit: vars.expand(&self.junit),
            ..self.clone()
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct GatesFile {
    #[serde(default, rename = "gate")]
    gates: Vec<Gate>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GatesConfig {
    pub gates: Vec<Gate>,
    /// Chemin de `.ideuh/gates.toml`.
    pub path: String,
    /// Le fichier existe ; sinon les gates sont celles détectées.
    pub from_file: bool,
}

pub fn gates_path(root: &Path) -> PathBuf {
    root.join(crate::tasks::STATE_DIR).join(GATES_FILE)
}

/// Gates du projet : celles du fichier s'il existe, sinon celles détectées.
pub fn load(root: &Path) -> Result<GatesConfig> {
    let path = gates_path(root);
    let (gates, from_file) = match std::fs::read_to_string(&path) {
        Ok(text) => {
            let file: GatesFile = toml::from_str(&text).map_err(|e| Error::msg(format!("{} : {e}", path.display())))?;
            (file.gates, true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (detect(root), false),
        Err(e) => return Err(e.into()),
    };
    Ok(GatesConfig {
        gates,
        path: path.slash(),
        from_file,
    })
}

/// Crée `.ideuh/gates.toml` à partir des gates détectées (s'il n'existe pas) et renvoie son chemin.
pub fn ensure_file(root: &Path) -> Result<PathBuf> {
    let path = gates_path(root);
    if !path.exists() {
        crate::tasks::ensure_state_dir(root)?;
        std::fs::write(&path, render(&detect(root)))?;
    }
    Ok(path)
}

fn render(gates: &[Gate]) -> String {
    let q = |s: &str| toml::Value::String(s.to_string()).to_string();
    let mut out = String::from(
        "# Vérifications des tâches parallèles d'IDEuh, lancées dans le worktree de chaque tâche,
# dans l'ordre. Une gate échoue si sa commande sort avec un code non nul.
#
# [[gate]]
# name = \"tests\"            # nom affiché
# command = \"npm test\"      # lancée par sh -c, avec CI=1
# dir = \"\"                  # sous-dossier du projet (vide = racine)
# timeout = 900             # délai maximal, en secondes
# enabled = true
# baseline = false          # true : les échecs déjà présents sur la base du run sont tolérés
# junit = \"\"                # rapport JUnit écrit par la commande, pour comparer test par test
#
# Variables utilisables dans les commandes (et dans .ideuh/worktree.toml) : {worktree},
# {slug}, {task_id}, {root} ; aussi en variables d'environnement IDEUH_WORKTREE, IDEUH_SLUG,
# IDEUH_TASK_ID, IDEUH_ROOT. Exemple : DB_DATABASE=app_wt_{slug} php artisan test
#
# Attention aux ressources partagées : des tests lancés dans plusieurs worktrees en même
# temps sur la même base de données se marchent dessus.
",
    );
    if gates.is_empty() {
        out.push_str("\n# Aucune vérification détectée : ajoutez les vôtres ci-dessous.\n");
    }
    for g in gates {
        out.push_str(&format!(
            "\n[[gate]]\nname = {}\ncommand = {}\ndir = {}\ntimeout = {}\nenabled = {}\n",
            q(&g.name),
            q(&g.command),
            q(&g.dir),
            g.timeout,
            g.enabled
        ));
        if g.baseline {
            out.push_str("baseline = true\n");
        }
        if !g.junit.is_empty() {
            out.push_str(&format!("junit = {}\n", q(&g.junit)));
        }
    }
    out
}

/// Écrit `.ideuh/gates.toml` (gates déclarées par l'utilisateur ou par Claude).
pub fn save(root: &Path, gates: &[Gate]) -> Result<PathBuf> {
    for g in gates {
        if g.name.trim().is_empty() || g.command.trim().is_empty() {
            return Err(Error::msg("chaque gate a un nom et une commande"));
        }
        if g.dir.starts_with('/') || g.dir.split('/').any(|p| p == "..") {
            return Err(Error::msg(format!("gate « {} » : dossier hors du projet", g.name)));
        }
    }
    crate::tasks::ensure_state_dir(root)?;
    let path = gates_path(root);
    std::fs::write(&path, render(gates))?;
    Ok(path)
}

// ---------------------------------------------------------------------------
// Détection
// ---------------------------------------------------------------------------

/// Vérifications usuelles d'après les fichiers du projet (package.json, Cargo.toml,
/// composer.json, Gradle, Maven, Go, pytest).
pub fn detect(root: &Path) -> Vec<Gate> {
    let mut gates = Vec::new();
    let mut aggregated = false;
    if let Some(scripts) = package_scripts(root) {
        let pm = package_manager(root);
        let run = |s: &str| match pm {
            "yarn" => format!("yarn {s}"),
            "npm" if s == "test" => "npm test".to_string(),
            _ => format!("{pm} run {s}"),
        };
        // Un script `check` regroupe d'habitude tout le reste : on s'y tient.
        if scripts.contains(&"check".to_string()) {
            gates.push(Gate::new("check", &run("check"), ""));
            aggregated = true;
        } else {
            for s in ["typecheck", "type-check", "lint", "test"] {
                if scripts.iter().any(|x| x == s) {
                    gates.push(Gate::new(s, &run(s), ""));
                }
            }
        }
    }
    if !aggregated {
        for dir in cargo_dirs(root) {
            let suffix = if dir.is_empty() {
                String::new()
            } else {
                format!(" ({dir})")
            };
            gates.push(Gate::new(
                &format!("cargo check{suffix}"),
                "cargo check --all-targets",
                &dir,
            ));
            gates.push(Gate::new(&format!("cargo test{suffix}"), "cargo test", &dir));
        }
    }
    if let Some(composer) = read_json(&root.join("composer.json")) {
        if composer["scripts"]["test"].is_string() || composer["scripts"]["test"].is_array() {
            gates.push(Gate::new("tests", "composer test", ""));
        } else if root.join("phpunit.xml").exists() || root.join("phpunit.xml.dist").exists() {
            gates.push(Gate::new("phpunit", "vendor/bin/phpunit", ""));
        }
    }
    if root.join("gradlew").exists() {
        gates.push(Gate::new("gradle build", "./gradlew build", ""));
    } else if root.join("pom.xml").exists() {
        gates.push(Gate::new("maven verify", "mvn -q verify", ""));
    }
    if root.join("go.mod").exists() {
        gates.push(Gate::new("go vet", "go vet ./...", ""));
        gates.push(Gate::new("go test", "go test ./...", ""));
    }
    let pytest = root.join("pytest.ini").exists()
        || std::fs::read_to_string(root.join("pyproject.toml")).is_ok_and(|t| t.contains("[tool.pytest"));
    if pytest {
        gates.push(Gate::new("pytest", "pytest -q", ""));
    }
    gates
}

fn read_json(path: &Path) -> Option<serde_json::Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn package_scripts(root: &Path) -> Option<Vec<String>> {
    let pkg = read_json(&root.join("package.json"))?;
    Some(pkg["scripts"].as_object()?.keys().cloned().collect())
}

fn package_manager(root: &Path) -> &'static str {
    if root.join("pnpm-lock.yaml").exists() {
        "pnpm"
    } else if root.join("yarn.lock").exists() {
        "yarn"
    } else if root.join("bun.lock").exists() || root.join("bun.lockb").exists() {
        "bun"
    } else {
        "npm"
    }
}

/// Crates Rust à la racine ou dans un sous-dossier direct (`src-tauri/`…).
fn cargo_dirs(root: &Path) -> Vec<String> {
    if root.join("Cargo.toml").is_file() {
        return vec![String::new()];
    }
    let mut dirs: Vec<String> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().join("Cargo.toml").is_file())
        .map(|e| e.file_name().slash())
        .filter(|n| !n.starts_with('.') && n != "node_modules" && n != "target")
        .collect();
    dirs.sort();
    dirs
}

// ---------------------------------------------------------------------------
// Exécution
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GateResult {
    pub name: String,
    pub command: String,
    pub passed: bool,
    pub code: Option<i32>,
    pub duration_ms: u64,
    /// Fin de la sortie (stdout et stderr mêlés), ou la raison de l'échec du lancement.
    pub output: String,
    /// La commande n'a pas pu tourner (introuvable, non exécutable, lancement impossible) :
    /// un problème d'environnement, que l'agent ne peut pas corriger.
    #[serde(default)]
    pub env_error: bool,
    /// Tests en échec d'après le rapport JUnit (`classe::test`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failures: Vec<String>,
    /// Échecs tolérés car déjà présents sur la base du run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Signatures d'une machine ou d'un outil cassé (l'agent n'y peut rien) dans la sortie d'une gate.
const ENV_MARKERS: [&str; 6] = [
    "sccache: error:",
    "Cannot find native binding",
    "OS file watch limit reached",
    "inotify watch limit reached",
    "No space left on device",
    "Too many open files",
];

/// Signatures d'une commande de vérification mal écrite (erreur d'usage de l'outil lancé) :
/// aucun test n'a tourné, la faute est dans `.ideuh/gates.toml` ou la vérification du nœud.
const USAGE_MARKERS: [&str; 4] = [
    "error: unexpected argument",
    "error: unrecognized subcommand",
    "npm error Missing script",
    "npm ERR! Missing script",
];

/// Nombre de premières lignes non vides où une erreur d'usage doit apparaître pour compter.
const USAGE_HEAD_LINES: usize = 5;

/// Résumé de tests d'un lanceur connu : des tests ont tourné, l'échec vient du code.
fn has_test_summary(output: &str) -> bool {
    ["test result:", "Tests  ", "Test Files"]
        .iter()
        .any(|m| output.contains(m))
        || counted_result(output)
}

/// Un compte de résultats (« 3 passed », « 1 failed ») : les mots seuls sont trop courants
/// pour dire qu'une suite de tests a tourné.
fn counted_result(output: &str) -> bool {
    output.lines().any(|line| {
        let words: Vec<&str> = line.split_whitespace().collect();
        words.windows(2).any(|w| {
            w[0].trim_end_matches(',').chars().all(|c| c.is_ascii_digit())
                && !w[0].is_empty()
                && matches!(w[1].trim_end_matches([',', ';', ')']), "passed" | "failed")
        })
    })
}

/// Erreur d'usage d'une commande de vérification (cargo, npm…) : seulement en tête de sortie
/// (une suite de tests peut citer ces messages) et sans résumé de tests.
pub fn command_usage_error(output: &str) -> bool {
    !has_test_summary(output)
        && output
            .lines()
            .filter(|l| !l.trim().is_empty())
            .take(USAGE_HEAD_LINES)
            .any(|l| USAGE_MARKERS.iter().any(|m| l.contains(m)))
}

/// Signature d'une machine ou d'un outil cassé, sans résumé de tests (une suite de tests en
/// échec peut citer ces messages : l'échec vient alors du code).
fn env_marker_error(output: &str) -> bool {
    !has_test_summary(output) && ENV_MARKERS.iter().any(|m| output.contains(m))
}

/// Sortie typique d'un outil cassé plutôt que d'un code en échec : cache de compilation qui
/// refuse de démarrer, module Node introuvable (npx cassé…), binaire natif manquant, limites de
/// la machine (watches inotify, disque plein, descripteurs), commande de vérification mal écrite.
pub fn env_failure_output(output: &str) -> bool {
    env_marker_error(output)
        || (output.contains("Cannot find module") && output.contains("MODULE_NOT_FOUND"))
        || command_usage_error(output)
}

/// Ligne de la sortie qui trahit l'échec d'environnement : pour le message à l'utilisateur et
/// pour reconnaître le même échec d'un nœud à l'autre.
pub fn env_failure_line(output: &str) -> Option<&str> {
    let usage = command_usage_error(output);
    let system = env_marker_error(output);
    output.lines().map(str::trim).find(|l| {
        (system && ENV_MARKERS.iter().any(|m| l.contains(m)))
            || l.contains("MODULE_NOT_FOUND")
            || (usage && USAGE_MARKERS.iter().any(|m| l.contains(m)))
    })
}

/// Codes de sortie du shell pour une commande introuvable (127) ou non exécutable (126).
pub fn env_exit_code(code: Option<i32>) -> bool {
    matches!(code, Some(126 | 127))
}

/// Tests en échec (`classe::test`) d'un rapport JUnit : `<testcase>` contenant `<failure>` ou
/// `<error>`. Lecture tolérante, sans dépendance XML.
pub fn junit_failures(xml: &str) -> Vec<String> {
    let attr = |tag: &str, name: &str| -> String {
        // Espace devant : « name= » ne doit pas trouver « classname= ».
        let key = format!(" {name}=\"");
        tag.find(&key)
            .and_then(|i| {
                let rest = &tag[i + key.len()..];
                rest.find('"').map(|j| rest[..j].to_string())
            })
            .unwrap_or_default()
    };
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(i) = xml[pos..].find("<testcase") {
        let start = pos + i;
        let Some(gt) = xml[start..].find('>') else { break };
        let tag = &xml[start..start + gt];
        let after = start + gt + 1;
        if tag.ends_with('/') {
            pos = after;
            continue;
        }
        let close = xml[after..].find("</testcase>").map_or(xml.len(), |j| after + j);
        let body = &xml[after..close];
        if body.contains("<failure") || body.contains("<error") {
            out.push(format!("{}::{}", attr(tag, "classname"), attr(tag, "name")));
        }
        pos = close;
    }
    out.sort();
    out.dedup();
    out
}

/// Limite le nombre de vérifications simultanées (builds et tests sont lourds).
pub struct Slots {
    used: Mutex<usize>,
    freed: Condvar,
}

impl Slots {
    pub const fn new() -> Self {
        Self {
            used: Mutex::new(0),
            freed: Condvar::new(),
        }
    }

    pub fn acquire(&self, max: usize) -> SlotGuard<'_> {
        let mut used = self.used.lock().unwrap();
        while *used >= max.max(1) {
            used = self.freed.wait(used).unwrap();
        }
        *used += 1;
        SlotGuard(self)
    }

    /// Comme `acquire`, en prévenant `on_wait` si une autre vérification occupe la place.
    pub fn acquire_with(&self, max: usize, on_wait: impl FnOnce()) -> SlotGuard<'_> {
        if *self.used.lock().unwrap() >= max.max(1) {
            on_wait();
        }
        self.acquire(max)
    }
}

pub struct SlotGuard<'a>(&'a Slots);

impl Drop for SlotGuard<'_> {
    fn drop(&mut self) {
        *self.0.used.lock().unwrap() -= 1;
        self.0.freed.notify_one();
    }
}

// ---------------------------------------------------------------------------
// Suivi en direct : journal d'un nœud (sortie des commandes et marqueurs d'étape)
// ---------------------------------------------------------------------------

/// Début d'une ligne de marqueur dans un journal de vérifications (séparateur d'enregistrement,
/// absent des sorties de commandes), suivi d'un objet JSON.
pub const LIVE_MARK: char = '\u{1e}';
/// Au-delà, le journal repart de zéro au début de l'étape suivante.
const LIVE_MAX: u64 = 2_000_000;

/// Ajoute un marqueur au journal `live` : étape (`{"phase": …}`), début ou fin d'une gate.
pub fn live_mark(live: Option<&Path>, mut mark: serde_json::Value) {
    let Some(path) = live else { return };
    mark["at"] = chrono::Utc::now().timestamp_millis().into();
    let line = format!("\n{LIVE_MARK}{mark}\n");
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut f| std::io::Write::write_all(&mut f, line.as_bytes()));
}

/// Nouvelle étape (vérifications, relecture, intégration…) dans le journal `live` ; un journal
/// trop long repart de zéro.
pub fn live_phase(live: Option<&Path>, phase: &str) {
    let Some(path) = live else { return };
    if std::fs::metadata(path).is_ok_and(|m| m.len() > LIVE_MAX) {
        let _ = std::fs::write(path, "");
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    live_mark(live, serde_json::json!({ "phase": phase }));
}

/// Lance les gates actives dans `cwd`, dans l'ordre (toutes, même après un échec : le
/// rapport est complet). `progress` reçoit le nom de la gate qui démarre ; `live`, s'il est
/// donné, reçoit la sortie de chaque gate au fil de l'eau, entre ses marqueurs de début et de fin.
pub fn run_all(
    cwd: &Path,
    gates: &[Gate],
    env: &[(String, String)],
    cancel: &Cancel,
    live: Option<&Path>,
    mut progress: impl FnMut(&str),
) -> Result<Vec<GateResult>> {
    let mut results = Vec::new();
    for gate in gates.iter().filter(|g| g.enabled) {
        progress(&gate.name);
        live_mark(live, serde_json::json!({ "start": gate.name, "command": gate.command }));
        let dir = if gate.dir.is_empty() {
            cwd.to_path_buf()
        } else {
            cwd.join(&gate.dir)
        };
        let mut cmd = crate::platform::sh();
        // Sorties mêlées dans l'ordre d'écriture, comme dans un terminal.
        cmd.args(["-c", &format!("exec 2>&1\n{}", gate.command)])
            .current_dir(&dir)
            .env("CI", "1")
            .env("NO_COLOR", "1")
            .env("FORCE_COLOR", "0")
            .env("TERM", "dumb");
        for (k, v) in env {
            cmd.env(k, v);
        }
        child_env(&mut cmd);
        let started = Instant::now();
        let finished = Run::new(&gate.name, Duration::from_secs(gate.timeout.max(1)))
            .cancel(cancel)
            .tee(live)
            .memory_limited()
            .finish(cmd);
        let duration_ms = started.elapsed().as_millis() as u64;
        let result = match finished {
            Ok(f) => GateResult {
                name: gate.name.clone(),
                command: gate.command.clone(),
                passed: f.success,
                code: f.code,
                duration_ms,
                output: tail(&f.stdout),
                env_error: !f.success && (env_exit_code(f.code) || env_failure_output(&f.stdout)),
                failures: if gate.junit.is_empty() || f.success {
                    vec![]
                } else {
                    std::fs::read_to_string(dir.join(&gate.junit))
                        .map(|x| junit_failures(&x))
                        .unwrap_or_default()
                },
                note: None,
            },
            Err(e) if e.to_string() == "annulé" => {
                live_mark(
                    live,
                    serde_json::json!({ "end": gate.name, "passed": false, "cancelled": true }),
                );
                return Err(e);
            }
            Err(e) => GateResult {
                name: gate.name.clone(),
                command: gate.command.clone(),
                passed: false,
                code: None,
                duration_ms,
                output: e.to_string(),
                env_error: true,
                failures: vec![],
                note: None,
            },
        };
        live_mark(
            live,
            serde_json::json!({
                "end": result.name,
                "passed": result.passed,
                "code": result.code,
                "ms": result.duration_ms,
                "error": (result.env_error && result.code.is_none()).then(|| result.output.clone()),
            }),
        );
        results.push(result);
    }
    Ok(results)
}

/// Dernières lignes d'une sortie, bornées en taille.
fn tail(text: &str) -> String {
    let lines: Vec<&str> = text.trim_end().lines().collect();
    let mut out = lines[lines.len().saturating_sub(OUTPUT_LINES)..].join("\n");
    if out.len() > OUTPUT_BYTES {
        let mut cut = out.len() - OUTPUT_BYTES;
        while !out.is_char_boundary(cut) {
            cut += 1;
        }
        out = format!("…\n{}", &out[cut..]);
    }
    out
}

/// Rapport Markdown d'une vérification en échec, lu par l'agent pour corriger.
pub fn report(title: &str, results: &[GateResult]) -> String {
    let mut out = format!("# Vérifications de la tâche « {title} »\n\n");
    for r in results {
        let mark = if r.passed { "OK" } else { "ÉCHEC" };
        out.push_str(&format!("- {mark} : {} (`{}`)\n", r.name, r.command));
        if let Some(note) = &r.note {
            out.push_str(&format!("  ({note})\n"));
        }
    }
    for r in results.iter().filter(|r| !r.passed) {
        let code = r.code.map_or("aucun".to_string(), |c| c.to_string());
        out.push_str(&format!(
            "\n## {} (code de sortie : {code})\n\nCommande : `{}`\n\n```\n{}\n```\n",
            r.name, r.command, r.output
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ideuh-gates-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn spots_broken_tools() {
        assert!(env_failure_output(
            "--- stderr\nsccache: error: Operation not permitted (os error 1)"
        ));
        assert!(env_failure_output(
            "Error: Cannot find module '../lib/cli.js'\n  code: 'MODULE_NOT_FOUND'"
        ));
        assert!(!env_failure_output("test result: FAILED. 1 passed; 1 failed"));
        for out in [
            "Error: Cannot find native binding. npm has a bug related to optional dependencies",
            "Error: OS file watch limit reached. (ENOSPC)",
            "inotify watch limit reached",
            "write error: No space left on device",
            "EMFILE: Too many open files, watch",
        ] {
            assert!(env_failure_output(out), "{out}");
            assert!(!command_usage_error(out), "{out}");
        }
        // Un test en échec qui cite le message n'est pas un échec d'environnement.
        let cited = "running 1 test\ntest disk::full ... FAILED\n\nfailures:\n  write error: No space left on device\n\ntest result: FAILED. 0 passed; 1 failed";
        assert!(!env_failure_output(cited));
        assert_eq!(env_failure_line(cited), None);
        // La même ligne seule l'est.
        let alone = "write error: No space left on device";
        assert!(env_failure_output(alone));
        assert_eq!(env_failure_line(alone), Some(alone));
        // Le mot « failed » seul ne fait pas un résumé de tests : l'échec reste environnemental.
        let worded = "npm warn install failed for a package\nError: Cannot find native binding";
        assert!(env_failure_output(worded));
        assert!(counted_result("Tests  2 failed | 10 passed"));
        assert!(counted_result("test result: FAILED. 0 passed; 1 failed"));
        assert!(!counted_result("build failed, waiting for other jobs"));
    }

    #[test]
    fn spots_faulty_check_commands() {
        for out in [
            "error: unexpected argument 'project' found\n\nUsage: cargo test [OPTIONS]",
            "error: unrecognized subcommand 'tset'",
            "npm error Missing script: \"verify\"",
            "npm ERR! Missing script: \"verify\"",
        ] {
            assert!(command_usage_error(out), "{out}");
            assert!(env_failure_output(out), "{out}");
        }
        assert!(!command_usage_error("assertion failed: unexpected argument"));
        // Un test en échec qui cite l'erreur n'est pas une erreur d'environnement.
        let cited = "running 1 test\ntest cli::bad_arg ... FAILED\n\nfailures:\n  error: unexpected argument 'x' found\n\ntest result: FAILED. 0 passed; 1 failed";
        assert!(!command_usage_error(cited));
        assert!(!env_failure_output(cited));
        assert_eq!(env_failure_line(cited), None);
        // Loin de la tête de sortie : pas retenue non plus.
        assert!(!command_usage_error(
            "a\nb\nc\nd\ne\nerror: unexpected argument 'x' found"
        ));
        assert!(command_usage_error("\n\nerror: unexpected argument 'x' found"));
        assert_eq!(
            env_failure_line("Compiling x\nerror: unexpected argument 'project' found\nUsage"),
            Some("error: unexpected argument 'project' found")
        );
        assert_eq!(env_failure_line("test result: FAILED"), None);
    }

    #[test]
    fn reads_junit_failures() {
        let xml = r#"<testsuites><testsuite name="s">
            <testcase classname="Tests\Feature\A" name="ok" time="0.1"/>
            <testcase classname="Tests\Feature\A" name="ko"><failure message="x">boom</failure></testcase>
            <testcase classname="B" name="err"><error>e</error></testcase>
            <testcase classname="B" name="skip"><skipped/></testcase>
        </testsuite></testsuites>"#;
        assert_eq!(junit_failures(xml), ["B::err", "Tests\\Feature\\A::ko"]);
        assert!(junit_failures("pas du xml").is_empty());
    }

    #[test]
    fn detects_project_checks() {
        let root = tmp();
        std::fs::write(
            root.join("package.json"),
            r#"{"scripts":{"lint":"x","test":"y","dev":"z"}}"#,
        )
        .unwrap();
        std::fs::write(root.join("pnpm-lock.yaml"), "").unwrap();
        std::fs::create_dir_all(root.join("src-tauri")).unwrap();
        std::fs::write(root.join("src-tauri/Cargo.toml"), "").unwrap();
        let names: Vec<_> = detect(&root).into_iter().map(|g| (g.name, g.command, g.dir)).collect();
        assert_eq!(
            names,
            [
                ("lint".into(), "pnpm run lint".into(), "".into()),
                ("test".into(), "pnpm run test".into(), "".into()),
                (
                    "cargo check (src-tauri)".into(),
                    "cargo check --all-targets".into(),
                    "src-tauri".into()
                ),
                ("cargo test (src-tauri)".into(), "cargo test".into(), "src-tauri".into()),
            ]
        );
        // Un script `check` remplace le reste.
        std::fs::write(root.join("package.json"), r#"{"scripts":{"check":"a","test":"b"}}"#).unwrap();
        let names: Vec<_> = detect(&root).into_iter().map(|g| g.command).collect();
        assert_eq!(names, ["pnpm run check"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn file_roundtrip_and_run() {
        let root = tmp();
        std::fs::write(root.join("go.mod"), "").unwrap();
        let path = ensure_file(&root).unwrap();
        let cfg = load(&root).unwrap();
        assert!(cfg.from_file);
        assert_eq!(cfg.gates, detect(&root));
        assert!(std::fs::read_to_string(path).unwrap().contains("go test ./..."));

        let gates = [
            Gate::new("ok", "echo bonjour; echo erreur >&2", ""),
            Gate::new("ko", "echo cassé; exit 2", ""),
        ];
        let mut seen = Vec::new();
        let live = root.join("logs/gates-t.log");
        live_phase(Some(&live), "verify");
        let results = run_all(&root, &gates, &[], &Cancel::new(), Some(&live), |n| {
            seen.push(n.to_string())
        })
        .unwrap();
        assert_eq!(seen, ["ok", "ko"]);
        // Journal en direct : étape, puis chaque gate entre ses marqueurs, sortie comprise.
        let log = std::fs::read_to_string(&live).unwrap();
        let marks: Vec<serde_json::Value> = log
            .lines()
            .filter_map(|l| l.strip_prefix(LIVE_MARK))
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(marks[0]["phase"], "verify");
        assert_eq!(
            (marks[1]["start"].as_str(), marks[2]["end"].as_str()),
            (Some("ok"), Some("ok"))
        );
        assert_eq!(
            (marks[4]["end"].as_str(), marks[4]["passed"].as_bool()),
            (Some("ko"), Some(false))
        );
        assert!(log.contains("bonjour\nerreur") && log.contains("cassé"), "{log}");
        assert!(results[0].passed && results[0].output == "bonjour\nerreur");
        assert!(!results[1].passed && results[1].code == Some(2));
        let md = report("Essai", &results);
        assert!(md.contains("ÉCHEC : ko") && md.contains("cassé"), "{md}");
        std::fs::remove_dir_all(root).unwrap();
    }
}
