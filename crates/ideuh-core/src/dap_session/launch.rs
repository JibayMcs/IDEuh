//! Débogage d'une configuration d'exécution : adaptateur à utiliser, et arguments de la requête
//! `launch`. Fonctions pures, portées de `src/lib/debug/launch.ts`.

use serde_json::{Value, json};

use crate::dap::DotnetOutput;
use crate::run::RunConfig;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Adapter {
    CodeLldb,
    JsDebug,
    NetCoreDbg,
}

impl Adapter {
    /// Identifiant du débogueur dans la boîte à outils et dans [`crate::dap`].
    pub fn id(self) -> &'static str {
        match self {
            Self::CodeLldb => "codelldb",
            Self::JsDebug => "js-debug",
            Self::NetCoreDbg => "netcoredbg",
        }
    }

    /// `adapterID` de la requête `initialize`.
    pub fn dap_id(self) -> &'static str {
        match self {
            Self::CodeLldb => "lldb",
            Self::JsDebug => "pwa-node",
            Self::NetCoreDbg => "coreclr",
        }
    }
}

/// Découpage simple d'une ligne de commande (guillemets simples ou doubles).
pub fn split_command(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote = None;
    let mut has = false;
    for ch in line.trim().chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => cur.push(ch),
            None if ch == '"' || ch == '\'' => {
                quote = Some(ch);
                has = true;
            }
            None if ch.is_whitespace() => {
                if !cur.is_empty() || has {
                    out.push(std::mem::take(&mut cur));
                }
                has = false;
            }
            None => cur.push(ch),
        }
    }
    if !cur.is_empty() || has {
        out.push(cur);
    }
    out
}

const JS_RUNNERS: [&str; 6] = ["npm", "pnpm", "yarn", "bun", "node", "npx"];

/// Adaptateur capable de déboguer la configuration, s'il y en a un.
pub fn adapter_for(config: &RunConfig) -> Option<Adapter> {
    let words = split_command(&config.command);
    let tool = words.first().map(String::as_str);
    let sub = words.get(1).map(String::as_str);
    if tool == Some("cargo") && matches!(sub, Some("run" | "test")) {
        return Some(Adapter::CodeLldb);
    }
    if dotnet_plan(&config.command).is_some() {
        return Some(Adapter::NetCoreDbg);
    }
    tool.filter(|t| JS_RUNNERS.contains(t)).map(|_| Adapter::JsDebug)
}

/// Programme .NET à déboguer : jeu Godot en C#, ou `dotnet run`.
#[derive(Debug, Clone, PartialEq)]
pub struct DotnetPlan {
    /// Arguments de `dotnet` pour compiler avant le lancement (`build …`), s'il y a lieu.
    pub build: Option<Vec<String>>,
    /// Programme hôte lancé tel quel (Godot), à chercher dans le PATH.
    pub host: Option<String>,
    /// `dotnet run` : projet dont l'assemblage est lancé (vide : celui du dossier).
    pub project: Option<String>,
    pub args: Vec<String>,
}

fn is_godot(tool: &str) -> bool {
    let name = tool.rsplit('/').next().unwrap_or_default();
    name.get(..5).is_some_and(|start| start.eq_ignore_ascii_case("godot"))
}

/// Arguments de `dotnet build` pour le débogueur : verbosité par défaut (les lignes
/// `Projet -> chemin.dll` indiquent les assemblages produits).
fn debug_build(args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut args = args.iter();
    while let Some(a) = args.next() {
        if a == "--nologo" || ["-v:", "-verbosity:", "--verbosity:"].iter().any(|p| a.starts_with(p)) {
            continue;
        }
        if a == "-v" || a == "--verbosity" {
            args.next();
            continue;
        }
        out.push(a.clone());
    }
    out
}

/// Commande .NET déboguable : `[dotnet build … &&] godot …` (jeu Godot, compilé d'abord car
/// Godot hors éditeur ne compile pas le C#), ou `dotnet run [--project P] [-- args]`.
pub fn dotnet_plan(command: &str) -> Option<DotnetPlan> {
    let segments: Vec<Vec<String>> = command
        .split("&&")
        .map(split_command)
        .filter(|w| !w.is_empty())
        .collect();
    let (pre, last) = match segments.as_slice() {
        [last] => (None, last),
        [pre, last] => (Some(pre), last),
        _ => return None,
    };
    let is = |words: &[String], sub: &str| words[0] == "dotnet" && words.get(1).is_some_and(|w| w == sub);
    if pre.is_some_and(|p| !is(p, "build")) {
        return None;
    }
    let build = pre.map(|p| debug_build(&p[1..]));
    if is_godot(&last[0]) {
        return Some(DotnetPlan {
            build,
            host: Some(last[0].clone()),
            project: None,
            args: last[1..].to_vec(),
        });
    }
    if pre.is_some() || !is(last, "run") {
        return None;
    }
    // dotnet run : options de compilation reprises, celles du lancement ignorées.
    let dash = last.iter().position(|w| w == "--");
    let mut own = last[2..dash.unwrap_or(last.len())].iter();
    let mut project = String::new();
    let mut flags = Vec::new();
    while let Some(a) = own.next() {
        match a.as_str() {
            "--project" | "-p" => project = own.next().cloned().unwrap_or_default(),
            "-c" | "--configuration" | "-f" | "--framework" | "-r" | "--runtime" => {
                flags.push(a.clone());
                flags.push(own.next().cloned().unwrap_or_default());
            }
            _ => {}
        }
    }
    let mut build = vec!["build".to_string()];
    if !project.is_empty() {
        build.push(project.clone());
    }
    build.extend(flags);
    Some(DotnetPlan {
        build: Some(build),
        host: None,
        project: Some(project),
        args: dash.map(|i| last[i + 1..].to_vec()).unwrap_or_default(),
    })
}

/// Assemblage à lancer parmi ceux produits par `dotnet build` : celui du projet, sinon le dernier.
pub fn pick_assembly<'a>(outputs: &'a [DotnetOutput], project: &str) -> Option<&'a str> {
    let file = project.rsplit('/').next().unwrap_or_default();
    let name = file
        .strip_suffix(".csproj")
        .or_else(|| file.strip_suffix(".fsproj"))
        .unwrap_or(file);
    let own = outputs.iter().rev().find(|o| !name.is_empty() && o.project == name);
    own.or_else(|| outputs.last()).map(|o| o.path.as_str())
}

/// Programme Rust à compiler : arguments de `cargo` (sans `--message-format`) et du programme.
#[derive(Debug, Clone, PartialEq)]
pub struct CargoPlan {
    pub build: Vec<String>,
    pub args: Vec<String>,
}

pub fn cargo_plan(command: &str) -> Option<CargoPlan> {
    let words = split_command(command);
    if words.first().is_none_or(|w| w != "cargo") {
        return None;
    }
    let dash = words.iter().position(|w| w == "--");
    let own = without_message_format(&words[1..dash.unwrap_or(words.len())]);
    let mut args = dash.map(|i| words[i + 1..].to_vec()).unwrap_or_default();
    let (sub, rest) = own.split_first()?;
    let build = match sub.as_str() {
        "run" => std::iter::once("build".to_string())
            .chain(rest.iter().cloned())
            .collect(),
        "test" => {
            // Filtre de tests (premier argument libre) : transmis au binaire de test.
            let (flags, mut filter): (Vec<String>, Vec<String>) =
                rest.iter().cloned().partition(|r| r.starts_with('-'));
            filter.append(&mut args);
            args = filter;
            ["test".to_string(), "--no-run".to_string()]
                .into_iter()
                .chain(flags)
                .collect()
        }
        _ => return None,
    };
    Some(CargoPlan { build, args })
}

/// Retire `--message-format`, sous les deux formes (`--message-format=x`, `--message-format x`) : IDEuh
/// fixe le sien pour lire les exécutables produits par la compilation.
fn without_message_format(words: &[String]) -> Vec<String> {
    let mut kept = Vec::with_capacity(words.len());
    let mut value_next = false;
    for word in words {
        if std::mem::take(&mut value_next) {
            continue;
        }
        match word.as_str() {
            "--message-format" => value_next = true,
            w if w.starts_with("--message-format=") => {}
            _ => kept.push(word.clone()),
        }
    }
    kept
}

#[derive(Debug, Default, Clone)]
pub struct LaunchContext {
    /// Dossier de travail absolu.
    pub cwd: String,
    /// Exécutable compilé (Rust), assemblage ou hôte (Godot) pour .NET.
    pub program: Option<String>,
    /// Node géré par IDEuh : dossier `bin` et PATH à donner au programme.
    pub node_bin: Option<String>,
    pub path: Option<String>,
}

/// Arguments de la requête `launch` de l'adaptateur.
pub fn launch_args(config: &RunConfig, adapter: Adapter, ctx: &LaunchContext) -> Value {
    match adapter {
        Adapter::CodeLldb => json!({
            "type": "lldb",
            "request": "launch",
            "name": config.name,
            "program": ctx.program,
            "args": cargo_plan(&config.command).map(|p| p.args).unwrap_or_default(),
            "cwd": ctx.cwd,
            "env": config.env,
            // Sortie du programme dans la console de débogage.
            "terminal": "console",
            "sourceLanguages": ["rust"],
        }),
        Adapter::NetCoreDbg => json!({
            "type": "coreclr",
            "request": "launch",
            "name": config.name,
            "program": ctx.program,
            "args": dotnet_plan(&config.command).map(|p| p.args).unwrap_or_default(),
            "cwd": ctx.cwd,
            "env": config.env,
            "stopAtEntry": false,
            "justMyCode": true,
        }),
        Adapter::JsDebug => {
            let mut words = split_command(&config.command).into_iter();
            let runner = words.next().unwrap_or_default();
            // npm et node : ceux du Node géré (celui du système peut manquer à une app lancée
            // du bureau).
            let executable = match &ctx.node_bin {
                Some(bin) if ["npm", "node", "npx"].contains(&runner.as_str()) => format!("{bin}/{runner}"),
                _ => runner,
            };
            let mut env = config.env.clone();
            if let Some(path) = &ctx.path {
                env.insert("PATH".into(), path.clone());
            }
            json!({
                "type": "pwa-node",
                "request": "launch",
                "name": config.name,
                "runtimeExecutable": executable,
                "runtimeArgs": words.collect::<Vec<_>>(),
                "cwd": ctx.cwd,
                "env": env,
                "console": "internalConsole",
                "outputCapture": "std",
                "skipFiles": ["<node_internals>/**"],
                // Cartes de source du projet seulement (pas celles de npm ni des dépendances).
                "resolveSourceMapLocations": [format!("{}/**", ctx.cwd), "!**/node_modules/**"],
            })
        }
    }
}
