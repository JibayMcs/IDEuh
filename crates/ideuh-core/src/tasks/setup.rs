//! Préparation des worktrees : un worktree neuf n'a que les fichiers suivis par Git (ni
//! `vendor/`, ni `.env`, ni assets compilés). `.ideuh/worktree.toml` dit quoi copier, quoi
//! reprendre en liens physiques et quelle commande lancer à la création ; ses variables
//! (`{worktree}`, `{slug}`…) servent aussi aux gates, pour isoler les ressources partagées
//! (une base de données par worktree…).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::platform::Slash;
use crate::process::Run;

pub const WORKTREE_FILE: &str = "worktree.toml";
/// Marque d'un worktree préparé, dans son dossier Git (hors de la copie de travail).
const PREPARED: &str = "ideuh-prepared";
const SETUP_TIMEOUT: u64 = 1800;

/// Variables d'un worktree, dans les commandes (`{worktree}`…) et l'environnement (`IDEUH_…`).
#[derive(Debug, Clone, Default)]
pub struct WorktreeVars {
    /// Dossier du projet dans le worktree.
    pub worktree: String,
    pub slug: String,
    pub task_id: String,
    /// Projet principal.
    pub root: String,
}

impl WorktreeVars {
    pub fn new(worktree: &Path, slug: &str, task_id: &str, root: &Path) -> Self {
        Self {
            worktree: worktree.slash(),
            slug: slug.to_string(),
            task_id: task_id.to_string(),
            root: root.slash(),
        }
    }

    /// Worktree du run d'intégration (`slug` : `run-<n>`).
    pub fn run(worktree: &Path, number: i64, root: &Path) -> Self {
        let slug = format!("run-{number}");
        Self::new(worktree, &slug, &slug, root)
    }

    pub fn expand(&self, text: &str) -> String {
        text.replace("{worktree}", &self.worktree)
            .replace("{slug}", &self.slug)
            .replace("{task_id}", &self.task_id)
            .replace("{root}", &self.root)
    }

    fn env(&self) -> Vec<(String, String)> {
        vec![
            ("IDEUH_WORKTREE".into(), self.worktree.clone()),
            ("IDEUH_SLUG".into(), self.slug.clone()),
            ("IDEUH_TASK_ID".into(), self.task_id.clone()),
            ("IDEUH_ROOT".into(), self.root.clone()),
        ]
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WorktreeConfig {
    /// Commande lancée (par `sh -c`) dans le worktree à sa création, avant le premier tour de
    /// l'agent et les gates.
    #[serde(default)]
    pub setup: String,
    /// Fichiers ou dossiers copiés du projet principal (`.env`…).
    #[serde(default)]
    pub copy: Vec<String>,
    /// Dossiers repris en liens physiques (`vendor`…) : une vraie copie sans dupliquer les
    /// données ; un lien symbolique ne suffit pas (l'autoload de Composer suit `__DIR__`).
    #[serde(default)]
    pub hardlink: Vec<String>,
    /// Variables d'environnement des agents, gates et de `setup` (`DB_DATABASE = "app_{slug}"`).
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Délai maximal de `setup`, en secondes.
    #[serde(default = "setup_timeout")]
    pub timeout: u64,
}

fn setup_timeout() -> u64 {
    SETUP_TIMEOUT
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct WorktreeFile {
    #[serde(default)]
    worktree: WorktreeConfig,
}

pub fn worktree_path(root: &Path) -> PathBuf {
    root.join(super::STATE_DIR).join(WORKTREE_FILE)
}

/// Configuration du projet ; `None` sans fichier (préparation automatique seulement).
pub fn load(root: &Path) -> Result<Option<WorktreeConfig>> {
    let path = worktree_path(root);
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let file: WorktreeFile =
                toml::from_str(&text).map_err(|e| Error::msg(format!("{} : {e}", path.display())))?;
            Ok(Some(file.worktree))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn relative_ok(p: &str) -> bool {
    !p.trim().is_empty() && !p.starts_with('/') && !p.split('/').any(|s| s == "..")
}

/// Écrit `.ideuh/worktree.toml` (versionnable).
pub fn save(root: &Path, config: &WorktreeConfig) -> Result<PathBuf> {
    for p in config.copy.iter().chain(&config.hardlink) {
        if !relative_ok(p) {
            return Err(Error::msg(format!("« {p} » : chemin relatif au projet attendu")));
        }
    }
    super::ensure_state_dir(root)?;
    let path = worktree_path(root);
    let body = toml::to_string_pretty(&WorktreeFile {
        worktree: config.clone(),
    })
    .map_err(|e| Error::msg(e.to_string()))?;
    std::fs::write(&path, format!("{HEADER}\n{body}"))?;
    Ok(path)
}

const HEADER: &str = "# Préparation des worktrees des tâches d'IDEuh (et du run d'intégration), à leur création.
# setup    : commande lancée par sh -c dans le worktree (composer install, npm ci…)
# copy     : fichiers ou dossiers copiés du projet principal (.env…)
# hardlink : dossiers repris en liens physiques (vendor, public/build…)
# env      : variables d'environnement des agents, des gates et de setup
# Variables : {worktree}, {slug}, {task_id}, {root} (aussi IDEUH_WORKTREE, IDEUH_SLUG…).
# Exemple d'isolation : [worktree.env] DB_DATABASE = \"app_wt_{slug}\"";

/// Environnement d'un worktree : celui des tâches (cache de compilation…), ses variables et
/// celles de `worktree.toml`, qui remplacent les précédentes. Le même pour l'agent, ses gates et
/// `setup` : ils partagent ainsi leurs artefacts de compilation.
pub fn worktree_env(root: &Path, cfg: &crate::settings::Tasks, vars: &WorktreeVars) -> Vec<(String, String)> {
    let mut env = super::build_env(root, Path::new(&vars.worktree), cfg);
    env.extend(vars.env());
    if let Ok(Some(config)) = load(root) {
        env.retain(|(k, _)| !config.env.contains_key(k));
        env.extend(config.env.iter().map(|(k, v)| (k.clone(), vars.expand(v))));
    }
    env
}

#[cfg(unix)]
fn hardlink_copy(from: &Path, to: &Path) -> Result<()> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut cmd = std::process::Command::new("cp");
    cmd.args(["-al", &from.to_string_lossy(), &to.to_string_lossy()]);
    Run::new("cp", Duration::from_secs(600)).exec(cmd).map(|_| ())
}

#[cfg(unix)]
fn copy_all(from: &Path, to: &Path) -> Result<()> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut cmd = std::process::Command::new("cp");
    cmd.args(["-a", &from.to_string_lossy(), &to.to_string_lossy()]);
    Run::new("cp", Duration::from_secs(600)).exec(cmd).map(|_| ())
}

#[cfg(windows)]
fn hardlink_copy(from: &Path, to: &Path) -> Result<()> {
    Ok(crate::platform::copy_tree(from, to, true)?)
}

#[cfg(windows)]
fn copy_all(from: &Path, to: &Path) -> Result<()> {
    Ok(crate::platform::copy_tree(from, to, false)?)
}

/// Oublie qu'un worktree a été préparé (ses dépendances viennent d'être supprimées).
pub(crate) fn forget_prepared(git_root: &Path) {
    if let Ok(repo) = git2::Repository::open(git_root) {
        let _ = std::fs::remove_file(repo.path().join(PREPARED));
    }
}

/// Prépare un worktree une fois (copies, liens physiques, `setup`) ; renvoie ce qui a été fait.
/// `git_root` : racine du worktree (son dossier Git garde la marque) ; `target` : le dossier du
/// projet dans le worktree.
pub fn ensure_prepared(
    root: &Path,
    git_root: &Path,
    target: &Path,
    vars: &WorktreeVars,
    cfg: &crate::settings::Tasks,
) -> Result<Vec<String>> {
    let marker = git2::Repository::open(git_root).ok().map(|r| r.path().join(PREPARED));
    if marker.as_ref().is_some_and(|m| m.exists()) {
        return Ok(vec![]);
    }
    let notes = prepare(root, target, vars, cfg)?;
    if let Some(m) = marker {
        let _ = std::fs::write(m, chrono::Utc::now().to_rfc3339());
    }
    Ok(notes)
}

fn prepare(root: &Path, target: &Path, vars: &WorktreeVars, cfg: &crate::settings::Tasks) -> Result<Vec<String>> {
    let mut notes = Vec::new();
    let config = load(root)?;
    let auto = config.is_none();
    let config = config.unwrap_or_default();
    for p in config.copy.iter().filter(|p| relative_ok(p)) {
        let (from, to) = (root.join(p), target.join(p));
        if from.exists() && !to.exists() {
            copy_all(&from, &to).map_err(|e| Error::msg(format!("copie de {p} : {e}")))?;
            notes.push(format!("{p} copié"));
        }
    }
    let mut links: Vec<String> = config.hardlink.clone();
    // Sans configuration : `vendor` de Composer repris tant que le verrou est identique.
    if auto
        && root.join("vendor").is_dir()
        && std::fs::read(root.join("composer.lock"))
            .is_ok_and(|l| std::fs::read(target.join("composer.lock")).ok() == Some(l))
    {
        links.push("vendor".into());
    }
    for p in links.iter().filter(|p| relative_ok(p)) {
        let (from, to) = (root.join(p), target.join(p));
        if from.exists() && !to.exists() {
            hardlink_copy(&from, &to).map_err(|e| Error::msg(format!("liens physiques de {p} : {e}")))?;
            notes.push(format!("{p} repris (liens physiques)"));
        }
    }
    let setup = vars.expand(config.setup.trim());
    if !setup.is_empty() {
        let mut cmd = crate::platform::sh();
        cmd.args(["-c", &format!("exec 2>&1\n{setup}")]).current_dir(target);
        crate::process::child_env(&mut cmd);
        for (k, v) in worktree_env(root, cfg, vars) {
            cmd.env(k, v);
        }
        let out = Run::new("setup", Duration::from_secs(config.timeout.max(1)))
            .finish(cmd)
            .map_err(|e| Error::msg(format!("préparation du worktree (setup) : {e}")))?;
        if !out.success {
            let tail: Vec<&str> = out.stdout.trim_end().lines().rev().take(20).collect();
            return Err(Error::msg(format!(
                "préparation du worktree en échec : `{setup}` (code {}) :\n{}",
                out.code.map_or("?".into(), |c| c.to_string()),
                tail.into_iter().rev().collect::<Vec<_>>().join("\n")
            )));
        }
        notes.push(format!("setup : {setup}"));
    }
    Ok(notes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_variables() {
        let v = WorktreeVars::new(Path::new("/p/.ideuh/worktrees/a"), "a", "id1", Path::new("/p"));
        assert_eq!(
            v.expand("DB=app_{slug} cd {worktree} && {root}/x {task_id}"),
            "DB=app_a cd /p/.ideuh/worktrees/a && /p/x id1"
        );
        assert!(!relative_ok("../x") && !relative_ok("/etc") && relative_ok("public/build"));
    }

    #[test]
    fn prepares_copies_links_and_setup() {
        let tmp = std::env::temp_dir().join(format!("ideuh-setup-{}", uuid::Uuid::new_v4()));
        let (root, wt) = (tmp.join("p"), tmp.join("wt"));
        std::fs::create_dir_all(root.join("vendor/pkg")).unwrap();
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(root.join(".env"), "APP=1").unwrap();
        std::fs::write(root.join("vendor/pkg/a.php"), "<?php").unwrap();
        let config = WorktreeConfig {
            setup: "echo {slug} > setup.txt".into(),
            copy: vec![".env".into()],
            hardlink: vec!["vendor".into()],
            env: BTreeMap::from([("DB".into(), "app_{slug}".into())]),
            timeout: 60,
        };
        save(&root, &config).unwrap();
        assert_eq!(load(&root).unwrap(), Some(config));
        let vars = WorktreeVars::new(&wt, "t1", "id", &root);
        let notes = prepare(&root, &wt, &vars, &Default::default()).unwrap();
        assert_eq!(notes.len(), 3, "{notes:?}");
        assert_eq!(std::fs::read_to_string(wt.join(".env")).unwrap(), "APP=1");
        assert_eq!(std::fs::read_to_string(wt.join("setup.txt")).unwrap().trim(), "t1");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(
                std::fs::metadata(wt.join("vendor/pkg/a.php")).unwrap().ino(),
                std::fs::metadata(root.join("vendor/pkg/a.php")).unwrap().ino()
            );
        }
        #[cfg(windows)]
        assert!(wt.join("vendor/pkg/a.php").is_file());
        let env = worktree_env(&root, &Default::default(), &vars);
        assert!(env.iter().any(|(k, v)| k == "DB" && v == "app_t1"));
        assert!(env.iter().any(|(k, v)| k == "IDEUH_SLUG" && v == "t1"));
        crate::test_util::remove_dir(tmp);
    }

    #[test]
    fn project_variables_replace_the_cargo_defaults() {
        let root = std::env::temp_dir().join(format!("ideuh-env-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let vars = WorktreeVars::new(&root, "t1", "id", &root);
        let get = |k: &str| -> Vec<String> {
            worktree_env(&root, &Default::default(), &vars)
                .into_iter()
                .filter(|(n, _)| n == k)
                .map(|(_, v)| v)
                .collect()
        };
        assert!(get("CARGO_INCREMENTAL").is_empty(), "pas un projet Cargo");
        std::fs::write(root.join("Cargo.toml"), "").unwrap();
        assert_eq!(get("CARGO_INCREMENTAL"), ["0"]);
        assert_eq!(get("CARGO_BUILD_JOBS").len(), 1);
        let config = WorktreeConfig {
            env: BTreeMap::from([("CARGO_INCREMENTAL".into(), "1".into())]),
            ..Default::default()
        };
        save(&root, &config).unwrap();
        assert_eq!(get("CARGO_INCREMENTAL"), ["1"], "celle du projet, seule");
        assert_eq!(get("CARGO_PROFILE_DEV_DEBUG"), ["0"]);
        crate::test_util::remove_dir(root);
    }
}
