//! Gates : vérifications déterministes d'une tâche (typage, lint, tests…), lancées par IDEuh
//! dans le worktree de la tâche. Détectées d'après le projet, ajustables dans
//! `.ideuh/gates.toml` (versionnable : le reste de `.ideuh/` est ignoré).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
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
        path: path.to_string_lossy().into_owned(),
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
    }
    out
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
        .map(|e| e.file_name().to_string_lossy().into_owned())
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

/// Lance les gates actives dans `cwd`, dans l'ordre (toutes, même après un échec : le
/// rapport est complet). `progress` reçoit le nom de la gate qui démarre.
pub fn run_all(
    cwd: &Path,
    gates: &[Gate],
    env: &[(String, String)],
    cancel: &Cancel,
    mut progress: impl FnMut(&str),
) -> Result<Vec<GateResult>> {
    let mut results = Vec::new();
    for gate in gates.iter().filter(|g| g.enabled) {
        progress(&gate.name);
        let dir = if gate.dir.is_empty() {
            cwd.to_path_buf()
        } else {
            cwd.join(&gate.dir)
        };
        let mut cmd = Command::new("sh");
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
            },
            Err(e) if e.to_string() == "annulé" => return Err(e),
            Err(e) => GateResult {
                name: gate.name.clone(),
                command: gate.command.clone(),
                passed: false,
                code: None,
                duration_ms,
                output: e.to_string(),
            },
        };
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
        let results = run_all(&root, &gates, &[], &Cancel::new(), |n| seen.push(n.to_string())).unwrap();
        assert_eq!(seen, ["ok", "ko"]);
        assert!(results[0].passed && results[0].output == "bonjour\nerreur");
        assert!(!results[1].passed && results[1].code == Some(2));
        let md = report("Essai", &results);
        assert!(md.contains("ÉCHEC : ko") && md.contains("cassé"), "{md}");
        std::fs::remove_dir_all(root).unwrap();
    }
}
