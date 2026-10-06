//! Configurations d'exécution, à la manière des « Run configurations » de JetBrains :
//! programmes détectés dans le projet (scripts npm / pnpm / yarn / bun, binaires et exemples
//! Cargo, jeux Godot, projets .NET, cibles Make, scripts Composer, Go, Python, scripts shell)
//! et configurations enregistrées dans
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
    /// Origine : `npm`, `cargo`, `godot`, `dotnet`, `make`, `composer`, `go`, `python`,
    /// `script`, ou `saved`.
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

/// Fichiers du dossier ayant cette extension, triés.
fn files_with_ext(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == ext))
        .collect();
    files.sort();
    files
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Projet compilé par Godot (le jeu lui-même) : lancé par Godot, pas par `dotnet run`.
fn is_godot_csproj(text: &str) -> bool {
    text.contains("Godot.NET.Sdk")
}

/// Jeu Godot (`project.godot`) : lancé sans l'éditeur, après `dotnet build` s'il est en C#
/// (Godot hors éditeur ne compile pas le C#).
fn detect_godot(root: &Path, dir: &Path, out: &mut Vec<RunConfig>) {
    let Ok(text) = std::fs::read_to_string(dir.join("project.godot")) else {
        return;
    };
    let name = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("config/name="))
        .map(|n| n.trim().trim_matches('"').to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "jeu".into());
    let godot = ["godot", "godot4", "godot-mono"]
        .into_iter()
        .find(|g| crate::toolchain::find_system(g).is_some())
        .unwrap_or("godot");
    let build = files_with_ext(dir, "sln")
        .first()
        .or(files_with_ext(dir, "csproj").first())
        .map(|p| format!("dotnet build {} -v quiet --nologo && ", file_name(p)))
        .unwrap_or_default();
    out.push(config(
        "godot",
        root,
        dir,
        format!("Godot : {name}"),
        format!("{build}{godot} --path ."),
    ));
}

/// Projets d'une solution (`Project("{…}") = "Nom", "chemin\\Nom.csproj", "{…}"`).
fn sln_projects(sln: &Path) -> Vec<PathBuf> {
    let Ok(text) = std::fs::read_to_string(sln) else {
        return vec![];
    };
    let base = sln.parent().unwrap_or(Path::new(""));
    text.lines()
        .filter(|l| l.starts_with("Project("))
        .filter_map(|l| l.split('"').nth(5))
        .filter(|p| p.ends_with(".csproj") || p.ends_with(".fsproj"))
        .map(|p| base.join(p.replace('\\', "/")))
        .collect()
}

/// Projets .NET : `dotnet run` pour chaque exécutable, `dotnet test` s'il y a des tests.
fn detect_dotnet(root: &Path, dir: &Path, seen: &mut std::collections::HashSet<PathBuf>, out: &mut Vec<RunConfig>) {
    let slns = files_with_ext(dir, "sln");
    let projects: Vec<PathBuf> = if slns.is_empty() {
        [files_with_ext(dir, "csproj"), files_with_ext(dir, "fsproj")].concat()
    } else {
        slns.iter().flat_map(|s| sln_projects(s)).collect()
    };
    let mut tests = false;
    for project in projects {
        let Ok(canonical) = project.canonicalize() else {
            continue;
        };
        if !seen.insert(canonical) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&project) else {
            continue;
        };
        if text.contains("Microsoft.NET.Test.Sdk") || text.contains("<IsTestProject>true") {
            tests = true;
        } else if !is_godot_csproj(&text) && (text.contains(">Exe<") || text.contains(">WinExe<")) {
            let name = project.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            let path = project
                .strip_prefix(dir)
                .unwrap_or(&project)
                .to_string_lossy()
                .into_owned();
            out.push(config(
                "dotnet",
                root,
                dir,
                format!("dotnet run {name}"),
                format!("dotnet run --project {path}"),
            ));
        }
    }
    if tests {
        let target = slns.first().map(|s| format!(" {}", file_name(s))).unwrap_or_default();
        out.push(config(
            "dotnet",
            root,
            dir,
            "dotnet test".into(),
            format!("dotnet test{target}"),
        ));
    }
}

/// Scripts shell exécutables (`run.sh`, `build/run.sh`…), lancés depuis la racine.
fn detect_scripts(root: &Path, dir: &Path, out: &mut Vec<RunConfig>) {
    use std::os::unix::fs::PermissionsExt;
    for script in files_with_ext(dir, "sh") {
        let executable = script.metadata().is_ok_and(|m| m.permissions().mode() & 0o111 != 0);
        if !executable {
            continue;
        }
        let path = rel(root, &script);
        let command = if path.contains('/') {
            path.clone()
        } else {
            format!("./{path}")
        };
        out.push(RunConfig {
            id: format!("script::{path}"),
            name: path,
            command,
            cwd: String::new(),
            env: BTreeMap::new(),
            kind: "script".into(),
        });
    }
}

/// Programmes détectés dans le projet.
pub fn detect(root: &Path) -> Vec<RunConfig> {
    let mut out = Vec::new();
    let mut dotnet_seen = std::collections::HashSet::new();
    for dir in candidate_dirs(root) {
        detect_npm(root, &dir, &mut out);
        detect_cargo(root, &dir, &mut out);
        detect_godot(root, &dir, &mut out);
        detect_dotnet(root, &dir, &mut dotnet_seen, &mut out);
        detect_scripts(root, &dir, &mut out);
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
        // Jeu Godot en C# : solution avec le jeu, une bibliothèque, un outil et des tests.
        std::fs::write(root.join("project.godot"), "[application]\nconfig/name=\"Aera\"\n").unwrap();
        std::fs::write(
            root.join("Jeu.sln"),
            "Project(\"{FAE}\") = \"Jeu\", \"Jeu.csproj\", \"{1}\"\nEndProject\n\
             Project(\"{FAE}\") = \"Outil\", \"src\\Outil\\Outil.csproj\", \"{2}\"\nEndProject\n\
             Project(\"{FAE}\") = \"Tests\", \"tests\\Tests\\Tests.csproj\", \"{3}\"\nEndProject\n",
        )
        .unwrap();
        std::fs::write(
            root.join("Jeu.csproj"),
            r#"<Project Sdk="Godot.NET.Sdk/4.7.2"></Project>"#,
        )
        .unwrap();
        std::fs::create_dir_all(root.join("src/Outil")).unwrap();
        std::fs::create_dir_all(root.join("tests/Tests")).unwrap();
        std::fs::write(
            root.join("src/Outil/Outil.csproj"),
            "<Project><PropertyGroup><OutputType>Exe</OutputType></PropertyGroup></Project>",
        )
        .unwrap();
        std::fs::write(
            root.join("tests/Tests/Tests.csproj"),
            r#"<Project><PackageReference Include="Microsoft.NET.Test.Sdk" /></Project>"#,
        )
        .unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::create_dir_all(root.join("build")).unwrap();
            std::fs::write(root.join("build/run.sh"), "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(root.join("build/run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::write(root.join("build/lib.sh"), "").unwrap();
        }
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
        let godot = found.iter().find(|f| f.0 == "Godot : Aera").expect("jeu Godot");
        assert!(godot.1.starts_with("dotnet build Jeu.sln -v quiet --nologo && godot"));
        assert!(godot.1.ends_with(" --path ."));
        has("dotnet run Outil", "dotnet run --project src/Outil/Outil.csproj", "");
        has("dotnet test", "dotnet test Jeu.sln", "");
        has("build/run.sh", "build/run.sh", "");
        assert!(
            !found
                .iter()
                .any(|f| f.0.contains("lib.sh") || f.0.contains("dotnet run Jeu"))
        );
        // Les projets de la solution ne sont pas redétectés depuis leur dossier.
        assert_eq!(found.iter().filter(|f| f.0.starts_with("dotnet")).count(), 2);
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
