//! Plugin Claude Code intégré d'IDEuh : commandes `/ideuh:handoff` (passation) et
//! `/ideuh:reprise`. Généré dans le dossier de données d'IDEuh (jamais dans le projet ni dans
//! `~/.claude`) et passé aux sessions de conversation par `--plugin-dir`.
//!
//! Les chemins des documents se règlent par projet dans `.ideuh/handoff.toml` ; ils sont
//! substitués dans les prompts à la génération, d'où un dossier de plugin par projet,
//! réécrit à chaque lancement seulement s'il a changé.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

use crate::error::{Error, Result, blocking};
use crate::guard;

pub const HANDOFF_FILE: &str = "handoff.toml";
pub const DEFAULT_HANDOFF: &str = "docs/ai/HANDOFF.md";
pub const DEFAULT_DECISIONS: &str = "docs/ai/DECISIONS.md";

const HANDOFF_PROMPT: &str = include_str!("handoff/handoff.md");
const REPRISE_PROMPT: &str = include_str!("handoff/reprise.md");

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct HandoffPaths {
    pub handoff: String,
    pub decisions: String,
}

impl Default for HandoffPaths {
    fn default() -> Self {
        Self {
            handoff: DEFAULT_HANDOFF.into(),
            decisions: DEFAULT_DECISIONS.into(),
        }
    }
}

/// Chemin relatif au projet, sur toutes les plateformes : refuse les chemins absolus (y compris
/// `C:/…` ou `c:x`, que Linux ne voit pas comme absolus), les antislashs et les `..`.
fn relative_ok(p: &str) -> bool {
    let p = p.trim();
    let b = p.as_bytes();
    let drive = b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic();
    !p.is_empty()
        && !drive
        && !p.starts_with('/')
        && !Path::new(p).is_absolute()
        && !Path::new(p).has_root()
        && !p.contains('\\')
        && !p.contains('`')
        && !p.contains('\n')
        && !p.split('/').any(|s| s == "..")
}

fn file(root: &Path) -> PathBuf {
    root.join(crate::tasks::STATE_DIR).join(HANDOFF_FILE)
}

/// Chemins réglés pour le projet ; valeurs par défaut sans fichier, ou pour une valeur invalide.
pub fn load(root: &Path) -> HandoffPaths {
    let Ok(text) = std::fs::read_to_string(file(root)) else {
        return HandoffPaths::default();
    };
    let mut paths: HandoffPaths = toml::from_str(&text).unwrap_or_default();
    let d = HandoffPaths::default();
    if !relative_ok(&paths.handoff) {
        paths.handoff = d.handoff;
    }
    if !relative_ok(&paths.decisions) {
        paths.decisions = d.decisions;
    }
    paths.handoff = paths.handoff.trim().to_string();
    paths.decisions = paths.decisions.trim().to_string();
    paths
}

/// Enregistre dans `.ideuh/handoff.toml` (versionnable). Une valeur vide reprend le défaut.
pub fn save(root: &Path, paths: &HandoffPaths) -> Result<HandoffPaths> {
    let d = HandoffPaths::default();
    let fix = |p: &str, default: String| -> Result<String> {
        let p = p.trim();
        if p.is_empty() {
            Ok(default)
        } else if relative_ok(p) {
            Ok(p.to_string())
        } else {
            Err(Error::msg(format!("« {p} » : chemin relatif au projet attendu")))
        }
    };
    let paths = HandoffPaths {
        handoff: fix(&paths.handoff, d.handoff)?,
        decisions: fix(&paths.decisions, d.decisions)?,
    };
    crate::tasks::ensure_state_dir(root)?;
    let body = toml::to_string_pretty(&paths).map_err(|e| Error::msg(e.to_string()))?;
    std::fs::write(
        file(root),
        format!("# Documents de /ideuh:handoff et /ideuh:reprise (chemins relatifs au projet).\n{body}"),
    )?;
    Ok(paths)
}

fn render(prompt: &str, paths: &HandoffPaths) -> String {
    prompt
        .replace("{handoff}", &paths.handoff)
        .replace("{decisions}", &paths.decisions)
}

/// Écrit `path` seulement si le contenu diffère.
fn write_if_changed(path: &Path, content: &str) -> Result<()> {
    if std::fs::read_to_string(path).is_ok_and(|c| c == content) {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, content)?;
    Ok(())
}

/// Empreinte stable (FNV-1a) du chemin du projet, pour son dossier de plugin.
fn root_key(root: &Path) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in root.to_string_lossy().bytes() {
        h = (h ^ b as u64).wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

const PLUGIN_NAME: &str = "ideuh";
const PLUGIN_DESCRIPTION: &str = "Commandes intégrées d'IDEuh (passation et reprise de session)";

/// Dossier du plugin du projet sous `base` (sans rien écrire).
fn plugin_dir(base: &Path, root: &Path) -> PathBuf {
    base.join("plugins").join(format!("ideuh-{}", root_key(root)))
}

/// Génère (ou met à jour) le plugin du projet sous `base` et renvoie son dossier.
pub fn ensure_plugin_in(base: &Path, root: &Path) -> Result<PathBuf> {
    let dir = plugin_dir(base, root);
    let paths = load(root);
    let manifest = serde_json::json!({ "name": PLUGIN_NAME, "description": PLUGIN_DESCRIPTION, "version": "1.0.0" });
    write_if_changed(
        &dir.join(".claude-plugin/plugin.json"),
        &format!("{}\n", serde_json::to_string_pretty(&manifest).unwrap_or_default()),
    )?;
    write_if_changed(&dir.join("commands/handoff.md"), &render(HANDOFF_PROMPT, &paths))?;
    write_if_changed(&dir.join("commands/reprise.md"), &render(REPRISE_PROMPT, &paths))?;
    Ok(dir)
}

pub fn ensure_plugin(app: &AppHandle, root: &Path) -> Result<PathBuf> {
    let base = app
        .path()
        .app_data_dir()
        .map_err(|e| Error::msg(format!("dossier de données introuvable : {e}")))?;
    ensure_plugin_in(&base, root)
}

/// Arguments `--plugin-dir` d'une session de conversation ; vide si le plugin est désactivé
/// (Préférences > Extensions) ou si la génération échoue.
pub fn launch_args_in(base: &Path, root: &Path, enabled: bool) -> Vec<String> {
    if !enabled {
        return vec![];
    }
    match ensure_plugin_in(base, root) {
        Ok(dir) => vec!["--plugin-dir".into(), dir.to_string_lossy().into_owned()],
        Err(e) => {
            eprintln!("[ideuh] plugin intégré : {e}");
            vec![]
        }
    }
}

pub fn launch_args(app: &AppHandle, root: &Path, enabled: bool) -> Vec<String> {
    match app.path().app_data_dir() {
        Ok(base) => launch_args_in(&base, root, enabled),
        Err(_) => vec![],
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginCommand {
    /// Nom réel dans Claude Code, sans la barre oblique (`ideuh:handoff`).
    pub name: String,
    pub description: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudePluginInfo {
    pub name: String,
    pub description: String,
    pub enabled: bool,
    pub dir: String,
    pub commands: Vec<PluginCommand>,
    pub paths: HandoffPaths,
}

/// Informations du plugin pour l'écran des extensions. Désactivé, rien n'est généré : ni
/// dossier, ni commandes.
pub fn info_in(base: &Path, root: &Path, enabled: bool) -> Result<ClaudePluginInfo> {
    let (dir, commands) = if enabled {
        let dir = ensure_plugin_in(base, root)?;
        let mut commands: Vec<PluginCommand> = crate::claude_cli::plugin_commands(&dir, "ideuh:")
            .into_iter()
            .map(|c| PluginCommand {
                name: c.name,
                description: c.description,
            })
            .collect();
        commands.sort_by(|a, b| a.name.cmp(&b.name));
        (dir.to_string_lossy().into_owned(), commands)
    } else {
        (String::new(), Vec::new())
    };
    Ok(ClaudePluginInfo {
        name: PLUGIN_NAME.into(),
        description: PLUGIN_DESCRIPTION.into(),
        enabled,
        dir,
        commands,
        paths: load(root),
    })
}

#[tauri::command]
pub async fn claude_plugin_info(
    root: String,
    app: AppHandle,
    settings: tauri::State<'_, crate::settings::SettingsState>,
) -> Result<ClaudePluginInfo> {
    let root = guard::check(&app, &root)?;
    let base = app
        .path()
        .app_data_dir()
        .map_err(|e| Error::msg(format!("dossier de données introuvable : {e}")))?;
    let enabled = settings.get().plugins.claude_enabled;
    blocking(move || info_in(&base, &root, enabled)).await
}

/// Ouvre le dossier du plugin dans le gestionnaire de fichiers du système.
#[tauri::command]
pub fn claude_plugin_reveal(
    root: String,
    app: AppHandle,
    settings: tauri::State<'_, crate::settings::SettingsState>,
) -> Result<()> {
    let root = guard::check(&app, &root)?;
    if !settings.get().plugins.claude_enabled {
        return Err(Error::msg("plugin Claude désactivé : rien à ouvrir"));
    }
    let dir = ensure_plugin(&app, &root)?;
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let mut cmd = std::process::Command::new(program);
    cmd.arg(&dir);
    crate::process::child_env(&mut cmd);
    crate::platform::no_window(&mut cmd);
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let mut child = cmd
        .spawn()
        .map_err(|e| Error::msg(format!("gestionnaire de fichiers : {e}")))?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[tauri::command]
pub async fn handoff_paths_save(root: String, paths: HandoffPaths, app: AppHandle) -> Result<HandoffPaths> {
    let root = guard::check(&app, &root)?;
    blocking(move || save(&root, &paths)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ideuh-handoff-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn generates_plugin_files_with_default_paths() {
        let (base, root) = (tmp("gen-base"), tmp("gen-root"));
        let dir = ensure_plugin_in(&base, &root).unwrap();
        assert!(dir.join(".claude-plugin/plugin.json").is_file());
        let handoff = std::fs::read_to_string(dir.join("commands/handoff.md")).unwrap();
        assert!(handoff.contains("docs/ai/HANDOFF.md") && handoff.contains("docs/ai/DECISIONS.md"));
        assert!(!handoff.contains("{handoff}") && !handoff.contains("{decisions}"));
        let reprise = std::fs::read_to_string(dir.join("commands/reprise.md")).unwrap();
        assert!(reprise.contains("docs/ai/HANDOFF.md"));
        assert!(!root.join("docs").exists(), "rien n'est écrit dans le projet");
    }

    #[test]
    fn rewrites_only_when_changed() {
        let (base, root) = (tmp("rw-base"), tmp("rw-root"));
        let dir = ensure_plugin_in(&base, &root).unwrap();
        let cmd = dir.join("commands/handoff.md");
        let before = std::fs::metadata(&cmd).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        ensure_plugin_in(&base, &root).unwrap();
        assert_eq!(std::fs::metadata(&cmd).unwrap().modified().unwrap(), before);
        save(
            &root,
            &HandoffPaths {
                handoff: "notes/H.md".into(),
                decisions: String::new(),
            },
        )
        .unwrap();
        ensure_plugin_in(&base, &root).unwrap();
        let text = std::fs::read_to_string(&cmd).unwrap();
        assert!(text.contains("notes/H.md") && text.contains(DEFAULT_DECISIONS));
    }

    #[test]
    fn paths_are_validated() {
        let root = tmp("paths");
        assert_eq!(load(&root), HandoffPaths::default());
        assert!(
            save(
                &root,
                &HandoffPaths {
                    handoff: "../x.md".into(),
                    decisions: "a.md".into()
                }
            )
            .is_err()
        );
        std::fs::create_dir_all(root.join(".ideuh")).unwrap();
        std::fs::write(
            root.join(".ideuh/handoff.toml"),
            "handoff = \"/etc/x\"\ndecisions = \"d/D.md\"\n",
        )
        .unwrap();
        let p = load(&root);
        assert_eq!((p.handoff.as_str(), p.decisions.as_str()), (DEFAULT_HANDOFF, "d/D.md"));
    }

    #[test]
    fn refuses_drive_and_absolute_paths() {
        let root = tmp("drive");
        for bad in [
            "C:/Users/x/H.md",
            "c:H.md",
            "D:\\docs\\H.md",
            "C:",
            "/etc/x",
            "\\\\srv\\share\\x",
            "//srv/x",
        ] {
            assert!(!relative_ok(bad), "{bad} doit être refusé");
            let paths = HandoffPaths {
                handoff: bad.into(),
                decisions: String::new(),
            };
            assert!(save(&root, &paths).is_err(), "{bad} refusé à l'enregistrement");
            std::fs::create_dir_all(root.join(".ideuh")).unwrap();
            std::fs::write(root.join(".ideuh/handoff.toml"), format!("handoff = '{bad}'\n")).unwrap();
            assert_eq!(load(&root).handoff, DEFAULT_HANDOFF, "{bad} remplacé par le défaut");
        }
        assert!(relative_ok("docs/ai/HANDOFF.md") && relative_ok("notes/c.md"));
    }

    #[test]
    fn launch_args_contain_plugin_dir() {
        let (base, root) = (tmp("args-base"), tmp("args-root"));
        let args = launch_args_in(&base, &root, true);
        assert_eq!(args[0], "--plugin-dir");
        assert!(Path::new(&args[1]).join("commands/handoff.md").is_file());
    }

    #[test]
    fn disabled_plugin_gives_no_launch_args_nor_files() {
        let (base, root) = (tmp("off-base"), tmp("off-root"));
        assert!(launch_args_in(&base, &root, false).is_empty());
        assert!(!base.join("plugins").exists(), "rien n'est généré");
        let info = info_in(&base, &root, false).unwrap();
        assert!(info.commands.is_empty() && info.dir.is_empty() && !info.enabled);
        assert!(
            !base.join("plugins").exists(),
            "l'écran des extensions ne génère rien non plus"
        );
    }

    #[test]
    fn info_lists_real_command_names() {
        let (base, root) = (tmp("info-base"), tmp("info-root"));
        let info = info_in(&base, &root, true).unwrap();
        let names: Vec<&str> = info.commands.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["ideuh:handoff", "ideuh:reprise"]);
        assert!(info.commands.iter().all(|c| !c.description.is_empty()));
        assert_eq!(info.paths, HandoffPaths::default());
        assert_eq!((info.name.as_str(), info.enabled), (PLUGIN_NAME, true));
    }
}
