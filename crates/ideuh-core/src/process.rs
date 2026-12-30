//! Lancement des processus courts (git, claude -p, claude mcp list…) : sans terminal de
//! contrôle, avec délai maximal, entrée standard et sortie capturées, annulables.
//! Les processus longs ont leur propre gestion (PTY : pty.rs, serveurs de langage : lsp.rs).

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::error::{Error, Result};

/// Variables qui identifient un processus Claude parent. Si IDEuh est lancé depuis une
/// session Claude (ex. `npm run tauri dev` exécuté par Claude), ses enfants en hériteraient :
/// un `claude` lancé ensuite se croirait sous-session et n'enregistrerait pas son
/// transcript. Les réglages (ANTHROPIC_*, CLAUDE_CODE_EFFORT_LEVEL…) sont conservés.
pub const PARENT_SESSION_VARS: [&str; 15] = [
    "CLAUDECODE",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_SSE_PORT",
    "CLAUDE_SESSION_ID",
    "CLAUDE_PID",
    "CLAUDE_AGENT_SDK_VERSION",
    "CLAUDE_PERMISSION_DIR",
    "CLAUDE_PERMISSION_SAFETY_NET_MS",
    "CLAUDE_USE_STDIN",
];

/// Variables posées par le lanceur de l'AppImage pour IDEuh lui-même (AppRun et greffon GTK
/// de linuxdeploy), retirées des enfants. Héritées, elles cassent les programmes de
/// l'utilisateur : un `python3` lancé par un hook de Claude prenait la bibliothèque standard
/// de l'AppImage (PYTHONHOME) et s'arrêtait sur « No module named 'encodings' ».
const APPIMAGE_ONLY: [&str; 6] = [
    "APPDIR",
    "APPIMAGE",
    "ARGV0",
    "OWD",
    "GTK_THEME",
    "PYTHONDONTWRITEBYTECODE",
];
/// Variables que l'AppImage remplace : dès qu'elles mènent dans l'AppImage, elles sont retirées
/// en entier (le greffon GTK ajoute des dossiers du système aux siens).
const APPIMAGE_OVERRIDES: [&str; 7] = [
    "GSETTINGS_SCHEMA_DIR",
    "GIO_MODULE_DIR",
    "GDK_PIXBUF_MODULE_FILE",
    "GTK_DATA_PREFIX",
    "GTK_EXE_PREFIX",
    "GTK_PATH",
    "GTK_IM_MODULE_FILE",
];
/// Programmes de GStreamer que l'AppImage de Tauri désignait dans son montage.
const APPIMAGE_GST_HELPERS: [&str; 3] = ["GST_PLUGIN_SCANNER_1_0", "GST_PTP_HELPER", "GST_PTP_HELPER_1_0"];
/// Listes de chemins (ou chemin seul) : on n'en retire que ce qui est dans l'AppImage. Les
/// variables `PYTHON*` et `PERL*` sont traitées de même ; `LD_LIBRARY_PATH` : [`library_path_fix`].
const APPIMAGE_PATHS: [&str; 9] = [
    "PATH",
    "XDG_DATA_DIRS",
    "QT_PLUGIN_PATH",
    "GI_TYPELIB_PATH",
    "GST_PLUGIN_SYSTEM_PATH",
    "GST_PLUGIN_SYSTEM_PATH_1_0",
    "GST_PLUGIN_PATH",
    "GST_PLUGIN_PATH_1_0",
    "GST_PLUGIN_SCANNER",
];
/// Variables où un lanceur sauvegarde le `LD_LIBRARY_PATH` d'origine.
const SAVED_LIBRARY_PATH: [&str; 3] = [
    "APPIMAGE_ORIGINAL_LD_LIBRARY_PATH",
    "APPRUN_ORIGINAL_LD_LIBRARY_PATH",
    "LD_LIBRARY_PATH_ORIG",
];

/// Chemin dans le montage d'une AppImage (`/tmp/.mount_<nom>`, ou sous `TMPDIR`).
fn in_appimage_mount(path: &str) -> bool {
    path.split('/').any(|part| part.starts_with(".mount_"))
}

/// `LD_LIBRARY_PATH` sans les entrées pour lesquelles `inside` est vrai ; `None` : rien à changer.
fn library_path_fix(value: &str, inside: impl Fn(&str) -> bool) -> Option<Option<String>> {
    if !value.split(':').any(&inside) {
        return None;
    }
    let kept: Vec<&str> = value.split(':').filter(|e| !e.is_empty() && !inside(e)).collect();
    Some((!kept.is_empty()).then(|| kept.join(":")))
}

/// Environnement des enfants d'une AppImage : (variable, nouvelle valeur ou retrait).
/// Un autre montage d'AppImage compte comme le sien : après la mise à jour depuis la version Tauri,
/// qui relance sans nettoyer son environnement, les variables visent encore l'ancien montage.
/// Sans `APPDIR`, seul `LD_LIBRARY_PATH` est nettoyé : `ideuh --mcp` reçoit les bibliothèques de
/// l'AppImage (voir `mcp::conversation_server`), que ses enfants ne doivent pas hériter.
fn appimage_fixes(env: &[(String, String)]) -> Vec<(String, Option<String>)> {
    let get = |name: &str| env.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str());
    let Some(appdir) = get("APPDIR").map(|d| d.trim_end_matches('/')).filter(|d| !d.is_empty()) else {
        return get("LD_LIBRARY_PATH")
            .and_then(|v| library_path_fix(v, in_appimage_mount))
            .map(|v| ("LD_LIBRARY_PATH".to_string(), v))
            .into_iter()
            .collect();
    };
    let inside = |e: &str| e == appdir || e.starts_with(&format!("{appdir}/"));
    let in_appimage = |e: &str| inside(e) || in_appimage_mount(e);
    let mut fixes: Vec<(String, Option<String>)> = APPIMAGE_ONLY.iter().map(|v| (v.to_string(), None)).collect();
    let saved = SAVED_LIBRARY_PATH.iter().find_map(|v| get(v));
    for (var, value) in env {
        let var = var.as_str();
        if APPIMAGE_ONLY.contains(&var) || (var == "LD_LIBRARY_PATH" && saved.is_some()) {
            continue;
        }
        if var == "LD_LIBRARY_PATH" {
            fixes.extend(library_path_fix(value, in_appimage).map(|v| (var.to_string(), v)));
        } else if APPIMAGE_OVERRIDES.contains(&var) || APPIMAGE_GST_HELPERS.contains(&var) {
            if value.split(':').any(in_appimage) {
                fixes.push((var.to_string(), None));
            }
        } else if APPIMAGE_PATHS.contains(&var) || var.starts_with("PYTHON") || var.starts_with("PERL") {
            // Une variable qui ne mène dans aucune AppImage est celle de l'utilisateur.
            if !value.split(':').any(in_appimage) {
                continue;
            }
            let kept: Vec<&str> = value.split(':').filter(|e| !e.is_empty() && !in_appimage(e)).collect();
            fixes.push((var.to_string(), (!kept.is_empty()).then(|| kept.join(":"))));
        }
    }
    if let Some(saved) = saved {
        let saved =
            library_path_fix(saved, in_appimage).unwrap_or_else(|| (!saved.is_empty()).then(|| saved.to_string()));
        fixes.push(("LD_LIBRARY_PATH".into(), saved));
        fixes.extend(SAVED_LIBRARY_PATH.iter().map(|v| (v.to_string(), None)));
    }
    fixes
}

/// Corrections d'environnement pour tout processus lancé par IDEuh : variables d'une
/// session Claude parente et de l'AppImage.
pub fn child_env_fixes() -> impl Iterator<Item = (&'static str, Option<&'static str>)> {
    static FIXES: std::sync::OnceLock<Vec<(String, Option<String>)>> = std::sync::OnceLock::new();
    let fixes = FIXES.get_or_init(|| {
        let env: Vec<(String, String)> = std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
            .collect();
        appimage_fixes(&env)
    });
    PARENT_SESSION_VARS
        .iter()
        .map(|v| (*v, None))
        .chain(fixes.iter().map(|(k, v)| (k.as_str(), v.as_deref())))
}

/// PATH de l'utilisateur, sans les dossiers de l'AppImage.
pub fn user_path() -> Option<std::ffi::OsString> {
    match child_env_fixes().find(|(k, _)| *k == "PATH") {
        Some((_, value)) => value.map(Into::into),
        None => std::env::var_os("PATH"),
    }
}

/// Environnement de l'utilisateur pour un processus lancé par IDEuh (voir [`child_env_fixes`]).
/// Une variable de l'AppImage déjà fixée sur la commande (PATH des serveurs…) est laissée.
/// Sous Windows, le processus n'ouvre pas de fenêtre de console.
pub fn child_env(cmd: &mut Command) -> &mut Command {
    crate::platform::no_window(cmd);
    let set: Vec<std::ffi::OsString> = cmd.get_envs().map(|(k, _)| k.to_os_string()).collect();
    for (var, value) in child_env_fixes() {
        // Les variables de session Claude ne sont jamais voulues ; les autres peuvent l'être.
        if !PARENT_SESSION_VARS.contains(&var) && set.iter().any(|k| k == var) {
            continue;
        }
        match value {
            Some(v) => cmd.env(var, v),
            None => cmd.env_remove(var),
        };
    }
    cmd
}

/// État d'un [`Cancel`].
#[derive(Clone, Copy, Default)]
struct CancelState {
    /// Processus en cours (0 : supervisé, non signalé ici).
    pid: Option<u32>,
    /// Annulation demandée pour le lancement en cours.
    requested: bool,
    /// Une annulation a été demandée un jour.
    ever: bool,
    /// Un lancement est en préparation (attente des ressources faite ou en cours) : une
    /// annulation reçue avant `started` est gardée, et non perdue dans l'intervalle.
    armed: bool,
    /// Une suite de lancements est en cours ([`Cancel::batch`]) : une annulation reçue entre deux
    /// est gardée et empêche le suivant de démarrer.
    batch: bool,
}

const IDLE: CancelState = CancelState {
    pid: None,
    requested: false,
    ever: false,
    armed: false,
    batch: false,
};

/// Permet d'interrompre un processus en cours depuis un autre thread (bouton « Annuler »).
#[derive(Default)]
pub struct Cancel {
    state: Mutex<CancelState>,
    /// Autre motif de renoncer à une attente ([`Cancel::wait`]) : graphe annulé, par exemple.
    abandon: Option<Box<dyn Fn() -> bool + Send + Sync>>,
}

impl Cancel {
    pub const fn new() -> Self {
        Self {
            state: Mutex::new(IDLE),
            abandon: None,
        }
    }

    /// Les attentes avant lancement sont aussi abandonnées quand `abandon` devient vrai.
    pub fn abandoning_when(abandon: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        Self {
            abandon: Some(Box::new(abandon)),
            ..Self::new()
        }
    }

    /// Attente avant le lancement d'un processus (ressources d'une gate), annulable comme lui :
    /// `f` reçoit de quoi savoir s'il faut renoncer. Le lancement reste armé au retour : une
    /// annulation reçue entre l'attente et [`Cancel::started`] est gardée. L'appelant qui ne
    /// lance finalement rien appelle [`Cancel::finished`].
    pub fn wait<T>(&self, f: impl FnOnce(&dyn Fn() -> bool) -> T) -> T {
        self.state.lock().unwrap().armed = true;
        f(&|| self.requested() || self.abandon.as_ref().is_some_and(|a| a()))
    }

    /// Tue le processus en cours (tout son groupe). Sans effet s'il n'y en a pas, ni de lancement
    /// armé, ni de suite en cours ([`Cancel::batch`]). Un processus supervisé (PID 0 ici) n'est pas signalé : sa supervision relève d'abord
    /// son arbre, puis l'arrête en entier.
    pub fn cancel(&self) {
        let mut state = self.state.lock().unwrap();
        if state.pid.is_some() || state.armed || state.batch {
            state.requested = true;
            state.ever = true;
            // Sous Windows, `finish` tue l'arbre de son Job Object dans sa boucle : le PID, qui
            // peut avoir été réutilisé, n'est jamais visé ici.
            if let Some(pid) = state.pid.filter(|&pid| cfg!(unix) && pid != 0) {
                crate::platform::terminate(pid);
            }
        }
    }

    /// Annulation demandée pour le lancement en cours (ou le prochain d'une suite).
    pub fn requested(&self) -> bool {
        self.state.lock().unwrap().requested
    }

    /// Une annulation a été demandée, même si le processus qu'elle visait est terminé.
    pub fn was_cancelled(&self) -> bool {
        self.state.lock().unwrap().ever
    }

    /// Le processus (0 : supervisé) est lancé. Une annulation déjà reçue le vise.
    fn started(&self, pid: u32) {
        let mut state = self.state.lock().unwrap();
        (state.pid, state.armed) = (Some(pid), false);
    }

    /// Suite de lancements (les gates d'une vérification) : jusqu'à la destruction du garde rendu,
    /// une annulation reçue entre deux lancements est gardée ([`Cancel::requested`]) au lieu
    /// d'être ignorée. Le garde l'efface en fin de suite.
    pub fn batch(&self) -> Batch<'_> {
        self.state.lock().unwrap().batch = true;
        Batch(self)
    }

    /// Fin du lancement (processus terminé, ou rien lancé) : renvoie vrai s'il a été annulé.
    pub fn finished(&self) -> bool {
        let mut state = self.state.lock().unwrap();
        let cancelled = state.requested;
        *state = CancelState {
            pid: None,
            requested: false,
            armed: false,
            ..*state
        };
        cancelled
    }
}

/// Suite de lancements en cours (voir [`Cancel::batch`]).
pub struct Batch<'a>(&'a Cancel);

impl Drop for Batch<'_> {
    fn drop(&mut self) {
        let mut state = self.0.state.lock().unwrap();
        state.batch = false;
        if state.pid.is_none() && !state.armed {
            state.requested = false;
        }
    }
}

pub struct Output {
    pub stdout: String,
    pub stderr: String,
}

/// Processus terminé, avec ou sans succès (voir [`Run::finish`]).
pub struct Finished {
    pub success: bool,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Options d'un lancement : `what` nomme la commande dans les messages d'erreur.
pub struct Run<'a> {
    pub what: &'a str,
    pub timeout: Duration,
    pub stdin: Option<&'a [u8]>,
    pub cancel: Option<&'a Cancel>,
    /// Fichier où recopier la sortie standard au fil de l'eau (suivi en direct).
    pub tee: Option<&'a std::path::Path>,
}

/// Réglages d'un lancement supervisé (voir [`Run::supervise`]).
pub struct Supervision<'a> {
    /// Arrêt après ce temps sans aucune sortie.
    pub idle_timeout: Option<Duration>,
    /// Délai entre SIGTERM et SIGKILL.
    pub kill_grace: Duration,
    /// Limite de mémoire du scope (`tasks.memory_max`, vide = aucune). Sans scope sous Windows.
    #[cfg_attr(windows, allow(dead_code))]
    pub memory_max: String,
    /// Programme qui crée le scope (systemd-run ; un programme absent en test : repli). Sans
    /// scope sous Windows.
    #[cfg_attr(windows, allow(dead_code))]
    pub runner: &'a str,
    /// Description du scope : les ressources que tient la gate, retrouvées au redémarrage d'IDEuh
    /// si elle lui survit (voir resources.rs). Sans scope sous Windows.
    #[cfg_attr(windows, allow(dead_code))]
    pub description: String,
    /// Relâché une fois l'arbre arrêté : avec un scope systemd, seulement quand sa fin est prouvée
    /// (cgroup lu vide ou unité inactive), aussi longtemps qu'il le faut ; sans scope (repli,
    /// Windows), quand les processus connus ont disparu (ressources de la gate : voir resources.rs).
    pub hold: Option<Box<dyn Send>>,
    /// Prévenu tant que `hold` reste tenu après la fin du processus : au retour de
    /// [`Run::supervise`], puis toutes les [`HELD_NOTICE`], avec l'état du dernier arrêt ; enfin
    /// avec `None` quand `hold` est rendu.
    pub on_held: Option<HeldNotice>,
    /// Commande affichée pour nommer la gate qui occupe la file des vérifications.
    pub command: String,
}

/// Avis sur une ressource gardée après la fin de son processus (voir [`Supervision::on_held`]).
pub type HeldNotice = Box<dyn FnMut(&Spawned, Option<&crate::platform::Cleanup>) + Send>;

impl Default for Supervision<'_> {
    fn default() -> Self {
        Self {
            idle_timeout: None,
            kill_grace: crate::platform::DEFAULT_KILL_GRACE,
            memory_max: crate::platform::memory_max(),
            runner: crate::platform::SYSTEMD_RUN,
            description: String::new(),
            hold: None,
            on_held: None,
            command: String::new(),
        }
    }
}

/// Garde de `hold` : l'inscription du scope dure autant que lui (voir [`release`]).
struct Held {
    _hold: Box<dyn Send>,
    _scope: crate::platform::ScopeLease,
}

/// Intervalle entre deux avis d'une ressource toujours tenue (voir [`Supervision::on_held`]).
pub const HELD_NOTICE: Duration = Duration::from_secs(60);

/// Ce qui a mis fin à un processus supervisé.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    /// Il s'est terminé de lui-même.
    Exited,
    /// Délai total dépassé.
    Timeout,
    /// Aucune sortie pendant le délai d'inactivité.
    Idle,
    /// Annulation demandée.
    Cancelled,
}

/// Processus lancé sous supervision.
#[derive(Debug, Clone)]
pub struct Spawned {
    pub pid: u32,
    /// Scope systemd, absent en repli (groupe de processus `pid`).
    pub scope: Option<String>,
    /// Remarque sur le lancement (repli sans scope imposé par la gate), pour son journal.
    pub note: Option<String>,
}

pub struct Supervised {
    pub ending: Ending,
    pub success: bool,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub process: Spawned,
    /// Processus de son arbre encore vivants après SIGKILL.
    pub survivors: Vec<crate::platform::Survivor>,
    /// La fin de tout l'arbre est prouvée ([`crate::platform::Cleanup::confirmed`]) et son suivi
    /// n'a pas échoué.
    pub confirmed: bool,
    /// Le processus a été lancé mais n'a pas pu être suivi jusqu'au bout.
    pub error: Option<String>,
    /// `hold` reste tenu au retour : la fin de l'arbre n'est pas encore prouvée.
    pub held: bool,
}

/// Attente des fils de lecture après la mort du groupe : un orphelin échappé (setsid) peut
/// garder les tubes ouverts, la sortie déjà lue est alors rendue telle quelle.
const READER_GRACE: Duration = Duration::from_millis(500);

impl<'a> Run<'a> {
    pub fn new(what: &'a str, timeout: Duration) -> Self {
        Self {
            what,
            timeout,
            stdin: None,
            cancel: None,
            tee: None,
        }
    }

    pub fn tee(mut self, path: Option<&'a std::path::Path>) -> Self {
        self.tee = path;
        self
    }

    pub fn stdin(mut self, input: &'a [u8]) -> Self {
        self.stdin = Some(input);
        self
    }

    pub fn cancel(mut self, cancel: &'a Cancel) -> Self {
        self.cancel = Some(cancel);
        self
    }

    /// Lance la commande et attend sa fin. Le processus n'a pas de terminal de contrôle
    /// (`setsid`) : ssh, git ou claude ne peuvent pas rester bloqués à demander un mot de
    /// passe. Au-delà du délai, tout son groupe est tué. Une sortie en erreur donne les
    /// dernières lignes de stderr (ou de stdout), celles qui portent l'essentiel.
    pub fn exec(self, cmd: Command) -> Result<Output> {
        let what = self.what;
        let f = self.finish(cmd)?;
        if f.success {
            return Ok(Output {
                stdout: f.stdout,
                stderr: f.stderr,
            });
        }
        let text = if f.stderr.trim().is_empty() {
            &f.stdout
        } else {
            &f.stderr
        };
        let lines: Vec<&str> = text.trim().lines().collect();
        let tail = lines[lines.len().saturating_sub(12)..].join("\n");
        let status = f.code.map_or("interrompu".to_string(), |c| format!("code {c}"));
        Err(Error::msg(format!(
            "{what} : {}",
            if tail.is_empty() { status } else { tail }
        )))
    }

    /// Comme [`Run::exec`], mais une sortie en erreur n'en est pas une : le code et toute la
    /// sortie sont rendus (vérifications des tâches). Délai dépassé et annulation restent
    /// des erreurs.
    ///
    /// Limites connues : la sortie n'est lue que pendant [`READER_GRACE`] après la fin du
    /// processus. Une sortie produite plus tard, par un orphelin qui survit au kill du groupe,
    /// est perdue. Le kill vise le groupe (`pgid` = pid, posé par `setsid`) avant la récolte du
    /// chef (`has_exited` sans `wait`) : son PID reste réservé pendant l'arrêt, donc le numéro
    /// ne peut pas désigner un autre groupe. Sous Windows, le processus est dans un Job Object
    /// (kill-on-close) et c'est le job qui est tué : aucun PID n'est visé.
    pub fn finish(self, mut cmd: Command) -> Result<Finished> {
        let what = self.what;
        child_env(&mut cmd);
        let piped_in = self.stdin.is_some();
        pipes(&mut cmd, piped_in);
        crate::platform::new_group(&mut cmd);
        let (mut child, tree) = crate::platform::spawn_tree(&mut cmd)
            .map_err(|e| Error::msg(format!("{what} : lancement impossible ({e})")))?;
        let pid = child.id();
        if let Some(cancel) = self.cancel {
            cancel.started(pid);
        }
        if let Some(input) = self.stdin {
            let mut pipe = child.stdin.take().unwrap();
            let input = input.to_vec();
            std::thread::spawn(move || {
                let _ = pipe.write_all(&input);
            });
        }
        let last = Arc::new(Mutex::new(Instant::now()));
        let out = read(child.stdout.take().unwrap(), open_tee(self.tee), last.clone());
        let err = read(child.stderr.take().unwrap(), None, last);

        let deadline = Instant::now() + self.timeout;
        let mut timed_out = false;
        // Le chef est seulement repéré (`has_exited`, sans le récolter) : son PID, donc son
        // groupe, reste réservé jusqu'à l'arrêt de l'arbre.
        let polled = loop {
            match crate::platform::has_exited(&mut child) {
                Ok(true) => break Ok(()),
                Ok(false) => {}
                Err(e) => break Err(e),
            }
            if Instant::now() > deadline {
                timed_out = true;
                break Ok(());
            }
            // Sous Windows, l'annulation ne signale rien : c'est ici que le job est tué.
            #[cfg(windows)]
            if self.cancel.is_some_and(Cancel::requested) {
                crate::platform::stop_tree(&tree);
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        // Fin du processus, ou délai dépassé : ce qui reste de son arbre (nœuds MSBuild, serveurs
        // de build…) est tué, sinon il survit au tour et s'accumule. Puis le chef est récolté.
        crate::platform::stop_tree(&tree);
        let status = child.wait();
        let cancelled = self.cancel.is_some_and(Cancel::finished);
        polled?;
        if timed_out {
            return Err(Error::msg(format!(
                "{what} : pas de réponse au bout de {} s",
                self.timeout.as_secs()
            )));
        }
        let status = status?;
        if cancelled && !status.success() {
            return Err(Error::Cancelled);
        }
        Ok(Finished {
            success: status.success(),
            code: status.code(),
            stdout: collect(out),
            stderr: collect(err),
        })
    }

    /// Lance la commande dans son propre scope systemd (en plus de `setsid`) et surveille tout
    /// son arbre. Délai total, inactivité, annulation ou fin normale : tout ce qui reste de
    /// l'arbre reçoit SIGTERM, puis SIGKILL après `kill_grace`, et sa disparition est
    /// vérifiée (`survivors`, `confirmed`). `on_spawn` reçoit le PID et le scope. Une erreur
    /// signifie que rien n'a été lancé ; un échec du suivi après le lancement est rendu dans
    /// [`Supervised::error`], avec l'état du nettoyage.
    pub fn supervise(
        self,
        mut cmd: Command,
        options: Supervision<'_>,
        on_spawn: impl FnOnce(&Spawned),
    ) -> Result<Supervised> {
        let what = self.what;
        child_env(&mut cmd);
        let id = uuid::Uuid::new_v4().simple().to_string();
        cmd.env(crate::platform::GATE_MARKER_VAR, &id);
        pipes(&mut cmd, false);
        crate::platform::new_group(&mut cmd);
        // Inscrit avant le lancement : le scope n'est jamais « sans propriétaire » pendant la vie de sa gate.
        let unit = crate::platform::gate_unit(&id);
        let lease = crate::platform::register_scope(
            &unit,
            crate::gates::current_slot(),
            &crate::gates::current_key(),
            what,
            &options.command,
        );
        #[cfg(unix)]
        let crate::platform::SupervisedChild { mut child, scope, note } = crate::platform::spawn_supervised(
            options.runner,
            &mut cmd,
            &options.memory_max,
            &unit,
            &options.description,
            |c| pipes(c, false),
        )
        .map_err(|e| Error::msg(format!("{what} : lancement impossible ({e})")))?;
        // Sous Windows : pas de scope, l'arbre est le Job Object créé avec le processus.
        #[cfg(windows)]
        let (mut child, job) = crate::platform::spawn_tree(&mut cmd)
            .map_err(|e| Error::msg(format!("{what} : lancement impossible ({e})")))?;
        #[cfg(windows)]
        let (scope, note) = (None, None);
        lease.set_pid(child.id());
        let process = Spawned {
            pid: child.id(),
            scope,
            note,
        };
        if let Some(cancel) = self.cancel {
            cancel.started(0);
        }
        #[cfg(unix)]
        let mut tree = crate::platform::ProcessTree::new(
            process.pid,
            process.scope.clone(),
            format!("{}={id}", crate::platform::GATE_MARKER_VAR),
        );
        #[cfg(windows)]
        let mut tree = crate::platform::ProcessTree::new(job);
        on_spawn(&process);
        let last = Arc::new(Mutex::new(Instant::now()));
        let out = read(child.stdout.take().unwrap(), open_tee(self.tee), last.clone());
        let err = read(child.stderr.take().unwrap(), None, last.clone());

        let deadline = Instant::now() + self.timeout;
        let ending = loop {
            match crate::platform::has_exited(&mut child) {
                Ok(true) => break Ok(Ending::Exited),
                Ok(false) => {}
                Err(e) => break Err(e),
            }
            tree.note_cgroup();
            if self.cancel.is_some_and(Cancel::requested) {
                break Ok(Ending::Cancelled);
            }
            if Instant::now() > deadline {
                break Ok(Ending::Timeout);
            }
            if options
                .idle_timeout
                .is_some_and(|idle| last.lock().unwrap().elapsed() > idle)
            {
                break Ok(Ending::Idle);
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        // Avant de récolter le processus : son PID reste réservé pendant le nettoyage.
        let cleanup = tree.stop(options.kill_grace);
        // Un survivant bloqué (état D) peut être le processus lui-même : ne pas l'attendre.
        let status = if cleanup.survivors.is_empty() {
            Some(child.wait())
        } else {
            let status = child.try_wait().transpose();
            if status.is_none() {
                std::thread::spawn(move || child.wait());
            }
            status
        };
        tree.leader_reaped();
        let cancelled = self.cancel.is_some_and(Cancel::finished);
        // Avec `hold`, l'inscription (`lease`) passe au garde et dure jusqu'à la fin prouvée de
        // l'arbre. Sans, elle reste ici et cesse à la sortie de cette fonction, que l'arrêt de
        // l'arbre soit prouvé ou non (les gates passent toujours `hold`).
        let held = match options.hold {
            Some(hold) => release(
                Box::new(Held {
                    _hold: hold,
                    _scope: lease,
                }),
                tree,
                &cleanup,
                process.clone(),
                options.on_held,
            ),
            None => false,
        };
        let mut error = None;
        let mut ending = ending.unwrap_or_else(|e| {
            error = Some(e.to_string());
            Ending::Exited
        });
        let status = status.transpose().unwrap_or_else(|e| {
            error.get_or_insert(e.to_string());
            None
        });
        let success = error.is_none() && status.is_some_and(|s| s.success());
        // Annulé pendant qu'il s'arrêtait en erreur : c'est une annulation.
        if cancelled && ending == Ending::Exited && !success {
            ending = Ending::Cancelled;
        }
        Ok(Supervised {
            ending,
            success: success && ending == Ending::Exited,
            code: status.and_then(|s| s.code()),
            stdout: collect(out),
            stderr: collect(err),
            process,
            confirmed: cleanup.confirmed && error.is_none(),
            survivors: cleanup.survivors,
            error,
            held,
        })
    }
}

/// Rend `hold` quand l'arbre de `process` est arrêté ; renvoie vrai s'il reste tenu, surveillé en
/// arrière-plan. Avec un scope, seulement quand sa fin est prouvée, sans limite de temps ; si
/// IDEuh s'arrête avant, l'instance suivante arrête le scope orphelin et, faute de preuve,
/// reprend ses ressources d'après sa description (voir resources.rs, `recover_orphans`).
/// Sans scope (`scoped` faux : repli, Windows), dès que les processus connus ont disparu : un
/// processus détaché hors de leur vue peut alors garder la ressource. C'est une exception
/// validée et documentée (README), signalée par un nettoyage dit « partiel » sous Linux.
fn release(
    hold: Box<dyn Send>,
    mut tree: crate::platform::ProcessTree,
    cleanup: &crate::platform::Cleanup,
    process: Spawned,
    mut notice: Option<HeldNotice>,
) -> bool {
    let scoped = process.scope.is_some();
    let settled = move |c: &crate::platform::Cleanup| c.survivors.is_empty() && (c.confirmed || !scoped);
    if settled(cleanup) {
        drop(hold);
        return false;
    }
    if let Some(n) = notice.as_mut() {
        n(&process, Some(cleanup));
    }
    let mut last = Instant::now();
    // Surveillance en arrière-plan, SIGKILL renvoyé à chaque tour.
    crate::resources::hold_until(hold, move || {
        let c = tree.stop(Duration::ZERO);
        if settled(&c) {
            if let Some(n) = notice.as_mut() {
                n(&process, None);
            }
            return true;
        }
        if last.elapsed() >= HELD_NOTICE {
            last = Instant::now();
            if let Some(n) = notice.as_mut() {
                n(&process, Some(&c));
            }
        }
        false
    });
    true
}

fn pipes(cmd: &mut Command, input: bool) {
    cmd.stdin(if input { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
}

fn open_tee(path: Option<&std::path::Path>) -> Option<std::fs::File> {
    path.and_then(|p| std::fs::OpenOptions::new().create(true).append(true).open(p).ok())
}

/// Lecture d'un tube en parallèle (un tube plein bloquerait le processus), recopiée à mesure
/// dans `tee` s'il y en a un ; `last` retient l'heure de la dernière sortie.
fn read(mut r: impl Read + Send + 'static, mut tee: Option<std::fs::File>, last: Arc<Mutex<Instant>>) -> Reader {
    let buf = Arc::new(Mutex::new(Vec::new()));
    let (done, wait) = std::sync::mpsc::channel();
    let shared = buf.clone();
    std::thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        while let Ok(n) = r.read(&mut chunk) {
            if n == 0 {
                break;
            }
            *last.lock().unwrap() = Instant::now();
            shared.lock().unwrap().extend_from_slice(&chunk[..n]);
            if let Some(tee) = tee.as_mut() {
                let _ = tee.write_all(&chunk[..n]);
            }
        }
        let _ = done.send(());
    });
    (buf, wait)
}

type Reader = (Arc<Mutex<Vec<u8>>>, std::sync::mpsc::Receiver<()>);

/// Sortie d'un fil de lecture ; si un orphelin hors du groupe garde le tube ouvert, on
/// n'attend que [`READER_GRACE`] et on rend ce qui a été lu.
fn collect((buf, wait): Reader) -> String {
    let _ = wait.recv_timeout(READER_GRACE);
    let bytes = buf.lock().unwrap();
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tee_copies_stdout_while_running() {
        let file = std::env::temp_dir().join(format!("ideuh-tee-{}", uuid::Uuid::new_v4()));
        std::fs::write(&file, "avant\n").unwrap();
        let f = Run::new("t", Duration::from_secs(5))
            .tee(Some(&file))
            .finish(sh("echo un; echo deux >&2; echo trois"))
            .unwrap();
        assert_eq!(f.stdout, "un\ntrois\n");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "avant\nun\ntrois\n");
        std::fs::remove_file(file).unwrap();
    }

    fn sh(script: &str) -> Command {
        let mut cmd = crate::platform::sh();
        cmd.args(["-c", script]);
        cmd
    }

    fn vars(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(k, v)| (k.to_string(), v.replace("APP", "/tmp/.mount_ideuhX")))
            .collect()
    }

    #[test]
    fn appimage_env_is_removed_for_children() {
        let env = vars(&[
            ("APPDIR", "APP"),
            ("APPIMAGE", "/home/u/IDEuh.AppImage"),
            ("OWD", "/home/u"),
            ("ARGV0", "ideuh"),
            ("PATH", "APP/usr/bin/:APP/bin/:/home/u/.cargo/bin:/usr/bin"),
            ("LD_LIBRARY_PATH", "APP/usr/lib/:/opt/cuda/lib64"),
            ("XDG_DATA_DIRS", "APP/usr/share/:/usr/share:/usr/local/share"),
            ("GDK_PIXBUF_MODULE_FILE", "APP//usr/lib/gdk-pixbuf-2.0/loaders.cache"),
            ("GIO_MODULE_DIR", "APP/usr/lib/gio/modules"),
            ("GTK_PATH", "APP//usr/lib/gtk-3.0:/usr/lib64/gtk-3.0"),
            ("GSETTINGS_SCHEMA_DIR", "APP//usr/share/glib-2.0/schemas"),
            ("PYTHONHOME", "APP/usr/"),
            ("PYTHONPATH", "APP/usr/share/pyshared/:/home/u/py"),
            ("PYTHONDONTWRITEBYTECODE", "1"),
            ("PYTHONSTARTUP", "/home/u/.pythonrc"),
            ("PERLLIB", "APP/usr/share/perl5/:"),
            ("PERL5LIB", "APP/usr/lib/perl5"),
        ]);
        let fixes = appimage_fixes(&env);
        let get = |k: &str| fixes.iter().find(|(v, _)| v == k).map(|(_, v)| v.clone());
        for var in [
            "APPDIR",
            "APPIMAGE",
            "OWD",
            "ARGV0",
            "GDK_PIXBUF_MODULE_FILE",
            "GIO_MODULE_DIR",
            "GTK_PATH",
            "GSETTINGS_SCHEMA_DIR",
            "PYTHONHOME",
            "PYTHONDONTWRITEBYTECODE",
            "PERLLIB",
            "PERL5LIB",
        ] {
            assert_eq!(get(var), Some(None), "{var}");
        }
        assert_eq!(get("PATH"), Some(Some("/home/u/.cargo/bin:/usr/bin".into())));
        assert_eq!(get("LD_LIBRARY_PATH"), Some(Some("/opt/cuda/lib64".into())));
        assert_eq!(get("XDG_DATA_DIRS"), Some(Some("/usr/share:/usr/local/share".into())));
        assert_eq!(get("PYTHONPATH"), Some(Some("/home/u/py".into())));
        assert_eq!(get("PYTHONSTARTUP"), None, "celle de l'utilisateur");
        assert_eq!(
            appimage_fixes(&env[1..]),
            [("LD_LIBRARY_PATH".to_string(), Some("/opt/cuda/lib64".to_string()))],
            "sans APPDIR : seules les bibliothèques de l'AppImage sont retirées"
        );
    }

    /// Serveur `ideuh --mcp` : `LD_LIBRARY_PATH` de l'AppImage, sans `APPDIR`.
    #[test]
    fn appimage_libraries_are_removed_without_appdir() {
        let fixed = |value: &str| appimage_fixes(&vars(&[("LD_LIBRARY_PATH", value)]));
        let set = |value: Option<&str>| vec![("LD_LIBRARY_PATH".to_string(), value.map(String::from))];
        assert_eq!(
            fixed("APP/usr/lib/:/opt/lib:APP:/usr/lib"),
            set(Some("/opt/lib:/usr/lib"))
        );
        assert_eq!(fixed("APP/usr/lib"), set(None));
        assert_eq!(fixed("APP/usr/lib/:"), set(None), "variable vide : retirée");
        assert_eq!(fixed("/var/tmp/.mount_autreY/usr/lib"), set(None), "autre TMPDIR");
        assert_eq!(fixed("/opt/lib:/home/u/mount_x/lib"), [], "celle de l'utilisateur");
        // APPDIR connu, hors d'un montage (AppImage extraite) : son dossier et les montages.
        let fixes = appimage_fixes(&vars(&[
            ("APPDIR", "/opt/ideuh/"),
            ("LD_LIBRARY_PATH", "/opt/ideuh/usr/lib:APP/usr/lib:/opt/ideuh-libs"),
        ]));
        assert!(fixes.contains(&("LD_LIBRARY_PATH".to_string(), Some("/opt/ideuh-libs".to_string()))));
    }

    /// Mise à jour depuis la version Tauri : `APPDIR` est le nouveau montage, les variables de
    /// l'ancien AppRun visent toujours l'ancien.
    #[test]
    fn appimage_env_of_a_previous_mount_is_removed() {
        let env = vars(&[
            ("APPDIR", "/tmp/.mount_neuf"),
            ("PYTHONHOME", "/tmp/.mount_ancien/usr/"),
            (
                "PATH",
                "/tmp/.mount_ancien/usr/bin/:/home/u/.cargo/bin:/tmp/.mount_ancien/bin/:/usr/bin",
            ),
            (
                "XDG_DATA_DIRS",
                "/tmp/.mount_ancien/usr/share/:/usr/share:/home/u/share",
            ),
            ("GTK_PATH", "/tmp/.mount_ancien//usr/lib/gtk-3.0:/usr/lib64/gtk-3.0"),
            (
                "GST_PLUGIN_SCANNER_1_0",
                "/tmp/.mount_ancien/usr/lib/gst-plugin-scanner",
            ),
            ("GST_PTP_HELPER_1_0", "/tmp/.mount_ancien/usr/lib/gst-ptp-helper"),
            ("PERLLIB", "/tmp/.mount_ancien/usr/share/perl5/:"),
            ("PYTHONSTARTUP", "/home/u/.pythonrc"),
            ("GTK_IM_MODULE_FILE", "/home/u/immodules.cache"),
        ]);
        let fixes = appimage_fixes(&env);
        let get = |k: &str| fixes.iter().find(|(v, _)| v == k).map(|(_, v)| v.clone());
        for var in [
            "PYTHONHOME",
            "GTK_PATH",
            "GST_PLUGIN_SCANNER_1_0",
            "GST_PTP_HELPER_1_0",
            "PERLLIB",
        ] {
            assert_eq!(get(var), Some(None), "{var}");
        }
        assert_eq!(get("PATH"), Some(Some("/home/u/.cargo/bin:/usr/bin".into())));
        assert_eq!(get("XDG_DATA_DIRS"), Some(Some("/usr/share:/home/u/share".into())));
        assert_eq!(get("PYTHONSTARTUP"), None, "celle de l'utilisateur");
        assert_eq!(get("GTK_IM_MODULE_FILE"), None, "celle de l'utilisateur");
    }

    #[test]
    fn appimage_restores_the_saved_library_path() {
        let fixed = |saved: &str| {
            let env = vars(&[
                ("APPDIR", "APP"),
                ("LD_LIBRARY_PATH", "APP/usr/lib"),
                ("LD_LIBRARY_PATH_ORIG", saved),
            ]);
            let fixes = appimage_fixes(&env);
            let values: Vec<Option<String>> = fixes
                .into_iter()
                .filter(|(k, _)| k == "LD_LIBRARY_PATH")
                .map(|(_, v)| v)
                .collect();
            values
        };
        assert_eq!(fixed("/opt/lib"), [Some("/opt/lib".to_string())]);
        assert_eq!(fixed(""), [None]);
        assert_eq!(fixed("/tmp/.mount_autreY/lib:/opt/lib"), [Some("/opt/lib".to_string())]);
    }

    #[test]
    fn captures_output_and_stdin() {
        let out = Run::new("cat", Duration::from_secs(5))
            .stdin(b"bonjour")
            .exec(sh("cat"))
            .unwrap();
        assert_eq!(out.stdout, "bonjour");
    }

    #[test]
    fn failure_reports_last_lines() {
        let err = Run::new("essai", Duration::from_secs(5))
            .exec(sh("echo début >&2; echo erreur finale >&2; exit 3"))
            .err()
            .unwrap()
            .to_string();
        assert!(err.starts_with("essai : "), "{err}");
        assert!(err.ends_with("erreur finale"), "{err}");
    }

    #[test]
    fn finish_keeps_failures() {
        let f = Run::new("essai", Duration::from_secs(5))
            .finish(sh("echo sortie; echo erreur >&2; exit 3"))
            .unwrap();
        assert!(!f.success);
        assert_eq!(f.code, Some(3));
        assert_eq!((f.stdout.as_str(), f.stderr.as_str()), ("sortie\n", "erreur\n"));
    }

    #[test]
    fn timeout_kills_the_group() {
        let started = Instant::now();
        let err = Run::new("lent", Duration::from_millis(300))
            .exec(sh("sleep 5 & sleep 5"))
            .err()
            .unwrap();
        assert!(err.to_string().contains("pas de réponse"));
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[cfg(unix)]
    fn alive_matching(pattern: &str) -> bool {
        Command::new("pgrep")
            .args(["-f", pattern])
            .stdout(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    #[cfg(unix)]
    #[test]
    fn finish_kills_detached_children() {
        let marker = format!("301.{}", uuid::Uuid::new_v4().as_u128() % 100000);
        let started = Instant::now();
        let f = Run::new("orphelin", Duration::from_secs(20))
            .finish(sh(&format!("sleep {marker} & echo fini")))
            .unwrap();
        assert!(f.success);
        assert_eq!(f.stdout, "fini\n");
        assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
        std::thread::sleep(Duration::from_millis(200));
        assert!(!alive_matching(&format!("sleep {marker}")), "orphelin encore en vie");
    }

    /// Commande cmd : un petit-fils détaché (`start /B`) écrit `file` 4 s plus tard, pendant que le
    /// processus principal se termine (`tail`) ou dure. Tué avec le job, il n'écrit jamais.
    #[cfg(windows)]
    fn detached_writer(file: &std::path::Path, tail: &str) -> Command {
        use std::os::windows::process::CommandExt;
        let mut cmd = Command::new("cmd");
        cmd.raw_arg(format!(
            r#"/C start "" /B cmd /C "ping -n 5 127.0.0.1 >NUL & echo tard>{}" & {tail}"#,
            file.display()
        ));
        cmd
    }

    #[cfg(windows)]
    #[test]
    fn finish_kills_detached_children() {
        let file = std::env::temp_dir().join(format!("ideuh-job-{}.txt", uuid::Uuid::new_v4().simple()));
        let started = Instant::now();
        let f = Run::new("orphelin", Duration::from_secs(20))
            .finish(detached_writer(&file, "echo fini"))
            .unwrap();
        assert!(f.success);
        assert!(f.stdout.contains("fini"), "{:?}", f.stdout);
        assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
        // Le petit-fils écrirait vers la 4e seconde : après 6 s, le job l'a tué.
        std::thread::sleep(Duration::from_secs(6));
        assert!(!file.exists(), "orphelin toujours en vie : le job n'a pas tué l'arbre");
    }

    #[cfg(windows)]
    #[test]
    fn supervised_timeout_kills_the_whole_tree() {
        let file = std::env::temp_dir().join(format!("ideuh-job-{}.txt", uuid::Uuid::new_v4().simple()));
        let s = Run::new("long", Duration::from_secs(1))
            .supervise(
                detached_writer(&file, "ping -n 30 127.0.0.1 >NUL"),
                Supervision {
                    runner: "",
                    ..Supervision::default()
                },
                |_| {},
            )
            .unwrap();
        assert_eq!(s.ending, Ending::Timeout);
        assert!(s.survivors.is_empty(), "{:?}", s.survivors);
        std::thread::sleep(Duration::from_secs(6));
        assert!(!file.exists(), "orphelin toujours en vie : le job n'a pas tué l'arbre");
    }

    #[test]
    fn cancel_from_another_thread() {
        static CANCEL: Cancel = Cancel::new();
        let handle = std::thread::spawn(|| {
            Run::new("long", Duration::from_secs(10))
                .cancel(&CANCEL)
                .exec(sh("sleep 5"))
        });
        std::thread::sleep(Duration::from_millis(300));
        CANCEL.cancel();
        assert_eq!(handle.join().unwrap().err().unwrap().to_string(), "annulé");
        // Sans processus en cours, annuler ne fait rien.
        CANCEL.cancel();
    }

    /// Annulation reçue entre l'attente des ressources et le lancement : gardée, pas perdue.
    #[test]
    fn cancel_in_the_gap_before_launch_is_kept() {
        let cancel = Cancel::new();
        cancel.cancel();
        assert!(!cancel.requested(), "sans lancement armé : rien à annuler");
        cancel.wait(|_| ());
        cancel.cancel();
        cancel.started(0);
        assert!(cancel.requested());
        assert!(cancel.finished());
        assert!(!cancel.requested() && cancel.was_cancelled());
        // Un lancement suivant n'hérite pas de l'annulation.
        cancel.wait(|_| ());
        cancel.started(0);
        assert!(!cancel.requested());
        assert!(!cancel.finished());
    }

    /// Annulation reçue entre deux lancements d'une suite : gardée pour le suivant.
    #[test]
    fn cancel_between_launches_of_a_batch_is_kept() {
        let cancel = Cancel::new();
        {
            let _batch = cancel.batch();
            cancel.wait(|_| ());
            cancel.started(0);
            assert!(!cancel.finished());
            cancel.cancel();
            assert!(cancel.requested() && cancel.was_cancelled());
            assert!(cancel.wait(|cancelled| cancelled()), "la suivante doit renoncer");
            assert!(cancel.finished());
        }
        // Hors de la suite : plus rien de gardé.
        cancel.cancel();
        assert!(!cancel.requested());
    }

    /// Scope dont ni `/proc` ni systemctl ne donnent le cgroup : rien n'est confirmé, et la
    /// ressource reste tenue, avis à l'appui, tant que la fin n'est pas prouvée. Sans scope
    /// (repli), elle est rendue dès que les processus connus ont disparu.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_unresolved_scope_is_not_confirmed_and_keeps_the_resource() {
        struct Held(Arc<Mutex<bool>>);
        impl Drop for Held {
            fn drop(&mut self) {
                *self.0.lock().unwrap() = true;
            }
        }
        let tree = |scope: Option<&str>| {
            let mut child = Command::new("true").spawn().unwrap();
            let process = Spawned {
                pid: child.id(),
                scope: scope.map(String::from),
                note: None,
            };
            child.wait().unwrap();
            let mut tree =
                crate::platform::ProcessTree::new(process.pid, process.scope.clone(), "IDEUH_GATE_RUN=inconnu".into())
                    .with_systemctl("false");
            tree.leader_reaped();
            (tree, process)
        };
        let (mut scoped, process) = tree(Some("ideuh-gate-0-inconnu.scope"));
        let cleanup = scoped.stop(Duration::ZERO);
        assert!(cleanup.survivors.is_empty() && !cleanup.confirmed, "{cleanup:?}");
        let released = Arc::new(Mutex::new(false));
        let notices = Arc::new(Mutex::new(Vec::new()));
        let seen = notices.clone();
        let held = release(
            Box::new(Held(released.clone())),
            scoped,
            &cleanup,
            process,
            Some(Box::new(move |_, c| seen.lock().unwrap().push(c.is_some()))),
        );
        assert!(held);
        std::thread::sleep(Duration::from_secs(3));
        assert!(!*released.lock().unwrap(), "rendue sans preuve");
        assert_eq!(*notices.lock().unwrap(), [true], "avis « toujours tenue » attendu");

        let (mut bare, process) = tree(None);
        let cleanup = bare.stop(Duration::ZERO);
        let released = Arc::new(Mutex::new(false));
        assert!(!release(
            Box::new(Held(released.clone())),
            bare,
            &cleanup,
            process,
            None
        ));
        assert!(
            *released.lock().unwrap(),
            "repli : rendue une fois les processus connus disparus"
        );
    }

    /// Les deux façons de superviser : scope systemd (s'il est disponible) et repli.
    #[cfg(target_os = "linux")]
    fn runners() -> Vec<&'static str> {
        let mut runners = vec!["ideuh-systemd-run-absent"];
        if crate::platform::scope_available(crate::platform::SYSTEMD_RUN, "") {
            runners.push(crate::platform::SYSTEMD_RUN);
        } else {
            eprintln!("scope ignoré : systemd-run --user --scope indisponible sur ce système");
        }
        runners
    }

    #[cfg(target_os = "linux")]
    fn supervision(runner: &'static str) -> Supervision<'static> {
        Supervision {
            kill_grace: Duration::from_secs(1),
            memory_max: String::new(),
            runner,
            ..Default::default()
        }
    }

    /// Durée de `sleep` unique, pour retrouver les processus d'un essai.
    #[cfg(target_os = "linux")]
    fn marker() -> String {
        format!("1000.{}", uuid::Uuid::new_v4().as_u128() % 1_000_000_000)
    }

    #[cfg(target_os = "linux")]
    fn assert_gone(marker: &str) {
        assert!(
            !alive_matching(&format!("sleep {marker}")),
            "processus encore en vie : sleep {marker}"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn supervised_normal_exit() {
        for runner in runners() {
            let s = Run::new("t", Duration::from_secs(20))
                .supervise(sh("echo un; echo deux >&2; exit 3"), supervision(runner), |_| {})
                .unwrap();
            assert_eq!((s.ending, s.success, s.code), (Ending::Exited, false, Some(3)));
            assert_eq!((s.stdout.as_str(), s.stderr.as_str()), ("un\n", "deux\n"));
            assert!(s.survivors.is_empty() && s.error.is_none());
            assert_eq!(s.process.scope.is_some(), runner == crate::platform::SYSTEMD_RUN);
            // Confirmé avec un scope (cgroup lu vide), jamais sans.
            assert_eq!(s.confirmed, s.process.scope.is_some());
            if let Some(scope) = &s.process.scope {
                assert!(
                    scope.starts_with(&format!("ideuh-gate-{}-", std::process::id())),
                    "{scope}"
                );
            }
        }
    }

    /// Le bug d'origine : `timeout` se met dans son propre groupe, hors du groupe de la gate.
    #[cfg(target_os = "linux")]
    #[test]
    fn supervised_timeout_kills_the_whole_tree() {
        for runner in runners() {
            let (a, b, c) = (marker(), marker(), marker());
            // `timeout` (autre groupe), `setsid` (autre session), puis sans l'environnement.
            let script = format!("setsid sleep {b} & env -i setsid sleep {c} & timeout 600 sh -c 'sleep {a}'");
            let started = Instant::now();
            let s = Run::new("lent", Duration::from_secs(1))
                .supervise(sh(&script), supervision(runner), |_| {})
                .unwrap();
            assert_eq!(s.ending, Ending::Timeout);
            assert!(!s.success);
            assert!(s.survivors.is_empty(), "{:?}", s.survivors);
            assert!(started.elapsed() < Duration::from_secs(8), "{:?}", started.elapsed());
            for m in [a, b, c] {
                assert_gone(&m);
            }
        }
    }

    /// Descendants restés après une fin normale, hors du groupe et de la session.
    #[cfg(target_os = "linux")]
    #[test]
    fn supervised_exit_kills_remaining_descendants() {
        for runner in runners() {
            let (a, b) = (marker(), marker());
            let script = format!("setsid sleep {a} & timeout 600 sleep {b} & sleep 0.3; echo fini");
            let started = Instant::now();
            let s = Run::new("orphelins", Duration::from_secs(20))
                .supervise(sh(&script), supervision(runner), |_| {})
                .unwrap();
            assert!(s.success);
            assert_eq!(s.stdout, "fini\n");
            assert!(s.survivors.is_empty(), "{:?}", s.survivors);
            assert!(started.elapsed() < Duration::from_secs(8), "{:?}", started.elapsed());
            assert_gone(&a);
            assert_gone(&b);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn supervised_sigterm_then_sigkill() {
        for runner in runners() {
            // SIGTERM traité : le processus fait son ménage.
            let m = marker();
            let s = Run::new("poli", Duration::from_secs(1))
                .supervise(
                    sh(&format!("trap 'echo adieu; exit 0' TERM; sleep {m} & wait")),
                    supervision(runner),
                    |_| {},
                )
                .unwrap();
            assert_eq!((s.ending, s.success), (Ending::Timeout, false));
            assert!(s.stdout.contains("adieu"), "{}", s.stdout);
            assert_gone(&m);
            // SIGTERM ignoré par tout l'arbre : SIGKILL après kill_grace.
            let m = marker();
            let started = Instant::now();
            let s = Run::new("sourd", Duration::from_secs(1))
                .supervise(
                    sh(&format!("trap '' TERM; setsid sleep {m} & sleep {m}")),
                    supervision(runner),
                    |_| {},
                )
                .unwrap();
            assert_eq!(s.ending, Ending::Timeout);
            assert!(s.survivors.is_empty(), "{:?}", s.survivors);
            let elapsed = started.elapsed();
            assert!(
                elapsed >= Duration::from_secs(2) && elapsed < Duration::from_secs(9),
                "{elapsed:?}"
            );
            assert_gone(&m);
        }
    }

    /// Plusieurs Mo sur les deux sorties : rien ne bloque.
    #[cfg(target_os = "linux")]
    #[test]
    fn supervised_large_output() {
        for runner in runners() {
            let script = "head -c 3000000 /dev/zero | tr '\\0' a; head -c 3000000 /dev/zero | tr '\\0' b >&2";
            let s = Run::new("gros", Duration::from_secs(30))
                .supervise(sh(script), supervision(runner), |_| {})
                .unwrap();
            assert!(s.success);
            assert_eq!((s.stdout.len(), s.stderr.len()), (3_000_000, 3_000_000));
        }
    }

    /// Un processus impossible à rattacher à la gate (autre session, environnement vidé, parent
    /// mort) garde le tube : la gate se termine quand même. Sans scope systemd, rien ne le
    /// reconnaît : il survit, et le nettoyage n'est pas confirmé (jamais « confirmé » sans scope).
    #[cfg(target_os = "linux")]
    #[test]
    fn supervised_orphan_holding_the_pipe_does_not_hang() {
        let m = marker();
        let started = Instant::now();
        let s = Run::new("tube", Duration::from_secs(20))
            .supervise(
                sh(&format!("(env -i setsid sleep {m} &); sleep 0.3; echo fini")),
                supervision("ideuh-systemd-run-absent"),
                |_| {},
            )
            .unwrap();
        assert!(s.success);
        assert_eq!(s.stdout, "fini\n");
        assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
        assert!(s.process.scope.is_none());
        assert!(
            s.survivors.is_empty(),
            "non reconnu, donc non listé : {:?}",
            s.survivors
        );
        // Son sort : il n'a pas été atteint, il vit encore. Le test le nettoie lui-même.
        assert!(
            alive_matching(&format!("sleep {m}")),
            "orphelin échappé arrêté sans être reconnu"
        );
        let _ = Command::new("pkill").args(["-f", &format!("sleep {m}")]).status();
    }

    /// Un processus étranger à la gate (même utilisateur, hors gate) reste intact après un arrêt.
    #[cfg(target_os = "linux")]
    #[test]
    fn supervised_stop_spares_foreign_processes() {
        for runner in runners() {
            let (a, m) = (marker(), marker());
            let mut foreign = Command::new("sleep").arg(&m).spawn().unwrap();
            let s = Run::new("lent", Duration::from_secs(1))
                .supervise(sh(&format!("sleep {a}")), supervision(runner), |_| {})
                .unwrap();
            assert_eq!(s.ending, Ending::Timeout);
            assert_gone(&a);
            assert!(
                foreign.try_wait().unwrap().is_none(),
                "processus étranger à la gate arrêté"
            );
            foreign.kill().unwrap();
            foreign.wait().unwrap();
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn supervised_cancel() {
        for runner in runners() {
            let cancel = Cancel::new();
            let m = marker();
            let s = std::thread::scope(|scope| {
                let handle = scope.spawn(|| {
                    Run::new("long", Duration::from_secs(20)).cancel(&cancel).supervise(
                        sh(&format!("setsid sleep {m} & sleep {m}")),
                        supervision(runner),
                        |_| {},
                    )
                });
                std::thread::sleep(Duration::from_millis(500));
                cancel.cancel();
                handle.join().unwrap().unwrap()
            });
            assert_eq!(s.ending, Ending::Cancelled);
            assert!(s.survivors.is_empty(), "{:?}", s.survivors);
            assert_gone(&m);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn supervised_idle_timeout() {
        for runner in runners() {
            let idle = || Supervision {
                idle_timeout: Some(Duration::from_secs(1)),
                ..supervision(runner)
            };
            // Une sortie régulière repousse l'échéance.
            let s = Run::new("bavard", Duration::from_secs(20))
                .supervise(sh("for i in 1 2 3 4 5; do echo $i; sleep 0.4; done"), idle(), |_| {})
                .unwrap();
            assert_eq!((s.ending, s.success), (Ending::Exited, true));
            let m = marker();
            let s = Run::new("muet", Duration::from_secs(20))
                .supervise(sh(&format!("echo début; sleep {m}")), idle(), |_| {})
                .unwrap();
            assert_eq!(s.ending, Ending::Idle);
            assert_eq!(s.stdout, "début\n");
            assert_gone(&m);
        }
    }

    #[test]
    fn strips_parent_session_vars() {
        let mut cmd = sh("echo \"[$CLAUDECODE][$HOME]\"");
        cmd.env("CLAUDECODE", "1");
        child_env(&mut cmd);
        let out = Run::new("env", Duration::from_secs(5)).exec(cmd).unwrap();
        assert!(out.stdout.starts_with("[]["), "{}", out.stdout);
    }
}
