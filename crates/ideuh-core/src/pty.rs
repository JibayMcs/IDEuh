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
}

impl PtySession {
    fn stop(&mut self) {
        let _ = self.killer.kill();
        // Processus détachés du terminal compris ; systemd les arrête même si IDEuh se ferme.
        if let Some(scope) = &self.scope {
            scope.request_stop();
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
            let Some(pid) = sessions.get(&id).and_then(|s| s.lock().ok()?.pid) else {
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

    /// Arrête le processus d'un terminal (sans effet s'il est déjà terminé).
    pub fn kill(&self, id: u32) {
        let session = self.sessions.lock().unwrap().remove(&id);
        if let Some(s) = session {
            s.lock().unwrap().stop();
        }
    }

    pub fn kill_all(&self) {
        let mut sessions = self.sessions.lock().unwrap();
        for (_, s) in sessions.drain() {
            s.lock().unwrap().stop();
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
        f(&mut session.lock().unwrap())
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
    state.sessions.lock().unwrap().insert(
        id,
        Arc::new(Mutex::new(PtySession {
            master: pair.master,
            input,
            killer,
            pid,
            scope: scope.clone(),
        })),
    );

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
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if on_event.send(PtyEvent::Output(buf[..n].to_vec())).is_err() {
                        break;
                    }
                }
            }
        }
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
}
