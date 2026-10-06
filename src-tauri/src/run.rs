//! Configurations d'exécution, à la manière des « Run configurations » de JetBrains :
//! programmes détectés dans le projet (scripts npm / pnpm / yarn / bun, binaires et exemples
//! Cargo, cibles Make, scripts Composer, Go, Python) et configurations enregistrées dans
//! `.ideuh/run.toml` (versionnable). Chacune se lance dans un onglet du terminal.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri::AppHandle;

use crate::error::{Error, Result, blocking};
use crate::guard;

pub const RUN_FILE: &str = "run.toml";

/// Une configuration : commande shell lancée dans `cwd` (relatif au projet).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RunConfig {
    /// Identifiant stable : `<origine>:<dossier>:<nom>` pour une détection, choisi sinon.
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub command: String,
    /// Dossier relatif au projet (vide = racine).
    #[serde(default)]
    pub cwd: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Origine : `npm`, `cargo`, `make`, `composer`, `go`, `python`, ou `saved`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
}

/// Contenu de `.ideuh/run.toml`.
#[derive(Debug, Default, Serialize, Deserialize)]
struct RunFile {
    #[serde(default, rename = "config")]
    configs: Vec<RunConfig>,
}

fn run_file(root: &Path) -> PathBuf {
    root.join(crate::tasks::STATE_DIR).join(RUN_FILE)
}

/// Configurations enregistrées.
pub fn saved(root: &Path) -> Result<Vec<RunConfig>> {
    let Ok(text) = std::fs::read_to_string(run_file(root)) else {
        return Ok(vec![]);
    };
    let file: RunFile = toml::from_str(&text).map_err(|e| Error::msg(format!("{} : {}", RUN_FILE, e.message())))?;
    Ok(file
        .configs
        .into_iter()
        .enumerate()
        .map(|(i, mut c)| {
            if c.id.is_empty() {
                c.id = format!("saved:{i}");
            }
            c.kind = "saved".into();
            c
        })
        .collect())
}

pub fn save(root: &Path, configs: &[RunConfig]) -> Result<()> {
    crate::tasks::ensure_state_dir(root)?;
    let file = RunFile {
        configs: configs
            .iter()
            .map(|c| RunConfig {
                kind: String::new(),
                ..c.clone()
            })
            .collect(),
    };
    let body = toml::to_string_pretty(&file).map_err(|e| Error::msg(e.to_string()))?;
    std::fs::write(
        run_file(root),
        format!("# Configurations d'exécution d'IDEuh (barre de titre : ▶). Versionnable.\n\n{body}"),
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Détection
// ---------------------------------------------------------------------------

/// Dossiers où chercher : la racine et ses sous-dossiers directs (`src-tauri/`, `app/`…).
fn candidate_dirs(root: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![root.to_path_buf()];
    if let Ok(entries) = std::fs::read_dir(root) {
        let mut subs: Vec<PathBuf> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                !name.starts_with('.') && !matches!(name.as_str(), "node_modules" | "target" | "vendor" | "dist")
            })
            .map(|e| e.path())
            .collect();
        subs.sort();
        dirs.extend(subs);
    }
    dirs
}

fn rel(root: &Path, dir: &Path) -> String {
    dir.strip_prefix(root).unwrap_or(dir).to_string_lossy().into_owned()
}

fn config(kind: &str, root: &Path, dir: &Path, name: String, command: String) -> RunConfig {
    let cwd = rel(root, dir);
    RunConfig {
        id: format!("{kind}:{cwd}:{name}"),
        name: if cwd.is_empty() {
            name
        } else {
            format!("{name} ({cwd})")
        },
        command,
        cwd,
        env: BTreeMap::new(),
        kind: kind.into(),
    }
}

/// Gestionnaire de paquets JavaScript, d'après le fichier de verrou.
fn js_runner(dir: &Path, root: &Path) -> &'static str {
    for d in [dir, root] {
        if d.join("pnpm-lock.yaml").is_file() {
            return "pnpm";
        }
        if d.join("yarn.lock").is_file() {
            return "yarn";
        }
        if d.join("bun.lock").is_file() || d.join("bun.lockb").is_file() {
            return "bun";
        }
    }
    "npm"
}

fn detect_npm(root: &Path, dir: &Path, out: &mut Vec<RunConfig>) {
    let Ok(text) = std::fs::read_to_string(dir.join("package.json")) else {
        return;
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else {
        return;
    };
    let runner = js_runner(dir, root);
    for name in json["scripts"].as_object().into_iter().flat_map(|s| s.keys()) {
        out.push(config("npm", root, dir, name.clone(), format!("{runner} run {name}")));
    }
}

/// Binaires et exemples des paquets Cargo du dossier (`cargo metadata`), puis `cargo test`.
fn detect_cargo(root: &Path, dir: &Path, out: &mut Vec<RunConfig>) {
    if !dir.join("Cargo.toml").is_file() {
        return;
    }
    let mut cmd = std::process::Command::new("cargo");
    cmd.current_dir(dir)
        .args(["metadata", "--no-deps", "--format-version", "1", "--offline"]);
    let metadata = crate::process::Run::new("cargo metadata", std::time::Duration::from_secs(20))
        .exec(cmd)
        .ok()
        .and_then(|o| serde_json::from_str::<serde_json::Value>(&o.stdout).ok());
    let manifest = dir.join("Cargo.toml").canonicalize().ok();
    for package in metadata
        .iter()
        .flat_map(|m| m["packages"].as_array().into_iter().flatten())
    {
        // Seulement les paquets de ce dossier (pas tout l'espace de travail).
        let here = package["manifest_path"]
            .as_str()
            .and_then(|p| Path::new(p).canonicalize().ok());
        if here != manifest {
            continue;
        }
        for target in package["targets"].as_array().into_iter().flatten() {
            let name = target["name"].as_str().unwrap_or_default().to_string();
            let kinds: Vec<&str> = target["kind"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|k| k.as_str())
                .collect();
            if kinds.contains(&"bin") {
                out.push(config(
                    "cargo",
                    root,
                    dir,
                    format!("cargo run {name}"),
                    format!("cargo run --bin {name}"),
                ));
            } else if kinds.contains(&"example") {
                out.push(config(
                    "cargo",
                    root,
                    dir,
                    format!("cargo example {name}"),
                    format!("cargo run --example {name}"),
                ));
            }
        }
    }
    out.push(config("cargo", root, dir, "cargo test".into(), "cargo test".into()));
}

fn detect_make(root: &Path, dir: &Path, out: &mut Vec<RunConfig>) {
    let Some(text) = ["Makefile", "makefile", "GNUmakefile"]
        .iter()
        .find_map(|f| std::fs::read_to_string(dir.join(f)).ok())
    else {
        return;
    };
    let mut seen = std::collections::HashSet::new();
    for line in text.lines() {
        let Some((target, rest)) = line.split_once(':') else {
            continue;
        };
        let ok = !target.is_empty()
            && !rest.starts_with('=')
            && !target.starts_with('.')
            && target
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '/' | '.'));
        if ok && seen.insert(target.to_string()) {
            out.push(config(
                "make",
                root,
                dir,
                format!("make {target}"),
                format!("make {target}"),
            ));
        }
    }
}

fn detect_composer(root: &Path, dir: &Path, out: &mut Vec<RunConfig>) {
    let Ok(text) = std::fs::read_to_string(dir.join("composer.json")) else {
        return;
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else {
        return;
    };
    for name in json["scripts"].as_object().into_iter().flat_map(|s| s.keys()) {
        if !name.starts_with("pre-") && !name.starts_with("post-") {
            out.push(config(
                "composer",
                root,
                dir,
                format!("composer {name}"),
                format!("composer run-script {name}"),
            ));
        }
    }
}

fn detect_other(root: &Path, dir: &Path, out: &mut Vec<RunConfig>) {
    if dir.join("go.mod").is_file() {
        out.push(config("go", root, dir, "go run .".into(), "go run .".into()));
        out.push(config("go", root, dir, "go test".into(), "go test ./...".into()));
    }
    for main in ["main.py", "manage.py", "app.py"] {
        if dir.join(main).is_file() {
            out.push(config(
                "python",
                root,
                dir,
                format!("python {main}"),
                format!("python3 {main}"),
            ));
        }
    }
}

/// Programmes détectés dans le projet.
pub fn detect(root: &Path) -> Vec<RunConfig> {
    let mut out = Vec::new();
    for dir in candidate_dirs(root) {
        detect_npm(root, &dir, &mut out);
        detect_cargo(root, &dir, &mut out);
        detect_make(root, &dir, &mut out);
        detect_composer(root, &dir, &mut out);
        detect_other(root, &dir, &mut out);
    }
    out
}

/// Configurations enregistrées, puis détectées.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunConfigs {
    pub saved: Vec<RunConfig>,
    pub detected: Vec<RunConfig>,
    /// Erreur de lecture de `.ideuh/run.toml`, à signaler sans bloquer la détection.
    pub error: Option<String>,
}

#[tauri::command]
pub async fn run_configs(root: String, app: AppHandle) -> Result<RunConfigs> {
    let root = guard::check(&app, &root)?;
    blocking(move || {
        let (saved, error) = match saved(&root) {
            Ok(s) => (s, None),
            Err(e) => (vec![], Some(e.to_string())),
        };
        Ok(RunConfigs {
            saved,
            detected: detect(&root),
            error,
        })
    })
    .await
}

#[tauri::command]
pub async fn run_configs_save(root: String, configs: Vec<RunConfig>, app: AppHandle) -> Result<()> {
    let root = guard::check(&app, &root)?;
    blocking(move || save(&root, &configs)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_programs() {
        let root = std::env::temp_dir().join(format!("ideuh-run-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("web")).unwrap();
        std::fs::create_dir_all(root.join("node_modules/x")).unwrap();
        std::fs::write(root.join("node_modules/x/package.json"), r#"{"scripts":{"no":"x"}}"#).unwrap();
        std::fs::write(
            root.join("package.json"),
            r#"{"scripts":{"dev":"vite","test":"vitest"}}"#,
        )
        .unwrap();
        std::fs::write(root.join("pnpm-lock.yaml"), "").unwrap();
        std::fs::write(
            root.join("web/composer.json"),
            r#"{"scripts":{"serve":"php -S","post-install-cmd":"x"}}"#,
        )
        .unwrap();
        std::fs::write(
            root.join("Makefile"),
            ".PHONY: build\nbuild: deps\n\tcc\nVAR := 1\ndeps:\n\ttrue\n",
        )
        .unwrap();
        std::fs::write(root.join("main.py"), "").unwrap();
        let found: Vec<(String, String, String)> =
            detect(&root).into_iter().map(|c| (c.name, c.command, c.cwd)).collect();
        let has = |name: &str, command: &str, cwd: &str| {
            assert!(
                found.contains(&(name.into(), command.into(), cwd.into())),
                "{name} absent de {found:?}"
            )
        };
        has("dev", "pnpm run dev", "");
        has("test", "pnpm run test", "");
        has("make build", "make build", "");
        has("make deps", "make deps", "");
        has("composer serve (web)", "composer run-script serve", "web");
        has("python main.py", "python3 main.py", "");
        assert!(!found.iter().any(|f| f.0.contains("no") || f.0.contains("post-")));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn saves_and_reads_configs() {
        let root = std::env::temp_dir().join(format!("ideuh-runsave-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        assert!(saved(&root).unwrap().is_empty());
        let c = RunConfig {
            id: "mine".into(),
            name: "Serveur".into(),
            command: "npm run dev -- --port 4000".into(),
            cwd: "web".into(),
            env: BTreeMap::from([("DEBUG".into(), "1".into())]),
            kind: "saved".into(),
        };
        save(&root, std::slice::from_ref(&c)).unwrap();
        assert_eq!(saved(&root).unwrap(), [c]);
        std::fs::write(run_file(&root), "[[config]]\nname = 1").unwrap();
        assert!(saved(&root).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
