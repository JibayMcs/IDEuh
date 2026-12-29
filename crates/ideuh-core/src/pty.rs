use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde::{Deserialize, Serialize};

use crate::core::{Closed, Core, Sink, StreamSink, WorkspaceId};
use crate::error::{Error, Result};
use crate::guard;
use crate::platform::{AGENT_SCOPE_VAR, AgentLimit, AgentScope, Canonicalize, Oom};

/// Dossiers de travail des sessions PTY encore ouvertes, par jeton. Le nettoyage du disque s'y
/// fie : un worktree où tourne un terminal, une conversation ou une session de tâche ne part pas.
static OPEN_DIRS: LazyLock<Mutex<HashMap<u64, PathBuf>>> = LazyLock::new(Default::default);
static NEXT_OPEN: AtomicU64 = AtomicU64::new(1);

/// Une session PTY ouverte dans `dir` : tenue par le fil de lecture jusqu'à la fin du processus.
pub(crate) struct OpenDir(u64);

impl Drop for OpenDir {
    fn drop(&mut self) {
        OPEN_DIRS.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.0);
    }
}

pub(crate) fn open_dir(dir: &Path) -> OpenDir {
    let token = NEXT_OPEN.fetch_add(1, Ordering::Relaxed);
    let dir = dir.canonical().unwrap_or_else(|_| dir.to_path_buf());
    OPEN_DIRS.lock().unwrap_or_else(|e| e.into_inner()).insert(token, dir);
    OpenDir(token)
}

/// Une session PTY tourne dans `dir` ou un de ses sous-dossiers.
pub(crate) fn open_in(dir: &Path) -> bool {
    let dir = dir.canonical().unwrap_or_else(|_| dir.to_path_buf());
    OPEN_DIRS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .any(|cwd| cwd.starts_with(&dir))
}

/// Message du flux d'un PTY. La sortie est brute : une interface qui veut du texte la décode
/// elle-même (`commands/pty.rs` pour la version Tauri).
#[derive(Debug, Clone, PartialEq)]
pub enum PtyEvent {
    Output(Vec<u8>),
    Exit { code: Option<u32> },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpawnRequest {
    /// Programme à lancer ; `None` = shell de l'utilisateur.
    pub program: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    pub cwd: String,
    pub cols: u16,
    pub rows: u16,
    /// Variables d'environnement en plus (ex. cache de compilation d'une tâche).
    #[serde(default)]
    pub env: Vec<(String, String)>,
    /// Ligne de commande lancée par le shell de l'utilisateur en mode interactif (son PATH,
    /// nvm… compris) : configurations d'exécution.
    #[serde(default)]
    pub shell_command: Option<String>,
}

struct PtySession {
    master: Box<dyn MasterPty + Send>,
    /// Vers le thread d'écriture de la session : l'ordre des frappes est conservé et un
    /// processus qui ne lit plus son entrée ne bloque jamais le thread principal.
    input: std::sync::mpsc::Sender<Vec<u8>>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    pid: Option<u32>,
    /// Scope systemd d'une session d'agent.
    scope: Option<Arc<AgentScope>>,
    /// Arrêt demandé : plus rien n'y est écrit, mais le programme peut encore tourner.
    stopping: bool,
    /// Le programme est fini et son numéro va être rendu au système : plus aucun signal.
    #[cfg(unix)]
    ended: bool,
    /// Groupes vus au premier plan du terminal : un shell interactif donne à chaque commande le
    /// sien, qui peut survivre au shell.
    #[cfg(unix)]
    foreground: Vec<i32>,
}

impl PtySession {
    /// Demande l'arrêt (SIGHUP) ; faux s'il est déjà demandé ou si le programme est fini.
    fn stop(&mut self) -> bool {
        #[cfg(unix)]
        if self.ended {
            return false;
        }
        if std::mem::replace(&mut self.stopping, true) {
            return false;
        }
        #[cfg(unix)]
        self.note_foreground();
        let _ = self.killer.kill();
        // Processus détachés du terminal compris ; systemd les arrête même si IDEuh se ferme.
        if let Some(scope) = &self.scope {
            scope.request_stop();
        }
        true
    }
}

/// Délai laissé à un programme après SIGHUP, puis après SIGTERM, avant le signal suivant.
#[cfg(unix)]
const HANGUP_GRACE: Duration = Duration::from_secs(3);
#[cfg(unix)]
const TERM_GRACE: Duration = Duration::from_millis(1500);
/// Délai total, pour tous les terminaux ensemble, à la fermeture : au-delà, SIGKILL.
#[cfg(unix)]
const SHUTDOWN_PATIENCE: Duration = Duration::from_secs(2);
/// Relève de la fin d'un programme.
#[cfg(unix)]
const END_POLL: Duration = Duration::from_millis(20);

/// Le programme est chef de sa session (setsid) : son PID est aussi le numéro de son groupe et de
/// sa session. Tant qu'il n'est pas récolté, ce numéro ne peut pas être réattribué ; `ended`, posé
/// avant la récolte et sous le même verrou que les signaux, garantit donc leur cible.
#[cfg(unix)]
impl PtySession {
    /// Le groupe appartient à la session de ce terminal. Son chef peut être déjà récolté (première
    /// commande d'un tuyau) : tant que le groupe a des membres, son numéro ne peut pas être repris.
    fn owns(&self, group: i32) -> bool {
        let Some(pid) = self.pid.map(|pid| pid as i32) else {
            return false;
        };
        // SAFETY: simple appel système.
        let session = unsafe { libc::getsid(group) };
        if session != -1 {
            return session == pid;
        }
        // Plus aucun processus ne porte ce numéro, mais le groupe n'est pas vide.
        std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
            // SAFETY: signal 0 = simple test d'existence du groupe.
            && unsafe { libc::kill(-group, 0) } == 0
            && member_in_session(group, pid)
    }

    fn note_foreground(&mut self) {
        if let Some(group) = self.master.process_group_leader()
            && Some(group as u32) != self.pid
            && !self.foreground.contains(&group)
            && self.owns(group)
        {
            self.foreground.push(group);
        }
    }

    fn foreground_alive(&self) -> bool {
        self.foreground.iter().any(|group| self.owns(*group))
    }

    /// Envoie un signal au groupe du programme et à ceux du premier plan de son terminal.
    fn signal(&mut self, signal: libc::c_int) {
        let Some(pid) = self.pid.filter(|_| !self.ended) else {
            return;
        };
        self.note_foreground();
        let foreground = self.foreground.iter().copied().filter(|group| self.owns(*group));
        for group in std::iter::once(pid as i32).chain(foreground) {
            // SAFETY: simples appels système. Un programme suspendu ne traite un signal que réveillé.
            unsafe {
                libc::kill(-group, signal);
                libc::kill(-group, libc::SIGCONT);
            }
        }
    }
}

/// Un membre vivant du groupe `group` est dans la session `session` (lu dans `/proc`).
#[cfg(target_os = "linux")]
fn member_in_session(group: i32, session: i32) -> bool {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name();
        if !name.as_encoded_bytes().iter().all(u8::is_ascii_digit) {
            return false;
        }
        let Ok(stat) = std::fs::read(entry.path().join("stat")) else {
            return false;
        };
        // Après le nom, entre parenthèses : état, parent, groupe, session.
        let stat = String::from_utf8_lossy(&stat);
        let Some((_, rest)) = stat.rsplit_once(')') else {
            return false;
        };
        let mut fields = rest.split_whitespace();
        let alive = !matches!(fields.next(), Some("Z" | "X") | None);
        let mut ids = fields.skip(1).map(str::parse::<i32>);
        alive && ids.next() == Some(Ok(group)) && ids.next() == Some(Ok(session))
    })
}

/// Sans `/proc`, l'existence du groupe suffit.
#[cfg(all(unix, not(target_os = "linux")))]
fn member_in_session(_group: i32, _session: i32) -> bool {
    true
}

/// Force l'arrêt d'un programme qui survit à SIGHUP : SIGTERM, puis SIGKILL.
#[cfg(unix)]
fn force_stop(session: &Mutex<PtySession>) {
    for (grace, signal) in [(HANGUP_GRACE, libc::SIGTERM), (TERM_GRACE, libc::SIGKILL)] {
        let deadline = Instant::now() + grace;
        while Instant::now() < deadline {
            std::thread::sleep(END_POLL);
            if session.lock().unwrap().ended {
                return;
            }
        }
        session.lock().unwrap().signal(signal);
    }
}

/// Le programme est fini, sans le récolter ; `block` : attend sa fin.
#[cfg(unix)]
fn leader_exited(pid: u32, block: bool) -> bool {
    let flags = libc::WEXITED | libc::WNOWAIT | if block { 0 } else { libc::WNOHANG };
    loop {
        // SAFETY: `info` est une structure C valide à zéro, remplie par l'appel.
        let (done, info) = unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            (libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, flags), info)
        };
        if done == 0 {
            // SAFETY: champ valide après `waitid` ; 0 : rien à relever.
            return unsafe { info.si_pid() } != 0;
        }
        if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            return true;
        }
    }
}

/// Attend la fin du programme et, après une demande d'arrêt, celle du premier plan de son
/// terminal. `unread` : sortie que plus personne n'écoute, lue quand même, sans quoi un programme
/// qui écrit en se fermant resterait bloqué.
#[cfg(unix)]
fn wait_end(session: &Mutex<PtySession>, pid: u32, mut unread: Option<Box<dyn Read + Send>>) {
    let fd = session.lock().unwrap().master.as_raw_fd();
    let mut buf = [0u8; 8 * 1024];
    let mut exited: Option<Instant> = None;
    loop {
        if exited.is_none() && leader_exited(pid, unread.is_none()) {
            exited = Some(Instant::now());
        }
        if let Some(at) = exited {
            let mut session = session.lock().unwrap();
            let forced = at.elapsed() > HANGUP_GRACE + TERM_GRACE + Duration::from_secs(1);
            if forced || !session.stopping || !session.foreground_alive() {
                session.ended = true;
                return;
            }
        }
        let (Some(reader), Some(fd)) = (&mut unread, fd) else {
            std::thread::sleep(END_POLL);
            continue;
        };
        let mut poll = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: un seul descripteur, ouvert tant que la session existe.
        let ready = unsafe { libc::poll(&mut poll, 1, END_POLL.as_millis() as libc::c_int) } > 0;
        if ready && !matches!(reader.read(&mut buf), Ok(n) if n > 0) {
            unread = None;
        }
    }
}

pub(crate) use crate::platform::{proc_children, proc_name};

#[cfg(unix)]
const SHELLS: [&str; 6] = ["bash", "zsh", "fish", "sh", "dash", "nu"];
#[cfg(windows)]
const SHELLS: [&str; 6] = ["pwsh", "powershell", "cmd", "bash", "sh", "nu"];

#[derive(Default, Clone)]
pub struct PtyManager {
    next_id: Arc<AtomicU32>,
    // Un verrou par session : une écriture bloquante sur un PTY ne gèle pas les autres.
    sessions: Arc<Mutex<HashMap<u32, Arc<Mutex<PtySession>>>>>,
    owners: Arc<Mutex<HashMap<u32, WorkspaceId>>>,
}

impl PtyManager {
    /// Onglet qui a lancé ce processus (fermé ou rechargé : le processus s'arrête).
    pub fn own(&self, id: u32, label: &WorkspaceId) {
        self.owners.lock().unwrap().insert(id, label.clone());
    }

    /// Ce qui tourne dans les terminaux d'un onglet : commande lancée dans un shell, ou
    /// programme du terminal lui-même (session Claude…).
    pub fn busy(&self, label: &WorkspaceId) -> Vec<String> {
        let ids: Vec<u32> = self
            .owners
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, l)| *l == label)
            .map(|(id, _)| *id)
            .collect();
        let sessions = self.sessions.lock().unwrap();
        let mut out = Vec::new();
        for id in ids {
            // Un programme dont l'arrêt est demandé ne compte plus.
            let running = |s: &Arc<Mutex<PtySession>>| {
                let session = s.lock().ok()?;
                session.pid.filter(|_| !session.stopping)
            };
            let Some(pid) = sessions.get(&id).and_then(running) else {
                continue;
            };
            let Some(name) = proc_name(pid) else { continue };
            if SHELLS.contains(&name.as_str()) {
                out.extend(proc_children(pid).into_iter().filter_map(proc_name));
            } else {
                out.push(name);
            }
        }
        out
    }

    /// Arrête les processus lancés par un onglet.
    pub fn kill_owned(&self, label: &WorkspaceId) {
        let ids: Vec<u32> = {
            let mut owners = self.owners.lock().unwrap();
            let ids: Vec<u32> = owners.iter().filter(|(_, l)| *l == label).map(|(id, _)| *id).collect();
            for id in &ids {
                owners.remove(id);
            }
            ids
        };
        for id in ids {
            self.kill(id);
        }
    }

    /// Envoie des frappes au processus d'un terminal.
    pub fn write(&self, id: u32, data: String) -> Result<()> {
        // Diagnostic : `IDEUH_TRACE_PTY=1` affiche tout ce que le frontend envoie aux process.
        if std::env::var_os("IDEUH_TRACE_PTY").is_some() {
            eprintln!("[pty {id}] <- {data:?}");
        }
        self.write_bytes(id, data.into_bytes())
    }

    /// Envoie des octets bruts : les anciens rapports de souris ne sont pas de l'UTF-8.
    pub fn write_bytes(&self, id: u32, data: Vec<u8>) -> Result<()> {
        self.with_session(id, |s| {
            s.input.send(data).map_err(|_| Error::msg(format!("PTY {id} fermé")))
        })
    }

    /// Dossier courant du programme d'un terminal (un shell suit ses `cd`) ; `None` si le système
    /// ne le dit pas (hors Linux).
    pub fn cwd(&self, id: u32) -> Option<PathBuf> {
        let pid = self.with_session(id, |s| Ok(s.pid)).ok()??;
        std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
    }

    pub fn resize(&self, id: u32, cols: u16, rows: u16) -> Result<()> {
        self.with_session(id, |s| {
            s.master
                .resize(PtySize {
                    rows: rows.max(1),
                    cols: cols.max(1),
                    pixel_width: 0,
                    pixel_height: 0,
                })
                .map_err(|e| Error::msg(e.to_string()))
        })
    }

    /// Arrête le processus d'un terminal (sans effet s'il est déjà terminé), sans attendre. Il
    /// reste suivi jusqu'à sa fin réelle : s'il survit à SIGHUP, il reçoit SIGTERM puis SIGKILL.
    pub fn kill(&self, id: u32) {
        // Sous Windows, le programme est tué net, et ConPTY ne ferme son flux qu'avec la session.
        #[cfg(windows)]
        let session = self.sessions.lock().unwrap().remove(&id);
        #[cfg(unix)]
        let session = self.sessions.lock().unwrap().get(&id).cloned();
        let Some(session) = session else { return };
        let asked = session.lock().unwrap().stop();
        #[cfg(unix)]
        if asked {
            let forced = std::thread::Builder::new()
                .name(format!("pty-{id}-stop"))
                .spawn(move || force_stop(&session));
            if let Err(e) = forced {
                eprintln!("[ideuh] arrêt forcé du terminal {id} impossible : {e}");
            }
        }
        #[cfg(windows)]
        let _ = asked;
    }

    /// Arrête tous les terminaux, à la fermeture de l'application. Sous Unix, attend leur fin
    /// réelle, [`SHUTDOWN_PATIENCE`] au plus pour tous ensemble, puis SIGKILL sur ce qui reste, par
    /// les mêmes contrôles que [`PtySession::signal`].
    pub fn kill_all(&self) {
        #[cfg(windows)]
        {
            let ids: Vec<u32> = self.sessions.lock().unwrap().keys().copied().collect();
            for id in ids {
                self.kill(id);
            }
        }
        #[cfg(unix)]
        {
            let sessions: Vec<_> = self.sessions.lock().unwrap().values().cloned().collect();
            for session in &sessions {
                session.lock().unwrap().stop();
            }
            let deadline = Instant::now() + SHUTDOWN_PATIENCE;
            // Sans PID, la fin d'un programme ne se voit pas : rien à attendre.
            let running = |s: &Arc<Mutex<PtySession>>| {
                let session = s.lock().unwrap();
                session.pid.is_some() && !session.ended
            };
            while Instant::now() < deadline && sessions.iter().any(running) {
                std::thread::sleep(END_POLL);
            }
            for session in &sessions {
                let mut session = session.lock().unwrap();
                if !session.ended {
                    session.signal(libc::SIGKILL);
                }
            }
        }
    }

    fn with_session<T>(&self, id: u32, f: impl FnOnce(&mut PtySession) -> Result<T>) -> Result<T> {
        let session = self
            .sessions
            .lock()
            .unwrap()
            .get(&id)
            .cloned()
            .ok_or_else(|| Error::msg(format!("PTY {id} introuvable")))?;
        let mut session = session.lock().unwrap();
        if session.stopping {
            return Err(Error::msg(format!("PTY {id} en cours d'arrêt")));
        }
        f(&mut session)
    }
}

fn default_shell(configured: &str) -> String {
    if !configured.trim().is_empty() {
        return configured.trim().to_string();
    }
    crate::platform::default_shell()
}

/// Lance un processus dans un terminal pour la vue `owner`. Sa sortie puis sa fin arrivent sur
/// `on_event`, dans cet ordre.
pub fn spawn(core: &Core, req: SpawnRequest, on_event: StreamSink<PtyEvent>, owner: &WorkspaceId) -> Result<u32> {
    let pair = native_pty_system()
        .openpty(PtySize {
            rows: req.rows.max(1),
            cols: req.cols.max(1),
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| Error::msg(e.to_string()))?;

    let settings = core.settings.get();
    // Session d'agent : son propre scope, avec la même limite qu'un tour sans interface.
    let limit = AgentLimit::of(&settings.tasks);
    let scoped = req
        .env
        .iter()
        .find(|(k, _)| k == AGENT_SCOPE_VAR)
        .zip(req.program.as_deref())
        .and_then(|((_, task), program)| {
            crate::platform::wrap_agent_session(program, &req.args, &req.env, &limit, task)
        });
    let shell = settings.terminal.shell;
    let mut scope = None;
    let mut cmd = match (scoped, &req.shell_command) {
        (Some((s, program, args)), _) => {
            scope = Some(Arc::new(s));
            let mut cmd = CommandBuilder::new(program);
            cmd.args(args);
            cmd
        }
        (None, Some(line)) => {
            let shell = default_shell(&shell);
            let mut cmd = CommandBuilder::new(&shell);
            cmd.args(crate::platform::shell_line_args(&shell, line));
            cmd
        }
        (None, None) => {
            let mut cmd = CommandBuilder::new(req.program.clone().unwrap_or_else(|| default_shell(&shell)));
            cmd.args(&req.args);
            cmd
        }
    };
    let cwd = guard::check(core, &req.cwd)?;
    cmd.cwd(&cwd);
    for (var, value) in crate::process::child_env_fixes() {
        match value {
            Some(v) => cmd.env(var, v),
            None => cmd.env_remove(var),
        }
    }
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    cmd.env("TERM_PROGRAM", "ideuh");
    for (key, value) in &req.env {
        cmd.env(key, value);
    }
    if let Some(socket) = core.hook_socket() {
        cmd.env(crate::hooks::SOCKET_ENV, &socket.0);
    }

    let mut child = pair
        .slave
        .spawn_command(cmd)
        .map_err(|e| Error::msg(format!("lancement impossible : {e}")))?;
    // Le slave doit être fermé côté parent, sinon on ne reçoit jamais EOF à la fin du process.
    drop(pair.slave);

    let mut reader = pair.master.try_clone_reader().map_err(|e| Error::msg(e.to_string()))?;
    let mut writer = pair.master.take_writer().map_err(|e| Error::msg(e.to_string()))?;
    let (input, input_rx) = std::sync::mpsc::channel::<Vec<u8>>();
    std::thread::Builder::new().name("pty-in".into()).spawn(move || {
        for data in input_rx {
            if writer.write_all(&data).and_then(|_| writer.flush()).is_err() {
                break;
            }
        }
    })?;
    let killer = child.clone_killer();
    let pid = child.process_id();
    if let (Some(scope), Some(pid)) = (&scope, pid) {
        scope.started(pid);
    }

    let state = &core.pty;
    let id = state.next_id.fetch_add(1, Ordering::Relaxed);
    let entry = Arc::new(Mutex::new(PtySession {
        master: pair.master,
        input,
        killer,
        pid,
        scope: scope.clone(),
        stopping: false,
        #[cfg(unix)]
        ended: false,
        #[cfg(unix)]
        foreground: Vec::new(),
    }));
    // Sous Windows, la liste seule tient la session : la retirer ferme ConPTY, donc la lecture.
    #[cfg(unix)]
    let tracked = entry.clone();
    state.sessions.lock().unwrap().insert(id, entry);

    // Session d'agent (tâche ou conversation) : les rapports et les commandes de passation y sont
    // tapés (tasks/auto.rs, handoff/live.rs).
    let session = req.env.iter().find_map(|(k, session)| {
        let task = k == crate::tasks::SESSION_VAR;
        (task || k == crate::handoff::CONVERSATION_VAR).then(|| (core.clone(), session.clone(), task))
    });
    if let Some((core, session, task)) = &session {
        core.auto.opened(session, id);
        crate::handoff::opened(core, session, id, *task);
    }

    // Un seul fil : lecture, puis fin du processus. `send` ne doit pas bloquer longtemps, sans
    // quoi la sortie du processus attend.
    let sessions = state.sessions.clone();
    // Veille : un processus tué seul ne se lit que dans le cgroup, tant qu'il existe. S'arrête
    // quand `watching` est lâché.
    let watching = scope.clone().zip(pid).map(|(scope, pid)| {
        let (alive, ended) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            while let Err(RecvTimeoutError::Timeout) = ended.recv_timeout(OOM_WATCH) {
                scope.watch(pid);
            }
        });
        alive
    });
    // Tenu jusqu'à la fin du processus : le disque ne retire pas ce dossier entre-temps.
    let open = open_dir(&cwd);
    std::thread::Builder::new().name(format!("pty-{id}")).spawn(move || {
        let _open = open;
        let mut buf = [0u8; 64 * 1024];
        let heard = loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break true,
                Ok(n) => {
                    if on_event.send(PtyEvent::Output(buf[..n].to_vec())).is_err() {
                        break false;
                    }
                }
            }
        };
        #[cfg(unix)]
        if let Some(pid) = pid {
            wait_end(&tracked, pid, (!heard).then_some(reader));
        }
        #[cfg(unix)]
        drop(tracked);
        #[cfg(windows)]
        let _ = heard;
        let code = child.wait().ok().map(|s| s.exit_code());
        sessions.lock().unwrap().remove(&id);
        if let Some((core, session, _)) = session {
            core.auto.closed(&session, id);
            crate::handoff::closed(&core, &session, id);
        }
        drop(watching);
        let oom = scope.as_ref().zip(pid).map_or(Oom::No, |(scope, pid)| {
            scope.watch(pid);
            scope.oom()
        });
        if let Some(note) = oom_note(oom, &limit) {
            let _ = on_event.send(PtyEvent::Output(note.into_bytes()));
        }
        let _ = on_event.send(PtyEvent::Exit { code });
        if let Some(scope) = scope {
            scope.stop(crate::platform::DEFAULT_KILL_GRACE);
        }
    })?;
    state.own(id, owner);
    Ok(id)
}

/// Relevé des processus tués faute de mémoire pendant une session d'agent.
const OOM_WATCH: Duration = Duration::from_millis(500);

/// Message écrit au terminal à la fin d'une session d'agent qui a manqué de mémoire, qu'un seul
/// processus ou tout le scope ait été tué.
fn oom_note(oom: Oom, limit: &AgentLimit) -> Option<String> {
    (oom != Oom::No).then(|| format!("\r\n[IDEuh] Agent {}\r\n", limit.killed_message()))
}

/// Fenêtre de regroupement de la sortie d'un PTY (latence ajoutée à l'écho, imperceptible).
const PTY_BATCH: Duration = Duration::from_millis(6);
/// Au-delà, le lot part sans attendre la fin de la fenêtre (gros débit : `cat`, compilation).
const PTY_BATCH_MAX: usize = 256 * 1024;

/// Message d'un terminal pour l'interface : du texte décodé et regroupé, puis la fin du processus.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", tag = "event", content = "data")]
pub enum PtyMessage {
    Output(String),
    Exit { code: Option<u32> },
}

/// Relaie le flux brut d'un PTY vers l'interface : les lectures arrivées pendant `PTY_BATCH`
/// partent en un seul message, décodé en UTF-8. S'arrête quand le destinataire n'est plus là.
pub fn forward(rx: Receiver<PtyEvent>, page: &dyn Sink<PtyMessage>) {
    let send = || -> std::result::Result<(), Closed> {
        let mut decoder = Utf8Stream::default();
        let mut next = rx.recv().ok();
        while let Some(event) = next.take() {
            let mut bytes = match event {
                PtyEvent::Output(bytes) => bytes,
                PtyEvent::Exit { code } => return page.send(PtyMessage::Exit { code }),
            };
            let deadline = Instant::now() + PTY_BATCH;
            while bytes.len() < PTY_BATCH_MAX {
                match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                    Ok(PtyEvent::Output(more)) => bytes.extend_from_slice(&more),
                    // La fin part après ce lot.
                    Ok(exit) => {
                        next = Some(exit);
                        break;
                    }
                    Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => break,
                }
            }
            let text = decoder.push(&bytes);
            if !text.is_empty() {
                page.send(PtyMessage::Output(text))?;
            }
            if next.is_none() {
                next = rx.recv().ok();
            }
        }
        Ok(())
    };
    let _ = send();
}

/// Décodeur UTF-8 en flux : une lecture peut couper un caractère multi-octets en deux,
/// on garde la fin incomplète pour la lecture suivante.
#[derive(Default)]
struct Utf8Stream {
    pending: Vec<u8>,
}

impl Utf8Stream {
    fn push(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        let mut out = String::with_capacity(self.pending.len());
        let mut rest: &[u8] = &self.pending;
        loop {
            match std::str::from_utf8(rest) {
                Ok(s) => {
                    out.push_str(s);
                    rest = &[];
                    break;
                }
                Err(e) => {
                    let valid = e.valid_up_to();
                    out.push_str(std::str::from_utf8(&rest[..valid]).unwrap());
                    match e.error_len() {
                        // Séquence invalide : on la remplace et on continue.
                        Some(len) => {
                            out.push(char::REPLACEMENT_CHARACTER);
                            rest = &rest[valid + len..];
                        }
                        // Séquence tronquée en fin de buffer : on attend la suite.
                        None => {
                            rest = &rest[valid..];
                            break;
                        }
                    }
                }
            }
        }
        self.pending = rest.to_vec();
        out
    }
}

#[cfg(test)]
mod output_tests {
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn keeps_split_multibyte_chars() {
        let mut d = Utf8Stream::default();
        let bytes = "é€".as_bytes();
        assert_eq!(d.push(&bytes[..1]), "");
        assert_eq!(d.push(&bytes[1..3]), "é");
        assert_eq!(d.push(&bytes[3..]), "€");
    }

    #[test]
    fn replaces_invalid_bytes() {
        let mut d = Utf8Stream::default();
        assert_eq!(d.push(&[b'a', 0xff, b'b']), "a\u{fffd}b");
    }

    #[test]
    fn keeps_a_truncated_sequence_at_the_end() {
        let mut d = Utf8Stream::default();
        assert_eq!(d.push(&[b'x', 0xe2, 0x82]), "x");
        assert_eq!(d.push(&[0xac]), "€");
    }

    #[test]
    fn batches_output_and_ends_with_the_exit_code() {
        let (tx, rx) = mpsc::channel();
        let (page, messages) = mpsc::channel();
        for bytes in [&b"a\xc3"[..], b"\xa9b"] {
            tx.send(PtyEvent::Output(bytes.to_vec())).unwrap();
        }
        tx.send(PtyEvent::Exit { code: Some(3) }).unwrap();
        forward(rx, &page);
        let got: Vec<_> = messages.try_iter().collect();
        assert_eq!(
            got,
            [PtyMessage::Output("aéb".into()), PtyMessage::Exit { code: Some(3) }]
        );
    }

    #[test]
    fn stops_when_the_page_is_gone() {
        let (tx, rx) = mpsc::channel();
        let (page, messages) = mpsc::channel::<PtyMessage>();
        drop(messages);
        tx.send(PtyEvent::Output(b"perdu".to_vec())).unwrap();
        // Ne bloque pas : l'envoi échoue, la relais s'arrête.
        forward(rx, &page);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::core::testing::core_in;
    use crate::core::{AppPaths, CoreParts};
    use crate::settings::{Settings, SettingsState};

    #[test]
    fn a_session_out_of_memory_says_so_even_for_one_process() {
        let limit = AgentLimit::from_setting("8G", false, 0);
        assert_eq!(oom_note(Oom::No, &limit), None);
        let note = oom_note(Oom::Scope, &limit).unwrap();
        assert!(note.contains("Agent tué faute de mémoire, limite 8G"), "{note}");
        assert_eq!(oom_note(Oom::Process, &limit), Some(note));
    }

    /// Session d'agent : dans son scope, dans son terminal, et rien ne survit à sa fin.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_agent_session_runs_in_its_own_scope() {
        if !crate::platform::scope_available(crate::platform::SYSTEMD_RUN, "1G") {
            eprintln!("ignoré : systemd-run --user --scope indisponible sur ce système");
            return;
        }
        let dir = std::env::temp_dir().join(format!("ideuh-pty-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (_, interface) = core_in(&dir);
        let mut settings = Settings::default();
        settings.security.bypass_permissions = true;
        settings.tasks.memory_max = "1G".into();
        let core = Core::new(CoreParts {
            paths: AppPaths::under(&dir),
            host: interface.clone(),
            events: interface,
            settings: SettingsState::new(settings),
        });
        let script = "setsid sleep 60 >/dev/null 2>&1 </dev/null & echo pid=$!; test -t 0 && echo terminal; cat /proc/self/cgroup";
        let req = SpawnRequest {
            program: Some("/bin/sh".into()),
            args: vec!["-c".into(), script.into()],
            cwd: dir.to_string_lossy().into_owned(),
            cols: 200,
            rows: 24,
            env: vec![(AGENT_SCOPE_VAR.into(), "essai".into())],
            shell_command: None,
        };
        let (tx, rx) = mpsc::channel();
        spawn(&core, req, Arc::new(tx), &WorkspaceId::tab(1)).unwrap();
        let mut output = Vec::new();
        while let PtyEvent::Output(bytes) = rx.recv_timeout(Duration::from_secs(30)).unwrap() {
            output.extend(bytes);
        }
        let text = String::from_utf8_lossy(&output);
        let unit = format!("{}{}-", crate::platform::AGENT_UNIT_PREFIX, std::process::id());
        assert!(text.contains(&unit) && text.contains("terminal"), "{text}");
        let detached: u32 = text
            .lines()
            .find_map(|l| l.trim().strip_prefix("pid="))
            .unwrap()
            .parse()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        while crate::platform::alive(detached) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!crate::platform::alive(detached), "processus détaché encore vivant");
        crate::test_util::remove_dir(dir);
    }

    /// Aucun `AppHandle` : le cœur seul lance le processus et reçoit sa sortie brute.
    #[test]
    fn spawns_without_app_handle_and_streams_output() {
        let dir = std::env::temp_dir().join(format!("ideuh-pty-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        // Sans projet ouvert, seul le bypass autorise ce dossier.
        let (_, interface) = core_in(&dir);
        let mut settings = Settings::default();
        settings.security.bypass_permissions = true;
        let core = Core::new(CoreParts {
            paths: AppPaths::under(&dir),
            host: interface.clone(),
            events: interface,
            settings: SettingsState::new(settings),
        });

        #[cfg(unix)]
        let (program, args) = ("/bin/sh", ["-c", "echo sortie-du-pty"]);
        #[cfg(windows)]
        let (program, args) = ("cmd", ["/C", "echo sortie-du-pty"]);
        let req = SpawnRequest {
            program: Some(program.into()),
            args: args.map(String::from).to_vec(),
            cwd: dir.to_string_lossy().into_owned(),
            cols: 80,
            rows: 24,
            env: Vec::new(),
            shell_command: None,
        };
        let (tx, rx) = mpsc::channel();
        let id = spawn(&core, req, Arc::new(tx), &WorkspaceId::tab(1)).unwrap();

        let deadline = Instant::now() + Duration::from_secs(30);
        let next = || rx.recv_timeout(deadline.saturating_duration_since(Instant::now()));
        let mut output = Vec::new();
        let has = |haystack: &[u8], needle: &[u8]| haystack.windows(needle.len()).any(|w| w == needle);
        while !has(&output, b"sortie-du-pty") {
            match next().expect("sortie attendue du PTY") {
                PtyEvent::Output(bytes) => {
                    // ConPTY demande la position du curseur et attend la réponse.
                    if has(&bytes, b"\x1b[6n") {
                        core.pty.write(id, "\x1b[1;1R".into()).unwrap();
                    }
                    output.extend(bytes);
                }
                PtyEvent::Exit { code } => panic!("fin ({code:?}) avant la sortie"),
            }
        }
        // ConPTY ne ferme son flux qu'avec le terminal.
        if cfg!(windows) {
            core.pty.kill(id);
        }
        let code = loop {
            if let PtyEvent::Exit { code } = next().expect("fin attendue du PTY") {
                break code;
            }
        };
        if cfg!(unix) {
            assert_eq!(code, Some(0));
        }
        assert!(core.pty.write(id, "x".into()).is_err(), "session retirée");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Un programme qui ignore SIGHUP (et SIGTERM) finit quand même, lancé directement, au
    /// premier plan d'un shell qui, lui, s'arrête aussitôt, ou en fin d'un tuyau dont la première
    /// commande (chef du groupe) est déjà récoltée. La session est suivie jusque-là.
    #[cfg(unix)]
    #[test]
    fn a_program_that_ignores_sighup_is_stopped() {
        let dir = std::env::temp_dir().join(format!("ideuh-pty-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (_, interface) = core_in(&dir);
        let mut settings = Settings::default();
        settings.security.bypass_permissions = true;
        let core = Core::new(CoreParts {
            paths: AppPaths::under(&dir),
            host: interface.clone(),
            events: interface,
            settings: SettingsState::new(settings),
        });
        let stubborn = r#"trap "" HUP TERM; echo pid=$$; while :; do sleep 0.1; done"#;
        let scripts = [
            stubborn.to_string(),
            format!("set -m; sh -c '{stubborn}'; exit 0"),
            format!("set -m; true | sh -c '{stubborn}'; exit 0"),
        ];
        let started = scripts.map(|script| {
            let req = SpawnRequest {
                program: Some("/bin/sh".into()),
                args: vec!["-c".into(), script],
                cwd: dir.to_string_lossy().into_owned(),
                cols: 80,
                rows: 24,
                env: Vec::new(),
                shell_command: None,
            };
            let (tx, rx) = mpsc::channel();
            let id = spawn(&core, req, Arc::new(tx), &WorkspaceId::tab(1)).unwrap();
            let mut output = String::new();
            let pid: u32 = loop {
                match rx.recv_timeout(Duration::from_secs(30)).unwrap() {
                    PtyEvent::Output(bytes) => output.push_str(&String::from_utf8_lossy(&bytes)),
                    exit => panic!("{exit:?} : {output}"),
                }
                let line = output.split_once("pid=").and_then(|(_, rest)| rest.split_once('\r'));
                if let Some((pid, _)) = line {
                    break pid.parse().unwrap();
                }
            };
            (id, pid, rx)
        });
        // Le tuyau : attendre que le chef de son groupe soit récolté.
        // SAFETY: simple appel système.
        let leader = unsafe { libc::getpgid(started[2].1 as i32) };
        assert!(leader > 0 && leader as u32 != started[2].1, "pas un tuyau : {leader}");
        let deadline = Instant::now() + Duration::from_secs(5);
        while crate::platform::alive(leader as u32) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!crate::platform::alive(leader as u32), "chef du groupe non récolté");
        for (id, pid, _) in &started {
            let asked = Instant::now();
            core.pty.kill(*id);
            assert!(asked.elapsed() < Duration::from_secs(1), "arrêt attendu sur place");
            assert!(core.pty.write(*id, "x".into()).is_err());
            assert!(core.pty.sessions.lock().unwrap().contains_key(id), "session oubliée");
            assert!(crate::platform::alive(*pid));
        }
        for (id, pid, rx) in started {
            let deadline = Instant::now() + Duration::from_secs(30);
            while !matches!(
                rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .expect("fin attendue du PTY"),
                PtyEvent::Exit { .. }
            ) {}
            let deadline = Instant::now() + Duration::from_secs(5);
            while crate::platform::alive(pid) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(!crate::platform::alive(pid), "programme encore vivant");
            assert!(!core.pty.sessions.lock().unwrap().contains_key(&id));
        }
        crate::test_util::remove_dir(dir);
    }
}
