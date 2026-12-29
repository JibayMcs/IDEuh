//! Place disque et coût des tâches : dossier de build Rust partagé par les worktrees des
//! agents (plafonné, vidé quand il dépasse la limite), journaux des agents purgés, et état
//! des worktrees mis en cache pour la liste des tâches (recalculé seulement quand le watcher
//! du projet voit leur contenu changer).

use crate::platform::Slash;
use std::collections::{HashMap, HashSet};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use super::*;

/// Dossier de build Rust commun aux worktrees, dans `.ideuh/worktrees/` (un slug de tâche
/// ne commence jamais par un point).
pub const SHARED_TARGET: &str = ".target";

/// Dossier des bases de `target` des projets Cargo, dans `.ideuh/` (voir cargo_base.rs).
pub const TARGET_BASES: &str = "target-base";

pub fn shared_target(root: &Path) -> PathBuf {
    worktrees_dir(root).join(SHARED_TARGET)
}

/// Projet Rust : `Cargo.toml` à la racine ou dans un sous-dossier direct (`src-tauri/`…).
fn uses_cargo(root: &Path) -> bool {
    root.join("Cargo.toml").is_file()
        || std::fs::read_dir(root).is_ok_and(|entries| {
            entries
                .flatten()
                .any(|e| !e.file_name().to_string_lossy().starts_with('.') && e.path().join("Cargo.toml").is_file())
        })
}

/// Dossier de build partagé demandé ? Jamais sous Windows : un exécutable en cours ne peut pas y
/// être remplacé, et l'édition de liens d'un autre worktree échouerait.
fn shares_target(cfg: &crate::settings::Tasks, windows: bool) -> bool {
    cfg.shared_build_dir && !windows
}

/// Dossier de build partagé, s'il s'applique au projet (créé au besoin : le bac à sable de
/// Claude ne peut ouvrir en écriture qu'un dossier existant).
pub(crate) fn shared_target_for(root: &Path, cfg: &crate::settings::Tasks) -> Option<PathBuf> {
    if !shares_target(cfg, cfg!(windows)) || !uses_cargo(root) {
        return None;
    }
    let dir = shared_target(root);
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// sccache, s'il répond : son serveur peut refuser de démarrer (« Operation not permitted »,
/// serveur lancé depuis un bac à sable…), et tous les builds échoueraient alors. Essai gardé
/// cinq minutes.
fn usable_sccache() -> Option<PathBuf> {
    static PROBE: Mutex<Option<(Instant, Option<PathBuf>)>> = Mutex::new(None);
    let mut probe = PROBE.lock().unwrap();
    if let Some((at, found)) = probe.as_ref()
        && at.elapsed() < Duration::from_secs(300)
    {
        return found.clone();
    }
    let found = find_in_path("sccache").filter(|s| {
        let mut cmd = std::process::Command::new(s);
        cmd.arg("--start-server");
        crate::process::child_env(&mut cmd);
        // Déjà démarré : code non nul mais message connu ; le test qui compte est la réponse.
        let _ = crate::process::Run::new("sccache", Duration::from_secs(10)).finish(cmd);
        let mut stats = std::process::Command::new(s);
        stats.arg("--show-stats");
        crate::process::child_env(&mut stats);
        crate::process::Run::new("sccache", Duration::from_secs(10))
            .finish(stats)
            .is_ok_and(|o| o.success)
    });
    *probe = Some((Instant::now(), found.clone()));
    found
}

/// Compilations simultanées de Cargo dans un worktree : `configured`, ou la moitié des cœurs, au
/// plus 8 (au-delà, deux compilations de front saturent la mémoire).
fn build_jobs(configured: u32, cores: usize) -> usize {
    match configured {
        0 => (cores / 2).clamp(1, 8),
        n => n as usize,
    }
}

/// Profil allégé et nombre de compilations, pour Cargo. Sans débogage ni incrémental, un worktree
/// est jusqu'à quatre fois plus petit ; et comme `CI=1` coupe déjà l'incrémental des gates, le
/// couper aussi pour l'agent leur fait partager leurs artefacts.
fn cargo_env(cfg: &crate::settings::Tasks, cores: usize) -> Vec<(String, String)> {
    let mut env = Vec::new();
    if cfg.slim_rust_profile {
        for var in [
            "CARGO_INCREMENTAL",
            "CARGO_PROFILE_DEV_DEBUG",
            "CARGO_PROFILE_TEST_DEBUG",
        ] {
            env.push((var.to_string(), "0".to_string()));
        }
    }
    env.push((
        "CARGO_BUILD_JOBS".to_string(),
        build_jobs(cfg.cargo_build_jobs, cores).to_string(),
    ));
    env
}

/// Environnement des builds lancés pour les tâches (gates, agents, sessions) : cache de
/// compilation sccache et, pour un projet Cargo (`root` ou `worktree`, dossier d'un autre dépôt
/// du projet), profil allégé, compilations bridées et dossier de build partagé.
pub(crate) fn build_env(root: &Path, worktree: &Path, cfg: &crate::settings::Tasks) -> Vec<(String, String)> {
    let mut env = Vec::new();
    if let Some(sccache) = usable_sccache() {
        env.push(("RUSTC_WRAPPER".to_string(), sccache.slash()));
    }
    if uses_cargo(root) || uses_cargo(worktree) {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        env.extend(cargo_env(cfg, cores));
    }
    if let Some(dir) = shared_target_for(root, cfg) {
        env.push(("CARGO_TARGET_DIR".to_string(), dir.slash()));
    }
    env
}

// ---------------------------------------------------------------------------
// Ménage
// ---------------------------------------------------------------------------

/// Place occupée par un dossier (blocs réellement alloués, liens physiques comptés une fois).
/// Sous Windows : taille des fichiers.
pub fn disk_usage(dir: &Path) -> u64 {
    #[cfg_attr(windows, allow(unused_mut, unused_variables))]
    let mut seen: HashSet<(u64, u64)> = HashSet::new();
    let mut total = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else { continue };
        for e in entries.flatten() {
            let Ok(meta) = e.metadata() else { continue };
            if meta.is_dir() {
                stack.push(e.path());
            } else {
                #[cfg(unix)]
                if meta.nlink() < 2 || seen.insert((meta.dev(), meta.ino())) {
                    total += meta.blocks() * 512;
                }
                #[cfg(windows)]
                {
                    total += meta.len();
                }
            }
        }
    }
    total
}

/// Un build tient le verrou de cargo sur un profil du dossier (`<profil>/.cargo-lock`).
pub(crate) fn building(target: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(target) else {
        return false;
    };
    entries.flatten().any(|e| {
        let lock = e.path().join(".cargo-lock");
        let Ok(file) = std::fs::File::open(&lock) else {
            return false;
        };
        #[cfg(unix)]
        let free = {
            use std::os::fd::AsRawFd;
            // SAFETY: descripteur valide le temps de l'appel ; verrou relâché aussitôt s'il est pris.
            let free = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
            if free {
                unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
            }
            free
        };
        // Verrou de fichier natif (LockFileEx), celui que prend cargo sous Windows.
        #[cfg(windows)]
        let free = file.try_lock().is_ok();
        !free
    })
}

/// Vide le dossier de build partagé s'il dépasse la limite (et qu'aucun build ne tourne) ;
/// renvoie la place libérée. Les tâches recompilent ensuite depuis le cache sccache.
pub fn trim_shared_target(root: &Path, cfg: &crate::settings::Tasks) -> u64 {
    if cfg.build_dir_max_gb == 0 {
        return 0;
    }
    trim_over(&shared_target(root), u64::from(cfg.build_dir_max_gb) << 30)
}

fn trim_over(dir: &Path, limit: u64) -> u64 {
    if !dir.is_dir() {
        return 0;
    }
    let used = disk_usage(dir);
    if used <= limit || building(dir) {
        return 0;
    }
    match std::fs::remove_dir_all(dir) {
        Ok(()) => used,
        Err(e) => {
            eprintln!("[ideuh] {} : {e}", dir.display());
            0
        }
    }
}

/// Ménage à l'ouverture du projet (en arrière-plan) : journaux des graphes disparus ou trop
/// anciens, dossier de build partagé au-delà de sa limite, builds des tâches terminées au-delà
/// du budget disque.
pub fn maintenance(root: &Path, settings: &crate::settings::Settings) {
    // Le ménage d'un projet piloté par une autre instance lui revient.
    if !root.join(STATE_DIR).join("ideuh.db").exists() {
        return;
    }
    let Some(_lease) = crate::lease::pin(root) else {
        return;
    };
    if let Err(e) = crate::scheduler::cleanup_logs(root) {
        eprintln!("[ideuh] journaux des agents : {e}");
    }
    super::cargo_base::drop_if_disabled(root, &settings.tasks);
    let freed = trim_shared_target(root, &settings.tasks);
    if freed > 0 {
        eprintln!("[ideuh] dossier de build partagé vidé ({} Mio)", freed >> 20);
    }
    if let Err(e) = super::lifecycle::enforce_budget(root, settings.tasks.disk_budget()) {
        eprintln!("[ideuh] budget disque : {e}");
    }
}

// ---------------------------------------------------------------------------
// État des worktrees (liste des tâches)
// ---------------------------------------------------------------------------

/// Fichiers non commités et empreinte d'un worktree.
#[derive(Clone)]
pub(crate) struct WorktreeState {
    pub uncommitted: usize,
    pub fingerprint: Option<String>,
}

struct Cached {
    /// Recalcul forcé passé ce moment, même sans événement du watcher (filet de sécurité).
    until: Instant,
    state: WorktreeState,
}

/// Durée du filet de sécurité : le watcher signale les changements worktree par worktree.
/// Chaque entrée y ajoute un décalage (selon son chemin), pour que les 130 worktrees d'un
/// projet ne soient pas recalculés tous ensemble (3 s de liste des tâches).
const CACHE_TTL: Duration = Duration::from_secs(600);

fn expiry(worktree: &Path) -> Instant {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    worktree.hash(&mut h);
    Instant::now() + CACHE_TTL + Duration::from_secs(h.finish() % 300)
}
static CACHE: LazyLock<Mutex<HashMap<PathBuf, Cached>>> = LazyLock::new(Default::default);
/// Projets dont le watcher signale les changements des worktrees : le cache n'est sûr que là.
static WATCHED: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Default::default);

pub fn watching(root: &Path) {
    WATCHED.lock().unwrap().insert(root.to_path_buf());
}

/// Worktree désigné par un fichier `gitdir` de Git (`.git/worktrees/<nom>/gitdir`, qui
/// contient le chemin du fichier `.git` du worktree).
pub fn worktree_of_gitdir(gitdir: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(gitdir).ok()?;
    Path::new(text.trim()).parent().map(Path::to_path_buf)
}

/// Le contenu du worktree a changé (`None` : tous les worktrees, quand Git bouge).
pub fn invalidate(worktree: Option<&Path>) {
    let mut cache = CACHE.lock().unwrap();
    match worktree {
        Some(w) => {
            cache.remove(w);
        }
        None => cache.clear(),
    }
}

fn compute(worktree: &Path) -> WorktreeState {
    match super::verify::scan(worktree) {
        Some((uncommitted, print)) => WorktreeState {
            uncommitted,
            fingerprint: Some(print),
        },
        None => WorktreeState {
            uncommitted: 0,
            fingerprint: None,
        },
    }
}

/// État du worktree : calculé à chaque fois, sauf `cached` dans un projet surveillé.
pub(crate) fn worktree_state(root: &Path, worktree: &Path, cached: bool) -> WorktreeState {
    let use_cache = cached && WATCHED.lock().unwrap().contains(root);
    if use_cache
        && let Some(c) = CACHE.lock().unwrap().get(worktree)
        && Instant::now() < c.until
    {
        return c.state.clone();
    }
    let state = compute(worktree);
    CACHE.lock().unwrap().insert(
        worktree.to_path_buf(),
        Cached {
            until: expiry(worktree),
            state: state.clone(),
        },
    );
    state
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_target_only_on_request_for_rust_projects() {
        let root = std::env::temp_dir().join(format!("ideuh-storage-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("app")).unwrap();
        let default = crate::settings::Tasks::default();
        let on = crate::settings::Tasks {
            shared_build_dir: true,
            ..Default::default()
        };
        let target = |cfg| {
            build_env(&root, &root, cfg)
                .into_iter()
                .find(|(k, _)| k == "CARGO_TARGET_DIR")
                .map(|(_, v)| v)
        };
        assert_eq!(target(&on), None, "pas un projet Rust");
        std::fs::write(root.join("app/Cargo.toml"), "").unwrap();
        assert_eq!(target(&default), None, "un target par worktree par défaut");
        #[cfg(unix)]
        {
            let dir = target(&on).unwrap();
            assert!(Path::new(&dir).is_dir() && dir.ends_with(".ideuh/worktrees/.target"));
        }
        #[cfg(windows)]
        assert_eq!(target(&on), None);
        assert!(shares_target(&on, false) && !shares_target(&on, true) && !shares_target(&default, false));
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn cargo_projects_get_the_slim_profile_and_bounded_jobs() {
        let get = |env: &[(String, String)], k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        let mut cfg = crate::settings::Tasks::default();
        let env = cargo_env(&cfg, 32);
        for var in [
            "CARGO_INCREMENTAL",
            "CARGO_PROFILE_DEV_DEBUG",
            "CARGO_PROFILE_TEST_DEBUG",
        ] {
            assert_eq!(get(&env, var).as_deref(), Some("0"), "{var}");
        }
        assert_eq!(get(&env, "CARGO_BUILD_JOBS").as_deref(), Some("8"));
        assert_eq!((build_jobs(0, 6), build_jobs(0, 1), build_jobs(12, 4)), (3, 1, 12));
        // Profil désactivé : seules les compilations restent bridées.
        cfg.slim_rust_profile = false;
        cfg.cargo_build_jobs = 3;
        assert_eq!(cargo_env(&cfg, 32), [("CARGO_BUILD_JOBS".to_string(), "3".to_string())]);
    }

    #[test]
    fn trims_over_limit_unless_building() {
        let root = std::env::temp_dir().join(format!("ideuh-trim-{}", uuid::Uuid::new_v4()));
        let dir = shared_target(&root);
        std::fs::create_dir_all(dir.join("debug")).unwrap();
        std::fs::write(dir.join("debug/big"), vec![1u8; 2 << 20]).unwrap();
        assert!(disk_usage(&dir) >= 2 << 20);
        // Sous la limite : rien ne bouge ; limite 0 dans les réglages : jamais vidé.
        assert_eq!(trim_over(&dir, 4 << 20), 0);
        let unlimited = crate::settings::Tasks {
            build_dir_max_gb: 0,
            ..Default::default()
        };
        assert_eq!(trim_shared_target(&root, &unlimited), 0);
        // Build en cours (verrou de cargo tenu) : on attend la fin.
        let lock = std::fs::File::create(dir.join("debug/.cargo-lock")).unwrap();
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) };
        }
        #[cfg(windows)]
        lock.lock().unwrap();
        assert_eq!(trim_over(&dir, 1 << 20), 0);
        drop(lock);
        // Un processus lancé par un autre test au même moment peut hériter un instant du
        // descripteur (entre fork et exec) : on laisse au verrou le temps d'être relâché.
        let mut freed = 0;
        for _ in 0..50 {
            freed = trim_over(&dir, 1 << 20);
            if freed > 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(freed >= 2 << 20);
        assert!(!dir.exists());
        crate::test_util::remove_dir(root);
    }
}
