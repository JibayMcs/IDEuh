//! Configurations d'exécution, à la manière des « Run configurations » de JetBrains :
//! programmes détectés dans le projet (scripts npm / pnpm / yarn / bun, binaires et exemples
//! Cargo, jeux Godot, projets .NET, cibles Make, scripts Composer, Go, Python, scripts shell)
//! et configurations enregistrées dans
//! `.ideuh/run.toml` (versionnable). Chacune se lance dans un onglet du terminal.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use toml_edit::{ArrayOfTables, DocumentMut, Item, Table, TableLike, Value};

use crate::core::Core;
use crate::error::{Error, Result, blocking};
use crate::guard;
use crate::platform::Canonicalize;
use crate::platform::Slash;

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
#[derive(Debug, Default, Deserialize)]
struct RunFile {
    #[serde(default, rename = "config")]
    configs: Vec<RunConfig>,
}

fn run_file(root: &Path) -> PathBuf {
    root.join(crate::tasks::STATE_DIR).join(RUN_FILE)
}

/// Contenu de `.ideuh/run.toml` ; `None` s'il n'existe pas. Un fichier présent mais qui ne se lit
/// pas (droits, encodage) est une erreur : le confondre avec un fichier absent le ferait écraser.
fn read(root: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(run_file(root)) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error::msg(format!("{RUN_FILE} : {e}"))),
    }
}

/// Configurations écrites dans `text`, chacune avec son identifiant.
fn parse(text: &str) -> Result<Vec<RunConfig>> {
    let file: RunFile = toml::from_str(text).map_err(|e| Error::msg(format!("{} : {}", RUN_FILE, e.message())))?;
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

/// Configurations enregistrées.
pub fn saved(root: &Path) -> Result<Vec<RunConfig>> {
    read(root)?.map_or(Ok(vec![]), |text| parse(&text))
}

/// Enregistre les configurations dans le document existant : commentaires et clés qu'IDEuh ne
/// connaît pas sont gardés. Un fichier qui ne se lit pas n'est pas remplacé.
pub fn save(root: &Path, configs: &[RunConfig]) -> Result<()> {
    crate::tasks::ensure_state_dir(root)?;
    let text = read(root)?.unwrap_or_else(|| HEADER.into());
    let body = rewrite(&text, configs)?;
    crate::fs::write_text_atomic(&run_file(root), &body)
}

const HEADER: &str = "# Configurations d'exécution d'IDEuh (barre de titre : ▶). Versionnable.\n";

/// `text` avec `configs` à la place de ses configurations. Chacune reprend la table de même
/// identifiant.
fn rewrite(text: &str, configs: &[RunConfig]) -> Result<String> {
    let previous = parse(text)?;
    let mut doc: DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| Error::msg(format!("{RUN_FILE} : {}", e.message())))?;
    // Commentaires qui ne sont à aucune configuration, à replacer devant la suivante.
    let mut orphans = String::new();
    let key_comment = doc
        .key("config")
        .and_then(|key| key.leaf_decor().prefix())
        .and_then(|prefix| prefix.as_str())
        .map(String::from);
    let old: Vec<Table> = match doc.get("config") {
        Some(Item::ArrayOfTables(tables)) => tables.iter().cloned().collect(),
        // Écrite en ligne (`config = []`, par exemple) : réécrite en `[[config]]`.
        Some(item) => {
            orphans = key_comment.unwrap_or_default();
            let tables = item.clone().into_array_of_tables();
            doc.remove("config");
            tables.map_or_else(|_| Vec::new(), |t| t.into_iter().collect())
        }
        None => Vec::new(),
    };
    // Places des en-têtes dans le fichier, redonnées dans le nouvel ordre.
    let mut positions: Vec<isize> = old.iter().filter_map(Table::position).collect();
    positions.sort_unstable();

    let mut used = vec![false; old.len()];
    let matches: Vec<Option<usize>> = configs
        .iter()
        .map(|config| {
            let free = |i: &usize| !used[*i] && previous[*i].id == config.id;
            // Identifiant en double (bloc recopié à la main) : le nom départage.
            let found = (0..old.len())
                .find(|i| free(i) && previous[*i].name == config.name)
                .or_else(|| (0..old.len()).find(free));
            if let Some(i) = found {
                used[i] = true;
            }
            found
        })
        .collect();

    let mut tables = ArrayOfTables::new();
    // Les commentaires détachés d'une configuration retirée (en-tête du fichier) restent.
    for (table, _) in old.iter().zip(&used).filter(|(_, used)| !**used) {
        orphans.push_str(detached(prefix(table)));
    }
    for (index, (config, found)) in configs.iter().zip(matches).enumerate() {
        let mut table = found.map_or_else(Table::new, |i| old[i].clone());
        fill(&mut table, config);
        set_position(&mut table, positions.get(index).or(positions.last()).copied());
        tables.push(table);
    }
    // Fichier fait des seuls commentaires : les configurations vont après.
    if old.is_empty() && doc.as_table().is_empty() {
        let trailing = doc.trailing().as_str().unwrap_or_default().trim().to_string();
        if !trailing.is_empty() {
            orphans.push_str(&format!("{trailing}\n\n"));
            doc.set_trailing("");
        }
    }
    if let Some(first) = tables.get_mut(0) {
        if !orphans.is_empty() {
            let own = prefix(first).trim_start_matches(['\r', '\n']);
            let joined = format!("{}\n\n{own}", orphans.trim_end());
            first.decor_mut().set_prefix(joined);
        }
        doc.insert("config", Item::ArrayOfTables(tables));
    } else {
        doc.remove("config");
        if !orphans.is_empty() {
            let trailing = doc.trailing().as_str().unwrap_or_default();
            let joined = format!("{}\n{trailing}", orphans.trim_end());
            doc.set_trailing(joined);
        }
    }
    Ok(doc.to_string())
}

/// Commentaires et lignes vides écrits au-dessus d'une table.
fn prefix(table: &Table) -> &str {
    let prefix = table.decor().prefix().and_then(|p| p.as_str());
    prefix.unwrap_or_default()
}

/// Début de `prefix` jusqu'à sa dernière ligne vide : des commentaires qu'une ligne vide sépare de
/// la table ne la décrivent pas.
fn detached(prefix: &str) -> &str {
    let mut end = 0;
    let mut read = 0;
    for line in prefix.split_inclusive('\n') {
        read += line.len();
        if line.trim().is_empty() {
            end = read;
        }
    }
    let detached = &prefix[..end];
    if detached.contains('#') { detached } else { "" }
}

/// Place d'une configuration et de ses sous-tables (`[config.env]`) : séparées, une sous-table
/// passerait à la configuration voisine.
fn set_position(table: &mut Table, position: Option<isize>) {
    table.set_position(position);
    for (_, item) in table.iter_mut() {
        match item {
            Item::Table(child) => set_position(child, position),
            Item::ArrayOfTables(children) => {
                for child in children.iter_mut() {
                    set_position(child, position);
                }
            }
            _ => {}
        }
    }
}

/// Reporte `config` dans sa table, sans toucher à ce qui n'a pas changé.
fn fill(table: &mut Table, config: &RunConfig) {
    set_string(table, "id", &config.id);
    set_string(table, "name", &config.name);
    set_string(table, "command", &config.command);
    if !config.cwd.is_empty() || table.contains_key("cwd") {
        set_string(table, "cwd", &config.cwd);
    }
    if config.env.is_empty() {
        table.remove("env");
        return;
    }
    let env = table.entry("env").or_insert_with(|| Item::Table(Table::new()));
    let Some(env) = env.as_table_like_mut() else {
        return;
    };
    let gone: Vec<String> = env
        .iter()
        .map(|(name, _)| name.to_string())
        .filter(|name| !config.env.contains_key(name))
        .collect();
    let added = config.env.keys().any(|name| !env.contains_key(name));
    for name in &gone {
        env.remove(name);
    }
    for (name, value) in &config.env {
        set_string(env, name, value);
    }
    // Table en ligne dont les clés changent : espaces et virgules à refaire.
    if (added || !gone.is_empty())
        && let Some(inline) = table.get_mut("env").and_then(Item::as_inline_table_mut)
    {
        inline.fmt();
    }
}

/// Écrit une chaîne en gardant le commentaire qui la suit ; inchangée, sa forme reste.
fn set_string(table: &mut dyn TableLike, key: &str, value: &str) {
    let Some(item) = table.get_mut(key) else {
        table.insert(key, toml_edit::value(value));
        return;
    };
    if item.as_str() == Some(value) {
        return;
    }
    let mut new = Value::from(value);
    if let Some(old) = item.as_value() {
        *new.decor_mut() = old.decor().clone();
    }
    *item = Item::Value(new);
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
                let name = e.file_name().slash();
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
    dir.strip_prefix(root).unwrap_or(dir).slash()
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
    let manifest = dir.join("Cargo.toml").canonical().ok();
    for package in metadata
        .iter()
        .flat_map(|m| m["packages"].as_array().into_iter().flatten())
    {
        // Seulement les paquets de ce dossier (pas tout l'espace de travail).
        let here = package["manifest_path"]
            .as_str()
            .and_then(|p| Path::new(p).canonical().ok());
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
    path.file_name().unwrap_or_default().slash()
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
        let Ok(canonical) = project.canonical() else {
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
            let name = project.file_stem().unwrap_or_default().slash();
            let path = project.strip_prefix(dir).unwrap_or(&project).slash();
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
    for script in files_with_ext(dir, "sh") {
        if !crate::platform::is_executable(&script) {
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

pub async fn run_configs(core: &Core, root: &str) -> Result<RunConfigs> {
    let root = guard::check(core, root)?;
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

pub async fn run_configs_save(core: &Core, root: &str, configs: Vec<RunConfig>) -> Result<()> {
    let root = guard::check(core, root)?;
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
            std::fs::create_dir_all(root.join("build")).unwrap();
            std::fs::write(root.join("build/run.sh"), "#!/bin/sh\n").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(root.join("build/run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
            }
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
        crate::test_util::remove_dir(root);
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
        crate::test_util::remove_dir(root);
    }

    fn temp_root() -> PathBuf {
        let root = std::env::temp_dir().join(format!("ideuh-runfile-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join(crate::tasks::STATE_DIR)).unwrap();
        root
    }

    const WRITTEN: &str = r#"# En-tête du fichier

version = 2 # clé inconnue

# Le serveur
[[config]]
id = "a"
name = "A" # son nom
command = "run a"
couleur = "bleu"

[config.env]
# port d'écoute
PORT = "1"

# Le second
[[config]]
name = "B"
command = "run b"
env = { X = "1" }

[autre]
cle = true
# fin
"#;

    #[test]
    fn saving_keeps_comments_and_unknown_keys() {
        let root = temp_root();
        std::fs::write(run_file(&root), WRITTEN).unwrap();
        let mut list = saved(&root).unwrap();
        save(&root, &list).unwrap();
        let text = std::fs::read_to_string(run_file(&root)).unwrap();
        // Seul ajout : l'identifiant de la configuration qui n'en avait pas.
        assert_eq!(text.replace("id = \"saved:1\"\n", ""), WRITTEN);

        list[0].name = "A2".into();
        list[0].env.insert("DEBUG".into(), "a\nb".into());
        list[1].env.insert("Y".into(), "2".into());
        list.push(RunConfig {
            id: "c".into(),
            name: "C".into(),
            command: "run c".into(),
            cwd: String::new(),
            env: BTreeMap::from([("Z".into(), "3".into())]),
            kind: "saved".into(),
        });
        save(&root, &list).unwrap();
        assert_eq!(saved(&root).unwrap(), list);
        let text = std::fs::read_to_string(run_file(&root)).unwrap();
        for kept in [
            "# En-tête du fichier",
            "version = 2 # clé inconnue",
            "# Le serveur",
            "name = \"A2\" # son nom",
            "couleur = \"bleu\"",
            "# port d'écoute",
            "# Le second",
            "[autre]\ncle = true",
            "# fin",
        ] {
            assert!(text.contains(kept), "{kept} absent de {text}");
        }

        // Ordre changé, première retirée : chacune garde ses variables, l'en-tête reste.
        for order in [vec![2, 0, 1], vec![1, 2], vec![]] {
            let wanted: Vec<RunConfig> = order.iter().map(|&i| list[i].clone()).collect();
            std::fs::write(run_file(&root), &text).unwrap();
            save(&root, &wanted).unwrap();
            assert_eq!(saved(&root).unwrap(), wanted);
            let after = std::fs::read_to_string(run_file(&root)).unwrap();
            assert!(after.contains("# En-tête du fichier"), "{after}");
            assert!(after.contains("[autre]"), "{after}");
        }
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn inline_and_missing_lists_are_written() {
        let root = temp_root();
        let c = RunConfig {
            id: "a".into(),
            name: "A".into(),
            command: "true".into(),
            cwd: String::new(),
            env: BTreeMap::new(),
            kind: "saved".into(),
        };
        for text in ["# seul\nconfig = []\n", "# seul\n"] {
            std::fs::write(run_file(&root), text).unwrap();
            save(&root, std::slice::from_ref(&c)).unwrap();
            assert_eq!(saved(&root).unwrap(), std::slice::from_ref(&c));
            let after = std::fs::read_to_string(run_file(&root)).unwrap();
            assert!(after.starts_with("# seul\n"), "{after}");
        }
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn an_unreadable_file_is_neither_empty_nor_overwritten() {
        let root = temp_root();
        // UTF-16, avec son BOM.
        let utf16: Vec<u8> = "\u{feff}[[config]]\n"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        for bytes in [utf16, b"[[config]]\nname = 1".to_vec()] {
            std::fs::write(run_file(&root), &bytes).unwrap();
            assert!(saved(&root).is_err());
            assert!(save(&root, &[]).is_err());
            assert_eq!(std::fs::read(run_file(&root)).unwrap(), bytes);
        }
        crate::test_util::remove_dir(root);
    }
}
