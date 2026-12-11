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
/// sans swap, nommé `unit` s'il est donné. La sonde et le lancement réel utilisent les mêmes
/// propriétés : un système qui accepte l'une doit accepter l'autre.
fn scope_args(max: &str, unit: Option<&str>) -> Vec<String> {
    let mut args: Vec<String> = vec!["--user".into(), "--scope".into(), "--quiet".into()];
    if let Some(unit) = unit {
        // `--collect` : un scope en échec (OOM…) ne reste pas dans la liste des unités.
        args.extend(["--collect".into(), format!("--unit={unit}")]);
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

/// Début du nom des scopes des gates : `ideuh-gate-<pid d'IDEuh>-<identifiant>.scope`.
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

/// L'arrêt d'une gate est-il vérifiable (liste des processus restants) sur ce système ?
pub const TREE_VERIFIED: bool = cfg!(target_os = "linux");

/// Nom (sans `.scope`) du scope d'une exécution de gate lancée par cette instance.
pub fn gate_unit(id: &str) -> String {
    format!("{GATE_UNIT_PREFIX}{}-{id}", std::process::id())
}

/// PID de l'instance d'IDEuh propriétaire d'un scope de gate.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn scope_owner(unit: &str) -> Option<u32> {
    let rest = unit.strip_prefix(GATE_UNIT_PREFIX)?.strip_suffix(".scope")?;
    rest.split_once('-')?.0.parse().ok()
}

/// Lance une gate dans le scope `unit`, avec la limite mémoire `max` si le système l'accepte
/// (sinon scope sans limite). Sans scope possible, lancement direct : le groupe de processus et
/// le relevé de `/proc` prennent le relais. Rend l'enfant et le nom complet du scope.
/// `cmd` a déjà son groupe ([`new_group`]) ; `stdio` : voir [`spawn_limited`].
pub fn spawn_supervised(
    runner: &str,
    cmd: &mut Command,
    max: &str,
    unit: &str,
    stdio: impl Fn(&mut Command),
) -> std::io::Result<(std::process::Child, Option<String>)> {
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
        let mut wrapped = wrap_with(runner, cmd, scope_args(limit, Some(unit)));
        stdio(&mut wrapped);
        new_group(&mut wrapped);
        if let Ok(child) = wrapped.spawn() {
            return Ok((child, Some(format!("{unit}.scope"))));
        }
    }
    cmd.spawn().map(|child| (child, None))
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

#[cfg(unix)]
pub use tree::ProcessTree;

/// Arbre des processus d'une gate : le cgroup de son scope et, avec ou sans scope, ce que
/// `/proc` rattache à elle (descendants, même session, même marqueur d'environnement). Rien
/// d'autre n'est jamais signalé.
#[cfg(unix)]
mod tree {
    use std::collections::{BTreeSet, HashMap, HashSet};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use super::Survivor;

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
    }

    impl ProcessTree {
        pub fn new(pid: u32, unit: Option<String>, marker: String) -> Self {
            Self {
                pid,
                since: stat(pid).map_or(0, |s| s.start),
                marker: Some(marker),
                unit,
                cgroup: None,
                known: HashMap::new(),
            }
        }

        /// Scope laissé par une instance disparue.
        #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
        pub(super) fn of_scope(unit: String) -> Self {
            Self {
                pid: 0,
                since: 0,
                marker: None,
                unit: Some(unit),
                cgroup: None,
                known: HashMap::new(),
            }
        }

        /// Retient le cgroup du scope dès que le chef y est (systemd-run l'y place avant
        /// d'exécuter la commande).
        pub fn note_cgroup(&mut self) {
            if self.cgroup.is_some() || self.pid == 0 {
                return;
            }
            let Some(unit) = &self.unit else { return };
            let Ok(text) = std::fs::read_to_string(format!("/proc/{}/cgroup", self.pid)) else {
                return;
            };
            self.cgroup = text
                .lines()
                .find_map(|l| l.strip_prefix("0::"))
                .filter(|p| p.ends_with(&format!("/{unit}")))
                .map(|p| PathBuf::from(format!("{CGROUP_ROOT}{p}")));
        }

        /// Cgroup demandé à systemd quand `/proc` ne l'a pas donné (gate très courte, scope
        /// orphelin). Scope déjà disparu : rien.
        fn ask_cgroup(&mut self) {
            self.note_cgroup();
            if self.cgroup.is_some() {
                return;
            }
            let Some(unit) = &self.unit else { return };
            let out = super::systemctl(&["show", "-p", "ControlGroup", "--value", unit]);
            self.cgroup = out
                .map(|o| o.trim().to_string())
                .filter(|p| p.ends_with(&format!("/{unit}")))
                .map(|p| PathBuf::from(format!("{CGROUP_ROOT}{p}")));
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
                        p.pid == self.pid
                            || p.session == self.pid
                            || self.known.get(&p.pid) == Some(&p.start)
                            || self.marker.as_deref().is_some_and(|m| has_env(p.pid, m))
                    })
                    .map(|p| p.pid)
                    .collect();
                // Enfants des processus reconnus, de proche en proche.
                loop {
                    let more: Vec<u32> = recent()
                        .filter(|p| !tree.contains(&p.pid) && (p.ppid == self.pid || tree.contains(&p.ppid)))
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
        /// Rend les processus encore vivants (liste vide : nettoyage confirmé).
        pub fn stop(&mut self, grace: Duration) -> Vec<Survivor> {
            self.ask_cgroup();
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
            // Sans `/proc` (autre Unix), le groupe reste la seule prise.
            #[cfg(not(target_os = "linux"))]
            if self.pid != 0 {
                super::kill(self.pid);
            }
            alive
                .into_iter()
                .map(|pid| Survivor {
                    pid,
                    command: command_line(pid),
                })
                .collect()
        }
    }
}

/// Sous Windows, l'arbre est tué d'un coup (`taskkill /T`), sans vérification.
#[cfg(windows)]
pub struct ProcessTree {
    pid: u32,
}

#[cfg(windows)]
impl ProcessTree {
    pub fn new(pid: u32, _unit: Option<String>, _marker: String) -> Self {
        Self { pid }
    }

    pub fn note_cgroup(&mut self) {}

    pub fn stop(&mut self, _grace: std::time::Duration) -> Vec<Survivor> {
        kill_tree(self.pid);
        Vec::new()
    }
}

/// Sortie de `systemctl --user …`, `None` s'il échoue.
#[cfg(unix)]
fn systemctl(args: &[&str]) -> Option<String> {
    let mut cmd = Command::new("systemctl");
    cmd.arg("--user").args(args);
    crate::process::Run::new("systemctl", std::time::Duration::from_secs(10))
        .finish(cmd)
        .ok()
        .filter(|f| f.success)
        .map(|f| f.stdout)
}

/// Arrête les scopes de gates laissés par une instance d'IDEuh disparue (plantage, arrêt en
/// pleine vérification). Ceux d'une instance vivante, quelle qu'elle soit, ne sont pas touchés.
/// Rend les scopes arrêtés.
pub fn clean_orphan_scopes() -> Vec<String> {
    #[cfg(target_os = "linux")]
    {
        let pattern = format!("{GATE_UNIT_PREFIX}*");
        let Some(list) = systemctl(&[
            "list-units",
            "--type=scope",
            "--all",
            "--plain",
            "--no-legend",
            &pattern,
        ]) else {
            return Vec::new();
        };
        let mut cleaned = Vec::new();
        for unit in list.lines().filter_map(|l| l.split_whitespace().next()) {
            let Some(owner) = scope_owner(unit) else { continue };
            if Path::new(&format!("/proc/{owner}")).exists() {
                continue;
            }
            let survivors = ProcessTree::of_scope(unit.to_string()).stop(DEFAULT_KILL_GRACE);
            for s in &survivors {
                eprintln!(
                    "[ideuh] scope orphelin {unit} : nettoyage non confirmé, PID {} ({})",
                    s.pid, s.command
                );
            }
            if survivors.is_empty() {
                cleaned.push(unit.to_string());
            }
        }
        cleaned
    }
    #[cfg(not(target_os = "linux"))]
    Vec::new()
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
        let args = scope_args("", Some("ideuh-gate-12-abc"));
        assert!(args.contains(&"--unit=ideuh-gate-12-abc".to_string()), "{args:?}");
        assert!(!args.iter().any(|a| a.starts_with("Memory")), "{args:?}");
        assert_eq!(args.last().map(String::as_str), Some("--"));
    }

    #[test]
    fn gate_scope_names_carry_their_owner() {
        let unit = format!("{}.scope", gate_unit("abc"));
        assert_eq!(scope_owner(&unit), Some(std::process::id()));
        assert_eq!(scope_owner("ideuh-gate-42-0af3.scope"), Some(42));
        for other in ["ideuh-gate-x-1.scope", "run-r12.scope", "ideuh-gate-42-1.service"] {
            assert_eq!(scope_owner(other), None, "{other}");
        }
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
            let (child, scope) = spawn_supervised(SYSTEMD_RUN, &mut cmd, "", &unit, |_| {}).unwrap();
            let scope = scope.expect("scope");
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
        let cleaned = clean_orphan_scopes();
        assert!(cleaned.contains(&orphan_scope), "{cleaned:?}");
        assert!(!cleaned.contains(&mine_scope), "{cleaned:?}");
        assert!(!orphan.wait().unwrap().success());
        assert!(
            mine.try_wait().unwrap().is_none(),
            "scope d'une instance vivante arrêté"
        );
        mine.kill().unwrap();
        mine.wait().unwrap();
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
