//! Gates : vérifications déterministes d'une tâche (typage, lint, tests…), lancées par IDEuh
//! dans le worktree de la tâche. Détectées d'après le projet, ajustables dans
//! `.ideuh/gates.toml` (versionnable : le reste de `.ideuh/` est ignoré).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::platform::Slash;
use crate::process::{Cancel, Ending, Run, Supervised, Supervision, child_env};
use crate::resources::{self, Pool, Request};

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
    /// Secondes sans aucune sortie avant arrêt (absent ou 0 : pas de limite).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_timeout: Option<u64>,
    /// Secondes laissées aux processus entre SIGTERM et SIGKILL (10 par défaut).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kill_grace: Option<u64>,
    #[serde(default = "enabled")]
    pub enabled: bool,
    /// Tests qui échouent déjà sur la base du run : seuls les nouveaux échecs comptent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub baseline: bool,
    /// Rapport JUnit écrit par la commande (relatif au dossier de la gate) : avec `baseline`,
    /// la comparaison se fait test par test.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub junit: String,
    /// Ressources de la machine prises pendant la gate (voir resources.rs).
    #[serde(default)]
    pub resources: Vec<String>,
    /// Aucune autre gate sur la machine pendant celle-ci.
    #[serde(default)]
    pub machine_exclusive: bool,
    /// Capacités déclarées par `[resources.<nom>]` dans le gates.toml lu ; 1 sinon. Remplies par
    /// [`load`] ; une gate reçue en JSON (MCP, interface) garde celles qu'elle porte.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub capacities: BTreeMap<String, usize>,
}

/// Déclaration `[resources.<nom>]`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct Resource {
    /// Nombre de gates qui peuvent la tenir en même temps, sur toute la machine.
    #[serde(default = "one")]
    pub capacity: usize,
}

fn one() -> usize {
    1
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
            idle_timeout: None,
            kill_grace: None,
            enabled: true,
            baseline: false,
            junit: String::new(),
            resources: Vec::new(),
            machine_exclusive: false,
            capacities: BTreeMap::new(),
        }
    }

    /// Ce que la gate prend sur la machine avant de démarrer.
    fn request(&self) -> Request {
        Request {
            exclusive: self.machine_exclusive,
            resources: self
                .resources
                .iter()
                .map(|r| (r.clone(), self.capacities.get(r).copied().unwrap_or(1)))
                .collect(),
        }
    }

    /// Une gate qui compile du Rust prend une place de [`RUST_BUILD`], au plus `max` en même temps
    /// sur la machine (0 : sans limite). Un projet qui déclare la capacité garde la sienne.
    pub fn bounded(mut self, max: u32) -> Self {
        let listed = self.resources.iter().any(|r| r == RUST_BUILD);
        if max == 0 || !(listed || compiles_rust(&self.command)) {
            return self;
        }
        if !listed {
            self.resources.push(RUST_BUILD.into());
        }
        self.capacities.entry(RUST_BUILD.into()).or_insert(max as usize);
        self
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

/// Ressource de la machine que prennent les gates Rust (voir [`Gate::bounded`]). Une gate dont la
/// commande cache la compilation (script npm…) peut la demander elle-même.
pub const RUST_BUILD: &str = "rust-build";

/// Sous-commandes de Cargo qui ne compilent pas.
const LIGHT_CARGO: [&str; 9] = [
    "fmt", "metadata", "tree", "clean", "update", "fetch", "audit", "deny", "machete",
];

/// Options de Cargo qui prennent leur valeur dans le mot suivant (`cargo -C dir test`). Le
/// `+toolchain` tient en un seul mot : il n'est pas listé.
const CARGO_OPTIONS_WITH_VALUE: [&str; 5] = ["-C", "--manifest-path", "--config", "-Z", "--target-dir"];

/// La commande lance-t-elle une compilation Rust (`cargo`, `cross`) ?
fn compiles_rust(command: &str) -> bool {
    let mut words = command
        .split(|c: char| c.is_whitespace() || ";&|()\"'`".contains(c))
        .filter(|w| !w.is_empty());
    while let Some(word) = words.next() {
        let program = word.rsplit(['/', '\\']).next().unwrap_or(word);
        if matches!(program.trim_end_matches(".exe"), "cargo" | "cross") {
            // Sous-commande : premier mot qui n'est ni une option ni la valeur d'une option.
            let mut sub = None;
            while let Some(w) = words.next() {
                if CARGO_OPTIONS_WITH_VALUE.contains(&w) {
                    words.next();
                } else if !w.starts_with(['-', '+']) {
                    sub = Some(w);
                    break;
                }
            }
            if sub.is_some_and(|s| !LIGHT_CARGO.contains(&s)) {
                return true;
            }
        }
    }
    false
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct GatesFile {
    #[serde(default)]
    resources: BTreeMap<String, Resource>,
    #[serde(default, rename = "gate")]
    gates: Vec<Gate>,
}

/// Noms et capacités utilisables.
fn check_resources(declared: &BTreeMap<String, Resource>, gates: &[Gate]) -> Result<()> {
    let names = declared.keys().chain(gates.iter().flat_map(|g| &g.resources));
    for name in names {
        if !resources::valid_name(name) {
            return Err(Error::msg(format!(
                "ressource « {name} » : nom invalide (minuscules, chiffres, - et _, 40 au plus ; « machine » est réservé)"
            )));
        }
    }
    for (name, r) in declared {
        if !(1..=resources::MAX_CAPACITY).contains(&r.capacity) {
            return Err(Error::msg(format!(
                "ressource « {name} » : capacity entre 1 et {}",
                resources::MAX_CAPACITY
            )));
        }
    }
    Ok(())
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GatesConfig {
    pub gates: Vec<Gate>,
    /// Ressources déclarées (`[resources.<nom>]`).
    pub resources: BTreeMap<String, Resource>,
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
    let (file, from_file) = match std::fs::read_to_string(&path) {
        Ok(text) => {
            let invalid = |e: String| Error::msg(format!("{} : {e}", path.display()));
            let file: GatesFile = toml::from_str(&text).map_err(|e| invalid(e.to_string()))?;
            check_resources(&file.resources, &file.gates).map_err(|e| invalid(e.to_string()))?;
            (file, true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (
            GatesFile {
                gates: detect(root),
                ..Default::default()
            },
            false,
        ),
        Err(e) => return Err(e.into()),
    };
    let GatesFile { resources, mut gates } = file;
    for g in &mut gates {
        g.capacities = capacities(&resources, g);
    }
    Ok(GatesConfig {
        gates,
        resources,
        path: path.slash(),
        from_file,
    })
}

fn capacities(declared: &BTreeMap<String, Resource>, gate: &Gate) -> BTreeMap<String, usize> {
    gate.resources
        .iter()
        .filter_map(|name| Some((name.clone(), declared.get(name)?.capacity)))
        .collect()
}

/// Crée `.ideuh/gates.toml` à partir des gates détectées (s'il n'existe pas) et renvoie son chemin.
pub fn ensure_file(root: &Path) -> Result<PathBuf> {
    let path = gates_path(root);
    if !path.exists() {
        crate::tasks::ensure_state_dir(root)?;
        std::fs::write(&path, render(&detect(root), &BTreeMap::new()))?;
    }
    Ok(path)
}

fn render(gates: &[Gate], declared: &BTreeMap<String, Resource>) -> String {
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
# idle_timeout = 300        # facultatif : arrêt après ce nombre de secondes sans aucune sortie
# kill_grace = 10           # secondes entre SIGTERM et SIGKILL à l'arrêt de tous ses processus
# enabled = true
# baseline = false          # true : les échecs déjà présents sur la base du run sont tolérés
# junit = \"\"                # rapport JUnit écrit par la commande, pour comparer test par test
# resources = [\"gpu\"]       # ressources prises pendant la gate, partagées par toute la machine
# machine_exclusive = false # true : aucune autre gate sur la machine pendant celle-ci
#
# [resources.gpu]           # facultatif : une ressource non déclarée a une capacité de 1
# capacity = 1              # gates qui peuvent la tenir en même temps, tous projets confondus
#                           # (capacités différentes d'un projet à l'autre : la plus petite)
#
# Variables utilisables dans les commandes (et dans .ideuh/worktree.toml) : {worktree},
# {slug}, {task_id}, {root} ; aussi en variables d'environnement IDEUH_WORKTREE, IDEUH_SLUG,
# IDEUH_TASK_ID, IDEUH_ROOT. Exemple : DB_DATABASE=app_wt_{slug} php artisan test
#
# Attention aux ressources partagées : des tests lancés dans plusieurs worktrees en même
# temps sur la même base de données se marchent dessus.
",
    );
    for (name, r) in declared {
        out.push_str(&format!("\n[resources.{name}]\ncapacity = {}\n", r.capacity));
    }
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
        if let Some(idle) = g.idle_timeout {
            out.push_str(&format!("idle_timeout = {idle}\n"));
        }
        if let Some(grace) = g.kill_grace {
            out.push_str(&format!("kill_grace = {grace}\n"));
        }
        if g.baseline {
            out.push_str("baseline = true\n");
        }
        if !g.junit.is_empty() {
            out.push_str(&format!("junit = {}\n", q(&g.junit)));
        }
        if !g.resources.is_empty() {
            let list: Vec<String> = g.resources.iter().map(|r| q(r)).collect();
            out.push_str(&format!("resources = [{}]\n", list.join(", ")));
        }
        if g.machine_exclusive {
            out.push_str("machine_exclusive = true\n");
        }
    }
    out
}

/// Écrit `.ideuh/gates.toml` (gates déclarées par l'utilisateur ou par Claude). Les
/// ressources déjà déclarées dans le fichier sont conservées.
pub fn save(root: &Path, gates: &[Gate]) -> Result<PathBuf> {
    // Fichier invalide (une capacité hors bornes, par exemple) : ses ressources sont gardées telles
    // quelles, l'erreur de validation reste visible au lieu d'effacer la déclaration. Fichier
    // illisible (syntaxe) : remplacé, il n'y a rien à en garder.
    let declared = load(root).map_or_else(|_| declared_in_file(root), |c| c.resources);
    save_with(root, gates, &declared)
}

/// Ressources déclarées dans le fichier, même si ses gates sont invalides.
fn declared_in_file(root: &Path) -> BTreeMap<String, Resource> {
    #[derive(Deserialize)]
    struct OnlyResources {
        #[serde(default)]
        resources: BTreeMap<String, Resource>,
    }
    std::fs::read_to_string(gates_path(root))
        .ok()
        .and_then(|text| toml::from_str::<OnlyResources>(&text).ok())
        .map(|f| f.resources)
        .unwrap_or_default()
}

/// Comme [`save`], en remplaçant aussi les ressources déclarées.
pub fn save_with(root: &Path, gates: &[Gate], declared: &BTreeMap<String, Resource>) -> Result<PathBuf> {
    check_resources(declared, gates)?;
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
    std::fs::write(&path, render(gates, declared))?;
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

/// Pourquoi une gate s'est arrêtée.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GateCause {
    Passed,
    /// La commande a rendu un code d'erreur.
    #[default]
    Failed,
    /// Délai total dépassé.
    Timeout,
    /// Aucune sortie pendant `idle_timeout`.
    Idle,
    Cancelled,
    /// Lancement impossible (commande introuvable…) ou processus tué par un signal.
    Crash,
    /// Des processus de la gate survivent à SIGKILL.
    CleanupFailed,
}

impl GateCause {
    pub fn label(self) -> &'static str {
        match self {
            Self::Passed => "réussie",
            Self::Failed => "échec",
            Self::Timeout => "délai dépassé",
            Self::Idle => "inactivité",
            Self::Cancelled => "annulée",
            Self::Crash => "plantage",
            Self::CleanupFailed => "nettoyage non confirmé",
        }
    }
}

/// Journal d'exécution d'une gate.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GateProcess {
    pub pid: u32,
    /// Scope systemd ; absent : groupe de processus `pid`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// Début et fin, en millisecondes Unix.
    pub started_at: i64,
    pub ended_at: i64,
}

// Désérialisé par l'implémentation de `Deserialize` plus bas (`remote = "Self"`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", remote = "Self")]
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
    #[serde(default)]
    pub cause: GateCause,
    /// Plus aucun processus de la gate n'est vivant, prouvé : rien n'a été lancé, ou le cgroup de
    /// son scope a été lu vide (Job Object vide sous Windows). Jamais sans scope systemd sous Linux
    /// (un processus détaché y échappe), jamais hors Linux et Windows.
    #[serde(default)]
    pub cleanup_confirmed: bool,
    /// Absent si la commande n'a pas pu être lancée.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<GateProcess>,
}

impl Serialize for GateResult {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        GateResult::serialize(self, s)
    }
}

impl<'de> Deserialize<'de> for GateResult {
    /// Un résultat enregistré avant l'ajout de `cause` la reçoit par défaut (`Failed`) : une gate
    /// réussie en déduit `Passed`, seule cause possible d'une réussite.
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let mut r = GateResult::deserialize(d)?;
        if r.passed {
            r.cause = GateCause::Passed;
        }
        Ok(r)
    }
}

/// Début des lignes ajoutées par IDEuh à la sortie d'une gate qu'il a dû arrêter.
const IDEUH_NOTE: &str = "[IDEuh] ";

impl GateResult {
    /// Ce qu'IDEuh dit d'une gate arrêtée (délai, inactivité, processus survivants).
    pub fn interruption(&self) -> Option<String> {
        if !matches!(
            self.cause,
            GateCause::Timeout | GateCause::Idle | GateCause::CleanupFailed
        ) {
            return None;
        }
        let notes: Vec<&str> = self.output.lines().filter_map(|l| l.strip_prefix(IDEUH_NOTE)).collect();
        Some(if notes.is_empty() {
            self.cause.label().to_string()
        } else {
            notes.join(" ; ")
        })
    }
}

/// Noms des gates en échec, avec la cause quand ce n'est pas un simple échec de la commande.
pub fn failed_summary(results: &[GateResult]) -> String {
    results
        .iter()
        .filter(|r| !r.passed)
        .map(|r| match r.cause {
            GateCause::Failed | GateCause::Passed => r.name.clone(),
            cause => format!("{} ({})", r.name, cause.label()),
        })
        .collect::<Vec<_>>()
        .join(", ")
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

/// Propriétaire d'une place de la file des vérifications : ce qui la tient, de quoi le nommer.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Owner {
    pub task: Option<String>,
    pub graph: Option<i64>,
    pub node: Option<String>,
    /// Autre précision (intégration du run, référence de la base…).
    pub what: Option<String>,
    /// Clé explicite dans le registre des vérifications (intégration d'une tâche d'un graphe,
    /// voir [`crate::tasks::verify::integration_key`]) ; sinon déduite de la tâche ou du nœud.
    pub key: Option<String>,
}

impl Owner {
    pub fn task(id: &str) -> Self {
        Self {
            task: Some(id.to_string()),
            ..Default::default()
        }
    }

    pub fn what(what: &str) -> Self {
        Self {
            what: Some(what.to_string()),
            ..Default::default()
        }
    }

    /// Clé de ce propriétaire dans le registre des vérifications (clé explicite, tâche, ou gate
    /// de nœud) ; vide s'il n'en a pas (intégration hors graphe, référence de la base).
    pub fn key(&self) -> String {
        if let Some(k) = &self.key {
            return k.clone();
        }
        match (&self.task, self.graph, &self.node) {
            (Some(t), _, _) => t.clone(),
            (None, Some(g), Some(n)) => crate::tasks::verify::node_gate_key(g, n),
            _ => String::new(),
        }
    }

    /// Nœud (et graphe) ou tâche, tels que l'utilisateur les reconnaît.
    pub fn label(&self) -> String {
        let mut parts = Vec::new();
        match (&self.node, self.graph) {
            (Some(n), Some(g)) => parts.push(format!("nœud {n} du graphe {g}")),
            (Some(n), None) => parts.push(format!("nœud {n}")),
            (None, Some(g)) => parts.push(format!("graphe {g}")),
            (None, None) => {}
        }
        if let Some(t) = &self.task {
            parts.push(format!("tâche {t}"));
        }
        if let Some(w) = &self.what {
            parts.push(w.clone());
        }
        if parts.is_empty() {
            "vérification inconnue".to_string()
        } else {
            parts.join(", ")
        }
    }
}

struct SlotState {
    next: u64,
    holders: Vec<(u64, Owner)>,
    /// Numéro du prochain ticket d'attente.
    next_ticket: u64,
    /// File d'attente par ordre d'arrivée : une place libérée revient au plus ancien.
    queue: std::collections::VecDeque<u64>,
}

/// Limite le nombre de vérifications simultanées (builds et tests sont lourds). Chaque place a un
/// propriétaire, nommé dans le message d'attente de celles qui la suivent.
pub(crate) struct Slots {
    state: Mutex<SlotState>,
    freed: Condvar,
}

thread_local! {
    /// Place tenue par ce fil : les gates qu'il lance s'y rattachent (voir [`current_slot`]).
    static CURRENT_SLOT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Clé de vérification (tâche ou nœud, voir [`Owner::key`]) de la place tenue par ce fil.
    static CURRENT_KEY: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// Clé, dans le registre des vérifications, du propriétaire de la place tenue par le fil
/// courant (vide : aucune). Les scopes de ses gates la portent, tant qu'ils vivent.
pub fn current_key() -> String {
    CURRENT_KEY.with(|c| c.borrow().clone())
}

/// Place de la file tenue par le fil courant (0 : aucune). Une gate rattache son scope à la place
/// de son fil de lancement : celui qui prend la place doit donc lancer ses gates lui-même (c'est le
/// cas de toutes les vérifications : voir `baseline::run_gates`, appelé sous la place).
pub fn current_slot() -> u64 {
    CURRENT_SLOT.with(|c| c.get())
}

/// Clé de vérification posée sur le fil courant sans prendre de place de la file (commande
/// d'un nœud shell) : les scopes des gates qu'il lance la portent, et pause comme annulation du
/// graphe les voient (voir [`crate::platform::any_live_scope_for`]). La clé précédente revient
/// à la destruction du garde.
pub fn keyed(key: &str) -> KeyGuard {
    KeyGuard(CURRENT_KEY.with(|c| c.replace(key.to_string())))
}

pub struct KeyGuard(String);

impl Drop for KeyGuard {
    fn drop(&mut self) {
        let previous = std::mem::take(&mut self.0);
        CURRENT_KEY.with(|c| *c.borrow_mut() = previous);
    }
}

impl Slots {
    pub const fn new() -> Self {
        Self {
            state: Mutex::new(SlotState {
                next: 1,
                holders: Vec::new(),
                next_ticket: 1,
                queue: std::collections::VecDeque::new(),
            }),
            freed: Condvar::new(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SlotState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn take(&self, mut state: std::sync::MutexGuard<'_, SlotState>, owner: Owner) -> SlotGuard<'_> {
        let id = state.next;
        state.next += 1;
        CURRENT_KEY.with(|c| *c.borrow_mut() = owner.key());
        state.holders.push((id, owner));
        CURRENT_SLOT.with(|c| c.set(id));
        SlotGuard(self, id)
    }

    /// Prise bloquante, sans annulation : réservée aux tests (le code passe par
    /// [`Slots::acquire_unless`], qui renonce sur annulation).
    #[cfg(test)]
    pub fn acquire(&self, max: usize, owner: Owner) -> SlotGuard<'_> {
        self.acquire_unless(max, owner, || {}, |_| {}, || false)
            .expect("sans abandon")
    }

    /// Nombre d'attendants dans la file (tests).
    #[cfg(test)]
    pub fn queued(&self) -> usize {
        self.lock().queue.len()
    }

    /// Propriétaires des places prises, avec la gate qui tourne sous chacune (nœud ou tâche,
    /// commande, PID), séparés par « ; ».
    pub fn holders(&self) -> String {
        let held = self.lock().holders.clone();
        let live = crate::platform::live_scopes();
        let one = |(id, owner): &(u64, Owner)| {
            let gates: Vec<String> = live
                .iter()
                .filter(|s| s.slot == *id)
                .map(|s| {
                    let command: String = s
                        .command
                        .chars()
                        .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
                        .take(80)
                        .collect();
                    let pid = s.pid.map_or(String::new(), |p| format!(", PID {p}"));
                    format!("gate « {} » (`{command}`){pid}", s.name)
                })
                .collect();
            if gates.is_empty() {
                owner.label()
            } else {
                format!("{}, {}", owner.label(), gates.join(", "))
            }
        };
        held.iter().map(one).collect::<Vec<_>>().join(" ; ")
    }

    /// Prend une place, ou renonce (`None`) dès que `give_up` devient vrai pendant l'attente.
    /// Équitable : chaque appel prend un ticket à l'arrivée et une place libérée revient au plus
    /// ancien attendant, tous usages et projets confondus. Une attente abandonnée rend son ticket
    /// sans bloquer les suivants. File occupée : `before_wait` passe d'abord (arrêt des scopes sans
    /// propriétaire, qui peut libérer une place), puis `on_wait` reçoit les propriétaires des
    /// places et la position dans la file si elle l'est encore.
    pub fn acquire_unless(
        &self,
        max: usize,
        owner: Owner,
        before_wait: impl FnOnce(),
        on_wait: impl FnOnce(&str),
        give_up: impl Fn() -> bool,
    ) -> Option<SlotGuard<'_>> {
        let max = max.max(1);
        let ticket = {
            let mut state = self.lock();
            let t = state.next_ticket;
            state.next_ticket += 1;
            state.queue.push_back(t);
            t
        };
        let _ticket = TicketGuard(self, ticket);
        let blocked = |s: &SlotState| s.holders.len() >= max || s.queue.front() != Some(&ticket);
        let must_wait = blocked(&self.lock());
        if must_wait {
            before_wait();
            let position = {
                let state = self.lock();
                blocked(&state).then(|| state.queue.iter().position(|t| *t == ticket).unwrap_or(0) + 1)
            };
            if let Some(position) = position {
                let holders = self.holders();
                on_wait(&if position > 1 {
                    format!("{holders} ; position {position} dans la file")
                } else {
                    holders
                });
            }
        }
        let mut state = self.lock();
        while blocked(&state) {
            if give_up() {
                return None;
            }
            state = self
                .freed
                .wait_timeout(state, Duration::from_millis(200))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        if give_up() {
            return None;
        }
        state.queue.retain(|t| *t != ticket);
        let guard = self.take(state, owner);
        // Le suivant peut passer si la capacité le permet encore.
        self.freed.notify_all();
        Some(guard)
    }
}

/// Ticket d'attente : rendu à la sortie de l'attente, quelle qu'en soit l'issue.
struct TicketGuard<'a>(&'a Slots, u64);

impl Drop for TicketGuard<'_> {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        let before = state.queue.len();
        state.queue.retain(|t| *t != self.1);
        let changed = state.queue.len() != before;
        drop(state);
        if changed {
            self.0.freed.notify_all();
        }
    }
}

pub struct SlotGuard<'a>(&'a Slots, u64);

impl Drop for SlotGuard<'_> {
    fn drop(&mut self) {
        self.0.lock().holders.retain(|(id, _)| *id != self.1);
        CURRENT_SLOT.with(|c| {
            if c.get() == self.1 {
                c.set(0);
                CURRENT_KEY.with(|k| k.borrow_mut().clear());
            }
        });
        self.0.freed.notify_all();
    }
}

/// Message d'attente d'une place : nomme les gates qui occupent la file.
pub fn waiting_message(holders: &str) -> String {
    if holders.is_empty() {
        WAITING.to_string()
    } else {
        format!("en file d'attente (occupée par {holders})")
    }
}

/// Étape affichée quand les propriétaires de la file ne sont pas connus.
pub const WAITING: &str = "en file d'attente (une autre vérification tourne)";

/// Message d'attente d'une place de la file des vérifications ?
pub fn is_queue_waiting(text: &str) -> bool {
    text.starts_with("en file d'attente (")
}

/// Arrête les scopes de gates de cette instance qui ne sont à aucune vérification enregistrée
/// (voir [`crate::platform::stop_unowned_scopes`]) : à lancer avant de mettre une vérification en
/// attente et à la reprise d'un graphe. Renvoie les scopes arrêtés avec preuve.
pub fn stop_unowned_scopes() -> Vec<String> {
    let orphans = crate::platform::stop_unowned_scopes();
    for u in &orphans.unconfirmed {
        eprintln!(
            "[ideuh] scope {} sans vérification : arrêt non confirmé, nouvel essai plus tard",
            u.unit
        );
    }
    orphans.cleaned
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
/// Chaque gate est supervisée : aucun de ses processus ne lui survit (voir [`Run::supervise`]).
/// Avant de démarrer, elle attend ses ressources sur la machine (voir resources.rs) : `progress`
/// reçoit alors le motif de l'attente ([`resources::is_waiting`]), qui ne compte pas dans son
/// délai.
///
/// Une annulation rend une erreur, sans rapport : les résultats des gates déjà terminées ne sont
/// pas rendus (un run annulé n'a pas de rapport). Seul le message d'erreur dit si le nettoyage de
/// la gate interrompue n'a pas été confirmé.
pub fn run_all(
    cwd: &Path,
    gates: &[Gate],
    env: &[(String, String)],
    cancel: &Cancel,
    live: Option<&Path>,
    progress: impl FnMut(&str),
) -> Result<Vec<GateResult>> {
    run_all_in(resources::machine(), cwd, gates, env, cancel, live, progress)
}

/// Attend que les ressources de `gate` soient libres sur la machine, sans les garder : elles sont
/// rendues aussitôt prises, et [`run_all`] les reprend ensuite, le plus souvent sans attendre.
/// Permet d'attendre hors d'un verrou que [`run_all`] tiendra ensuite (nœud shell) ; les tenir
/// pendant l'attente du verrou pourrait interbloquer avec une gate exclusive lancée sous ce même
/// verrou. `progress` reçoit le motif de l'attente comme dans [`run_all`]. Faux si `cancel` l'a
/// interrompue (le lancement est alors désarmé) ; sinon le lancement reste armé pour
/// [`run_all`], qui verra une annulation reçue entre-temps.
pub fn wait_resources(gate: &Gate, cancel: &Cancel, mut progress: impl FnMut(&str)) -> Result<bool> {
    let acquired = cancel
        .wait(|cancelled| resources::machine().acquire(&gate.request(), cancelled, |wait| progress(&wait.message())));
    match acquired {
        Ok(Some(_lease)) => Ok(true),
        Ok(None) => {
            cancel.finished();
            Ok(false)
        }
        // Problème d'infrastructure : laissé à `run_all`, qui en fait un échec de la gate.
        Err(_) => Ok(true),
    }
}

fn run_all_in(
    pool: &Pool,
    cwd: &Path,
    gates: &[Gate],
    env: &[(String, String)],
    cancel: &Cancel,
    live: Option<&Path>,
    mut progress: impl FnMut(&str),
) -> Result<Vec<GateResult>> {
    let mut results = Vec::new();
    // Une annulation reçue entre deux gates est gardée : la suivante ne démarre pas.
    let _batch = cancel.batch();
    for gate in gates.iter().filter(|g| g.enabled) {
        // Avant de prendre les ressources : un serveur sccache lent à démarrer ne les bloque pas.
        start_sccache(env, &|| cancel.requested());
        if cancel.requested() {
            cancel.finished();
            return Err(Error::msg("annulé"));
        }
        let acquired = cancel.wait(|cancelled| {
            pool.acquire(&gate.request(), cancelled, |wait| {
                live_mark(
                    live,
                    serde_json::json!({ "note": wait.kind(), "resource": wait.names(), "gate": gate.name }),
                );
                progress(&wait.message());
            })
        });
        let lease = match acquired {
            Ok(Some(lease)) => lease,
            Ok(None) => {
                cancel.finished();
                return Err(Error::msg("annulé"));
            }
            // Problème d'infrastructure : la gate échoue, les autres résultats sont gardés.
            Err(e) => {
                cancel.finished();
                let result = not_started(gate, format!("ressources de la machine inaccessibles ({e})"), 0);
                live_mark(
                    live,
                    serde_json::json!({ "end": gate.name, "passed": false, "cause": result.cause, "error": result.output }),
                );
                results.push(result);
                continue;
            }
        };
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
        cmd.env(resources::HELD_VAR, lease.held());
        child_env(&mut cmd);
        let lease_names = lease.held().replace(',', ", ");
        let names = lease_names.clone();
        let notes = live.map(Path::to_path_buf);
        let supervision = Supervision {
            // Retrouvées dans le scope si IDEuh s'arrête avant la fin prouvée de la gate.
            description: resources::describe(&gate.name, &gate.request()),
            hold: Some(Box::new(lease)),
            // Ressources gardées faute d'arrêt prouvé : à redire dans le journal du nœud.
            on_held: Some(Box::new(move |p, c| {
                let note = match c {
                    Some(c) => held_message(&names, p, c),
                    None => released_message(&names, p),
                };
                eprintln!("[ideuh] {note}");
                live_note(notes.as_deref(), &note);
            })),
            idle_timeout: gate.idle_timeout.filter(|&s| s > 0).map(Duration::from_secs),
            command: gate.command.clone(),
            kill_grace: gate
                .kill_grace
                .map_or(crate::platform::DEFAULT_KILL_GRACE, Duration::from_secs),
            ..Default::default()
        };
        let started = Instant::now();
        let started_at = chrono::Utc::now().timestamp_millis();
        let run = Run::new(&gate.name, Duration::from_secs(gate.timeout.max(1)))
            .cancel(cancel)
            .tee(live)
            .supervise(cmd, supervision, |p| {
                live_mark(
                    live,
                    serde_json::json!({ "process": gate.name, "pid": p.pid, "scope": p.scope }),
                );
                if let Some(note) = &p.note {
                    live_note(live, note);
                }
            });
        let duration_ms = started.elapsed().as_millis() as u64;
        let result = match run {
            Ok(s) => {
                let still = s.held.then(|| {
                    held_message(
                        &lease_names,
                        &s.process,
                        &crate::platform::Cleanup {
                            survivors: s.survivors.clone(),
                            confirmed: s.confirmed,
                        },
                    )
                });
                let launch = s.process.note.clone();
                let mut result = finished(gate, &dir, s, started_at, duration_ms);
                if let Some(note) = launch {
                    add_note(&mut result.output, &note);
                }
                if let Some(note) = still {
                    add_note(&mut result.output, &note);
                }
                result
            }
            Err(e) => {
                // `supervise` ne rend une erreur que si rien n'a été lancé : l'armement de l'annulation est relâché.
                cancel.finished();
                not_started(gate, e.to_string(), duration_ms)
            }
        };
        let interruption = result.interruption();
        if let Some(why) = &interruption {
            live_note(live, why);
        }
        let process = result.process.as_ref();
        live_mark(
            live,
            serde_json::json!({
                "end": result.name,
                "passed": result.passed,
                "code": result.code,
                "ms": result.duration_ms,
                "cause": result.cause,
                "cancelled": result.cause == GateCause::Cancelled,
                "cleanupConfirmed": result.cleanup_confirmed,
                "pid": process.map(|p| p.pid),
                "scope": process.and_then(|p| p.scope.clone()),
                "error": process.is_none().then(|| result.output.clone()),
            }),
        );
        match result.cause {
            GateCause::Cancelled => return Err(Error::msg("annulé")),
            // Annulation dont le nettoyage a échoué : à dire, pas à taire.
            GateCause::CleanupFailed if cancel.was_cancelled() => {
                return Err(Error::msg(format!(
                    "annulé, mais « {} » : {}",
                    result.name,
                    interruption.unwrap_or_default()
                )));
            }
            _ => results.push(result),
        }
    }
    // Annulée après la dernière gate : l'annulation n'est pas perdue non plus.
    if cancel.requested() {
        cancel.finished();
        return Err(Error::msg("annulé"));
    }
    Ok(results)
}

/// Gate qui n'a pas pu démarrer (ressources inaccessibles, lancement impossible) : un problème
/// d'environnement, que l'agent ne peut pas corriger.
fn not_started(gate: &Gate, why: String, duration_ms: u64) -> GateResult {
    GateResult {
        name: gate.name.clone(),
        command: gate.command.clone(),
        passed: false,
        code: None,
        duration_ms,
        output: why,
        env_error: true,
        failures: vec![],
        note: None,
        cause: GateCause::Crash,
        // Rien n'a été lancé : rien à nettoyer.
        cleanup_confirmed: true,
        process: None,
    }
}

/// Marque des avis de ressource gardée après la fin de sa gate (journal et rapport).
const STILL_HELD: &str = "toujours tenu";

/// Avis d'une ressource gardée faute d'arrêt prouvé de l'arbre de sa gate.
fn held_message(names: &str, p: &crate::process::Spawned, c: &crate::platform::Cleanup) -> String {
    let what = if names.contains(',') {
        format!("ressources {names} {STILL_HELD}es")
    } else {
        format!("ressource {names} {STILL_HELD}e")
    };
    let pids: Vec<String> = if c.survivors.is_empty() {
        vec![p.pid.to_string()]
    } else {
        c.survivors.iter().map(|s| s.pid.to_string()).collect()
    };
    let container = match &p.scope {
        Some(scope) => format!("scope {scope} non terminé"),
        None => "processus encore vivants".to_string(),
    };
    format!("{what} : {container}, PID {}", pids.join(", "))
}

/// Avis de fin d'une ressource gardée : l'arrêt est enfin prouvé.
fn released_message(names: &str, p: &crate::process::Spawned) -> String {
    let what = if names.contains(',') {
        format!("ressources {names} rendues")
    } else {
        format!("ressource {names} rendue")
    };
    match &p.scope {
        Some(scope) => format!("{what} : scope {scope} terminé"),
        None => format!("{what} : processus arrêtés"),
    }
}

/// Ajoute une ligne d'IDEuh à la sortie d'une gate.
fn add_note(output: &mut String, note: &str) {
    if !output.is_empty() {
        output.push('\n');
    }
    output.push_str(IDEUH_NOTE);
    output.push_str(note);
}

/// Ajoute une ligne d'IDEuh au journal en direct du nœud, s'il y en a un.
fn live_note(live: Option<&Path>, note: &str) {
    if let Some(path) = live {
        let _ = std::fs::OpenOptions::new()
            .append(true)
            .open(path)
            .and_then(|mut f| std::io::Write::write_all(&mut f, format!("\n{IDEUH_NOTE}{note}\n").as_bytes()));
    }
}

/// Résultat d'une gate lancée.
fn finished(gate: &Gate, dir: &Path, s: Supervised, started_at: i64, duration_ms: u64) -> GateResult {
    let cause = if !s.survivors.is_empty() {
        GateCause::CleanupFailed
    } else {
        match s.ending {
            Ending::Timeout => GateCause::Timeout,
            Ending::Idle => GateCause::Idle,
            Ending::Cancelled => GateCause::Cancelled,
            Ending::Exited if s.error.is_some() => GateCause::Crash,
            Ending::Exited if s.success => GateCause::Passed,
            Ending::Exited if s.code.is_none() || env_exit_code(s.code) => GateCause::Crash,
            Ending::Exited => GateCause::Failed,
        }
    };
    let passed = cause == GateCause::Passed;
    let mut notes = Vec::new();
    match s.ending {
        Ending::Timeout => notes.push(format!(
            "délai dépassé au bout de {} s, vérification arrêtée",
            gate.timeout.max(1)
        )),
        Ending::Idle => notes.push(format!(
            "aucune sortie pendant {} s (idle_timeout), vérification arrêtée",
            gate.idle_timeout.unwrap_or_default()
        )),
        Ending::Exited | Ending::Cancelled => {}
    }
    if let Some(e) = &s.error {
        notes.push(format!("processus lancé mais impossible à suivre ({e})"));
    }
    if !s.survivors.is_empty() {
        notes.push(survivors_message(&s.survivors));
    }
    // `stderr` ne porte que ce qui précède `exec 2>&1` : un refus de systemd-run.
    let all = format!("{}{}", s.stdout, s.stderr);
    let mut output = tail(&all);
    for note in &notes {
        add_note(&mut output, note);
    }
    let interrupted = matches!(cause, GateCause::Timeout | GateCause::Idle | GateCause::CleanupFailed);
    GateResult {
        name: gate.name.clone(),
        command: gate.command.clone(),
        passed,
        code: s.code,
        duration_ms,
        env_error: !passed && (interrupted || s.error.is_some() || env_exit_code(s.code) || env_failure_output(&all)),
        failures: if gate.junit.is_empty() || passed || s.ending != Ending::Exited {
            vec![]
        } else {
            std::fs::read_to_string(dir.join(&gate.junit))
                .map(|x| junit_failures(&x))
                .unwrap_or_default()
        },
        note: None,
        output,
        cause,
        cleanup_confirmed: s.confirmed && s.survivors.is_empty() && s.error.is_none(),
        process: Some(GateProcess {
            pid: s.process.pid,
            scope: s.process.scope,
            started_at,
            ended_at: chrono::Utc::now().timestamp_millis(),
        }),
    }
}

fn survivors_message(survivors: &[crate::platform::Survivor]) -> String {
    let list: Vec<String> = survivors
        .iter()
        .map(|s| format!("PID {} (`{}`)", s.pid, s.command))
        .collect();
    format!(
        "nettoyage non confirmé, processus encore vivants après SIGKILL : {}",
        list.join(", ")
    )
}

/// Attente maximale du démarrage du serveur sccache.
const SCCACHE_START: Duration = Duration::from_secs(30);

/// Le serveur de sccache, s'il s'est éteint, est relancé hors de la gate, avant qu'elle prenne ses
/// ressources : démarré par elle, il serait arrêté avec elle, sous les pieds des autres
/// compilations. Sous Windows, il ne doit pas non plus rester dans un Job Object de vérification
/// (voir `Run::finish`). L'attente est bornée par [`SCCACHE_START`] et cesse dès que `cancelled`
/// le dit.
fn start_sccache(env: &[(String, String)], cancelled: &dyn Fn() -> bool) {
    start_sccache_within(env, SCCACHE_START, cancelled);
}

fn start_sccache_within(env: &[(String, String)], limit: Duration, cancelled: &dyn Fn() -> bool) {
    let Some((_, wrapper)) = env.iter().find(|(k, _)| k == "RUSTC_WRAPPER") else {
        return;
    };
    if !Path::new(wrapper).file_stem().is_some_and(|n| n == "sccache") {
        return;
    }
    let mut cmd = std::process::Command::new(wrapper);
    cmd.arg("--start-server")
        .envs(env.iter().map(|(k, v)| (k, v)))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // Lancé hors de `Run` : celui-ci tue l'arbre de son processus (groupe, Job Object) à sa fin,
    // et le serveur, qui en est le petit-fils, mourrait avec. Les tubes ne sont pas lus : le
    // serveur, qui les hérite, ne doit pas bloquer la lecture. Déjà démarré : code non nul,
    // sans conséquence.
    let Ok(mut child) = crate::process::child_env(&mut cmd).spawn() else {
        return;
    };
    let deadline = Instant::now() + limit;
    while matches!(child.try_wait(), Ok(None)) {
        if cancelled() {
            // Annulation : le client est abandonné de la même façon, sans attendre le délai.
            let _ = child.kill();
            let _ = child.wait();
            return;
        }
        if Instant::now() > deadline {
            // Seul le client est visé (fils direct, non encore récolté : son PID est réservé) ;
            // le serveur, s'il a démarré, continue.
            eprintln!(
                "[ideuh] sccache --start-server sans réponse au bout de {} s, abandonné",
                limit.as_secs()
            );
            let _ = child.kill();
            let _ = child.wait();
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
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
        let mark = match r.cause {
            _ if r.passed => "OK".to_string(),
            GateCause::Failed | GateCause::Passed => "ÉCHEC".to_string(),
            cause => cause.label().to_uppercase(),
        };
        out.push_str(&format!("- {mark} : {} (`{}`)\n", r.name, r.command));
        if let Some(note) = &r.note {
            out.push_str(&format!("  ({note})\n"));
        }
    }
    for r in results.iter().filter(|r| !r.passed) {
        let code = r.code.map_or("aucun".to_string(), |c| c.to_string());
        let cause = match r.cause {
            GateCause::Failed | GateCause::Passed => String::new(),
            cause => format!(" : {}", cause.label()),
        };
        out.push_str(&format!(
            "\n## {}{cause} (code de sortie : {code})\n\nCommande : `{}`\n\n```\n{}\n```\n",
            r.name, r.command, r.output
        ));
    }
    let journal: Vec<String> = results.iter().filter_map(journal_line).collect();
    if !journal.is_empty() {
        out.push_str(&format!("\n## Journal d'exécution\n\n{}\n", journal.join("\n")));
    }
    out
}

fn journal_line(r: &GateResult) -> Option<String> {
    let p = r.process.as_ref()?;
    let time = |ms: i64| {
        chrono::DateTime::from_timestamp_millis(ms).map_or_else(
            || "?".to_string(),
            |t| t.with_timezone(&chrono::Local).format("%H:%M:%S").to_string(),
        )
    };
    let container = match &p.scope {
        Some(scope) => format!("scope {scope}"),
        None => format!("groupe {}", p.pid),
    };
    // Ressource gardée après la gate (arrêt non prouvé) : dite même pour une gate réussie.
    let held: String = r
        .output
        .lines()
        .filter_map(|l| l.strip_prefix(IDEUH_NOTE))
        .filter(|l| l.contains(STILL_HELD))
        .map(|l| format!(" ; {l}"))
        .collect();
    Some(format!(
        "- {} : PID {}, {container}, commande `{}`, début {}, fin {}, code {}, cause : {}, nettoyage {}{held}",
        r.name,
        p.pid,
        r.command,
        time(p.started_at),
        time(p.ended_at),
        r.code.map_or("aucun".to_string(), |c| c.to_string()),
        r.cause.label(),
        cleanup_label(r, p),
    ))
}

/// Ce que le journal dit du nettoyage : confirmé, partiel (Linux sans scope systemd, le processus
/// détaché échappe à la gate), non vérifiable sur ce système, ou non confirmé (survivants, suivi
/// en échec ; sous Windows, il n'y a jamais de scope).
fn cleanup_label(r: &GateResult, p: &GateProcess) -> &'static str {
    cleanup_label_on(r, p, cfg!(target_os = "linux"))
}

fn cleanup_label_on(r: &GateResult, p: &GateProcess, linux: bool) -> &'static str {
    if r.cleanup_confirmed {
        "confirmé"
    } else if r.cause == GateCause::CleanupFailed {
        "non confirmé"
    } else if !crate::platform::TREE_VERIFIED {
        "non vérifiable sur ce système"
    } else if linux && p.scope.is_none() {
        "partiel (sans scope systemd)"
    } else {
        "non confirmé"
    }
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
    fn rust_gates_share_the_machine_build_slots() {
        for heavy in [
            "cargo test",
            "cargo +nightly --locked clippy",
            "cd x && ~/.cargo/bin/cargo build",
            "cargo fmt --check && cargo check",
            "sh -c 'cargo nextest run'",
            "cargo -C dir test",
            "cargo --manifest-path x/Cargo.toml build",
            "cargo -Z unstable-options --target-dir t check",
        ] {
            assert!(compiles_rust(heavy), "{heavy}");
        }
        for light in [
            "npm test",
            "cargo fmt --all --check",
            "cargo --version",
            "echo cargos build",
            "cargo -C dir fmt --check",
            "cargo --manifest-path x/Cargo.toml metadata",
        ] {
            assert!(!compiles_rust(light), "{light}");
        }
        let request = |g: Gate, max| g.bounded(max).request().resources;
        let slot = |n| vec![(RUST_BUILD.to_string(), n)];
        assert_eq!(request(Gate::new("t", "cargo test", ""), 2), slot(2));
        assert_eq!(request(Gate::new("t", "cargo test", ""), 0), []);
        assert_eq!(request(Gate::new("t", "npm test", ""), 2), []);
        // Demandée par le projet : capacité du réglage, sauf si le projet la déclare.
        let mut asked = Gate::new("t", "npm run check", "");
        asked.resources = vec![RUST_BUILD.into()];
        assert_eq!(request(asked.clone(), 2), slot(2));
        asked.capacities.insert(RUST_BUILD.into(), 1);
        assert_eq!(request(asked, 2), slot(1));
        assert!(resources::valid_name(RUST_BUILD));
    }

    /// Résultats enregistrés avant l'ajout de `cause` : la cause se déduit de `passed`.
    #[test]
    fn old_results_derive_their_cause() {
        let old = |passed: bool| {
            serde_json::json!({
                "name": "g", "command": "true", "passed": passed, "code": 0, "durationMs": 1, "output": ""
            })
        };
        let read = |v| serde_json::from_value::<GateResult>(v).unwrap();
        assert_eq!(read(old(true)).cause, GateCause::Passed);
        assert_eq!(read(old(false)).cause, GateCause::Failed);
        let mut timeout = old(false);
        timeout["cause"] = "timeout".into();
        let r = read(timeout);
        assert_eq!(r.cause, GateCause::Timeout);
        // Aller-retour inchangé.
        let again = read(serde_json::to_value(&r).unwrap());
        assert_eq!((again.cause, again.passed), (GateCause::Timeout, false));
    }

    #[test]
    fn a_queue_slot_names_its_owner_and_its_gate() {
        let slots = Slots::new();
        let owner = Owner {
            task: Some("t1".into()),
            graph: Some(7),
            node: Some("n2".into()),
            what: None,
            key: None,
        };
        let _slot = slots.acquire(1, owner);
        // Pas encore de gate : le nœud et la tâche suffisent.
        let holders = slots.holders();
        assert!(
            holders.contains("nœud n2 du graphe 7") && holders.contains("tâche t1"),
            "{holders}"
        );
        let lease = crate::platform::register_scope(
            "ideuh-gate-0-0-x",
            current_slot(),
            &current_key(),
            "test",
            "cargo test --all",
        );
        lease.set_pid(4242);
        let holders = slots.holders();
        assert!(
            holders.contains("gate « test »") && holders.contains("cargo test --all") && holders.contains("PID 4242"),
            "{holders}"
        );
        let message = waiting_message(&holders);
        assert!(is_queue_waiting(&message) && message.contains("nœud n2"), "{message}");
        // Une seconde vérification attend, voit le propriétaire, puis passe quand il sort.
        let mut seen = String::new();
        assert!(
            slots
                .acquire_unless(1, Owner::task("t2"), || {}, |h| seen = h.to_string(), || true)
                .is_none()
        );
        assert!(seen.contains("PID 4242"), "{seen}");
        assert!(is_queue_waiting(&waiting_message("")));
        drop(lease);
    }

    /// Attend, borné, qu'une condition devienne vraie (jamais de sleep fixe comme preuve).
    fn eventually(what: impl Fn() -> bool) -> bool {
        let t0 = std::time::Instant::now();
        while !what() && t0.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(2));
        }
        what()
    }

    /// Lance un attendant sur `slots` et rend la main une fois son ticket pris.
    fn spawn_waiter(
        slots: &std::sync::Arc<Slots>,
        max: usize,
        id: u32,
        order: &std::sync::Arc<Mutex<Vec<u32>>>,
        give_up: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> std::thread::JoinHandle<bool> {
        let before = slots.queued();
        let (slots2, order, give_up) = (slots.clone(), order.clone(), give_up.clone());
        let handle = std::thread::spawn(move || {
            let slot = slots2.acquire_unless(
                max,
                Owner::task(&format!("t{id}")),
                || {},
                |_| {},
                || give_up.load(std::sync::atomic::Ordering::SeqCst),
            );
            let served = slot.is_some();
            if served {
                order.lock().unwrap().push(id);
            }
            served
        });
        assert!(
            eventually(|| slots.queued() == before + 1),
            "ticket de l'attendant {id} pris"
        );
        handle
    }

    #[test]
    fn a_freed_slot_goes_to_the_oldest_waiter() {
        let slots = std::sync::Arc::new(Slots::new());
        let order = std::sync::Arc::new(Mutex::new(Vec::new()));
        let never = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let held = slots.acquire(1, Owner::task("tenant"));
        let handles: Vec<_> = (1..=3).map(|id| spawn_waiter(&slots, 1, id, &order, &never)).collect();
        assert!(
            order.lock().unwrap().is_empty(),
            "la place est tenue : personne ne passe"
        );
        drop(held);
        for h in handles {
            assert!(h.join().unwrap());
        }
        assert_eq!(*order.lock().unwrap(), vec![1, 2, 3]);
        assert_eq!(slots.queued(), 0);
    }

    #[test]
    fn a_cancelled_waiter_in_the_middle_does_not_block_the_next_ones() {
        let slots = std::sync::Arc::new(Slots::new());
        let order = std::sync::Arc::new(Mutex::new(Vec::new()));
        let never = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let held = slots.acquire(1, Owner::task("tenant"));
        let first = spawn_waiter(&slots, 1, 1, &order, &never);
        let middle = spawn_waiter(&slots, 1, 2, &order, &cancel);
        let last = spawn_waiter(&slots, 1, 3, &order, &never);
        cancel.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(!middle.join().unwrap(), "l'attendant annulé renonce");
        assert_eq!(slots.queued(), 2, "son ticket est rendu");
        drop(held);
        assert!(first.join().unwrap() && last.join().unwrap());
        assert_eq!(*order.lock().unwrap(), vec![1, 3]);
        assert_eq!(slots.queued(), 0);
    }

    #[test]
    fn a_capacity_above_one_is_respected() {
        let slots = std::sync::Arc::new(Slots::new());
        let order = std::sync::Arc::new(Mutex::new(Vec::new()));
        let never = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let a = slots.acquire(2, Owner::task("a"));
        let b = slots.acquire(2, Owner::task("b"));
        let waiter = spawn_waiter(&slots, 2, 1, &order, &never);
        assert!(order.lock().unwrap().is_empty(), "deux places tenues sur deux");
        assert_eq!(slots.holders().matches("tâche").count(), 2);
        drop(a);
        assert!(waiter.join().unwrap());
        // Avec une place libre et personne devant, on passe sans attendre.
        drop(b);
        let _c = slots.acquire(2, Owner::task("c"));
        assert_eq!(slots.queued(), 0);
    }

    #[test]
    fn the_waiting_message_gives_the_queue_position() {
        let slots = std::sync::Arc::new(Slots::new());
        let order = std::sync::Arc::new(Mutex::new(Vec::new()));
        let never = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let held = slots.acquire(1, Owner::task("tenant"));
        let first = spawn_waiter(&slots, 1, 1, &order, &never);
        let seen = Mutex::new(String::new());
        assert!(
            slots
                .acquire_unless(
                    1,
                    Owner::task("t9"),
                    || {},
                    |h| *seen.lock().unwrap() = h.to_string(),
                    || true
                )
                .is_none()
        );
        let seen = seen.into_inner().unwrap();
        assert!(seen.contains("position 2 dans la file"), "{seen}");
        drop(held);
        assert!(first.join().unwrap());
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
        crate::test_util::remove_dir(root);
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
            .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
            // Les marqueurs de processus (PID, scope) s'intercalent après chaque début.
            .filter(|m| m.get("process").is_none())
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
        assert_eq!(
            (results[0].cause, results[1].cause),
            (GateCause::Passed, GateCause::Failed)
        );
        let p = results[1].process.as_ref().unwrap();
        assert!(md.contains(&format!("PID {}", p.pid)), "{md}");
        assert_eq!(marks.last().unwrap()["cause"], "failed");
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn new_fields_are_optional_and_survive_a_save() {
        let root = tmp();
        crate::tasks::ensure_state_dir(&root).unwrap();
        std::fs::write(gates_path(&root), "[[gate]]\nname = \"t\"\ncommand = \"true\"\n").unwrap();
        let old = load(&root).unwrap().gates;
        assert_eq!(old, [Gate::new("t", "true", "")]);
        save(&root, &old).unwrap();
        let text = std::fs::read_to_string(gates_path(&root)).unwrap();
        assert!(
            !text
                .lines()
                .any(|l| l.starts_with("idle_timeout") || l.starts_with("kill_grace")),
            "{text}"
        );
        let gate = Gate {
            idle_timeout: Some(120),
            kill_grace: Some(3),
            ..Gate::new("t", "true", "")
        };
        save(&root, std::slice::from_ref(&gate)).unwrap();
        assert_eq!(load(&root).unwrap().gates, std::slice::from_ref(&gate));
        // Aller-retour par l'interface ou le MCP (JSON).
        let json = serde_json::to_value(&gate).unwrap();
        assert_eq!(serde_json::from_value::<Gate>(json).unwrap(), gate);
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn timeout_and_idle_are_not_test_failures() {
        let root = tmp();
        let gates = [
            Gate {
                timeout: 1,
                kill_grace: Some(1),
                ..Gate::new("lente", "echo avant; sleep 30", "")
            },
            Gate {
                idle_timeout: Some(1),
                kill_grace: Some(1),
                ..Gate::new("muette", "sleep 30", "")
            },
            Gate::new("absente", "ideuh-commande-absente", ""),
        ];
        let results = run_all(&root, &gates, &[], &Cancel::new(), None, |_| {}).unwrap();
        assert_eq!(
            results.iter().map(|r| r.cause).collect::<Vec<_>>(),
            [GateCause::Timeout, GateCause::Idle, GateCause::Crash]
        );
        assert!(results.iter().all(|r| !r.passed && r.env_error));
        assert!(results[0].output.starts_with("avant\n"), "{}", results[0].output);
        assert!(results[0].interruption().unwrap().contains("délai dépassé"));
        let md = report("Essai", &results);
        assert!(
            md.contains("DÉLAI DÉPASSÉ : lente") && md.contains("INACTIVITÉ : muette"),
            "{md}"
        );
        assert!(!md.contains("pas de réponse"), "{md}");
        assert_eq!(
            failed_summary(&results),
            "lente (délai dépassé), muette (inactivité), absente (plantage)"
        );
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn resources_are_read_saved_and_optional() {
        let root = tmp();
        crate::tasks::ensure_state_dir(&root).unwrap();
        // Sans ressources : rien de neuf dans le fichier réécrit.
        save(&root, &[Gate::new("t", "true", "")]).unwrap();
        let text = std::fs::read_to_string(gates_path(&root)).unwrap();
        assert!(
            !text.lines().any(|l| l.starts_with("resources")
                || l.starts_with("machine_exclusive")
                || l.starts_with('[') && l != "[[gate]]"),
            "{text}"
        );
        assert!(load(&root).unwrap().resources.is_empty());

        std::fs::write(
            gates_path(&root),
            "[resources.gpu]\ncapacity = 2\n\n[[gate]]\nname = \"rendu\"\ncommand = \"true\"\nresources = [\"gpu\", \"db\"]\n\
             \n[[gate]]\nname = \"bench\"\ncommand = \"true\"\nmachine_exclusive = true\n",
        )
        .unwrap();
        let config = load(&root).unwrap();
        assert_eq!(config.resources["gpu"], Resource { capacity: 2 });
        assert_eq!(
            config.gates[0].request().resources,
            [("gpu".to_string(), 2), ("db".to_string(), 1)]
        );
        assert!(config.gates[1].request().exclusive);
        // La déclaration survit à un enregistrement des seules gates.
        save(&root, &config.gates).unwrap();
        let again = load(&root).unwrap();
        assert_eq!((again.gates, again.resources), (config.gates, config.resources));
        // Aller-retour JSON (MCP).
        let json = serde_json::to_value(Gate::new("t", "true", "")).unwrap();
        assert_eq!(json["resources"], serde_json::json!([]));
        assert_eq!(json["machine_exclusive"], false);

        for bad in [
            "[resources.gpu]\ncapacity = 0\n",
            "[resources.machine]\n",
            "[resources.\"a/b\"]\n",
        ] {
            std::fs::write(gates_path(&root), bad).unwrap();
            assert!(load(&root).is_err(), "{bad}");
        }
        crate::test_util::remove_dir(root);
    }

    #[cfg(unix)]
    #[test]
    fn gates_of_two_worktrees_never_overlap_on_a_resource() {
        let root = tmp();
        let pool = std::sync::Arc::new(Pool::new(root.join("resources")));
        let gate = Gate {
            resources: vec!["gpu".into()],
            ..Gate::new(
                "rendu",
                "echo début >> ../journal; sleep 0.3; echo fin >> ../journal",
                "",
            )
        };
        let threads: Vec<_> = ["a", "b"]
            .into_iter()
            .map(|name| {
                let (pool, gate, dir) = (pool.clone(), gate.clone(), root.join(name));
                std::fs::create_dir_all(&dir).unwrap();
                std::thread::spawn(move || run_all_in(&pool, &dir, &[gate], &[], &Cancel::new(), None, |_| {}).unwrap())
            })
            .collect();
        for t in threads {
            assert!(t.join().unwrap()[0].passed);
        }
        let journal = std::fs::read_to_string(root.join("journal")).unwrap();
        assert_eq!(journal, "début\nfin\ndébut\nfin\n");
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn waiting_is_visible_outside_the_timeout_and_a_kill_frees_the_resource() {
        let root = tmp();
        let pool = std::sync::Arc::new(Pool::new(root.join("resources")));
        let gpu = Request {
            exclusive: false,
            resources: vec![("gpu".into(), 1)],
        };
        let held = pool.acquire(&gpu, &|| false, |_| {}).unwrap().unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(1500));
            drop(held);
        });
        let gate = Gate {
            resources: vec!["gpu".into()],
            timeout: 1,
            kill_grace: Some(1),
            ..Gate::new("rendu", "sleep 30", "")
        };
        let live = root.join("live.log");
        let mut seen = Vec::new();
        let results = run_all_in(
            &pool,
            &root,
            std::slice::from_ref(&gate),
            &[],
            &Cancel::new(),
            Some(&live),
            |p| seen.push(p.to_string()),
        )
        .unwrap();
        release.join().unwrap();
        assert_eq!(seen, ["en attente de la ressource gpu", "rendu"]);
        let log = std::fs::read_to_string(&live).unwrap();
        assert!(
            log.contains("\"note\":\"resource\"") && log.contains("\"resource\":\"gpu\""),
            "{log}"
        );
        // Lancée après 1,5 s d'attente, arrêtée par son propre délai d'une seconde.
        assert_eq!(results[0].cause, GateCause::Timeout);
        assert!(results[0].duration_ms >= 900);
        // Arrêt confirmé : la ressource est libre.
        assert!(pool.acquire(&gpu, &|| true, |_| {}).unwrap().is_some());

        // Une attente s'abandonne avec le graphe.
        let _held = pool.acquire(&gpu, &|| false, |_| {}).unwrap().unwrap();
        let cancel = Cancel::abandoning_when(|| true);
        let out = run_all_in(&pool, &root, &[gate], &[], &cancel, None, |_| {});
        assert!(out.is_err_and(|e| e.to_string().contains("annulé")));
        crate::test_util::remove_dir(root);
    }

    /// Lancement impossible : la ressource est rendue, et une erreur de la file des ressources
    /// n'efface pas les résultats déjà obtenus.
    #[test]
    fn a_failed_launch_frees_the_resource_and_resource_errors_keep_results() {
        let root = tmp();
        let pool = Pool::new(root.join("resources"));
        let gate = Gate {
            resources: vec!["gpu".into()],
            ..Gate::new("rendu", "true", "dossier-absent")
        };
        let results = run_all_in(
            &pool,
            &root,
            std::slice::from_ref(&gate),
            &[],
            &Cancel::new(),
            None,
            |_| {},
        )
        .unwrap();
        assert_eq!(results[0].cause, GateCause::Crash);
        assert!(results[0].process.is_none() && results[0].env_error, "{:?}", results[0]);
        assert!(pool.acquire(&gate.request(), &|| true, |_| {}).unwrap().is_some());

        // Dossier des verrous inutilisable (un fichier) : chaque gate échoue, aucune n'est perdue.
        std::fs::write(root.join("bloque"), "").unwrap();
        let broken = Pool::new(root.join("bloque").join("resources"));
        let gates = [Gate::new("un", "true", ""), Gate::new("deux", "true", "")];
        let results = run_all_in(&broken, &root, &gates, &[], &Cancel::new(), None, |_| {}).unwrap();
        assert_eq!(results.len(), 2);
        assert!(
            results
                .iter()
                .all(|r| r.cause == GateCause::Crash && r.output.contains("inaccessibles"))
        );
        crate::test_util::remove_dir(root);
    }

    /// sccache est démarré avant l'attente des ressources (donc hors de la gate), et son attente
    /// est bornée.
    #[cfg(unix)]
    #[test]
    fn sccache_starts_before_the_resources_and_is_bounded() {
        use std::os::unix::fs::PermissionsExt;
        let root = tmp();
        let fake = root.join("sccache");
        let mark = root.join("demarre");
        std::fs::write(
            &fake,
            "#!/bin/sh\ntouch \"$IDEUH_TEST_MARK\"\nexec sleep \"${IDEUH_TEST_SLEEP:-30}\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let env = vec![
            ("RUSTC_WRAPPER".to_string(), fake.display().to_string()),
            ("IDEUH_TEST_MARK".to_string(), mark.display().to_string()),
        ];
        let started = Instant::now();
        start_sccache_within(&env, Duration::from_millis(500), &|| false);
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
        // Démarrage : le script crée son marqueur. Sur une machine chargée (tests en parallèle) il
        // peut tarder plus que la limite ci-dessus, qui tue le client : on ne compte donc pas sur
        // ce délai, mais on attend le marqueur, l'annulation dès qu'il existe interrompt l'appel.
        let mark_seen = mark.clone();
        start_sccache_within(&env, Duration::from_secs(60), &|| mark_seen.exists());
        assert!(mark.exists());
        std::fs::remove_file(&mark).unwrap();
        // Une annulation interrompt l'attente bien avant son délai.
        let started = Instant::now();
        let mark_seen = mark.clone();
        start_sccache_within(&env, Duration::from_secs(30), &|| mark_seen.exists());
        assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
        std::fs::remove_file(&mark).unwrap();

        // GPU pris par un autre : la gate attend, mais sccache est déjà lancé.
        let pool = Pool::new(root.join("resources"));
        let gate = Gate {
            resources: vec!["gpu".into()],
            ..Gate::new("rendu", "true", "")
        };
        let _held = pool.acquire(&gate.request(), &|| false, |_| {}).unwrap().unwrap();
        let mark_seen = mark.clone();
        let since = Instant::now();
        // Renonce dès que sccache a démarré ; sinon, au bout de 10 s (échec du test).
        let cancel = Cancel::abandoning_when(move || mark_seen.exists() || since.elapsed() > Duration::from_secs(10));
        let mut env = env;
        env.push(("IDEUH_TEST_SLEEP".into(), "0".into()));
        let out = run_all_in(&pool, &root, std::slice::from_ref(&gate), &env, &cancel, None, |_| {});
        assert!(
            mark.exists() && since.elapsed() < Duration::from_secs(10),
            "sccache pas lancé avant l'attente"
        );
        assert!(out.is_err_and(|e| e.to_string().contains("annulé")));
        crate::test_util::remove_dir(root);
    }

    /// Une ressource gardée faute d'arrêt prouvé est dite dans le rapport, même pour une réussite.
    #[test]
    fn a_resource_still_held_is_reported() {
        let p = crate::process::Spawned {
            pid: 42,
            scope: Some("ideuh-gate-1-a.scope".into()),
            note: None,
        };
        let none = crate::platform::Cleanup {
            survivors: vec![],
            confirmed: false,
        };
        let note = held_message("gpu", &p, &none);
        assert_eq!(
            note,
            "ressource gpu toujours tenue : scope ideuh-gate-1-a.scope non terminé, PID 42"
        );
        assert!(held_message("gpu, machine", &p, &none).starts_with("ressources gpu, machine toujours tenues"));
        let mut r = not_started(&Gate::new("rendu", "true", ""), "fini".into(), 1);
        (r.passed, r.cause, r.cleanup_confirmed) = (true, GateCause::Passed, false);
        r.process = Some(GateProcess {
            pid: 42,
            scope: p.scope.clone(),
            started_at: 0,
            ended_at: 0,
        });
        add_note(&mut r.output, &note);
        assert!(report("Essai", &[r]).contains(&format!("nettoyage non confirmé ; {note}")));
    }

    #[test]
    fn a_survivor_is_never_a_success() {
        let supervised = Supervised {
            ending: Ending::Exited,
            success: true,
            code: Some(0),
            stdout: "fini\n".into(),
            stderr: String::new(),
            process: crate::process::Spawned {
                pid: 10,
                scope: None,
                note: None,
            },
            survivors: vec![crate::platform::Survivor {
                pid: 4242,
                command: "godot --headless".into(),
            }],
            confirmed: false,
            error: None,
            held: true,
        };
        let r = finished(&Gate::new("t", "godot", ""), Path::new("."), supervised, 0, 1);
        assert!(!r.passed && r.env_error && !r.cleanup_confirmed);
        assert_eq!(r.cause, GateCause::CleanupFailed);
        let why = r.interruption().unwrap();
        assert!(
            why.contains("nettoyage non confirmé") && why.contains("PID 4242 (`godot --headless`)"),
            "{why}"
        );
    }

    /// Sans preuve de la fin de l'arbre, le journal ne dit jamais « confirmé ».
    #[cfg(target_os = "linux")]
    #[test]
    fn an_unproven_cleanup_is_never_confirmed() {
        let supervised = |scope: Option<&str>, confirmed: bool, error: Option<&str>| Supervised {
            ending: Ending::Exited,
            success: error.is_none(),
            code: Some(0),
            stdout: "fini\n".into(),
            stderr: String::new(),
            process: crate::process::Spawned {
                pid: 10,
                scope: scope.map(String::from),
                note: None,
            },
            survivors: vec![],
            confirmed,
            error: error.map(String::from),
            held: false,
        };
        let gate = Gate::new("rendu", "true", "");
        let run = |s| finished(&gate, Path::new("."), s, 0, 1);
        let md = |r: &GateResult| report("Essai", std::slice::from_ref(r));

        let bare = run(supervised(None, false, None));
        assert!(bare.passed && !bare.cleanup_confirmed, "{bare:?}");
        assert!(md(&bare).contains("nettoyage partiel (sans scope systemd)"));
        let scope = Some("ideuh-gate-1-a.scope");
        let unresolved = run(supervised(scope, false, None));
        assert!(unresolved.passed && !unresolved.cleanup_confirmed);
        assert!(md(&unresolved).contains("nettoyage non confirmé"));
        let proven = run(supervised(scope, true, None));
        assert!(proven.cleanup_confirmed);
        assert!(md(&proven).contains("nettoyage confirmé"));
        // Erreur de suivi après le lancement : ni réussite ni confirmation, survivants rapportés.
        let lost = run(supervised(scope, false, Some("ECHILD")));
        assert!(!lost.passed && lost.env_error && !lost.cleanup_confirmed);
        assert_eq!(lost.cause, GateCause::Crash);
        assert!(lost.output.contains("impossible à suivre (ECHILD)"), "{}", lost.output);
        let mut left = supervised(scope, false, Some("ECHILD"));
        left.survivors = vec![crate::platform::Survivor {
            pid: 4242,
            command: "godot".into(),
        }];
        let left = run(left);
        assert_eq!(left.cause, GateCause::CleanupFailed);
        assert!(left.output.contains("PID 4242 (`godot`)"), "{}", left.output);
    }

    /// Sous Windows, jamais de scope : un nettoyage non prouvé n'y est pas « partiel ».
    #[test]
    fn without_scope_only_linux_says_partial() {
        let mut r = not_started(&Gate::new("rendu", "true", ""), "ECHILD".into(), 1);
        r.cleanup_confirmed = false;
        r.cause = GateCause::Crash;
        let p = GateProcess {
            pid: 10,
            scope: None,
            started_at: 0,
            ended_at: 1,
        };
        if crate::platform::TREE_VERIFIED {
            assert_eq!(cleanup_label_on(&r, &p, true), "partiel (sans scope systemd)");
        }
        assert_ne!(cleanup_label_on(&r, &p, false), "partiel (sans scope systemd)");
        r.cleanup_confirmed = true;
        assert_eq!(cleanup_label_on(&r, &p, false), "confirmé");
    }

    /// Attend qu'une condition devienne vraie (20 s au plus).
    #[cfg(target_os = "linux")]
    fn wait_for(what: impl Fn() -> bool) {
        let start = Instant::now();
        while !what() {
            assert!(start.elapsed() < Duration::from_secs(20), "délai dépassé");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Faux exécutable qui piège SIGTERM : il le note dans `recu`, exécute `then`, et sinon
    /// continue. Son PID est écrit dans `pid`.
    #[cfg(target_os = "linux")]
    fn trapping_program(dir: &Path, then: &str) {
        // Lancé par `sh` : exécuter un fichier qu'on vient d'écrire peut échouer (ETXTBSY) quand
        // d'autres tests forkent en même temps.
        std::fs::write(
            dir.join("piege"),
            format!("trap 'echo TERM >> recu; {then}' TERM\necho $$ > pid.tmp\nmv pid.tmp pid\nwhile :; do sleep 0.1; done\n"),
        )
        .unwrap();
    }

    /// Le processus dont le PID est écrit dans `dir/pid` n'existe plus.
    #[cfg(target_os = "linux")]
    fn assert_program_gone(dir: &Path) {
        let pid: u32 = std::fs::read_to_string(dir.join("pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(!Path::new(&format!("/proc/{pid}")).exists(), "PID {pid} encore là");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn cancelling_a_running_gate_stops_it() {
        let root = tmp();
        let pool = Pool::new(root.join("resources"));
        trapping_program(&root, "exit 0");
        let gate = Gate {
            resources: vec!["gpu".into()],
            kill_grace: Some(5),
            // `exec 2>&1` puis le programme : la gate reste en cours jusqu'à l'annulation.
            ..Gate::new("longue", "sh ./piege", "")
        };
        let cancel = Cancel::new();
        let out = std::thread::scope(|scope| {
            let handle =
                scope.spawn(|| run_all_in(&pool, &root, std::slice::from_ref(&gate), &[], &cancel, None, |_| {}));
            wait_for(|| root.join("pid").exists());
            cancel.cancel();
            handle.join().unwrap()
        });
        assert_eq!(out.unwrap_err().to_string(), "annulé");
        assert_eq!(std::fs::read_to_string(root.join("recu")).unwrap(), "TERM\n");
        assert_program_gone(&root);
        // La ressource est rendue (aussitôt, ou dès la fin prouvée).
        wait_for(|| pool.acquire(&gate.request(), &|| true, |_| {}).unwrap().is_some());
        crate::test_util::remove_dir(root);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_program_ignoring_sigterm_is_killed_after_the_grace() {
        let root = tmp();
        let pool = Pool::new(root.join("resources"));
        trapping_program(&root, ":");
        let gate = Gate {
            timeout: 1,
            kill_grace: Some(2),
            ..Gate::new("sourde", "sh ./piege", "")
        };
        let results = run_all_in(&pool, &root, &[gate], &[], &Cancel::new(), None, |_| {}).unwrap();
        assert_eq!(results[0].cause, GateCause::Timeout);
        // Délai (1 s) puis grâce entière (2 s) avant SIGKILL.
        let ms = results[0].duration_ms;
        assert!((3000..12_000).contains(&ms), "{ms} ms");
        assert!(std::fs::read_to_string(root.join("recu")).unwrap().contains("TERM"));
        assert_program_gone(&root);
        crate::test_util::remove_dir(root);
    }

    /// Un processus du même utilisateur, lancé hors gate, ne reçoit aucun signal.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_foreign_process_is_never_signalled() {
        let root = tmp();
        let pool = Pool::new(root.join("resources"));
        let outside = root.join("dehors");
        std::fs::create_dir_all(&outside).unwrap();
        trapping_program(&outside, ":");
        let mut foreign = std::process::Command::new("sh")
            .arg("piege")
            .current_dir(&outside)
            .spawn()
            .unwrap();
        wait_for(|| outside.join("pid").exists());
        let gate = Gate {
            timeout: 1,
            kill_grace: Some(1),
            ..Gate::new(
                "lente",
                "setsid sleep 30 & echo $! > detache.pid; sleep 30 & echo $! > gate.pid; wait",
                "",
            )
        };
        let results = run_all_in(&pool, &root, &[gate], &[], &Cancel::new(), None, |_| {}).unwrap();
        let alive = foreign.try_wait().unwrap().is_none();
        let signalled = outside.join("recu").exists();
        foreign.kill().unwrap();
        foreign.wait().unwrap();
        assert_eq!(results[0].cause, GateCause::Timeout);
        assert!(alive, "processus étranger tué");
        assert!(!signalled, "processus étranger signalé");
        // Les processus de la gate, eux, sont arrêtés, détaché compris.
        for file in ["gate.pid", "detache.pid"] {
            let pid = read_pid(&root.join(file));
            wait_for(|| !running(pid));
        }
        crate::test_util::remove_dir(root);
    }

    /// PID écrit dans un fichier par une gate.
    #[cfg(target_os = "linux")]
    fn read_pid(path: &Path) -> u32 {
        std::fs::read_to_string(path).unwrap().trim().parse().unwrap()
    }

    /// Le processus existe et n'est pas un zombie.
    #[cfg(target_os = "linux")]
    fn running(pid: u32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|s| s.rsplit_once(')').map(|(_, rest)| rest.trim_start().to_string()))
            .is_some_and(|rest| !rest.starts_with('Z') && !rest.starts_with('X'))
    }

    /// Sans scope (la gate pose son propre bus) : un processus détaché, environnement vidé et
    /// double fork, échappe à la gate. Le journal le dit (repli noté, nettoyage « partiel »), et
    /// le processus de la gate est bien arrêté.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_detached_process_without_scope_is_a_partial_cleanup() {
        let root = tmp();
        let pool = Pool::new(root.join("resources"));
        let live = root.join("live.log");
        std::fs::write(&live, "").unwrap();
        let gate = Gate {
            timeout: 1,
            kill_grace: Some(1),
            ..Gate::new(
                "rendu",
                "S=$(command -v sleep); ( env -i \"$(command -v setsid)\" \"$(command -v sh)\" -c \
                 \"echo \\$\\$ > detache.pid; exec $S 30\" & ); \
                 sleep 30 & echo $! > gate.pid; wait",
                "",
            )
        };
        let env = [(
            "DBUS_SESSION_BUS_ADDRESS".to_string(),
            "unix:path=/nulle-part".to_string(),
        )];
        let results = run_all_in(&pool, &root, &[gate], &env, &Cancel::new(), Some(&live), |_| {}).unwrap();
        let detached = read_pid(&root.join("detache.pid"));
        let escaped = running(detached);
        // SAFETY: le processus détaché lancé par ce test.
        unsafe {
            libc::kill(detached as i32, libc::SIGKILL);
        }
        let r = &results[0];
        assert_eq!(r.cause, GateCause::Timeout);
        assert!(escaped, "le processus détaché devait échapper à la gate");
        assert!(!r.cleanup_confirmed);
        assert!(r.process.as_ref().is_some_and(|p| p.scope.is_none()));
        assert!(r.output.contains("sans scope systemd"), "{}", r.output);
        assert!(std::fs::read_to_string(&live).unwrap().contains("sans scope systemd"));
        let md = report("Essai", std::slice::from_ref(r));
        assert!(md.contains("nettoyage partiel (sans scope systemd)"), "{md}");
        let pid = read_pid(&root.join("gate.pid"));
        wait_for(|| !running(pid));
        crate::test_util::remove_dir(root);
    }

    /// Une annulation reçue entre deux gates est gardée : la suivante ne démarre pas.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_cancel_between_two_gates_stops_the_next_one() {
        use std::os::unix::fs::PermissionsExt;
        let root = tmp();
        let pool = Pool::new(root.join("resources"));
        // Faux sccache, lancé avant chaque gate : au second appel (entre les deux gates), il
        // signale sa présence et attend que l'annulation soit faite.
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let wrapper = bin.join("sccache");
        std::fs::write(
            &wrapper,
            "#!/bin/sh\nd=$(dirname \"$0\")\n[ \"$1\" = --sonde ] && exit 0\n\
             if [ -e \"$d/premier\" ]; then touch \"$d/entre\"; \
             while [ ! -e \"$d/annule\" ]; do sleep 0.02; done; else touch \"$d/premier\"; fi\n",
        )
        .unwrap();
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
        // Un fichier qui vient d'être écrit peut refuser de s'exécuter un instant (ETXTBSY).
        wait_for(|| std::process::Command::new(&wrapper).arg("--sonde").status().is_ok());
        let env = [("RUSTC_WRAPPER".to_string(), wrapper.display().to_string())];
        let gates = [Gate::new("un", "touch un", ""), Gate::new("deux", "touch deux", "")];
        let cancel = Cancel::new();
        let result = std::thread::scope(|scope| {
            scope.spawn(|| {
                wait_for(|| bin.join("entre").exists());
                cancel.cancel();
                std::fs::write(bin.join("annule"), "").unwrap();
            });
            run_all_in(&pool, &root, &gates, &env, &cancel, None, |_| {})
        });
        assert!(result.is_err_and(|e| e.to_string().contains("annulé")));
        assert!(root.join("un").exists());
        assert!(!root.join("deux").exists(), "gate lancée malgré l'annulation");
        // Fin de la suite : l'annulation n'est pas reportée sur une vérification suivante.
        assert!(!cancel.requested());
        crate::test_util::remove_dir(root);
    }

    /// Gate qui note son début et sa fin dans `../journal`, et attend le fichier `../go` si demandé.
    #[cfg(unix)]
    fn logged(name: &str, hold: bool) -> Gate {
        let wait = if hold {
            "while [ ! -e ../go ]; do sleep 0.05; done"
        } else {
            "sleep 0.3"
        };
        Gate {
            timeout: 30,
            ..Gate::new(
                name,
                &format!("echo début {name} >> ../journal; {wait}; echo fin {name} >> ../journal"),
                "",
            )
        }
    }

    /// Une gate `machine_exclusive` attend celles en cours, et aucune autre ne tourne pendant elle.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_machine_exclusive_gate_runs_alone() {
        let root = tmp();
        let pool = Pool::new(root.join("resources"));
        let bench = Gate {
            machine_exclusive: true,
            ..logged("bench", false)
        };
        let gates = [logged("avant", true), bench, logged("après", false)];
        let waiting = [false, true, true];
        std::thread::scope(|scope| {
            for (gate, must_wait) in gates.iter().zip(waiting) {
                let dir = root.join(&gate.name);
                std::fs::create_dir_all(&dir).unwrap();
                let (tx, rx) = std::sync::mpsc::channel();
                let pool = &pool;
                scope.spawn(move || {
                    let results = run_all_in(pool, &dir, std::slice::from_ref(gate), &[], &Cancel::new(), None, |p| {
                        let _ = tx.send(p.to_string());
                    })
                    .unwrap();
                    assert!(results[0].passed, "{results:?}");
                });
                // La suivante n'est lancée qu'une fois celle-ci en cours, ou en attente.
                let first = rx.recv_timeout(Duration::from_secs(20)).unwrap();
                assert_eq!(resources::is_waiting(&first), must_wait, "{first}");
                if !must_wait {
                    wait_for(|| root.join("journal").exists());
                }
            }
            std::thread::sleep(Duration::from_millis(500));
            let journal = std::fs::read_to_string(root.join("journal")).unwrap();
            std::fs::write(root.join("go"), "").unwrap();
            assert_eq!(journal, "début avant\n", "une gate n'a pas attendu");
        });
        assert_eq!(
            std::fs::read_to_string(root.join("journal")).unwrap(),
            "début avant\nfin avant\ndébut bench\nfin bench\ndébut après\nfin après\n"
        );
        crate::test_util::remove_dir(root);
    }

    #[cfg(unix)]
    const CHILD_ROOT: &str = "IDEUH_TEST_GATE_ROOT";

    #[cfg(unix)]
    fn on_gpu(name: &str, hold: bool) -> Gate {
        Gate {
            resources: vec!["gpu".into()],
            ..logged(name, hold)
        }
    }

    /// Autre processus de `two_processes_never_share_the_gpu` ; sans effet seul.
    #[cfg(unix)]
    #[test]
    fn child_gate() {
        let Some(root) = std::env::var_os(CHILD_ROOT).map(PathBuf::from) else {
            return;
        };
        let pool = Pool::new(root.join("resources"));
        let dir = root.join("enfant");
        std::fs::create_dir_all(&dir).unwrap();
        let gates = [on_gpu("enfant", true)];
        assert!(run_all_in(&pool, &dir, &gates, &[], &Cancel::new(), None, |_| {}).unwrap()[0].passed);
    }

    /// La ressource tenue par la gate d'un autre processus est attendue.
    #[cfg(unix)]
    #[test]
    fn two_processes_never_share_the_gpu() {
        let root = tmp();
        let pool = Pool::new(root.join("resources"));
        let dir = root.join("parent");
        std::fs::create_dir_all(&dir).unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["gates::tests::child_gate", "--exact", "--nocapture"])
            .env(CHILD_ROOT, &root)
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let started = Instant::now();
        while !root.join("journal").exists() {
            assert!(started.elapsed() < Duration::from_secs(20), "l'enfant n'a pas démarré");
            std::thread::sleep(Duration::from_millis(20));
        }
        let mut seen = Vec::new();
        let results = run_all_in(
            &pool,
            &dir,
            &[on_gpu("parent", false)],
            &[],
            &Cancel::new(),
            None,
            |p| {
                // En attente : l'enfant peut finir.
                if resources::is_waiting(p) {
                    std::fs::write(root.join("go"), "").unwrap();
                }
                seen.push(p.to_string());
            },
        )
        .unwrap();
        assert!(results[0].passed);
        assert!(child.wait().unwrap().success());
        assert_eq!(seen, ["en attente de la ressource gpu", "parent"]);
        assert_eq!(
            std::fs::read_to_string(root.join("journal")).unwrap(),
            "début enfant\nfin enfant\ndébut parent\nfin parent\n"
        );
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn save_keeps_the_resources_of_an_invalid_file() {
        let root = tmp();
        crate::tasks::ensure_state_dir(&root).unwrap();
        // Capacité 0 : fichier invalide, mais ses ressources ne sont pas effacées par un enregistrement.
        std::fs::write(
            gates_path(&root),
            "[resources.gpu]\ncapacity = 0\n\n[[gate]]\nname = \"t\"\ncommand = \"true\"\nresources = [\"gpu\"]\n",
        )
        .unwrap();
        assert!(save(&root, &[Gate::new("t", "true", "")]).is_err());
        assert!(
            std::fs::read_to_string(gates_path(&root))
                .unwrap()
                .contains("capacity = 0")
        );
        // Corrigé, l'enregistrement reprend la déclaration.
        std::fs::write(
            gates_path(&root),
            "[resources.gpu]\ncapacity = 2\n\n[[gate]]\nname = \"t\"\ncommand = \"true\"\n",
        )
        .unwrap();
        save(&root, &[Gate::new("t", "true", "")]).unwrap();
        assert_eq!(load(&root).unwrap().resources["gpu"], Resource { capacity: 2 });
        crate::test_util::remove_dir(root);
    }
}
