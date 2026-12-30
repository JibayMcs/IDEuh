//! Base de `target` d'un projet Cargo : ses dépendances externes, compilées une fois dans
//! `.ideuh/target-base/`, puis reprises par liens physiques dans le `target/` de chaque nouveau
//! worktree. Refaite quand `Cargo.lock`, rustc, le profil ou l'environnement de compilation
//! changent.
//!
//! Rien ne doit fuir d'un worktree vers la base ou un autre :
//! - seuls les fichiers que Cargo et rustc remplacent, sans jamais les réécrire en place, sont
//!   liés : le contenu de `deps/` et les programmes des scripts de build ;
//! - tout le reste est vraiment copié (`.fingerprint/`, `*.d`, verrous, sorties des scripts de
//!   build), et les chemins absolus de la base y deviennent ceux du worktree ;
//! - Cargo range `target/` de deux façons, traitées toutes les deux : `deps/`, `build/` et
//!   `.fingerprint/` jusqu'à la 1.100, un dossier `build/<paquet>/<empreinte>/` par unité ensuite ;
//! - les crates du projet n'y sont pas : leurs fichiers portent le même nom dans tous les
//!   worktrees, et Cargo, qui compare des dates, pourrait y prendre le code d'un autre.

use std::collections::{BTreeSet, HashMap};
use std::fs::{File, TryLockError};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use sha2::{Digest, Sha256};

use super::deps::{Entry, State};
use super::storage::TARGET_BASES;
use super::{STATE_DIR, WorktreeVars, find_in_path};
use crate::error::{Error, Result};
use crate::platform::{Canonicalize, Slash, Take, copy_tree};
use crate::process::Run;
use crate::settings::Tasks;

/// Empreinte de ce qui a servi à compiler la base, écrite une fois celle-ci complète.
const STAMP: &str = "empreinte";
/// Façon de préparer la base ; à changer quand une base déjà faite ne convient plus.
const LAYOUT: &[u8] = b"2";
const QUERY_TIMEOUT: Duration = Duration::from_secs(300);
const BUILD_TIMEOUT: Duration = Duration::from_secs(3600);

/// Bases dont la compilation a échoué, avec leur empreinte : pas de nouvel essai avant le
/// prochain démarrage d'IDEuh, ou un changement de l'empreinte.
static FAILED: LazyLock<Mutex<HashMap<PathBuf, String>>> = LazyLock::new(Default::default);

/// Worktree à amorcer.
#[derive(Clone)]
pub(super) struct Worktree<'a> {
    /// Projet principal (dépôt de la tâche).
    pub root: &'a Path,
    pub git_root: &'a Path,
    /// Dossier du projet dans le worktree.
    pub cwd: &'a Path,
    pub vars: &'a WorktreeVars,
    pub cfg: &'a Tasks,
}

/// Supprime les bases d'un projet quand le réglage est coupé.
pub(super) fn drop_if_disabled(root: &Path, cfg: &Tasks) {
    let dir = root.join(STATE_DIR).join(TARGET_BASES);
    if !enabled(cfg)
        && dir.is_dir()
        && let Err(e) = std::fs::remove_dir_all(&dir)
    {
        eprintln!("[ideuh] {} : {e}", dir.display());
    }
}

fn enabled(cfg: &Tasks) -> bool {
    cfg.rust_target_base && (cfg!(windows) || !cfg.shared_build_dir)
}

/// Espaces de travail Cargo du projet, relatifs à `cwd` : la racine, sinon les sous-dossiers
/// directs (`native/`…). Sans `Cargo.lock` versionné, rien ne dit quand refaire la base.
fn workspaces(cwd: &Path) -> Vec<PathBuf> {
    if cwd.join("Cargo.toml").is_file() {
        return if cwd.join("Cargo.lock").is_file() {
            vec![PathBuf::new()]
        } else {
            vec![]
        };
    }
    let mut found: Vec<PathBuf> = std::fs::read_dir(cwd)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .filter(|e| ["Cargo.toml", "Cargo.lock"].iter().all(|f| e.path().join(f).is_file()))
        .map(|e| PathBuf::from(e.file_name()))
        .collect();
    found.sort();
    found
}

/// Amorce les `target/` absents du worktree. `wait` : compile la base si elle manque ; sinon (session
/// interactive), sa compilation part en arrière-plan et profitera aux worktrees suivants. Un échec
/// n'empêche rien : le worktree compile alors ses dépendances lui-même.
pub(super) fn seed(wt: &Worktree, state: &mut State, wait: bool) -> Vec<String> {
    if !enabled(wt.cfg) {
        return vec![];
    }
    let mut notes = Vec::new();
    for sub in workspaces(wt.cwd) {
        match seed_one(wt, &sub, state, wait) {
            Ok(note) => notes.extend(note),
            Err(e) => {
                eprintln!("[ideuh] base Rust de {} : {e}", wt.cwd.join(&sub).display());
                notes.push(format!("Rust : target non amorcé ({e})"));
            }
        }
    }
    notes
}

fn seed_one(wt: &Worktree, sub: &Path, state: &mut State, wait: bool) -> Result<Option<String>> {
    let name = format!("cargo:{}", sub.slash());
    let known = state.get(&name).cloned();
    if known.as_ref().is_some_and(|k| k.done && k.path.exists()) {
        return Ok(None);
    }
    let dir = wt.cwd.join(sub);
    let cargo = Cargo::new(&dir, super::worktree_env(wt.root, wt.cfg, wt.vars))?;
    let meta = cargo.metadata(&["--no-deps"])?;
    let target = PathBuf::from(meta["target_directory"].as_str().unwrap_or_default());
    let split = meta["build_directory"].as_str().is_some_and(|b| Path::new(b) != target);
    let entry = |done| Entry {
        path: target.clone(),
        lock: String::new(),
        done,
    };
    // Dossier commun choisi par le projet, ou artefacts intermédiaires rangés ailleurs.
    let inside = target
        .strip_prefix(wt.git_root)
        .or_else(|_| target.strip_prefix(wt.git_root.canonical().unwrap_or_default()))
        .map(Path::to_path_buf);
    let (Ok(inside), false) = (inside, split) else {
        return Ok(None);
    };
    if target.exists() {
        if known.is_none_or(|k| k.done || k.path != target) {
            // Déjà compilé par l'agent.
            state.set(&name, entry(true))?;
            return Ok(None);
        }
        // Amorçage interrompu.
        std::fs::remove_dir_all(&target)?;
    }
    // Un `target/` que Git ne sait pas ignorer finirait dans le commit de la tâche.
    let ignored = git2::Repository::open(wt.git_root)?.is_path_ignored(inside.join("debug"))?;
    if !ignored {
        return Ok(None);
    }

    let base = base_dir(wt, sub)?;
    let crosses = cross_targets(wt.root);
    let key = cargo.key(wt, &crosses)?;
    let build = Build {
        dir,
        base: base.clone(),
        env: cargo.env.clone(),
        key,
        crosses,
        slots: wt.cfg.rust_builds as usize,
    };
    let Some(_reading) = build.ready(wait)? else {
        return Ok(None);
    };
    if !base.join("target").is_dir() {
        // Aucune dépendance externe.
        return Ok(None);
    }
    state.set(&name, entry(false))?;
    let replaced = copy_base(&base.join("target"), &target).inspect_err(|_| {
        let _ = std::fs::remove_dir_all(&target);
    })?;
    state.set(&name, entry(true))?;
    Ok(Some(match replaced {
        0 => "Rust : dépendances déjà compilées reprises (liens physiques)".into(),
        n => {
            format!("Rust : dépendances déjà compilées reprises ({n} fichier(s) copiés : liens physiques impossibles)")
        }
    }))
}

/// Dossier de la base : dans le `.ideuh/` qui contient le worktree, donc sur le même volume.
fn base_dir(wt: &Worktree, sub: &Path) -> Result<PathBuf> {
    let state = wt
        .git_root
        .ancestors()
        .find(|p| p.file_name().is_some_and(|n| n == STATE_DIR))
        .map_or_else(|| super::ensure_state_dir(wt.root), |p| Ok(p.to_path_buf()))?;
    // Un projet peut avoir plusieurs dépôts, et un dépôt plusieurs espaces de travail.
    let project = state.parent().unwrap_or(&state);
    let repo = wt.root.strip_prefix(project).unwrap_or(Path::new(""));
    let name = repo.join(sub).slash().replace('/', "+");
    let name = if name.is_empty() { "racine".into() } else { name };
    // Chemin réel : c'est lui que rustc et les scripts de build écrivent dans leurs sorties.
    let bases = state.join(TARGET_BASES);
    std::fs::create_dir_all(&bases)?;
    Ok(bases.canonical()?.join(name))
}

/// Cibles demandées par les gates (`cargo clippy --target x86_64-pc-windows-gnu`) : leurs
/// dépendances se compilent à part.
fn cross_targets(root: &Path) -> BTreeSet<String> {
    let gates = crate::gates::load(root).map(|c| c.gates).unwrap_or_default();
    let mut found = BTreeSet::new();
    for gate in gates.iter().filter(|g| g.enabled && g.command.contains("cargo")) {
        let mut words = gate.command.split_whitespace();
        while let Some(word) = words.next() {
            let value = match word.strip_prefix("--target") {
                Some("") => words.next(),
                Some(rest) => rest.strip_prefix('='),
                None => None,
            };
            let triple =
                |v: &&str| v.contains('-') && v.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
            found.extend(value.filter(triple).map(String::from));
        }
    }
    found
}

/// Cargo dans un espace de travail, avec l'environnement du worktree.
struct Cargo {
    program: PathBuf,
    dir: PathBuf,
    env: Vec<(String, String)>,
}

impl Cargo {
    fn new(dir: &Path, env: Vec<(String, String)>) -> Result<Self> {
        Ok(Self {
            program: find_in_path("cargo").ok_or_else(|| Error::msg("cargo introuvable"))?,
            dir: dir.to_path_buf(),
            env,
        })
    }

    fn command(&self, program: &Path, args: &[&str]) -> Command {
        let mut cmd = Command::new(program);
        cmd.args(args).current_dir(&self.dir);
        cmd.envs(self.env.iter().map(|(k, v)| (k, v)));
        cmd
    }

    fn run(&self, args: &[&str], timeout: Duration) -> Result<String> {
        let what = format!("cargo {}", args.first().unwrap_or(&""));
        let out = Run::new(&what, timeout).exec(self.command(&self.program, args))?;
        Ok(out.stdout)
    }

    fn metadata(&self, args: &[&str]) -> Result<serde_json::Value> {
        // `--locked` : jamais de `Cargo.lock` réécrit dans le worktree de l'agent.
        let args = [&["metadata", "--format-version", "1", "--locked"], args].concat();
        Ok(serde_json::from_str(&self.run(&args, QUERY_TIMEOUT)?)?)
    }

    /// Empreinte de tout ce qui rend la base périmée.
    fn key(&self, wt: &Worktree, crosses: &BTreeSet<String>) -> Result<String> {
        let mut hash = Sha256::new();
        let mut add = |name: &str, value: &[u8]| {
            hash.update(name);
            hash.update((value.len() as u64).to_le_bytes());
            hash.update(value);
        };
        add("disposition", LAYOUT);
        add("lock", &std::fs::read(self.dir.join("Cargo.lock"))?);
        let manifest: toml::Table = toml::from_str(&std::fs::read_to_string(self.dir.join("Cargo.toml"))?)
            .map_err(|e| Error::msg(format!("Cargo.toml : {e}")))?;
        let profile = manifest.get("profile").map(|p| p.to_string()).unwrap_or_default();
        add("profile", profile.as_bytes());
        for dir in self.dir.ancestors().take_while(|d| d.starts_with(wt.git_root)) {
            for file in [".cargo/config.toml", ".cargo/config"] {
                add("config", &std::fs::read(dir.join(file)).unwrap_or_default());
            }
        }
        // Lancé dans le worktree : `rust-toolchain.toml` compris.
        let rustc = find_in_path("rustc").ok_or_else(|| Error::msg("rustc introuvable"))?;
        let version = Run::new("rustc", QUERY_TIMEOUT).exec(self.command(&rustc, &["-vV"]))?;
        add("rustc", version.stdout.as_bytes());
        // Ni le nombre de compilations, ni le cache, ni le dossier ne changent les artefacts.
        let neutral = [
            "CARGO_BUILD_JOBS",
            "CARGO_TARGET_DIR",
            "RUSTC_WRAPPER",
            "CARGO_BUILD_RUSTC_WRAPPER",
        ];
        let mut env: Vec<_> = self
            .env
            .iter()
            .filter(|(k, _)| (k.starts_with("CARGO") || k.starts_with("RUST")) && !neutral.contains(&k.as_str()))
            .collect();
        env.sort();
        for (k, v) in env {
            add(k, v.replace(&wt.vars.worktree, "{worktree}").as_bytes());
        }
        for triple in crosses {
            add("cible", triple.as_bytes());
        }
        Ok(hex::encode(hash.finalize()))
    }
}

/// Compilation d'une base, depuis les sources d'un worktree.
struct Build {
    dir: PathBuf,
    base: PathBuf,
    env: Vec<(String, String)>,
    key: String,
    crosses: BTreeSet<String>,
    /// Compilations Rust permises en même temps sur la machine (0 : sans limite).
    slots: usize,
}

impl Build {
    fn current(&self) -> bool {
        std::fs::read_to_string(self.base.join(STAMP)).is_ok_and(|k| k == self.key)
    }

    /// Verrou de la base (entre fils et entre instances) : partagé pour la lire, exclusif pour la
    /// refaire.
    fn lock_file(&self) -> Result<File> {
        let path = self.base.with_added_extension("lock");
        super::open_lock(&path)
    }

    /// Base à jour, verrouillée en lecture tant que le fichier rendu vit ; `None` : absente (sa
    /// compilation est partie en arrière-plan, ou a déjà échoué).
    fn ready(self, wait: bool) -> Result<Option<File>> {
        let lock = self.lock_file()?;
        if wait {
            lock.lock_shared()?;
        } else {
            match lock.try_lock_shared() {
                Ok(()) => {}
                // En cours de compilation.
                Err(TryLockError::WouldBlock) => return Ok(None),
                Err(TryLockError::Error(e)) => return Err(e.into()),
            }
        }
        if self.current() {
            return Ok(Some(lock));
        }
        lock.unlock()?;
        if FAILED.lock().unwrap().get(&self.base) == Some(&self.key) {
            return Ok(None);
        }
        if !wait {
            std::thread::spawn(move || {
                if let Err(e) = self.make() {
                    eprintln!("[ideuh] base Rust {} : {e}", self.base.display());
                }
            });
            return Ok(None);
        }
        self.make()?;
        // Un autre worktree peut l'avoir refaite pour un autre `Cargo.lock` entre les deux verrous.
        lock.lock_shared()?;
        Ok(self.current().then_some(lock))
    }

    fn make(&self) -> Result<()> {
        let lock = self.lock_file()?;
        lock.lock()?;
        if self.current() {
            return Ok(());
        }
        let result = self.compile();
        if result.is_err() {
            FAILED.lock().unwrap().insert(self.base.clone(), self.key.clone());
            let _ = std::fs::remove_dir_all(&self.base);
        }
        result
    }

    fn compile(&self) -> Result<()> {
        // L'ancienne base part ; ses fichiers liés vivent encore dans les worktrees qui les ont.
        if self.base.exists() {
            std::fs::remove_dir_all(&self.base)?;
        }
        std::fs::create_dir_all(&self.base)?;
        let target = self.base.join("target");
        let mut env = self.env.clone();
        env.retain(|(k, _)| !matches!(k.as_str(), "CARGO_TARGET_DIR" | "CARGO_BUILD_BUILD_DIR"));
        for var in ["CARGO_TARGET_DIR", "CARGO_BUILD_BUILD_DIR"] {
            env.push((var.into(), target.slash()));
        }
        let cargo = Cargo::new(&self.dir, env)?;
        let meta = cargo.metadata(&[])?;
        let packages = meta["packages"].as_array().cloned().unwrap_or_default();
        // Sans source : crate du projet (membre de l'espace de travail ou simple chemin).
        let (local, external): (Vec<_>, Vec<_>) = packages.iter().partition(|p| p["source"].is_null());
        if !external.is_empty() {
            // Une place de compilation, comme une gate Rust.
            let request = crate::resources::Request {
                exclusive: false,
                resources: (self.slots > 0)
                    .then(|| (crate::gates::RUST_BUILD.to_string(), self.slots))
                    .into_iter()
                    .collect(),
            };
            let _slot = crate::resources::machine().acquire(&request, &|| false, |_| {});
            let members = meta["workspace_members"].as_array().cloned().unwrap_or_default();
            let library = local
                .iter()
                .filter(|p| members.contains(&p["id"]))
                .flat_map(|p| p["targets"].as_array().into_iter().flatten())
                .flat_map(|t| t["kind"].as_array().into_iter().flatten())
                .any(|k| k.as_str().is_some_and(|k| k.ends_with("lib") || k == "proc-macro"));
            self.build_all(&cargo, library)?;
            // Retire les crates du projet ; `purge` finit le travail (autres cibles, crates hors de
            // l'espace de travail, Cargo trop ancien pour cette option).
            let _ = cargo.run(&["clean", "--workspace", "--locked"], QUERY_TIMEOUT);
            purge(&target, &local)?;
        }
        std::fs::write(self.base.join(STAMP), &self.key)?;
        Ok(())
    }

    /// Compile ce dont clippy et les tests auront besoin (`library` : l'espace de travail a une
    /// bibliothèque, sans quoi Cargo refuse `--lib`). Une erreur dans le code du projet n'est
    /// pas grave : Cargo ne garde que des artefacts complets, et seules les dépendances restent.
    fn build_all(&self, cargo: &Cargo, library: bool) -> Result<()> {
        let common = ["--workspace", "--locked", "--quiet"];
        let mut commands = vec![[&["check", "--all-targets", "--keep-going"], &common[..]].concat()];
        for triple in &self.crosses {
            commands.push(
                [
                    &["check", "--all-targets", "--keep-going", "--target", triple],
                    &common[..],
                ]
                .concat(),
            );
        }
        // Les tests unitaires suffisent à compiler toutes les dépendances de développement, sans
        // les centaines d'exécutables des tests d'intégration.
        // `cargo test` refuse `--keep-going`.
        let mut test = vec!["test", "--no-run", "--no-fail-fast", "--bins"];
        if library {
            test.push("--lib");
        }
        commands.push([&test[..], &common[..]].concat());
        let errors: Vec<Error> = commands
            .iter()
            .filter_map(|args| cargo.run(args, BUILD_TIMEOUT).err())
            .inspect(|e| eprintln!("[ideuh] base Rust {} : {e}", self.base.display()))
            .collect();
        match errors.into_iter().next() {
            Some(e) if !has_libraries(&self.base.join("target")) => Err(e),
            _ => Ok(()),
        }
    }
}

/// Dossiers de profil (`debug/`, `<cible>/debug/`…) d'un target.
fn profile_dirs(target: &Path) -> Vec<PathBuf> {
    let dirs = |dir: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.path())
            .collect()
    };
    let top = dirs(target);
    let nested = top.iter().flat_map(|d| dirs(d));
    let all: Vec<PathBuf> = nested.chain(top.iter().cloned()).collect();
    all.into_iter()
        // Un paquet nommé `deps` ou `build` a son dossier dans `build/`.
        .filter(|d| !d.ends_with("build") && !d.ends_with("deps"))
        .filter(|d| d.join("deps").is_dir() || d.join("build").is_dir())
        .collect()
}

/// Ce que désigne un chemin d'un target rangé par unité, `…/build/<paquet>/<empreinte>/<zone>/…` :
/// l'empreinte et ce qui la suit.
fn unit<'a>(parts: &'a [&'a str]) -> Option<(&'a str, &'a [&'a str])> {
    let build = parts.iter().position(|p| *p == "build")?;
    let hash = parts.get(build + 2)?;
    let hashed = hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit());
    hashed.then(|| (*hash, &parts[build + 3..]))
}

fn parts(rel: &Path) -> Vec<&str> {
    rel.components()
        .filter_map(|c| match c {
            Component::Normal(n) => n.to_str(),
            _ => None,
        })
        .collect()
}

fn has_libraries(target: &Path) -> bool {
    fn found(dir: &Path, depth: usize) -> bool {
        std::fs::read_dir(dir).into_iter().flatten().flatten().any(|e| {
            let path = e.path();
            path.extension().is_some_and(|x| x == "rlib" || x == "rmeta") || depth > 0 && found(&path, depth - 1)
        })
    }
    profile_dirs(target)
        .iter()
        // `build/<paquet>/<empreinte>/out/`.
        .any(|p| found(&p.join("deps"), 0) || found(&p.join("build"), 3))
}

/// `<nom>-<16 chiffres hexadécimaux>` suivi de rien ou d'une extension ; `<nom>.<ext>` aussi (une
/// bibliothèque dynamique du projet n'a pas d'empreinte dans son nom).
fn belongs_to(file: &str, name: &str) -> bool {
    let Some(rest) = file.strip_prefix(name) else {
        return false;
    };
    let hashed = rest.strip_prefix('-').is_some_and(|r| {
        r.len() >= 16
            && r.bytes().take(16).all(|b| b.is_ascii_hexdigit())
            && r.as_bytes().get(16).is_none_or(|b| *b == b'.')
    });
    hashed || rest.is_empty() || rest.starts_with('.')
}

fn remove(path: &Path) -> std::io::Result<()> {
    if std::fs::symlink_metadata(path)?.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

/// Retire du target tout ce qui vient des crates `local`, dossiers `build/` compris. En retirer
/// trop est sans danger : Cargo recompile ce qui manque.
fn purge(target: &Path, local: &[&serde_json::Value]) -> Result<()> {
    let mut packages = Vec::new();
    let mut crates = Vec::new();
    for p in local {
        packages.extend(p["name"].as_str().map(String::from));
        for t in p["targets"].as_array().into_iter().flatten() {
            let name = t["name"].as_str().unwrap_or_default().replace('-', "_");
            // Partagé par toutes les crates : ses programmes sont dans `build/<paquet>-…`.
            if !name.is_empty() && !name.starts_with("build_script") {
                crates.push(name);
            }
        }
    }
    for profile in profile_dirs(target) {
        for (dir, names, prefixes) in [
            (".fingerprint", &packages, &[""][..]),
            ("build", &packages, &[""][..]),
            ("deps", &crates, &["", "lib"][..]),
        ] {
            for e in std::fs::read_dir(profile.join(dir)).into_iter().flatten().flatten() {
                let file = e.file_name().to_string_lossy().into_owned();
                let ours = |n: &String| {
                    prefixes
                        .iter()
                        .any(|p| file.strip_prefix(p).is_some_and(|f| belongs_to(f, n)))
                };
                if names.iter().any(ours) {
                    remove(&e.path())?;
                }
            }
        }
        // Produits finaux et incrémental : toujours ceux du projet.
        for e in std::fs::read_dir(&profile)?.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let kept = name.starts_with('.') || name == "deps" || name == "build";
            if !kept {
                remove(&e.path())?;
            }
        }
    }
    Ok(())
}

/// Sort d'un fichier de la base : lié seulement si Cargo et rustc le remplacent sans l'écrire en
/// place ; dans le doute, vraiment copié.
fn take(rel: &Path, is_dir: bool) -> Take {
    if is_dir {
        return Take::Copy;
    }
    let parts = parts(rel);
    let name = parts.last().copied().unwrap_or_default();
    let area = parts.iter().find(|p| matches!(**p, "deps" | "build" | ".fingerprint"));
    let program = name.starts_with("build-script-") || name.starts_with("build_script_");
    let linked = match area {
        // `out/` reçoit aussi ce qu'écrivent les scripts de build : seul un fichier au nom de l'unité
        // vient de rustc.
        Some(&"build") if let Some((hash, inside)) = unit(&parts) => {
            matches!(inside, ["out", file] if file.contains(&format!("-{hash}.")))
        }
        Some(&"deps") => true,
        Some(&"build") => program && !parts.contains(&"out"),
        _ => false,
    };
    if linked && !name.starts_with('.') && !name.ends_with(".d") {
        Take::Link
    } else {
        Take::Copy
    }
}

/// Reprend la base dans `target`, chemins absolus réécrits.
fn copy_base(base: &Path, target: &Path) -> Result<usize> {
    let replaced = copy_tree(base, target, (base, target), &take)?;
    let spellings = path_spellings(base, target);
    rewrite_paths(target, Path::new(""), &spellings)?;
    Ok(replaced)
}

/// Écritures possibles du chemin de la base et leur remplacement : tel quel, et sous Windows avec
/// des `/` ou des `\` doublés (JSON, chaînes Rust).
fn path_spellings(base: &Path, target: &Path) -> Vec<(String, String)> {
    let (from, to) = (base.to_string_lossy(), target.to_string_lossy());
    let mut all = vec![(from.replace('\\', "\\\\"), to.replace('\\', "\\\\"))];
    all.push((from.to_string(), to.to_string()));
    all.push((base.slash(), target.slash()));
    all.dedup();
    all
}

fn rewrite_paths(target: &Path, rel: &Path, spellings: &[(String, String)]) -> Result<()> {
    for e in std::fs::read_dir(target.join(rel))? {
        let e = e?;
        let rel = rel.join(e.file_name());
        let kind = e.file_type()?;
        if kind.is_dir() {
            // Empreintes de Cargo : binaires, et leurs chemins sont relatifs au target.
            let parts = parts(&rel);
            let prints = e.file_name() == ".fingerprint" || matches!(unit(&parts), Some((_, ["fingerprint"])));
            if !prints {
                rewrite_paths(target, &rel, spellings)?;
            }
        // Jamais un fichier lié : l'écriture atteindrait la base.
        } else if kind.is_file() && take(&rel, false) == Take::Copy {
            rewrite_file(&e.path(), spellings)?;
        }
    }
    Ok(())
}

/// Un binaire est laissé tel quel : un chemin d'une autre longueur le rendrait illisible.
fn rewrite_file(path: &Path, spellings: &[(String, String)]) -> Result<()> {
    let bytes = std::fs::read(path)?;
    let Ok(text) = String::from_utf8(bytes) else {
        return Ok(());
    };
    if text.contains('\0') || !spellings.iter().any(|(from, _)| text.contains(from)) {
        return Ok(());
    }
    let new = spellings.iter().fold(text, |t, (from, to)| t.replace(from, to));
    let meta = std::fs::metadata(path)?;
    // Remplacé plutôt que réécrit (fichier peut-être en lecture seule), à la même date : Cargo la
    // compare à celle des dépendances.
    std::fs::remove_file(path)?;
    std::fs::write(path, new)?;
    File::options().write(true).open(path)?.set_modified(meta.modified()?)?;
    std::fs::set_permissions(path, meta.permissions())?;
    Ok(())
}

#[cfg(test)]
#[path = "cargo_base_tests.rs"]
mod tests;
