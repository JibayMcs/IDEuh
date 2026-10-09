//! Processus des serveurs de langage : lancement (copie gérée par IDEuh, ou celle du système
//! sur option), relais des messages JSON-RPC (`Content-Length`) vers l'interface, arrêt.
//!
//! Chaque serveur tourne dans son propre groupe de processus : jdtls, csharp-ls ou le serveur
//! Kotlin lancent des sous-processus, qu'on arrête avec lui.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use sha2::Digest;
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, State};

use crate::error::{Error, Result};
use crate::framed::read_message;
use crate::guard;
use crate::settings::SettingsState;
use crate::toolchain::{self, Language};

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "data")]
pub enum LspEvent {
    /// Message JSON-RPC complet reçu du serveur.
    Message(String),
    /// Ligne écrite par le serveur sur sa sortie d'erreur (journal).
    Log(String),
    Exit {
        code: Option<i32>,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LspStarted {
    pub id: u32,
    pub server: String,
    /// Copie gérée par IDEuh (false = serveur du système, sur option).
    pub managed: bool,
    pub initialization_options: serde_json::Value,
}

struct Launch {
    program: PathBuf,
    args: Vec<OsString>,
    env: Vec<(&'static str, OsString)>,
    server: String,
    managed: bool,
    init: serde_json::Value,
}

struct Server {
    stdin: ChildStdin,
    pgid: i32,
}

#[derive(Default)]
pub struct LspManager {
    next_id: AtomicU32,
    servers: Mutex<HashMap<u32, Arc<Mutex<Server>>>>,
    owners: Mutex<HashMap<u32, String>>,
}

/// Diagnostic : `IDEUH_TRACE_LSP=1` affiche les messages échangés avec les serveurs.
fn trace(id: u32, dir: &str, msg: &str) {
    if std::env::var_os("IDEUH_TRACE_LSP").is_some() {
        let short: String = msg.chars().take(300).collect();
        eprintln!("[lsp {id}] {dir} {short}");
    }
}

fn kill_group(pgid: i32) {
    // SAFETY : simple envoi de signal ; pgid > 0 garantit qu'on ne vise pas notre propre groupe.
    if pgid > 0 {
        unsafe {
            libc::kill(-pgid, libc::SIGTERM);
        }
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(3));
            unsafe {
                libc::kill(-pgid, libc::SIGKILL);
            }
        });
    }
}

impl LspManager {
    /// Onglet qui a lancé ce processus (fermé ou rechargé : le processus s'arrête).
    pub fn own(&self, id: u32, label: &str) {
        self.owners.lock().unwrap().insert(id, label.to_string());
    }

    /// Arrête les processus lancés par un onglet.
    pub fn kill_owned(&self, label: &str) {
        let ids: Vec<u32> = {
            let mut owners = self.owners.lock().unwrap();
            let ids: Vec<u32> = owners.iter().filter(|(_, l)| *l == label).map(|(id, _)| *id).collect();
            for id in &ids {
                owners.remove(id);
            }
            ids
        };
        for id in ids {
            self.kill_one(id);
        }
    }

    fn kill_one(&self, id: u32) {
        if let Some(s) = self.servers.lock().unwrap().remove(&id) {
            kill_group(s.lock().unwrap().pgid);
        }
    }

    pub fn kill_all(&self) {
        for (_, s) in self.servers.lock().unwrap().drain() {
            kill_group(s.lock().unwrap().pgid);
        }
    }
}

/// Dossier d'état propre à un projet (index jdtls…), dérivé du chemin du projet.
fn project_state(server: &str, root: &Path) -> Result<PathBuf> {
    let hash = hex::encode(sha2::Sha256::digest(root.to_string_lossy().as_bytes()));
    let dir = toolchain::state_dir(server)?.join(&hash[..16]);
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn os(s: impl Into<OsString>) -> OsString {
    s.into()
}

/// Lanceur de jdtls : `plugins/org.eclipse.equinox.launcher_<version>.jar`.
fn equinox_launcher(jdtls: &Path) -> Result<PathBuf> {
    std::fs::read_dir(jdtls.join("plugins"))?
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy())
                .is_some_and(|n| n.starts_with("org.eclipse.equinox.launcher_") && n.ends_with(".jar"))
        })
        .ok_or_else(|| Error::msg("lanceur jdtls introuvable"))
}

fn jdtls_args(jdtls: &Path, data: &Path) -> Result<Vec<OsString>> {
    let mut args: Vec<OsString> = [
        "-Declipse.application=org.eclipse.jdt.ls.core.id1",
        "-Dosgi.bundles.defaultStartLevel=4",
        "-Declipse.product=org.eclipse.jdt.ls.core.product",
        "-Dlog.level=WARNING",
        "-Xmx2G",
        "--add-modules=ALL-SYSTEM",
        "--add-opens",
        "java.base/java.util=ALL-UNNAMED",
        "--add-opens",
        "java.base/java.lang=ALL-UNNAMED",
        "-jar",
    ]
    .map(os)
    .to_vec();
    args.push(equinox_launcher(jdtls)?.into());
    args.push(os("-configuration"));
    args.push(jdtls.join("config_linux").into());
    args.push(os("-data"));
    args.push(data.into());
    Ok(args)
}

/// Environnement du SDK .NET géré (csharp-ls et ses restaurations).
fn dotnet_env(dotnet: &Path) -> Vec<(&'static str, OsString)> {
    vec![
        ("PATH", toolchain::server_path_env(&[dotnet.to_path_buf()])),
        ("DOTNET_ROOT", dotnet.into()),
        ("DOTNET_MULTILEVEL_LOOKUP", os("0")),
        ("DOTNET_CLI_TELEMETRY_OPTOUT", os("1")),
        ("DOTNET_NOLOGO", os("1")),
        ("DOTNET_SKIP_FIRST_TIME_EXPERIENCE", os("1")),
    ]
}

/// C# : targeting packs des frameworks plus anciens que le SDK géré (voir dotnet.rs).
/// Un échec (hors ligne…) n'empêche pas le serveur de démarrer.
async fn prepare_csharp(root: &Path) {
    let Ok(dotnet) = toolchain::installed_path("dotnet-sdk", "") else {
        return;
    };
    let root = root.to_path_buf();
    let result = crate::error::blocking(move || {
        crate::dotnet::ensure_targeting_packs(&root, &dotnet.join("dotnet"), &dotnet_env(&dotnet))
    })
    .await;
    if let Err(e) = result {
        eprintln!("[lsp] csharp : {e}");
    }
}

fn managed_launch(lang: &Language, root: &Path) -> Result<Launch> {
    let path = |extra: &[PathBuf]| toolchain::server_path_env(extra);
    let launch = match lang.id {
        "php" => {
            let node = toolchain::installed_path("node", "bin")?;
            Launch {
                program: node.join("node"),
                args: vec![
                    toolchain::installed_path("intelephense", "node_modules/intelephense/lib/intelephense.js")?.into(),
                    os("--stdio"),
                ],
                env: vec![("PATH", path(&[node]))],
                server: "Intelephense".into(),
                managed: true,
                init: serde_json::json!({
                    "storagePath": toolchain::state_dir("intelephense")?,
                    "globalStoragePath": toolchain::state_dir("intelephense-global")?,
                }),
            }
        }
        "typescript" => Launch {
            program: toolchain::installed_path("typescript", "lib/tsc")?,
            args: vec![os("--lsp"), os("--stdio")],
            env: vec![("PATH", path(&[]))],
            server: "TypeScript 7".into(),
            managed: true,
            init: serde_json::Value::Null,
        },
        "csharp" => {
            let dotnet = toolchain::installed_path("dotnet-sdk", "")?;
            Launch {
                program: dotnet.join("dotnet"),
                args: vec![toolchain::installed_path("csharp-ls", "CSharpLanguageServer.dll")?.into()],
                env: dotnet_env(&dotnet),
                server: "csharp-ls".into(),
                managed: true,
                init: serde_json::Value::Null,
            }
        }
        "java" => {
            let jre = toolchain::installed_path("jre", "")?;
            let jdtls = toolchain::installed_path("jdtls", "")?;
            Launch {
                program: jre.join("bin/java"),
                args: jdtls_args(&jdtls, &project_state("jdtls", root)?)?,
                env: vec![("PATH", path(&[jre.join("bin")])), ("JAVA_HOME", jre.into())],
                server: "Eclipse JDT LS".into(),
                managed: true,
                init: serde_json::Value::Null,
            }
        }
        "kotlin" => Launch {
            program: toolchain::installed_path("kotlin-lsp", "bin/intellij-server")?,
            args: vec![
                os("--stdio"),
                os("--system-path"),
                toolchain::state_dir("kotlin-lsp")?.into(),
            ],
            env: vec![("PATH", path(&[]))],
            server: "Kotlin LSP".into(),
            managed: true,
            init: serde_json::Value::Null,
        },
        "rust" => Launch {
            program: toolchain::installed_path("rust-analyzer", "rust-analyzer")?,
            args: vec![],
            env: vec![("PATH", path(&[]))],
            server: "rust-analyzer".into(),
            managed: true,
            init: serde_json::Value::Null,
        },
        other => return Err(Error::msg(format!("pas de serveur pour {other}"))),
    };
    Ok(launch)
}

/// Serveur du système (sur option explicite de l'utilisateur).
fn system_launch(lang: &Language, root: &Path, configured: &str) -> Result<Launch> {
    let program = if configured.trim().is_empty() {
        toolchain::find_system(lang.system_command)
            .ok_or_else(|| Error::msg(format!("{} introuvable sur le système", lang.system_command)))?
    } else {
        PathBuf::from(configured.trim())
    };
    let args = match lang.id {
        "php" | "kotlin" => vec![os("--stdio")],
        "typescript" => vec![os("--lsp"), os("--stdio")],
        "java" => vec![os("-data"), project_state("jdtls-system", root)?.into()],
        _ => vec![],
    };
    Ok(Launch {
        server: format!("{} (système)", lang.system_command),
        program,
        args,
        env: vec![("PATH", toolchain::server_path_env(&[]))],
        managed: false,
        init: serde_json::Value::Null,
    })
}

#[tauri::command]
pub async fn lsp_start(
    root: String,
    language: String,
    on_event: Channel<LspEvent>,
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, LspManager>,
    settings: State<'_, SettingsState>,
) -> Result<LspStarted> {
    let root = guard::check(&app, &root)?;
    let lang = toolchain::language(&language)?;
    let conf = settings.get().lsp.get(lang.id).cloned().unwrap_or_default();
    if lang.id == "csharp" && !conf.use_system {
        prepare_csharp(&root).await;
    }
    let launch = if conf.use_system {
        system_launch(lang, &root, &conf.system_path)?
    } else {
        managed_launch(lang, &root)?
    };

    let mut cmd = Command::new(&launch.program);
    cmd.args(&launch.args)
        .current_dir(&root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    for (k, v) in &launch.env {
        cmd.env(k, v);
    }
    crate::process::child_env(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|e| Error::msg(format!("lancement de {} impossible : {e}", launch.server)))?;
    let pgid = child.id() as i32;
    let stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();

    let id = state.next_id.fetch_add(1, Ordering::Relaxed);
    state
        .servers
        .lock()
        .unwrap()
        .insert(id, Arc::new(Mutex::new(Server { stdin, pgid })));

    let logs = on_event.clone();
    std::thread::Builder::new()
        .name(format!("lsp-{id}-err"))
        .spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(std::result::Result::ok) {
                let _ = logs.send(LspEvent::Log(line));
            }
        })?;

    std::thread::Builder::new().name(format!("lsp-{id}")).spawn(move || {
        let mut reader = BufReader::new(stdout);
        while let Some(message) = read_message(&mut reader) {
            trace(id, "<-", &message);
            if on_event.send(LspEvent::Message(message)).is_err() {
                break;
            }
        }
        let code = child.wait().ok().and_then(|s| s.code());
        app.state::<LspManager>().servers.lock().unwrap().remove(&id);
        let _ = on_event.send(LspEvent::Exit { code });
    })?;

    state.own(id, webview.label());
    Ok(LspStarted {
        id,
        server: launch.server,
        managed: launch.managed,
        initialization_options: launch.init,
    })
}

#[tauri::command]
pub fn lsp_send(id: u32, message: String, state: State<'_, LspManager>) -> Result<()> {
    let server = state
        .servers
        .lock()
        .unwrap()
        .get(&id)
        .cloned()
        .ok_or_else(|| Error::msg(format!("serveur de langage {id} arrêté")))?;
    trace(id, "->", &message);
    let mut s = server.lock().unwrap();
    write!(s.stdin, "Content-Length: {}\r\n\r\n", message.len())?;
    s.stdin.write_all(message.as_bytes())?;
    s.stdin.flush()?;
    Ok(())
}

#[tauri::command]
pub fn lsp_stop(id: u32, state: State<'_, LspManager>) -> Result<()> {
    let server = state.servers.lock().unwrap().remove(&id);
    if let Some(s) = server {
        kill_group(s.lock().unwrap().pgid);
    }
    Ok(())
}
