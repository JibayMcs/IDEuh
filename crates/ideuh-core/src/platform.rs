//! Ce qui diffère entre Linux et Windows : groupes de processus et leur arrêt, socket local,
//! informations sur les processus, shells. Sous Unix, le comportement est celui d'origine
//! (setsid, signaux au groupe, `/proc`) ; sous Windows, des équivalents natifs.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Socket local des hooks et du MCP : socket Unix, y compris sous Windows (AF_UNIX, Windows 10+).
pub mod net {
    #[cfg(unix)]
    pub use std::os::unix::net::{UnixListener, UnixStream};
    #[cfg(windows)]
    pub use uds_windows::{UnixListener, UnixStream};
}

/// Le processus lancé devient chef de son propre groupe, sans terminal de contrôle : ssh, git
/// ou claude ne peuvent pas rester bloqués à demander un mot de passe, et [`terminate`] l'arrête
/// avec tous ses descendants. Sous Windows : pas de fenêtre de console.
pub fn new_group(cmd: &mut Command) -> &mut Command {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: setsid est sûr entre fork et exec (aucune allocation).
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    no_window(cmd);
    cmd
}

/// Limite de mémoire des vérifications (réglage `tasks.memory_max`, vide = aucune).
static MEMORY_MAX: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

/// Enregistre la limite de mémoire courante (au chargement et à chaque changement des réglages).
pub fn set_memory_max(value: &str) {
    *MEMORY_MAX.lock().unwrap() = value.trim().to_string();
}

pub fn memory_max() -> String {
    MEMORY_MAX.lock().unwrap().clone()
}

/// Valeur de limite au format de systemd (`MemoryMax`) : un nombre suivi de K, M, G ou T, ou un
/// pourcentage de la mémoire physique (au plus 100 %). Même règle que `validMemoryMax` de
/// l'interface (src/lib/settings.ts).
pub fn memory_max_valid(value: &str) -> bool {
    let number = |s: &str| {
        let (int, frac) = s.split_once('.').unwrap_or((s, "0"));
        !int.is_empty()
            && !frac.is_empty()
            && int.bytes().all(|b| b.is_ascii_digit())
            && frac.bytes().all(|b| b.is_ascii_digit())
    };
    if let Some(n) = value.strip_suffix('%') {
        return number(n) && n.parse::<f64>().is_ok_and(|p| p <= 100.0);
    }
    value.strip_suffix(['K', 'M', 'G', 'T']).is_some_and(number)
}

/// Arguments de `systemd-run` pour un scope limité à `max` de mémoire (vide = sans limite),
/// sans swap, nommé `unit` avec sa description s'il est donné. La sonde et le lancement réel
/// utilisent les mêmes propriétés : un système qui accepte l'une doit accepter l'autre.
fn scope_args(max: &str, unit: Option<(&str, &str)>) -> Vec<String> {
    let mut args: Vec<String> = vec!["--user".into(), "--scope".into(), "--quiet".into()];
    if let Some((unit, description)) = unit {
        // `--collect` : un scope en échec (OOM…) ne reste pas dans la liste des unités.
        args.extend(["--collect".into(), format!("--unit={unit}")]);
        if !description.is_empty() {
            args.push(format!("--description={description}"));
        }
    }
    if !max.is_empty() {
        args.extend([
            "-p".into(),
            format!("MemoryMax={max}"),
            "-p".into(),
            "MemorySwapMax=0".into(),
        ]);
    }
    args.push("--".into());
    args
}

/// Résultats de sonde par valeur de limite (une sonde par valeur, mémorisée). Linux seulement.
#[cfg(target_os = "linux")]
static PROBES: std::sync::Mutex<Vec<(String, bool)>> = std::sync::Mutex::new(Vec::new());

/// Programme qui crée les scopes (limite mémoire, supervision des gates).
pub(crate) const SYSTEMD_RUN: &str = "systemd-run";

/// `<runner> --user --scope` (systemd-run, un programme absent en test) accepte-t-il une limite
/// `max` (vide = scope sans limite) sur ce système ? (Linux seulement ; résultat mémorisé par programme et par valeur.)
/// Refusé en cgroup v1, sans délégation mémoire ou sans session.
pub(crate) fn scope_available(runner: &str, max: &str) -> bool {
    #[cfg(target_os = "linux")]
    {
        let key = format!("{runner} {max}");
        let mut probes = PROBES.lock().unwrap();
        if let Some((_, ok)) = probes.iter().find(|(v, _)| *v == key) {
            return *ok;
        }
        let ok = Command::new(runner)
            .args(scope_args(max, None))
            .arg("true")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        probes.push((key, ok));
        ok
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (runner, max);
        false
    }
}

/// Copie de `cmd` enveloppée par `runner` avec les arguments `scope` (programme, arguments,
/// dossier, variables).
fn wrap_with(runner: &str, cmd: &Command, scope: Vec<String>) -> Command {
    let mut wrapped = Command::new(runner);
    wrapped.args(scope);
    wrapped.arg(cmd.get_program()).args(cmd.get_args());
    if let Some(dir) = cmd.get_current_dir() {
        wrapped.current_dir(dir);
    }
    for (k, v) in cmd.get_envs() {
        match v {
            Some(v) => wrapped.env(k, v),
            None => wrapped.env_remove(k),
        };
    }
    wrapped
}

/// Lance `cmd` avec la limite mémoire `max` (vide = aucune). Si la valeur est invalide, si le
/// scope est indisponible ou si l'enveloppe ne démarre pas, la commande est lancée sans limite :
/// la limite ne fait jamais échouer un lancement. Rend l'enfant et, en cas de repli,
/// l'avertissement à consigner.
///
/// `std::process::Command` ne permet pas de relire ses entrées/sorties : `stdio` les pose à
/// nouveau sur l'enveloppe `systemd-run` (le même réglage que celui déjà posé sur `cmd`), pour
/// que l'enfant garde ses tubes. Dossier, variables et groupe de processus sont recopiés ici.
pub fn spawn_limited(
    cmd: &mut Command,
    max: &str,
    stdio: impl Fn(&mut Command),
) -> std::io::Result<(std::process::Child, Option<String>)> {
    spawn_with(SYSTEMD_RUN, cmd, max, stdio)
}

/// [`spawn_limited`] avec le programme `runner` à la place de systemd-run (test du repli).
fn spawn_with(
    runner: &str,
    cmd: &mut Command,
    max: &str,
    stdio: impl Fn(&mut Command),
) -> std::io::Result<(std::process::Child, Option<String>)> {
    let max = max.trim();
    if max.is_empty() {
        return cmd.spawn().map(|child| (child, None));
    }
    let warning = if !memory_max_valid(max) {
        format!("limite mémoire « {max} » ignorée : valeur invalide (8G, 512M, 50%…), lancement sans limite")
    } else if !scope_available(runner, max) {
        format!(
            "limite mémoire « {max} » ignorée : {runner} --user --scope indisponible sur ce \
             système, lancement sans limite"
        )
    } else {
        let mut wrapped = wrap_with(runner, cmd, scope_args(max, None));
        stdio(&mut wrapped);
        new_group(&mut wrapped);
        match wrapped.spawn() {
            Ok(child) => return Ok((child, None)),
            Err(e) => {
                format!("limite mémoire « {max} » ignorée : {runner} n'a pas démarré ({e}), lancement sans limite")
            }
        }
    };
    cmd.spawn().map(|child| (child, Some(warning)))
}

// ---------------------------------------------------------------------------
// Supervision des gates : un scope systemd nommé par exécution, et tout son arbre arrêté
// ---------------------------------------------------------------------------

/// Début du nom des scopes des gates :
/// `ideuh-gate-<pid d'IDEuh>-<démarrage d'IDEuh>-<identifiant>.scope` (voir [`gate_unit`]).
pub const GATE_UNIT_PREFIX: &str = "ideuh-gate-";

/// Variable posée sur chaque gate, avec un identifiant propre à l'exécution : ses descendants
/// en héritent, ce qui les désigne même sortis du groupe, de la session et orphelins.
pub const GATE_MARKER_VAR: &str = "IDEUH_GATE_RUN";

/// Délai entre SIGTERM et SIGKILL quand une gate n'en précise pas.
pub const DEFAULT_KILL_GRACE: std::time::Duration = std::time::Duration::from_secs(10);

/// Processus encore vivant après SIGKILL (état D, typiquement).
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(windows, allow(dead_code))]
pub struct Survivor {
    pub pid: u32,
    pub command: String,
}

/// Résultat de l'arrêt d'un arbre.
#[derive(Debug)]
pub struct Cleanup {
    /// Processus connus encore vivants.
    pub survivors: Vec<Survivor>,
    /// La fin de tout l'arbre est prouvée : sous Linux, le cgroup du scope a été résolu et lu vide
    /// (ou systemd dit que le scope n'existe plus) ; sous Windows, le Job Object est vide. Jamais
    /// sans scope systemd sous Linux (un processus détaché, `setsid`, environnement vidé, double
    /// fork, n'est relié à la gate par rien), ni sur les autres systèmes.
    pub confirmed: bool,
}

/// L'arrêt d'une gate est-il vérifiable (liste des processus restants) sur ce système ?
pub const TREE_VERIFIED: bool = cfg!(any(target_os = "linux", windows));

/// Nom (sans `.scope`) du scope d'une exécution de gate lancée par cette instance. Le démarrage
/// d'IDEuh (0 s'il est illisible) y figure à côté de son PID : un PID réutilisé par un processus
/// sans rapport ne fait pas passer le scope pour celui d'une instance vivante.
#[cfg_attr(windows, allow(dead_code))]
pub fn gate_unit(id: &str) -> String {
    let pid = std::process::id();
    format!("{GATE_UNIT_PREFIX}{pid}-{}-{id}", process_start(pid).unwrap_or(0))
}

/// Démarrage d'un processus (champ 22 de `/proc/<pid>/stat`, en tops d'horloge depuis le
/// démarrage du système) ; `None` sans `/proc` ou processus absent.
#[cfg_attr(windows, allow(dead_code))]
fn process_start(pid: u32) -> Option<u64> {
    #[cfg(unix)]
    {
        tree::start_time(pid)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        None
    }
}

/// Instance d'IDEuh propriétaire d'un scope de gate : son PID et son démarrage (absent dans le
/// nom d'un scope d'une version antérieure, `ideuh-gate-<pid>-<identifiant>.scope`).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn scope_owner(unit: &str) -> Option<(u32, Option<u64>)> {
    let rest = unit.strip_prefix(GATE_UNIT_PREFIX)?.strip_suffix(".scope")?;
    let parts: Vec<&str> = rest.split('-').collect();
    match parts[..] {
        [pid, _] => Some((pid.parse().ok()?, None)),
        [pid, start, _] => Some((pid.parse().ok()?, Some(start.parse().ok()?))),
        _ => None,
    }
}

/// Le propriétaire d'un scope est-il encore en vie ? Son PID existe et, quand le nom donne son
/// démarrage, c'est bien le même processus (sinon le PID a été réutilisé). Démarrage inconnu
/// (ancien nom, ou 0 : illisible au lancement) : l'existence du PID suffit, par prudence.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn owner_alive(pid: u32, start: Option<u64>) -> bool {
    match start {
        Some(start) if start != 0 => process_start(pid) == Some(start),
        _ => Path::new(&format!("/proc/{pid}")).exists(),
    }
}

/// Lancement d'une gate par [`spawn_supervised`].
#[cfg_attr(windows, allow(dead_code))]
pub struct SupervisedChild {
    pub child: std::process::Child,
    /// Nom complet du scope ; absent en repli.
    pub scope: Option<String>,
    /// Pourquoi la gate tourne sans scope alors que le système en propose (à noter dans son journal).
    pub note: Option<String>,
}

/// Lance une gate dans le scope `unit` décrit par `description` (ressources tenues, retrouvées
/// au redémarrage : voir resources.rs), avec la limite mémoire `max` si le système l'accepte
/// (sinon scope sans limite). Sans scope possible, lancement direct : le groupe de processus et
/// le relevé de `/proc` prennent le relais. `cmd` a déjà son groupe ([`new_group`]) ; `stdio` :
/// voir [`spawn_limited`].
#[cfg_attr(windows, allow(dead_code))]
pub fn spawn_supervised(
    runner: &str,
    cmd: &mut Command,
    max: &str,
    unit: &str,
    description: &str,
    stdio: impl Fn(&mut Command),
) -> std::io::Result<SupervisedChild> {
    let max = max.trim();
    // Une gate qui redirige le bus de session ne pourrait pas joindre systemd.
    let own_bus = cmd
        .get_envs()
        .any(|(k, _)| k == "XDG_RUNTIME_DIR" || k == "DBUS_SESSION_BUS_ADDRESS");
    let limit = if own_bus {
        None
    } else if memory_max_valid(max) && scope_available(runner, max) {
        Some(max)
    } else {
        scope_available(runner, "").then_some("")
    };
    if let Some(limit) = limit {
        let mut wrapped = wrap_with(runner, cmd, scope_args(limit, Some((unit, description))));
        stdio(&mut wrapped);
        new_group(&mut wrapped);
        if let Ok(child) = wrapped.spawn() {
            return Ok(SupervisedChild {
                child,
                scope: Some(format!("{unit}.scope")),
                note: None,
            });
        }
    }
    // Bus propre : pas de scope pour cette gate, son nettoyage sera partiel.
    let note = own_bus.then(|| {
        "gate lancée sans scope systemd : elle pose XDG_RUNTIME_DIR ou DBUS_SESSION_BUS_ADDRESS, \
         systemd ne serait pas joignable ; nettoyage partiel (un processus détaché peut lui survivre)"
            .to_string()
    });
    cmd.spawn().map(|child| SupervisedChild {
        child,
        scope: None,
        note,
    })
}

/// Le processus est-il terminé ? Sous Unix, sans le récolter : tant qu'il ne l'est pas, son
/// numéro (donc son groupe et sa session) ne peut pas être réutilisé pendant le nettoyage.
pub fn has_exited(child: &mut std::process::Child) -> std::io::Result<bool> {
    #[cfg(unix)]
    {
        // SAFETY: `info` est initialisée à zéro et remplie par waitid ; WNOWAIT laisse
        // l'enfant à récolter par `Child::wait`.
        unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            let flags = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
            if libc::waitid(libc::P_PID, child.id() as libc::id_t, &mut info, flags) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(info.si_pid() != 0)
        }
    }
    #[cfg(windows)]
    {
        child.try_wait().map(|s| s.is_some())
    }
}

/// Arbre d'un processus lancé par [`spawn_tree`] : son PID sous Unix (groupe `setsid`), son Job
/// Object sous Windows. Aucun des deux n'est un numéro qui pourrait désigner un autre processus
/// après la fin du premier : un PID réutilisé ne peut donc pas être tué à sa place.
#[cfg(unix)]
pub type Tree = u32;
#[cfg(windows)]
pub type Tree = job::Job;

/// Lance `cmd` avec son arbre ([`Tree`]). `cmd` a déjà son groupe ([`new_group`]).
#[cfg(unix)]
pub fn spawn_tree(cmd: &mut Command) -> std::io::Result<(std::process::Child, Tree)> {
    let child = cmd.spawn()?;
    let pid = child.id();
    Ok((child, pid))
}

/// Lance `cmd` dans un Job Object (voir [`job::Job::spawn`]).
#[cfg(windows)]
pub fn spawn_tree(cmd: &mut Command) -> std::io::Result<(std::process::Child, Tree)> {
    job::Job::spawn(cmd)
}

/// Tue tout l'arbre : groupe (SIGKILL) sous Unix, job (TerminateJobObject) sous Windows.
#[cfg(unix)]
pub fn stop_tree(tree: &Tree) {
    kill(*tree);
}

/// Tue tout l'arbre : groupe (SIGKILL) sous Unix, job (TerminateJobObject) sous Windows.
#[cfg(windows)]
pub fn stop_tree(tree: &Tree) {
    tree.terminate();
}

#[cfg(unix)]
pub use tree::ProcessTree;

/// Arbre des processus d'une gate : le cgroup de son scope et, avec ou sans scope, ce que
/// `/proc` rattache à elle (descendants, même session, même marqueur d'environnement). Rien
/// d'autre n'est jamais signalé.
#[cfg(unix)]
mod tree {
    // Hors Linux, la liste des processus (`/proc`) n'est pas lue : une partie du module reste sans emploi.
    #![cfg_attr(not(target_os = "linux"), allow(dead_code))]
    use std::collections::{BTreeSet, HashMap, HashSet};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use super::{Cleanup, Survivor};

    const CGROUP_ROOT: &str = "/sys/fs/cgroup";
    /// Attente de la disparition des processus après SIGKILL.
    const KILL_WAIT: Duration = Duration::from_secs(5);
    const POLL: Duration = Duration::from_millis(50);

    struct Stat {
        pid: u32,
        state: char,
        ppid: u32,
        session: u32,
        start: u64,
    }

    fn stat(pid: u32) -> Option<Stat> {
        let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // Le nom du programme, entre parenthèses, peut contenir espaces et parenthèses.
        let fields: Vec<&str> = text.get(text.rfind(')')? + 1..)?.split_whitespace().collect();
        Some(Stat {
            pid,
            state: fields.first()?.chars().next()?,
            ppid: fields.get(1)?.parse().ok()?,
            session: fields.get(3)?.parse().ok()?,
            start: fields.get(19)?.parse().ok()?,
        })
    }

    /// Démarrage d'un processus (voir [`super::process_start`]).
    pub(super) fn start_time(pid: u32) -> Option<u64> {
        stat(pid).map(|s| s.start)
    }

    fn table() -> Vec<Stat> {
        let Ok(dir) = std::fs::read_dir("/proc") else {
            return vec![];
        };
        dir.flatten()
            .filter_map(|e| stat(e.file_name().to_str()?.parse().ok()?))
            .collect()
    }

    fn has_env(pid: u32, entry: &str) -> bool {
        std::fs::read(format!("/proc/{pid}/environ"))
            .is_ok_and(|env| env.split(|b| *b == 0).any(|e| e == entry.as_bytes()))
    }

    fn command_line(pid: u32) -> String {
        let raw = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        let line = String::from_utf8_lossy(&raw).replace('\0', " ").trim().to_string();
        if line.is_empty() {
            super::proc_name(pid).unwrap_or_else(|| "?".into())
        } else {
            line.chars().take(200).collect()
        }
    }

    /// PID d'un cgroup et de ses sous-groupes ; vide s'il n'existe plus.
    fn cgroup_procs(dir: &Path, out: &mut BTreeSet<u32>) {
        if let Ok(procs) = std::fs::read_to_string(dir.join("cgroup.procs")) {
            out.extend(procs.lines().filter_map(|l| l.trim().parse::<u32>().ok()));
        }
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                cgroup_procs(&e.path(), out);
            }
        }
    }

    /// Ce que systemd dit d'un scope.
    #[derive(Debug, PartialEq)]
    pub(super) enum ScopeState {
        Cgroup(PathBuf),
        /// Plus de scope (systemd ne retire qu'un scope vide).
        Gone,
        /// `systemctl` en échec ou réponse inexploitable : rien n'est prouvé.
        Unknown,
    }

    /// Lit la sortie de `systemctl show -p LoadState -p ActiveState -p ControlGroup <unit>`.
    pub(super) fn scope_state(unit: &str, show: Option<&str>) -> ScopeState {
        let Some(show) = show else {
            return ScopeState::Unknown;
        };
        let get = |key: &str| {
            show.lines()
                .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
                .map(str::trim)
        };
        match get("ControlGroup") {
            Some(p) if p.ends_with(&format!("/{unit}")) => {
                ScopeState::Cgroup(PathBuf::from(format!("{CGROUP_ROOT}{p}")))
            }
            Some("") | None
                if get("LoadState") == Some("not-found")
                    || matches!(get("ActiveState"), Some("inactive" | "failed")) =>
            {
                ScopeState::Gone
            }
            _ => ScopeState::Unknown,
        }
    }

    /// Le cgroup est-il vide à coup sûr, sous-groupes compris ? Lu sans erreur et sans PID, ou
    /// disparu (le noyau ne retire qu'un cgroup vide). Toute autre erreur de lecture : non.
    fn cgroup_empty(dir: &Path) -> bool {
        // Disparu, dans une hiérarchie unifiée bien montée là où on la cherche.
        let removed = || !dir.exists() && Path::new(CGROUP_ROOT).join("cgroup.controllers").exists();
        let Ok(procs) = std::fs::read_to_string(dir.join("cgroup.procs")) else {
            return removed();
        };
        let Ok(entries) = std::fs::read_dir(dir) else {
            return removed();
        };
        procs.trim().is_empty()
            && entries
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .all(|e| cgroup_empty(&e.path()))
    }

    pub struct ProcessTree {
        /// Chef de session de la gate ; 0 pour un scope orphelin (cgroup seul).
        pid: u32,
        /// Démarrage du chef : un descendant ne peut pas être plus ancien.
        since: u64,
        /// `VARIABLE=valeur` héritée par les descendants.
        marker: Option<String>,
        unit: Option<String>,
        cgroup: Option<PathBuf>,
        /// Processus déjà reconnus (PID et démarrage) : gardés même une fois orphelins.
        known: HashMap<u32, u64>,
        /// Le chef est récolté : son numéro peut désigner un autre processus.
        reaped: bool,
        /// Programme interrogé sur les scopes (systemctl ; un programme en échec en test).
        systemctl: &'static str,
        /// Prochaine interrogation de systemd permise et écart courant : un scope dont l'état
        /// reste inconnu (garde d'une ressource) n'est pas redemandé à chaque tour.
        next_query: Option<Instant>,
        query_gap: Duration,
    }

    /// Écart entre deux interrogations de systemd sur un scope à l'état inconnu, doublé à chaque
    /// arrêt non prouvé jusqu'au maximum.
    const QUERY_GAP_FIRST: Duration = Duration::from_millis(500);
    const QUERY_GAP_MAX: Duration = Duration::from_secs(10);

    impl ProcessTree {
        pub fn new(pid: u32, unit: Option<String>, marker: String) -> Self {
            Self {
                pid,
                since: stat(pid).map_or(0, |s| s.start),
                marker: Some(marker),
                unit,
                cgroup: None,
                known: HashMap::new(),
                reaped: false,
                systemctl: "systemctl",
                next_query: None,
                query_gap: Duration::ZERO,
            }
        }

        #[cfg(all(test, target_os = "linux"))]
        pub fn with_systemctl(mut self, program: &'static str) -> Self {
            self.systemctl = program;
            self
        }

        /// Le chef a été récolté (ou va l'être par un autre fil) : plus rien n'est reconnu par son
        /// seul numéro (PID, session, parent), qui peut être réutilisé par un processus étranger.
        pub fn leader_reaped(&mut self) {
            self.reaped = true;
        }

        /// Scope laissé par une instance disparue.
        #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
        pub(super) fn of_scope(unit: String, systemctl: &'static str) -> Self {
            Self {
                pid: 0,
                since: 0,
                marker: None,
                unit: Some(unit),
                cgroup: None,
                known: HashMap::new(),
                reaped: false,
                systemctl,
                next_query: None,
                query_gap: Duration::ZERO,
            }
        }

        /// Retient le cgroup du scope dès que le chef y est (systemd-run l'y place avant
        /// d'exécuter la commande).
        pub fn note_cgroup(&mut self) {
            if self.cgroup.is_some() || self.pid == 0 || self.reaped {
                return;
            }
            let Some(unit) = &self.unit else { return };
            let Ok(text) = std::fs::read_to_string(format!("/proc/{}/cgroup", self.pid)) else {
                return;
            };
            self.cgroup = text
                .lines()
                .find_map(|l| l.strip_prefix("0::"))
                // Chef terminé dont le scope est déjà retiré.
                .map(|p| p.strip_suffix(" (deleted)").unwrap_or(p))
                .filter(|p| p.ends_with(&format!("/{unit}")))
                .map(|p| PathBuf::from(format!("{CGROUP_ROOT}{p}")));
        }

        /// État du scope selon systemd ; inconnu sans le demander avant l'heure permise (voir
        /// [`Self::stop`]).
        fn query_scope(&self) -> ScopeState {
            let Some(unit) = &self.unit else {
                return ScopeState::Unknown;
            };
            if self.next_query.is_some_and(|at| Instant::now() < at) {
                return ScopeState::Unknown;
            }
            let show = super::systemctl_with(
                self.systemctl,
                &[
                    "show",
                    "-p",
                    "LoadState",
                    "-p",
                    "ActiveState",
                    "-p",
                    "ControlGroup",
                    unit,
                ],
            );
            scope_state(unit, show.as_deref())
        }

        /// Cgroup demandé à systemd quand `/proc` ne l'a pas donné (gate très courte, scope
        /// orphelin).
        fn ask_cgroup(&mut self) {
            self.note_cgroup();
            if self.cgroup.is_none()
                && let ScopeState::Cgroup(path) = self.query_scope()
            {
                self.cgroup = Some(path);
            }
        }

        /// Processus vivants de l'arbre (les zombies sont déjà morts).
        pub fn members(&mut self) -> Vec<u32> {
            let mut found = BTreeSet::new();
            if let Some(cgroup) = &self.cgroup {
                cgroup_procs(cgroup, &mut found);
            }
            if self.pid != 0 {
                let table = table();
                let recent = || table.iter().filter(|p| p.start >= self.since);
                let mut tree: HashSet<u32> = recent()
                    .filter(|p| {
                        (!self.reaped && (p.pid == self.pid || p.session == self.pid))
                            || self.known.get(&p.pid) == Some(&p.start)
                            || self.marker.as_deref().is_some_and(|m| has_env(p.pid, m))
                    })
                    .map(|p| p.pid)
                    .collect();
                // Enfants des processus reconnus, de proche en proche.
                loop {
                    let more: Vec<u32> = recent()
                        .filter(|p| {
                            !tree.contains(&p.pid) && ((!self.reaped && p.ppid == self.pid) || tree.contains(&p.ppid))
                        })
                        .map(|p| p.pid)
                        .collect();
                    if more.is_empty() {
                        break;
                    }
                    tree.extend(more);
                }
                for p in table.iter().filter(|p| tree.contains(&p.pid)) {
                    self.known.insert(p.pid, p.start);
                    if !matches!(p.state, 'Z' | 'X') {
                        found.insert(p.pid);
                    }
                }
            }
            let own = std::process::id();
            found.into_iter().filter(|&p| p > 1 && p != own).collect()
        }

        fn signal(pids: &[u32], signal: libc::c_int) {
            for &pid in pids {
                // SAFETY: simple appel système sur un processus de l'arbre de la gate.
                unsafe {
                    libc::kill(pid as i32, signal);
                }
            }
        }

        /// Arrête tout l'arbre : SIGTERM, au plus `grace` d'attente, SIGKILL, puis vérification.
        /// Rend les processus encore vivants et dit si la fin de l'arbre est prouvée.
        pub fn stop(&mut self, grace: Duration) -> Cleanup {
            #[cfg(not(target_os = "linux"))]
            if self.pid != 0 {
                self.stop_group(grace);
                return Cleanup {
                    survivors: Vec::new(),
                    confirmed: false,
                };
            }
            self.ask_cgroup();
            let mut alive = self.kill_members(grace);
            let mut gone = false;
            // Cgroup toujours inconnu : redemandé maintenant que les processus connus sont morts
            // (plus personne ne peut créer le scope).
            if alive.is_empty() && self.cgroup.is_none() {
                match self.query_scope() {
                    ScopeState::Gone => gone = true,
                    ScopeState::Cgroup(path) => {
                        self.cgroup = Some(path);
                        alive = self.kill_members(Duration::ZERO);
                    }
                    ScopeState::Unknown => {}
                }
            }
            let confirmed =
                alive.is_empty() && self.unit.is_some() && (gone || self.cgroup.as_deref().is_some_and(cgroup_empty));
            // Scope toujours inconnu : les arrêts suivants (surveillance d'une ressource gardée,
            // toutes les 500 ms) ne relancent systemctl qu'à intervalle croissant, jusqu'à 10 s.
            if !confirmed && !gone && self.cgroup.is_none() && self.unit.is_some() {
                let now = Instant::now();
                if self.next_query.is_none_or(|at| now >= at) {
                    self.query_gap = (self.query_gap * 2).clamp(QUERY_GAP_FIRST, QUERY_GAP_MAX);
                    self.next_query = Some(now + self.query_gap);
                }
            }
            Cleanup {
                survivors: alive
                    .into_iter()
                    .map(|pid| Survivor {
                        pid,
                        command: command_line(pid),
                    })
                    .collect(),
                confirmed,
            }
        }

        /// SIGTERM, grâce, SIGKILL ; rend les processus connus encore vivants.
        fn kill_members(&mut self, grace: Duration) -> Vec<u32> {
            let mut alive = self.members();
            if !alive.is_empty() {
                Self::signal(&alive, libc::SIGTERM);
                // Un processus stoppé ne traite SIGTERM qu'une fois relancé.
                Self::signal(&alive, libc::SIGCONT);
                let deadline = Instant::now() + grace;
                while !alive.is_empty() && Instant::now() < deadline {
                    std::thread::sleep(POLL);
                    alive = self.members();
                }
            }
            let deadline = Instant::now() + KILL_WAIT;
            while !alive.is_empty() && Instant::now() < deadline {
                if let Some(cgroup) = &self.cgroup {
                    // Tout le cgroup d'un coup (noyau 5.14+), forks en cours compris.
                    let _ = std::fs::write(cgroup.join("cgroup.kill"), "1");
                }
                Self::signal(&alive, libc::SIGKILL);
                std::thread::sleep(POLL);
                alive = self.members();
            }
            alive
        }

        /// Arrêt sans `/proc` (macOS, autres Unix) : le groupe est la seule prise. SIGTERM au
        /// groupe, puis attente d'au plus `grace` tant qu'il existe, puis SIGKILL. Aucune
        /// liste de survivants : la fin n'est donc pas vérifiée (voir [`super::TREE_VERIFIED`]).
        /// Le chef n'est pas encore récolté (son PID est réservé) ; un groupe déjà vide est
        /// sans effet.
        #[cfg(not(target_os = "linux"))]
        fn stop_group(&self, grace: Duration) {
            super::terminate(self.pid);
            let deadline = Instant::now() + grace;
            // SAFETY: signal 0 : simple test d'existence du groupe.
            while unsafe { libc::kill(-(self.pid as i32), 0) } == 0 && Instant::now() < deadline {
                std::thread::sleep(POLL);
            }
            super::kill(self.pid);
        }
    }
}

/// Sous Windows, l'arbre d'une gate est son Job Object : tout ce qui y est assigné (descendants
/// détachés compris) est arrêté d'un coup, et le job vide confirme la fin.
#[cfg(windows)]
pub struct ProcessTree {
    job: job::Job,
}

#[cfg(windows)]
impl ProcessTree {
    pub fn new(job: job::Job) -> Self {
        Self { job }
    }

    pub fn note_cgroup(&mut self) {}

    pub fn leader_reaped(&mut self) {}

    /// Tue le job, puis attend qu'il soit vide (TerminateJobObject est asynchrone). Pas de
    /// demande douce : un programme console sans fenêtre n'a pas d'arrêt poli, la grâce ne
    /// s'applique donc pas. Rend ce qui reste dans le job au-delà de 5 secondes ; job vide : fin
    /// confirmée.
    pub fn stop(&mut self, _grace: std::time::Duration) -> Cleanup {
        let survivors = self.kill_job();
        Cleanup {
            confirmed: survivors.is_empty(),
            survivors,
        }
    }

    fn kill_job(&mut self) -> Vec<Survivor> {
        self.job.terminate();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let state = self.job.members();
            let done = match &state {
                Ok((assigned, _)) => *assigned == 0,
                Err(_) => false,
            };
            if done {
                return Vec::new();
            }
            if std::time::Instant::now() >= deadline {
                return match state {
                    Ok((_, pids)) if !pids.is_empty() => pids
                        .into_iter()
                        .map(|pid| Survivor {
                            pid,
                            command: proc_name(pid).unwrap_or_default(),
                        })
                        .collect(),
                    // Des processus sans numéro lisible restent : on ne déclare pas l'arbre vide.
                    Ok((assigned, _)) => vec![Survivor {
                        pid: 0,
                        command: format!("{assigned} processus sans numéro lisible"),
                    }],
                    Err(e) => vec![Survivor {
                        pid: 0,
                        command: format!("état du job illisible ({e})"),
                    }],
                };
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}

/// Job Objects Windows (Win32). Un processus lancé par [`Job::spawn`] et tous ses descendants,
/// y compris ceux qui se détachent, restent dans le job : `TerminateJobObject` les tue tous, et
/// la fermeture du dernier handle (kill-on-close) les tue aussi si IDEuh disparaît.
#[cfg(windows)]
mod job {
    use std::io;
    use std::mem;
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command};
    use std::ptr;

    use windows_sys::Win32::Foundation::{CloseHandle, FALSE, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_BASIC_PROCESS_ID_LIST, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicProcessIdList,
        JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        CREATE_NO_WINDOW, CREATE_SUSPENDED, OpenThread, ResumeThread, THREAD_SUSPEND_RESUME,
    };

    /// Code d'erreur de `GetLastError` quand le tampon de `QueryInformationJobObject` est trop petit.
    const ERROR_MORE_DATA: i32 = 234;
    /// Nombre maximal de PID lus dans le job (le total reste compté à part).
    const MAX_LISTED: usize = 256;

    /// Job Object en kill-on-close : fermé (IDEuh compris, même planté), il tue ce qu'il contient.
    pub struct Job(HANDLE);

    // SAFETY: un handle de job n'est qu'un numéro ; les appels Win32 sur le job sont sûrs depuis
    // n'importe quel fil, et le handle n'est fermé qu'une fois (Drop).
    unsafe impl Send for Job {}
    unsafe impl Sync for Job {}

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: handle créé par CreateJobObjectW, fermé une seule fois ici.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    impl Job {
        /// Crée un job en kill-on-close.
        fn new() -> io::Result<Job> {
            // SAFETY: appels Win32 documentés ; le handle est confié à `Job`, qui le ferme même si
            // la configuration échoue.
            unsafe {
                let handle = CreateJobObjectW(ptr::null(), ptr::null());
                if handle.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let job = Job(handle);
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok = SetInformationJobObject(
                    handle,
                    JobObjectExtendedLimitInformation,
                    ptr::from_ref(&info).cast(),
                    mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if ok == FALSE {
                    return Err(io::Error::last_os_error());
                }
                Ok(job)
            }
        }

        /// Lance `cmd` dans un nouveau job. Le processus est créé suspendu, assigné au job, puis
        /// seulement repris : il ne peut rien lancer avant d'être dans le job. Un échec (assignation
        /// ou reprise) tue le processus et rend l'erreur. `cmd` a déjà son groupe ou ses drapeaux
        /// de création : ceux-ci sont remplacés, seuls CREATE_NO_WINDOW et CREATE_SUSPENDED sont posés.
        pub fn spawn(cmd: &mut Command) -> io::Result<(Child, Job)> {
            let job = Job::new()?;
            cmd.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
            let mut child = cmd.spawn()?;
            let started = job.assign(&child).and_then(|()| resume(child.id()));
            if let Err(e) = started {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
            Ok((child, job))
        }

        fn assign(&self, child: &Child) -> io::Result<()> {
            // SAFETY: handle du job possédé par self, processus tenu vivant par `child`.
            let ok = unsafe { AssignProcessToJobObject(self.0, child.as_raw_handle()) };
            if ok == FALSE {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        /// Tue tous les processus du job (asynchrone : interroger [`Job::members`] ensuite).
        pub fn terminate(&self) {
            // SAFETY: handle du job possédé par self.
            unsafe {
                TerminateJobObject(self.0, 1);
            }
        }

        /// Nombre de processus assignés au job (vivants), et leurs PID (au plus [`MAX_LISTED`]).
        pub fn members(&self) -> io::Result<(u32, Vec<u32>)> {
            // Tampon aligné sur usize : en-tête (deux DWORD) puis la liste des ULONG_PTR.
            let mut buf = vec![0usize; 2 + MAX_LISTED];
            let bytes = (buf.len() * mem::size_of::<usize>()) as u32;
            // SAFETY: le tampon fait `bytes` octets, aligné sur usize, et reste vivant pendant l'appel.
            let ok = unsafe {
                QueryInformationJobObject(
                    self.0,
                    JobObjectBasicProcessIdList,
                    buf.as_mut_ptr().cast(),
                    bytes,
                    ptr::null_mut(),
                )
            };
            if ok == FALSE {
                let err = io::Error::last_os_error();
                if err.raw_os_error() != Some(ERROR_MORE_DATA) {
                    return Err(err);
                }
            }
            let base = buf.as_ptr().cast::<u8>();
            // SAFETY: l'en-tête est dans le tampon et la liste commence à son décalage ; `count`
            // est borné par MAX_LISTED, donc toutes les lectures restent dans le tampon.
            unsafe {
                let list = base.cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>();
                let assigned = (*list).NumberOfAssignedProcesses;
                let count = ((*list).NumberOfProcessIdsInList as usize).min(MAX_LISTED);
                let first = base
                    .add(mem::offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList))
                    .cast::<usize>();
                let pids = (0..count).map(|i| first.add(i).read() as u32).collect();
                Ok((assigned, pids))
            }
        }
    }

    /// Reprend le ou les threads d'un processus créé suspendu. Une erreur n'est pas ignorée :
    /// un processus resté suspendu ne ferait jamais rien.
    fn resume(pid: u32) -> io::Result<()> {
        // SAFETY: appels Win32 sur des handles fermés dans cette fonction.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if snapshot == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            let mut entry: THREADENTRY32 = mem::zeroed();
            entry.dwSize = mem::size_of::<THREADENTRY32>() as u32;
            let mut result = Ok(());
            let mut resumed = 0;
            let mut found = Thread32First(snapshot, &mut entry) != FALSE;
            while found {
                if entry.th32OwnerProcessID == pid {
                    let thread = OpenThread(THREAD_SUSPEND_RESUME, FALSE, entry.th32ThreadID);
                    if thread.is_null() {
                        result = Err(io::Error::last_os_error());
                        break;
                    }
                    let ok = ResumeThread(thread) != u32::MAX;
                    CloseHandle(thread);
                    if !ok {
                        result = Err(io::Error::last_os_error());
                        break;
                    }
                    resumed += 1;
                }
                found = Thread32Next(snapshot, &mut entry) != FALSE;
            }
            CloseHandle(snapshot);
            result?;
            if resumed == 0 {
                return Err(io::Error::other("thread du processus introuvable"));
            }
            Ok(())
        }
    }
}

/// Sortie de `systemctl --user …`, `None` s'il échoue.
#[cfg(all(test, target_os = "linux"))]
fn systemctl(args: &[&str]) -> Option<String> {
    systemctl_with("systemctl", args)
}

#[cfg(unix)]
fn systemctl_with(program: &str, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new(program);
    cmd.arg("--user").args(args);
    crate::process::Run::new("systemctl", std::time::Duration::from_secs(10))
        .finish(cmd)
        .ok()
        .filter(|f| f.success)
        .map(|f| f.stdout)
}

/// Scope orphelin dont l'arrêt n'est pas confirmé : ses ressources restent tenues (voir
/// resources.rs, [`crate::resources::recover_orphans`]).
pub struct UnconfirmedScope {
    pub unit: String,
    /// Description de l'unité : les ressources de sa gate.
    pub description: String,
    /// Vrai quand la fin de l'arbre est enfin prouvée (SIGKILL renvoyé à chaque appel).
    pub gone: Box<dyn FnMut() -> bool + Send>,
}

/// Bilan de [`clean_orphan_scopes`].
#[derive(Default)]
pub struct Orphans {
    /// Scopes arrêtés, fin prouvée.
    pub cleaned: Vec<String>,
    /// Scopes dont la fin n'est pas prouvée.
    pub unconfirmed: Vec<UnconfirmedScope>,
}

/// Arrête les scopes de gates laissés par une instance d'IDEuh disparue (plantage, arrêt en
/// pleine vérification). Ceux d'une instance vivante, quelle qu'elle soit, ne sont pas touchés.
/// Sans `systemctl --user` joignable, rien n'est fait.
pub fn clean_orphan_scopes() -> Orphans {
    clean_orphan_scopes_with("systemctl")
}

/// Scopes `ideuh-gate-*` que systemd connaît (tous propriétaires), `None` sans `systemctl --user`.
#[cfg(target_os = "linux")]
fn gate_scopes(systemctl: &'static str) -> Option<Vec<String>> {
    let pattern = format!("{GATE_UNIT_PREFIX}*");
    let list = systemctl_with(
        systemctl,
        &[
            "list-units",
            "--type=scope",
            "--all",
            "--plain",
            "--no-legend",
            &pattern,
        ],
    )?;
    Some(
        list.lines()
            .filter_map(|l| l.split_whitespace().next())
            .map(String::from)
            .collect(),
    )
}

pub(crate) fn clean_orphan_scopes_with(systemctl: &'static str) -> Orphans {
    #[cfg(target_os = "linux")]
    {
        let mut orphans = Orphans::default();
        for unit in gate_scopes(systemctl).unwrap_or_default() {
            let Some((owner, start)) = scope_owner(&unit) else {
                continue;
            };
            if owner_alive(owner, start) {
                continue;
            }
            stop_scope(systemctl, &unit, &mut orphans);
        }
        orphans
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = systemctl;
        Orphans::default()
    }
}

/// Arrête le scope `unit` (même arrêt que [`ProcessTree::stop`], avec preuve que le cgroup est vide
/// ou le scope disparu) et range le résultat dans `orphans` : arrêté et prouvé, ou gardé avec de
/// quoi réessayer.
#[cfg(target_os = "linux")]
fn stop_scope(systemctl: &'static str, unit: &str, orphans: &mut Orphans) {
    // Lue avant l'arrêt : systemd oublie l'unité une fois vide.
    let description = systemctl_with(systemctl, &["show", "-p", "Description", "--value", unit])
        .map(|d| d.trim().to_string())
        .unwrap_or_default();
    let mut tree = ProcessTree::of_scope(unit.to_string(), systemctl);
    let cleanup = tree.stop(DEFAULT_KILL_GRACE);
    for s in &cleanup.survivors {
        eprintln!(
            "[ideuh] scope orphelin {unit} : nettoyage non confirmé, PID {} ({})",
            s.pid, s.command
        );
    }
    if cleanup.confirmed && cleanup.survivors.is_empty() {
        orphans.cleaned.push(unit.to_string());
        return;
    }
    if cleanup.survivors.is_empty() {
        eprintln!("[ideuh] scope orphelin {unit} : nettoyage non confirmé");
    }
    orphans.unconfirmed.push(UnconfirmedScope {
        unit: unit.to_string(),
        description,
        gone: Box::new(move || {
            let c = tree.stop(std::time::Duration::ZERO);
            c.confirmed && c.survivors.is_empty()
        }),
    });
}

// ---------------------------------------------------------------------------
// Scopes de gates vivants de cette instance, et scopes sans propriétaire
// ---------------------------------------------------------------------------

/// Gate en cours dans un scope de cette instance : de quoi nommer qui occupe la file des
/// vérifications, et reconnaître les scopes qui ne sont à personne.
#[derive(Debug, Clone, PartialEq)]
pub struct LiveScope {
    /// Nom du scope sans `.scope`.
    pub unit: String,
    /// Place de la file (voir `gates::Slots`) sous laquelle la gate tourne ; 0 : aucune.
    pub slot: u64,
    /// Clé de la vérification (tâche ou nœud) qui l'a lancée ; vide : aucune. Gardée tant que le
    /// scope vit, même si sa gate est confiée à `hold_until` (arbre non prouvé arrêté).
    pub key: String,
    pub name: String,
    pub command: String,
    /// PID du chef de la gate, une fois lancée.
    pub pid: Option<u32>,
}

static LIVE_SCOPES: std::sync::Mutex<Vec<LiveScope>> = std::sync::Mutex::new(Vec::new());

/// Inscription d'un scope de gate ; retirée quand la fin de son arbre est réglée (drop).
pub struct ScopeLease(String);

/// Inscrit le scope `unit` AVANT son lancement : un scope listé par systemd est donc toujours
/// connu tant que sa gate vit.
pub fn register_scope(unit: &str, slot: u64, key: &str, name: &str, command: &str) -> ScopeLease {
    LIVE_SCOPES.lock().unwrap_or_else(|e| e.into_inner()).push(LiveScope {
        unit: unit.to_string(),
        slot,
        key: key.to_string(),
        name: name.to_string(),
        command: command.to_string(),
        pid: None,
    });
    ScopeLease(unit.to_string())
}

impl ScopeLease {
    pub fn set_pid(&self, pid: u32) {
        let mut live = LIVE_SCOPES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = live.iter_mut().find(|s| s.unit == self.0) {
            s.pid = Some(pid);
        }
    }
}

impl Drop for ScopeLease {
    fn drop(&mut self) {
        LIVE_SCOPES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|s| s.unit != self.0);
    }
}

/// Un scope de gate lancé pour l'une de ces clés de vérification vit-il encore ?
pub fn any_live_scope_for(keys: &[String]) -> bool {
    LIVE_SCOPES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|s| !s.key.is_empty() && keys.contains(&s.key))
}

/// Gates en cours dans un scope de cette instance.
pub fn live_scopes() -> Vec<LiveScope> {
    LIVE_SCOPES.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Arrête les scopes `ideuh-gate-*` de CETTE instance (même PID et même démarrage) qui ne
/// correspondent à aucune gate en cours : une vérification disparue les a laissés. Ne touche
/// jamais le scope d'une gate vivante, d'une autre instance (vivante ou non : le démarrage
/// d'IDEuh s'en charge, voir [`clean_orphan_scopes`]), ni un processus étranger.
pub fn stop_unowned_scopes() -> Orphans {
    stop_unowned_scopes_with("systemctl")
}

pub(crate) fn stop_unowned_scopes_with(systemctl: &'static str) -> Orphans {
    #[cfg(target_os = "linux")]
    {
        let own = std::process::id();
        // Démarrage illisible : aucun scope ne peut être attribué à cette instance, rien n'est arrêté.
        let Some(own_start) = process_start(own) else {
            eprintln!("[ideuh] démarrage du processus {own} illisible : scopes sans propriétaire non arrêtés");
            return Orphans::default();
        };
        let mut orphans = Orphans::default();
        for unit in gate_scopes(systemctl).unwrap_or_default() {
            if scope_owner(&unit) != Some((own, Some(own_start))) {
                continue;
            }
            // Lu après la liste de systemd : un scope inscrit avant son lancement y figure.
            let name = unit.strip_suffix(".scope").unwrap_or(&unit);
            if live_scopes().iter().any(|s| s.unit == name) {
                continue;
            }
            eprintln!("[ideuh] scope {unit} sans vérification enregistrée : arrêt");
            stop_scope(systemctl, &unit, &mut orphans);
        }
        orphans
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = systemctl;
        Orphans::default()
    }
}

/// Faux `systemctl` de test, dans `dir` : `list-units` rend le contenu de `dir/units`,
/// `show -p Description` celui de `dir/description` (en échec s'il manque), et l'état du scope
/// est actif sans cgroup connu (arrêt non prouvé) tant que `dir/gone` n'existe pas, introuvable
/// ensuite.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn fake_systemctl(dir: &Path) -> &'static str {
    use std::os::unix::fs::PermissionsExt;
    let program = dir.join("systemctl");
    std::fs::write(
        &program,
        r#"#!/bin/sh
dir=$(dirname "$0")
shift
case "$1" in
  list-units) cat "$dir/units" ;;
  show)
    if [ "$3" = Description ]; then
      cat "$dir/description" 2>/dev/null || exit 1
    elif [ -e "$dir/gone" ]; then
      printf 'LoadState=not-found\nActiveState=inactive\nControlGroup=\n'
    else
      printf 'LoadState=loaded\nActiveState=active\nControlGroup=\n'
    fi ;;
  *) exit 1 ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    Box::leak(program.display().to_string().into_boxed_str())
}

/// Le processus lancé devient chef d'un nouveau groupe de processus (`setpgid`), en gardant
/// le terminal : serveurs de langage, débogueurs. Arrêté avec ses enfants par [`stop_group`].
pub fn process_group(cmd: &mut Command) -> &mut Command {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    no_window(cmd);
    cmd
}

/// Arrête un groupe : SIGTERM, puis SIGKILL trois secondes plus tard s'il traîne. Sous
/// Windows l'arbre est tué d'emblée (pas de second envoi : le numéro pourrait être réutilisé).
pub fn stop_group(pid: u32) {
    terminate(pid);
    #[cfg(unix)]
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(3));
        kill(pid);
    });
}

/// Sous Windows, une application graphique qui lance un programme console lui ouvre une
/// fenêtre : on l'en empêche. Sans effet ailleurs.
pub fn no_window(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Demande l'arrêt d'un processus lancé par [`new_group`] et de tout son groupe (SIGTERM).
/// Sous Windows, il n'y a pas d'arrêt « poli » d'un programme console : l'arbre est tué.
pub fn terminate(pid: u32) {
    #[cfg(unix)]
    // SAFETY: simple appel système ; le processus est chef de son groupe (setsid).
    unsafe {
        libc::kill(-(pid as i32), libc::SIGTERM);
    }
    #[cfg(windows)]
    kill_tree(pid);
}

/// Tue un processus lancé par [`new_group`] et tout son groupe (SIGKILL).
///
/// Appelé après `wait()` (Run::finish, tours d'agent), le PID peut déjà être libéré. Sous
/// Unix, le kill vise le groupe : un numéro réutilisé par un processus hors groupe n'est pas
/// touché, sauf réutilisation du numéro de groupe lui-même. Sous Windows, `taskkill /T` vise
/// l'arbre du PID : réutilisé entre-temps, il désignerait un autre processus, tué avec ses
/// descendants. Le délai entre `wait()` et ce kill rend ce cas rare, sans l'exclure.
pub fn kill(pid: u32) {
    #[cfg(unix)]
    // SAFETY: simple appel système ; le processus est chef de son groupe (setsid).
    unsafe {
        libc::kill(-(pid as i32), libc::SIGKILL);
    }
    #[cfg(windows)]
    kill_tree(pid);
}

#[cfg(windows)]
fn kill_tree(pid: u32) {
    if pid == 0 {
        return;
    }
    let _ = no_window(&mut Command::new("taskkill"))
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

/// Le processus existe-t-il encore ?
pub fn alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        // SAFETY: signal 0 = simple test d'existence du processus.
        unsafe { libc::kill(pid as i32, 0) == 0 }
    }
    #[cfg(windows)]
    {
        procs::with(|s| s.process(sysinfo::Pid::from_u32(pid)).is_some())
    }
}

/// Nom du programme d'un processus (`/proc/<pid>/comm` ; sous Windows sans `.exe`).
pub fn proc_name(pid: u32) -> Option<String> {
    #[cfg(unix)]
    {
        std::fs::read_to_string(format!("/proc/{pid}/comm"))
            .ok()
            .map(|s| s.trim().to_string())
    }
    #[cfg(windows)]
    {
        procs::with(|s| {
            let name = s
                .process(sysinfo::Pid::from_u32(pid))?
                .name()
                .to_string_lossy()
                .into_owned();
            Some(strip_exe(&name).to_string())
        })
    }
}

/// Processus enfants directs.
pub fn proc_children(pid: u32) -> Vec<u32> {
    #[cfg(unix)]
    {
        std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"))
            .unwrap_or_default()
            .split_whitespace()
            .filter_map(|p| p.parse().ok())
            .collect()
    }
    #[cfg(windows)]
    {
        let parent = sysinfo::Pid::from_u32(pid);
        procs::with(|s| {
            s.processes()
                .iter()
                .filter(|(_, p)| p.parent() == Some(parent))
                .map(|(pid, _)| pid.as_u32())
                .collect()
        })
    }
}

/// Dossier de travail d'un processus.
pub fn proc_cwd(pid: u32) -> Option<PathBuf> {
    #[cfg(unix)]
    {
        std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
    }
    #[cfg(windows)]
    {
        procs::with(|s| s.process(sysinfo::Pid::from_u32(pid))?.cwd().map(Path::to_path_buf))
    }
}

/// Dossier de travail de chaque processus lisible (pid, dossier).
pub fn all_cwds() -> Vec<(u32, PathBuf)> {
    #[cfg(unix)]
    {
        let Ok(dir) = std::fs::read_dir("/proc") else {
            return vec![];
        };
        dir.flatten()
            .filter_map(|e| {
                let pid: u32 = e.file_name().to_str()?.parse().ok()?;
                Some((pid, proc_cwd(pid)?))
            })
            .collect()
    }
    #[cfg(windows)]
    {
        procs::with(|s| {
            s.processes()
                .iter()
                .filter_map(|(pid, p)| Some((pid.as_u32(), p.cwd()?.to_path_buf())))
                .collect()
        })
    }
}

/// Liste des processus de Windows, rafraîchie à chaque lecture.
#[cfg(windows)]
pub mod procs {
    use std::sync::{LazyLock, Mutex};

    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

    static SYSTEM: LazyLock<Mutex<System>> = LazyLock::new(|| Mutex::new(System::new()));

    /// Rafraîchit les processus (nom, parent, dossier de travail, processeur, mémoire) et
    /// donne accès à la liste.
    pub fn with<T>(f: impl FnOnce(&System) -> T) -> T {
        let mut s = SYSTEM.lock().unwrap_or_else(|e| e.into_inner());
        s.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing()
                .with_cpu()
                .with_memory()
                .with_cwd(UpdateKind::OnlyIfNotSet),
        );
        f(&s)
    }
}

/// `pwsh.exe` → `pwsh`.
pub fn strip_exe(name: &str) -> &str {
    name.strip_suffix(".exe")
        .or_else(|| name.strip_suffix(".EXE"))
        .unwrap_or(name)
}

/// Le fichier est-il exécutable ? Sous Windows, pas de bit d'exécution : un script `.sh` qui
/// commence par `#!` l'est, comme pour le bash de Git pour Windows (MSYS).
pub fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata().is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(windows)]
    {
        use std::io::Read;
        let mut head = [0u8; 2];
        path.extension().is_some_and(|e| e.eq_ignore_ascii_case("sh"))
            && std::fs::File::open(path).is_ok_and(|mut f| f.read_exact(&mut head).is_ok())
            && &head == b"#!"
    }
}

/// Noms possibles d'un programme dans un dossier du PATH : tel quel sous Unix, avec les
/// extensions de `PATHEXT` sous Windows (`claude.exe`, `npm.cmd`…).
pub fn program_names(command: &str) -> Vec<String> {
    #[cfg(unix)]
    {
        vec![command.to_string()]
    }
    #[cfg(windows)]
    {
        if Path::new(command).extension().is_some() {
            return vec![command.to_string()];
        }
        let exts = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        exts.split(';')
            .filter(|e| !e.is_empty())
            .map(|e| format!("{command}{}", e.to_ascii_lowercase()))
            .collect()
    }
}

/// Cherche un programme dans des dossiers (voir [`program_names`]).
pub fn find_in<I: IntoIterator<Item = PathBuf>>(dirs: I, command: &str) -> Option<PathBuf> {
    let names = program_names(command);
    dirs.into_iter()
        .flat_map(|d| names.iter().map(move |n| d.join(n)).collect::<Vec<_>>())
        .find(|p| p.is_file())
}

/// Shell POSIX pour les commandes écrites en `sh` (gates, préparation des worktrees) : `sh`
/// sous Unix ; sous Windows le bash de Git pour Windows, celui qu'utilise aussi Claude Code.
pub fn sh() -> Command {
    #[cfg(unix)]
    {
        Command::new("sh")
    }
    #[cfg(windows)]
    {
        let mut cmd = Command::new(git_bash().unwrap_or_else(|| PathBuf::from("bash")));
        no_window(&mut cmd);
        cmd
    }
}

/// Bash de Git pour Windows : `CLAUDE_CODE_GIT_BASH_PATH` (réglage de Claude Code), à côté
/// de `git.exe`, puis l'emplacement d'installation par défaut.
#[cfg(windows)]
pub fn git_bash() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("CLAUDE_CODE_GIT_BASH_PATH").map(PathBuf::from)
        && p.is_file()
    {
        return Some(p);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let from_git = find_in(std::env::split_paths(&path), "git").and_then(|git| {
        // `Git\cmd\git.exe` ou `Git\bin\git.exe` (ou `Git\mingw64\bin\git.exe`).
        git.ancestors()
            .skip(1)
            .take(3)
            .map(|d| d.join("bin").join("bash.exe"))
            .find(|b| b.is_file())
    });
    from_git.or_else(|| {
        ["ProgramFiles", "ProgramW6432", "LOCALAPPDATA"]
            .iter()
            .filter_map(std::env::var_os)
            .map(PathBuf::from)
            .flat_map(|d| [d.join("Git/bin/bash.exe"), d.join("Programs/Git/bin/bash.exe")])
            .find(|b| b.is_file())
    })
}

/// Shell des terminaux quand aucun n'est réglé : `$SHELL` (ou bash) sous Unix ; PowerShell 7
/// s'il est installé, sinon Windows PowerShell.
pub fn default_shell() -> String {
    #[cfg(unix)]
    {
        std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".into())
    }
    #[cfg(windows)]
    {
        let path = std::env::var_os("PATH").unwrap_or_default();
        find_in(std::env::split_paths(&path), "pwsh")
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| "powershell.exe".into())
    }
}

/// Arguments pour qu'un shell exécute une ligne de commande comme dans un terminal
/// interactif (`bash -ic …`) ; PowerShell et cmd ont les leurs.
pub fn shell_line_args(shell: &str, line: &str) -> Vec<String> {
    let name = Path::new(shell)
        .file_name()
        .map(|n| strip_exe(&n.to_string_lossy()).to_ascii_lowercase())
        .unwrap_or_default();
    match name.as_str() {
        "pwsh" | "powershell" => vec!["-NoLogo".into(), "-Command".into(), line.into()],
        "cmd" => vec!["/C".into(), line.into()],
        _ => vec!["-ic".into(), line.into()],
    }
}

/// Sous Windows, pas de `cp` : copie récursive (`cp -a`), ou en liens physiques (`cp -al`).
#[cfg(windows)]
pub fn copy_tree(from: &Path, to: &Path, link: bool) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(from)?;
    if meta.is_dir() {
        std::fs::create_dir_all(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            copy_tree(&e.path(), &to.join(e.file_name()), link)?;
        }
    } else {
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if !(link && std::fs::hard_link(from, to).is_ok()) {
            std::fs::copy(from, to)?;
        }
    }
    Ok(())
}

/// Chemin en texte, tel que l'interface et Claude Code l'attendent : sous Windows avec des `/`
/// (`C:/Users/moi/projet/src/a.rs`, que Windows accepte partout) ; inchangé ailleurs.
pub trait Slash {
    fn slash(&self) -> String;
}

impl Slash for std::ffi::OsStr {
    fn slash(&self) -> String {
        #[cfg(unix)]
        {
            self.to_string_lossy().into_owned()
        }
        #[cfg(windows)]
        {
            self.to_string_lossy().replace('\\', "/")
        }
    }
}

impl Slash for Path {
    fn slash(&self) -> String {
        self.as_os_str().slash()
    }
}

/// `canonicalize` sans le préfixe `\?\` que Windows ajoute (chemins « verbatim », que ni
/// Git, ni Claude, ni l'interface ne comprennent) ; identique à la bibliothèque standard ailleurs.
pub trait Canonicalize {
    fn canonical(&self) -> std::io::Result<PathBuf>;
}

impl Canonicalize for Path {
    fn canonical(&self) -> std::io::Result<PathBuf> {
        #[cfg(unix)]
        {
            self.canonicalize()
        }
        #[cfg(windows)]
        {
            dunce::canonicalize(self)
        }
    }
}

/// Dossier des fichiers éphémères d'exécution (sockets, annonces des instances).
pub fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_scope_has_the_limit_and_no_swap() {
        // La sonde et le lancement utilisent les mêmes propriétés (voir scope_args).
        let args = scope_args("8G", None);
        assert!(args.contains(&"MemoryMax=8G".to_string()), "{args:?}");
        assert!(args.contains(&"MemorySwapMax=0".to_string()), "{args:?}");
        assert_eq!(args.last().map(String::as_str), Some("--"));
        // Scope d'une gate sans limite : nommé, sans propriété de mémoire.
        let args = scope_args("", Some(("ideuh-gate-12-abc", "gate x")));
        assert!(args.contains(&"--unit=ideuh-gate-12-abc".to_string()), "{args:?}");
        assert!(args.contains(&"--description=gate x".to_string()), "{args:?}");
        assert!(!args.iter().any(|a| a.starts_with("Memory")), "{args:?}");
        assert_eq!(args.last().map(String::as_str), Some("--"));
    }

    #[test]
    fn gate_scope_names_carry_their_owner() {
        let unit = format!("{}.scope", gate_unit("abc"));
        let own = std::process::id();
        assert_eq!(scope_owner(&unit), Some((own, Some(process_start(own).unwrap_or(0)))));
        assert_eq!(scope_owner("ideuh-gate-42-7-0af3.scope"), Some((42, Some(7))));
        // Nom d'une version antérieure, sans démarrage.
        assert_eq!(scope_owner("ideuh-gate-42-0af3.scope"), Some((42, None)));
        for other in [
            "ideuh-gate-x-1.scope",
            "ideuh-gate-42-x-1.scope",
            "ideuh-gate-1-2-3-4.scope",
            "run-r12.scope",
            "ideuh-gate-42-1.service",
        ] {
            assert_eq!(scope_owner(other), None, "{other}");
        }
    }

    /// Seule une réponse de systemd prouve qu'un scope a disparu.
    #[cfg(target_os = "linux")]
    #[test]
    fn only_systemd_proves_a_scope_gone() {
        use super::tree::{ScopeState, scope_state};
        let unit = "ideuh-gate-1-a.scope";
        let state = |show| scope_state(unit, show);
        assert_eq!(state(None), ScopeState::Unknown);
        assert_eq!(state(Some("")), ScopeState::Unknown);
        assert_eq!(
            state(Some("ControlGroup=\nLoadState=not-found\nActiveState=inactive\n")),
            ScopeState::Gone
        );
        assert_eq!(
            state(Some("LoadState=loaded\nActiveState=active\nControlGroup=\n")),
            ScopeState::Unknown
        );
        assert_eq!(
            state(Some(
                "LoadState=loaded\nActiveState=active\nControlGroup=/u/ideuh-gate-1-a.scope\n"
            )),
            ScopeState::Cgroup("/sys/fs/cgroup/u/ideuh-gate-1-a.scope".into())
        );
    }

    /// Scope à l'état inconnu (garde d'une ressource) : systemctl n'est pas relancé à chaque
    /// arrêt, mais à intervalle croissant ; le premier arrêt l'interroge comme avant.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_unknown_scope_is_queried_less_and_less() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::Duration;
        let dir = std::env::temp_dir().join(format!("ideuh-systemctl-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let calls = dir.join("appels");
        let program = dir.join("systemctl");
        std::fs::write(
            &program,
            format!("#!/bin/sh\necho x >> '{}'\nexit 1\n", calls.display()),
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        // Un fork d'un autre test peut garder le fichier ouvert un instant (ETXTBSY).
        while Command::new(&program).status().is_err() {
            std::thread::sleep(Duration::from_millis(20));
        }
        std::fs::remove_file(&calls).ok();
        let count = || std::fs::read_to_string(&calls).map_or(0, |t| t.lines().count());
        let program: &'static str = Box::leak(program.to_string_lossy().into_owned().into_boxed_str());
        let mut tree = ProcessTree::of_scope("ideuh-gate-0-inconnu.scope".into(), program);
        assert!(!tree.stop(Duration::ZERO).confirmed);
        assert_eq!(count(), 2, "premier arrêt : cgroup puis état du scope");
        let start = std::time::Instant::now();
        while start.elapsed() < Duration::from_millis(2500) {
            assert!(!tree.stop(Duration::ZERO).confirmed);
            std::thread::sleep(Duration::from_millis(100));
        }
        // Sans espacement, une cinquantaine d'appels ; avec, quelques-uns (0,5 s, 1,5 s…).
        let n = count();
        assert!((4..=8).contains(&n), "{n} appels à systemctl");
        crate::test_util::remove_dir(dir);
    }

    /// Un scope dont le propriétaire est mort est arrêté, celui d'une instance vivante reste.
    #[cfg(target_os = "linux")]
    #[test]
    fn orphan_scopes_are_cleaned_but_not_live_ones() {
        if !scope_available(SYSTEMD_RUN, "") {
            eprintln!("ignoré : systemd-run --user --scope indisponible sur ce système");
            return;
        }
        // Un propriétaire mort : processus terminé et récolté.
        let mut gone = Command::new("true").spawn().unwrap();
        let dead = gone.id();
        gone.wait().unwrap();
        let start = |owner: u32| {
            let unit = format!("{GATE_UNIT_PREFIX}{owner}-{}", uuid::Uuid::new_v4().simple());
            let mut cmd = Command::new("sleep");
            cmd.arg("60");
            new_group(&mut cmd);
            let spawned = spawn_supervised(SYSTEMD_RUN, &mut cmd, "", &unit, "gate de test", |_| {}).unwrap();
            let (child, scope) = (spawned.child, spawned.scope.expect("scope"));
            // Attend que systemd ait enregistré le scope.
            for _ in 0..100 {
                if systemctl(&["is-active", &scope]).is_some() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            (child, scope)
        };
        let (mut orphan, orphan_scope) = start(dead);
        let (mut mine, mine_scope) = start(std::process::id());
        // La description posée au lancement est celle que relit le démarrage suivant.
        assert_eq!(
            systemctl(&["show", "-p", "Description", "--value", &mine_scope]).map(|d| d.trim().to_string()),
            Some("gate de test".to_string())
        );
        let orphans = clean_orphan_scopes();
        let cleaned = &orphans.cleaned;
        assert!(cleaned.contains(&orphan_scope), "{cleaned:?}");
        assert!(!cleaned.contains(&mine_scope), "{cleaned:?}");
        let unconfirmed: Vec<&String> = orphans.unconfirmed.iter().map(|u| &u.unit).collect();
        assert!(!unconfirmed.contains(&&orphan_scope), "{unconfirmed:?}");
        assert!(!unconfirmed.contains(&&mine_scope), "{unconfirmed:?}");
        assert!(!orphan.wait().unwrap().success());
        assert!(
            mine.try_wait().unwrap().is_none(),
            "scope d'une instance vivante arrêté"
        );
        mine.kill().unwrap();
        mine.wait().unwrap();
    }

    /// Un PID de propriétaire réutilisé par un autre processus (démarrage différent) ne protège
    /// pas le scope : il est repris comme orphelin. Le vrai propriétaire, lui, le protège.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_reused_owner_pid_does_not_protect_a_scope() {
        let own = std::process::id();
        let start = process_start(own).expect("démarrage lisible");
        assert!(owner_alive(own, Some(start)));
        assert!(!owner_alive(own, Some(start + 1)));
        // Démarrage inconnu (ancien nom, 0) : l'existence du PID suffit.
        assert!(owner_alive(own, None) && owner_alive(own, Some(0)));
        let mut gone = Command::new("true").spawn().unwrap();
        let dead = gone.id();
        gone.wait().unwrap();
        assert!(!owner_alive(dead, None));

        let dir = std::env::temp_dir().join(format!("ideuh-orphelins-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let systemctl = fake_systemctl(&dir);
        let reused = format!("{GATE_UNIT_PREFIX}{own}-{}-a.scope", start + 1);
        let mine = format!("{}.scope", gate_unit("b"));
        std::fs::write(
            dir.join("units"),
            format!("{reused} loaded active running x\n{mine} loaded active running y\n"),
        )
        .unwrap();
        std::fs::write(dir.join("gone"), "").unwrap();
        let orphans = clean_orphan_scopes_with(systemctl);
        assert_eq!(orphans.cleaned, vec![reused]);
        assert!(orphans.unconfirmed.is_empty());
        crate::test_util::remove_dir(dir);
    }

    /// Un scope de cette instance sans gate enregistrée est arrêté ; celui d'une gate vivante et
    /// celui d'une autre instance ne le sont jamais.
    #[cfg(target_os = "linux")]
    #[test]
    fn only_unowned_scopes_of_this_instance_are_stopped() {
        let dir = std::env::temp_dir().join(format!("ideuh-sansmaitre-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let systemctl = fake_systemctl(&dir);
        let unowned = format!("{}.scope", gate_unit("sansmaitre"));
        let alive_unit = gate_unit("vivante");
        let alive = format!("{alive_unit}.scope");
        // Autre instance (PID 1 : vivante) : jamais touchée, ni un nom qui n'est pas celui d'une gate.
        let foreign = format!("{GATE_UNIT_PREFIX}1-5-autre.scope");
        std::fs::write(
            dir.join("units"),
            format!("{unowned} loaded active running a\n{alive} loaded active running b\n{foreign} loaded active running c\nrun-r1.scope loaded active running d\n"),
        )
        .unwrap();
        std::fs::write(dir.join("gone"), "").unwrap();
        let lease = register_scope(&alive_unit, 0, "", "vivante", "cargo test");
        let orphans = stop_unowned_scopes_with(systemctl);
        assert_eq!(orphans.cleaned, vec![unowned]);
        assert!(orphans.unconfirmed.is_empty());
        // Une fois sa gate terminée (inscription retirée), le scope n'est plus à personne.
        drop(lease);
        let orphans = stop_unowned_scopes_with(systemctl);
        assert!(orphans.cleaned.contains(&alive), "{:?}", orphans.cleaned);
        assert!(!orphans.cleaned.contains(&foreign));
        crate::test_util::remove_dir(dir);
    }

    /// Sans `systemctl --user` joignable : rien n'est arrêté, rien n'est gardé, sans erreur.
    #[test]
    fn orphan_scopes_are_skipped_without_systemd() {
        for program in ["false", "ideuh-systemctl-absent"] {
            let orphans = clean_orphan_scopes_with(program);
            assert!(
                orphans.cleaned.is_empty() && orphans.unconfirmed.is_empty(),
                "{program}"
            );
        }
    }

    /// Une gate qui pose son propre bus est lancée sans scope, et le dit.
    #[cfg(unix)]
    #[test]
    fn a_gate_with_its_own_bus_runs_without_scope_and_says_so() {
        let mut cmd = Command::new("true");
        cmd.env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nulle-part");
        new_group(&mut cmd);
        let mut spawned = spawn_supervised(SYSTEMD_RUN, &mut cmd, "", "ideuh-gate-0-bus", "", |_| {}).unwrap();
        spawned.child.wait().unwrap();
        assert!(spawned.scope.is_none());
        assert!(spawned.note.is_some_and(|n| n.contains("sans scope systemd")));
        // Sans bus propre et sans scope possible (programme absent) : repli silencieux.
        let mut cmd = Command::new("true");
        new_group(&mut cmd);
        let mut spawned =
            spawn_supervised("ideuh-systemd-run-absent", &mut cmd, "", "ideuh-gate-0-x", "", |_| {}).unwrap();
        spawned.child.wait().unwrap();
        assert!(spawned.scope.is_none() && spawned.note.is_none());
    }

    #[test]
    fn wrapped_command_keeps_program_args_and_env() {
        let mut cmd = Command::new("echo");
        cmd.args(["x", "y"])
            .current_dir("/tmp")
            .env("ZZ_TEST", "1")
            .env_remove("ZZ_GONE");
        let wrapped = wrap_with(SYSTEMD_RUN, &cmd, scope_args("2G", None));
        assert_eq!(wrapped.get_program(), "systemd-run");
        let args: Vec<_> = wrapped.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert!(
            args.ends_with(&["--".into(), "echo".into(), "x".into(), "y".into()]),
            "{args:?}"
        );
        assert_eq!(wrapped.get_current_dir(), Some(Path::new("/tmp")));
        assert!(wrapped.get_envs().any(|(k, v)| k == "ZZ_TEST" && v.is_some()));
    }

    #[test]
    fn spawn_limited_without_value_runs_the_command() {
        let mut cmd = Command::new("true");
        let (mut child, warning) = spawn_limited(&mut cmd, "  ", |_| {}).unwrap();
        assert!(warning.is_none());
        assert!(child.wait().unwrap().success());
    }

    #[test]
    fn memory_max_follows_the_systemd_format() {
        for ok in ["8G", "512M", "1.5G", "100K", "2T", "50%", "12.5%", "100%"] {
            assert!(memory_max_valid(ok), "{ok}");
        }
        for bad in [
            "", "8", "8g", "8 G", "8GB", "G", "-1G", ".5G", "1.G", "101%", "%", "infinity", "8G ",
        ] {
            assert!(!memory_max_valid(bad), "{bad}");
        }
    }

    /// Repli quand systemd-run ne peut pas servir (simulé par un programme absent) : la commande
    /// tourne sans limite, avec l'avertissement à consigner dans le journal du nœud.
    #[test]
    fn spawn_limited_falls_back_without_limit() {
        let runner = "ideuh-systemd-run-absent";
        let mut cmd = Command::new("true");
        let (mut child, warning) = spawn_with(runner, &mut cmd, "1G", |_| {}).unwrap();
        assert!(child.wait().unwrap().success());
        let warning = warning.expect("avertissement de repli");
        assert!(
            warning.contains("ignorée") && warning.contains("sans limite"),
            "{warning}"
        );
        // Valeur invalide : repli aussi, signalé comme tel.
        let mut cmd = Command::new("true");
        let (mut child, warning) = spawn_limited(&mut cmd, "8 gigas", |_| {}).unwrap();
        assert!(child.wait().unwrap().success());
        assert!(warning.is_some_and(|w| w.contains("invalide")));
    }

    /// Lancement réel par le scope : la sortie capturée, le dossier et les variables arrivent.
    /// Ignoré (avec un message) quand `systemd-run --user` n'accepte pas de scope ici.
    #[test]
    fn spawn_limited_through_the_scope_keeps_pipes_dir_and_env() {
        use std::io::{Read, Write};
        use std::process::Stdio;
        if !scope_available(SYSTEMD_RUN, "1G") {
            eprintln!("ignoré : systemd-run --user --scope indisponible sur ce système");
            return;
        }
        let dir = std::env::temp_dir();
        let pipes = |c: &mut Command| {
            c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        };
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "read l; echo out:$l:$ZZ_SCOPE:$(pwd -P); echo err >&2"])
            .current_dir(&dir)
            .env("ZZ_SCOPE", "ok");
        pipes(&mut cmd);
        let (mut child, warning) = spawn_limited(&mut cmd, "1G", pipes).unwrap();
        assert!(warning.is_none(), "{warning:?}");
        child.stdin.take().unwrap().write_all(b"in\n").unwrap();
        let (mut out, mut err) = (String::new(), String::new());
        child.stdout.take().unwrap().read_to_string(&mut out).unwrap();
        child.stderr.take().unwrap().read_to_string(&mut err).unwrap();
        assert!(child.wait().unwrap().success());
        let real = std::fs::canonicalize(&dir).unwrap();
        assert_eq!(out.trim(), format!("out:in:ok:{}", real.display()));
        assert_eq!(err.trim(), "err");
    }

    #[test]
    fn shell_line_args_by_shell() {
        assert_eq!(shell_line_args("/bin/bash", "ls"), ["-ic", "ls"]);
        assert_eq!(shell_line_args("zsh", "ls"), ["-ic", "ls"]);
        assert_eq!(shell_line_args("pwsh.exe", "ls"), ["-NoLogo", "-Command", "ls"]);
        assert_eq!(shell_line_args("powershell", "ls"), ["-NoLogo", "-Command", "ls"]);
        assert_eq!(shell_line_args("cmd.exe", "dir"), ["/C", "dir"]);
    }

    #[test]
    fn strip_exe_removes_suffix() {
        assert_eq!(strip_exe("pwsh.exe"), "pwsh");
        assert_eq!(strip_exe("bash"), "bash");
    }

    /// Job Object : le processus est dans le job dès son lancement, et le job se vide quand il
    /// est tué (le processus n'a pas besoin d'être récolté pour cela).
    #[cfg(windows)]
    #[test]
    fn job_members_and_terminate() {
        let mut cmd = Command::new("ping");
        cmd.args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let (mut child, job) = spawn_tree(&mut cmd).unwrap();
        let (assigned, pids) = job.members().unwrap();
        assert_eq!(assigned, 1);
        assert_eq!(pids, vec![child.id()]);
        stop_tree(&job);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while job.members().unwrap().0 > 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "job non vidé après TerminateJobObject"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(!child.wait().unwrap().success());
    }

    #[test]
    fn new_group_and_terminate() {
        let mut cmd = sh();
        cmd.args(["-c", "sleep 30"]);
        let mut child = new_group(&mut cmd).spawn().unwrap();
        assert!(alive(child.id()));
        terminate(child.id());
        let status = child.wait().unwrap();
        assert!(!status.success());
    }
}
