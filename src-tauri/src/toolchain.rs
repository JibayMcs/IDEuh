//! Boîte à outils d'IDEuh : serveurs de langage et runtimes, installés et gérés par l'IDE.
//!
//! Tout vit dans `<données>/ideuh/toolchain/` (ex. `~/.local/share/ideuh/toolchain`), un
//! dossier par composant et par version. IDEuh n'utilise jamais le `PATH` du système pour
//! lancer ses serveurs : un outil détecté sur la machine n'est qu'une information, sauf si
//! l'utilisateur l'autorise explicitement pour un langage (`[lsp.<langage>] use_system`).
//!
//! Limite assumée : la chaîne d'outils *du projet* (cargo, Gradle, SDK Android…) reste celle
//! de l'utilisateur ; on la signale si elle manque.

use std::collections::HashSet;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Component as PathComponent, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use sha2::Digest;
use tauri::State;
use tauri::ipc::Channel;

use crate::error::{Error, Result, blocking};
use crate::platform::Slash;

// ---------------------------------------------------------------------------
// Catalogue
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
enum Checksum {
    Sha256(&'static str),
    Sha512(&'static str),
}

#[derive(Debug, Clone, Copy)]
enum Archive {
    /// `.tar.gz`, en retirant `strip` niveaux de dossiers.
    TarGz { strip: usize },
    /// `.zip` (nupkg, vsix…), en ne gardant que ce qui est sous `prefix`.
    Zip { prefix: &'static str },
    /// Un seul fichier compressé en gzip, écrit sous ce nom et rendu exécutable.
    #[cfg_attr(windows, allow(dead_code))]
    Gz { file: &'static str },
}

#[derive(Debug, Clone, Copy)]
enum Source {
    Download {
        url: &'static str,
        size: u64,
        checksum: Checksum,
        archive: Archive,
    },
    /// Paquet npm installé avec le Node géré par IDEuh (jamais celui du système).
    Npm { package: &'static str },
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Runtime,
    Server,
    Debugger,
}

#[derive(Debug, Clone, Copy)]
pub struct Component {
    pub id: &'static str,
    pub name: &'static str,
    pub version: &'static str,
    pub kind: Kind,
    source: Source,
}

#[cfg(unix)]
const NODE: Component = Component {
    id: "node",
    name: "Node.js",
    version: "24.21.0",
    kind: Kind::Runtime,
    source: Source::Download {
        url: "https://nodejs.org/dist/v24.21.0/node-v24.21.0-linux-x64.tar.gz",
        size: 58_088_022,
        checksum: Checksum::Sha256("6e1db87ef58b8819e5d5402eff1536491b18edd8eb7bee5ef7897876e88dc5ff"),
        archive: Archive::TarGz { strip: 1 },
    },
};

#[cfg(windows)]
const NODE: Component = Component {
    id: "node",
    name: "Node.js",
    version: "24.21.0",
    kind: Kind::Runtime,
    source: Source::Download {
        url: "https://nodejs.org/dist/v24.21.0/node-v24.21.0-win-x64.zip",
        size: 37_618_919,
        checksum: Checksum::Sha256("158f7685b44de51f6c0df1d153526cbcd3e1bc739a8dfc607721cef75de9e541"),
        archive: Archive::Zip {
            prefix: "node-v24.21.0-win-x64/",
        },
    },
};

const INTELEPHENSE: Component = Component {
    id: "intelephense",
    name: "Intelephense",
    version: "1.18.5",
    kind: Kind::Server,
    source: Source::Npm {
        package: "intelephense@1.18.5",
    },
};

#[cfg(unix)]
const DOTNET_SDK: Component = Component {
    id: "dotnet-sdk",
    name: ".NET SDK",
    version: "10.0.401",
    kind: Kind::Runtime,
    source: Source::Download {
        url: "https://builds.dotnet.microsoft.com/dotnet/Sdk/10.0.401/dotnet-sdk-10.0.401-linux-x64.tar.gz",
        size: 240_059_572,
        checksum: Checksum::Sha512(
            "51c8b999af9e8dd9998c9edc5944e19a90788862068acd38694e098889054ce8c23d4f0c5cccfa16bf187d044562359e5ee69a9f8ad0bbe913ba90311fbce25b",
        ),
        archive: Archive::TarGz { strip: 0 },
    },
};

#[cfg(windows)]
const DOTNET_SDK: Component = Component {
    id: "dotnet-sdk",
    name: ".NET SDK",
    version: "10.0.401",
    kind: Kind::Runtime,
    source: Source::Download {
        url: "https://builds.dotnet.microsoft.com/dotnet/Sdk/10.0.401/dotnet-sdk-10.0.401-win-x64.zip",
        size: 300_608_304,
        checksum: Checksum::Sha512(
            "24b670ad3d923bfcf47df6c3b034152398b42f6dbc388e10d783aee1cfb5e5817d399fc0ae2a12cfa822a55e61d34830ccb15c50ef6efee437ab874bb7c79430",
        ),
        archive: Archive::Zip { prefix: "" },
    },
};

const CSHARP_LS: Component = Component {
    id: "csharp-ls",
    name: "csharp-ls",
    version: "0.28.0",
    kind: Kind::Server,
    source: Source::Download {
        url: "https://api.nuget.org/v3-flatcontainer/csharp-ls/0.28.0/csharp-ls.0.28.0.nupkg",
        size: 21_643_814,
        checksum: Checksum::Sha256("8f815e4f22674106a8244beba07e4b4b062e31528e404aa8489312effb8c0e0c"),
        archive: Archive::Zip {
            prefix: "tools/net10.0/any/",
        },
    },
};

#[cfg(unix)]
const JRE: Component = Component {
    id: "jre",
    name: "Java (Temurin JRE)",
    version: "21.0.12.1",
    kind: Kind::Runtime,
    source: Source::Download {
        url: "https://github.com/adoptium/temurin21-binaries/releases/download/jdk-21.0.12.1%2B1/OpenJDK21U-jre_x64_linux_hotspot_21.0.12.1_1.tar.gz",
        size: 52_059_408,
        checksum: Checksum::Sha256("2413149700df0f7d440500a84a8f764c535f21e5a5e87d38328b64eec2c5b500"),
        archive: Archive::TarGz { strip: 1 },
    },
};

#[cfg(windows)]
const JRE: Component = Component {
    id: "jre",
    name: "Java (Temurin JRE)",
    version: "21.0.12.1",
    kind: Kind::Runtime,
    source: Source::Download {
        url: "https://github.com/adoptium/temurin21-binaries/releases/download/jdk-21.0.12.1%2B1/OpenJDK21U-jre_x64_windows_hotspot_21.0.12.1_1.zip",
        size: 48_999_141,
        checksum: Checksum::Sha256("d35f31e712f0fcf6ac5a093edc90204fbff22f720ba3950bd09d331d5e621636"),
        archive: Archive::Zip {
            prefix: "jdk-21.0.12.1+1-jre/",
        },
    },
};

const JDTLS: Component = Component {
    id: "jdtls",
    name: "Eclipse JDT LS",
    version: "1.61.0",
    kind: Kind::Server,
    source: Source::Download {
        url: "https://download.eclipse.org/jdtls/milestones/1.61.0/jdt-language-server-1.61.0-202609031315.tar.gz",
        size: 51_037_522,
        checksum: Checksum::Sha256("338e7e73d61836651ba2453919a0d34fa763eb4e7c03342092309bffb8934c64"),
        archive: Archive::TarGz { strip: 0 },
    },
};

#[cfg(unix)]
/// Serveur Kotlin de JetBrains : embarque son propre runtime (JBR).
const KOTLIN_LSP: Component = Component {
    id: "kotlin-lsp",
    name: "Kotlin LSP (JetBrains)",
    version: "263.6379.0",
    kind: Kind::Server,
    source: Source::Download {
        url: "https://download.jetbrains.com/language-server/kotlin-server/263.6379.0/kotlin-server-0.0.13-linux-amd64.vsix",
        size: 371_308_864,
        checksum: Checksum::Sha256("0b5cf7568b1955f9f42273fa926b1313847d13f2c84cea8310a45617a2975ca9"),
        archive: Archive::Zip {
            prefix: "extension/server/",
        },
    },
};

#[cfg(windows)]
const KOTLIN_LSP: Component = Component {
    id: "kotlin-lsp",
    name: "Kotlin LSP (JetBrains)",
    version: "263.6379.0",
    kind: Kind::Server,
    source: Source::Download {
        url: "https://download.jetbrains.com/language-server/kotlin-server/263.6379.0/kotlin-server-0.0.13-win-amd64.vsix",
        size: 365_334_164,
        checksum: Checksum::Sha256("a3c78f42ae73f6a1776df5fce9098dcf6d47dcac0ba7a844dad96051d328fa01"),
        archive: Archive::Zip {
            prefix: "extension/server/",
        },
    },
};

#[cfg(unix)]
const RUST_ANALYZER: Component = Component {
    id: "rust-analyzer",
    name: "rust-analyzer",
    version: "2026-10-05",
    kind: Kind::Server,
    source: Source::Download {
        url: "https://github.com/rust-lang/rust-analyzer/releases/download/2026-10-05/rust-analyzer-x86_64-unknown-linux-gnu.gz",
        size: 14_000_000,
        checksum: Checksum::Sha256("28070188df63b6f217768040781decc8db43bc9d29b126847acb365575b09bc9"),
        archive: Archive::Gz { file: "rust-analyzer" },
    },
};

#[cfg(windows)]
const RUST_ANALYZER: Component = Component {
    id: "rust-analyzer",
    name: "rust-analyzer",
    version: "2026-10-05",
    kind: Kind::Server,
    source: Source::Download {
        url: "https://github.com/rust-lang/rust-analyzer/releases/download/2026-10-05/rust-analyzer-x86_64-pc-windows-msvc.zip",
        size: 17_575_054,
        checksum: Checksum::Sha256("5a9d499aa26d835406cbccfc52f12bce8286733c5bfe62d79f0ed87cae2e64b9"),
        archive: Archive::Zip { prefix: "" },
    },
};

#[cfg(unix)]
/// TypeScript 7 (compilateur natif en Go) : son serveur de langage est intégré
/// (`tsc --lsp --stdio`). Binaire autonome : ni Node ni dépendance.
const TYPESCRIPT: Component = Component {
    id: "typescript",
    name: "TypeScript",
    version: "7.0.2",
    kind: Kind::Server,
    source: Source::Download {
        url: "https://registry.npmjs.org/@typescript/typescript-linux-x64/-/typescript-linux-x64-7.0.2.tgz",
        size: 9_669_334,
        checksum: Checksum::Sha512(
            "11875fd9c360eeb8025899f109d27e177577f4ef2285bdfb78702ed4b2bca00162ce04d06cf38aef31c75db3edf2b5f6e023aa3835de237b087f47c25c6ec7fc",
        ),
        archive: Archive::TarGz { strip: 1 },
    },
};

#[cfg(windows)]
const TYPESCRIPT: Component = Component {
    id: "typescript",
    name: "TypeScript",
    version: "7.0.2",
    kind: Kind::Server,
    source: Source::Download {
        url: "https://registry.npmjs.org/@typescript/typescript-win32-x64/-/typescript-win32-x64-7.0.2.tgz",
        size: 9_776_626,
        checksum: Checksum::Sha512(
            "d014371e40071e528b4a9d6a46f7f7494846a46b03ba107f8e0170ef982ecaa6f126a11a4b40b0fd514ef22da71e094953340246d30c47f20100a137113302e2",
        ),
        archive: Archive::TarGz { strip: 1 },
    },
};

#[cfg(unix)]
/// Adaptateur de débogage DAP de LLDB : Rust, C, C++ (LLDB et son Python embarqués).
const CODELLDB: Component = Component {
    id: "codelldb",
    name: "CodeLLDB",
    version: "1.12.3",
    kind: Kind::Debugger,
    source: Source::Download {
        url: "https://github.com/vadimcn/codelldb/releases/download/v1.12.3/codelldb-linux-x64.vsix",
        size: 55_571_094,
        checksum: Checksum::Sha256("1cd7f386598022b51a5b93b9ffa23e812b23f519cfe1833384ec4bef4bfd1be1"),
        archive: Archive::Zip { prefix: "extension/" },
    },
};

#[cfg(windows)]
const CODELLDB: Component = Component {
    id: "codelldb",
    name: "CodeLLDB",
    version: "1.12.3",
    kind: Kind::Debugger,
    source: Source::Download {
        url: "https://github.com/vadimcn/codelldb/releases/download/v1.12.3/codelldb-win32-x64.vsix",
        size: 50_943_475,
        checksum: Checksum::Sha256("a916e509308dac817732f63ca604a8b93ed29cd16f38a2fa9f0b64ed58e8f51a"),
        archive: Archive::Zip { prefix: "extension/" },
    },
};

/// Adaptateur DAP JavaScript / TypeScript de VS Code (serveur TCP, sur le Node géré).
const JS_DEBUG: Component = Component {
    id: "js-debug",
    name: "js-debug",
    version: "1.140.0",
    kind: Kind::Debugger,
    source: Source::Download {
        url: "https://github.com/microsoft/vscode-js-debug/releases/download/v1.140.0/js-debug-dap-v1.140.0.tar.gz",
        size: 1_249_709,
        checksum: Checksum::Sha256("27dab92937ec1ab35821ae955aac867544fe06a1b6307229049f2d789af10968"),
        archive: Archive::TarGz { strip: 1 },
    },
};

#[cfg(unix)]
/// Adaptateur DAP .NET (C#, F#), y compris le C# des jeux Godot. 3.1.3 plutôt que 3.2 : la
/// 3.2 exige la glibc 2.38 (absente des Ubuntu 22.04).
const NETCOREDBG: Component = Component {
    id: "netcoredbg",
    name: "netcoredbg",
    version: "3.1.3-1062",
    kind: Kind::Debugger,
    source: Source::Download {
        url: "https://github.com/Samsung/netcoredbg/releases/download/3.1.3-1062/netcoredbg-linux-amd64.tar.gz",
        size: 3_496_193,
        checksum: Checksum::Sha256("3814341c028c81ff7eea03ac316ad92e9ad7d705d2a00e3e3df269cdc241c763"),
        archive: Archive::TarGz { strip: 1 },
    },
};

#[cfg(windows)]
const NETCOREDBG: Component = Component {
    id: "netcoredbg",
    name: "netcoredbg",
    version: "3.1.3-1062",
    kind: Kind::Debugger,
    source: Source::Download {
        url: "https://github.com/Samsung/netcoredbg/releases/download/3.1.3-1062/netcoredbg-win64.zip",
        size: 3_475_639,
        checksum: Checksum::Sha256("c67ae052e0bcb9ce37000f261e2d397a0d5b6615cafe30c868239a78598dfb37"),
        archive: Archive::Zip { prefix: "netcoredbg/" },
    },
};

const COMPONENTS: [Component; 12] = [
    NODE,
    INTELEPHENSE,
    DOTNET_SDK,
    CSHARP_LS,
    JRE,
    JDTLS,
    KOTLIN_LSP,
    RUST_ANALYZER,
    TYPESCRIPT,
    CODELLDB,
    JS_DEBUG,
    NETCOREDBG,
];

/// Exécutables dans les composants installés : leur place et leur nom diffèrent sous Windows
/// (`node.exe` à la racine de Node, `.exe` partout).
pub mod bin {
    #[cfg(unix)]
    mod p {
        pub const NODE_DIR: &str = "bin";
        pub const NODE: &str = "node";
        pub const NPM_CLI: &str = "lib/node_modules/npm/bin/npm-cli.js";
        pub const DOTNET: &str = "dotnet";
        pub const JAVA_DIR: &str = "bin";
        pub const JAVA: &str = "bin/java";
        pub const TSC: &str = "lib/tsc";
        pub const KOTLIN_LSP: &str = "bin/intellij-server";
        pub const RUST_ANALYZER: &str = "rust-analyzer";
        pub const CODELLDB: &str = "adapter/codelldb";
        pub const LIBLLDB: &str = "lldb/lib/liblldb.so";
        pub const NETCOREDBG: &str = "netcoredbg";
    }
    #[cfg(windows)]
    mod p {
        pub const NODE_DIR: &str = "";
        pub const NODE: &str = "node.exe";
        pub const NPM_CLI: &str = "node_modules/npm/bin/npm-cli.js";
        pub const DOTNET: &str = "dotnet.exe";
        pub const JAVA_DIR: &str = "bin";
        pub const JAVA: &str = "bin/java.exe";
        pub const TSC: &str = "lib/tsc.exe";
        pub const KOTLIN_LSP: &str = "bin/intellij-server.exe";
        pub const RUST_ANALYZER: &str = "rust-analyzer.exe";
        pub const CODELLDB: &str = "adapter/codelldb.exe";
        pub const LIBLLDB: &str = "lldb/bin/liblldb.dll";
        pub const NETCOREDBG: &str = "netcoredbg.exe";
    }
    pub use p::*;
}

/// Débogueurs (adaptateurs DAP) et leurs composants, comme les langages pour les serveurs.
#[derive(Debug, Clone, Copy)]
pub struct Debugger {
    pub id: &'static str,
    pub name: &'static str,
    pub components: &'static [&'static str],
}

pub const DEBUGGERS: [Debugger; 3] = [
    Debugger {
        id: "codelldb",
        name: "Rust, C, C++ (CodeLLDB)",
        components: &["codelldb"],
    },
    Debugger {
        id: "js-debug",
        name: "JavaScript / TypeScript (js-debug)",
        components: &["node", "js-debug"],
    },
    Debugger {
        id: "netcoredbg",
        name: "C# / .NET, Godot (netcoredbg)",
        components: &["netcoredbg"],
    },
];

pub fn debugger(id: &str) -> Result<&'static Debugger> {
    DEBUGGERS
        .iter()
        .find(|d| d.id == id)
        .ok_or_else(|| Error::msg(format!("débogueur inconnu : {id}")))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DebuggerStatus {
    pub id: &'static str,
    pub name: &'static str,
    pub installed: bool,
    /// Taille à télécharger pour les composants manquants (octets).
    pub download: u64,
}

#[tauri::command]
pub fn debugger_status() -> Vec<DebuggerStatus> {
    DEBUGGERS
        .iter()
        .map(|d| {
            let missing: Vec<&Component> = d
                .components
                .iter()
                .filter_map(|id| component(id).ok())
                .filter(|c| !is_installed(c))
                .collect();
            DebuggerStatus {
                id: d.id,
                name: d.name,
                installed: missing.is_empty(),
                download: missing
                    .iter()
                    .map(|c| match c.source {
                        Source::Download { size, .. } => size,
                        Source::Npm { .. } => 0,
                    })
                    .sum(),
            }
        })
        .collect()
}

/// Installe les composants manquants d'un débogueur.
#[tauri::command]
pub async fn debugger_install(
    id: String,
    on_event: Channel<InstallEvent>,
    installing: State<'_, Installing>,
) -> Result<()> {
    install_components(debugger(&id)?.components, on_event, &installing).await
}

fn component(id: &str) -> Result<&'static Component> {
    COMPONENTS
        .iter()
        .find(|c| c.id == id)
        .ok_or_else(|| Error::msg(format!("composant inconnu : {id}")))
}

/// Un outil de la chaîne *du projet*, qui reste à la charge de l'utilisateur.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct ProjectTool {
    pub command: &'static str,
    pub purpose: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct Language {
    pub id: &'static str,
    pub name: &'static str,
    /// Identifiants de langage Monaco (et LSP) servis.
    pub monaco: &'static [&'static str],
    /// Composants à installer, dans l'ordre (runtimes d'abord, serveur en dernier).
    pub components: &'static [&'static str],
    /// Commande du serveur si l'utilisateur choisit la version du système.
    pub system_command: &'static str,
    pub project_tools: &'static [ProjectTool],
}

pub const LANGUAGES: [Language; 6] = [
    Language {
        id: "php",
        name: "PHP",
        monaco: &["php"],
        components: &["node", "intelephense"],
        system_command: "intelephense",
        project_tools: &[],
    },
    Language {
        id: "csharp",
        name: "C#",
        monaco: &["csharp"],
        components: &["dotnet-sdk", "csharp-ls"],
        system_command: "csharp-ls",
        project_tools: &[],
    },
    Language {
        id: "java",
        name: "Java",
        monaco: &["java"],
        components: &["jre", "jdtls"],
        system_command: "jdtls",
        project_tools: &[],
    },
    Language {
        id: "kotlin",
        name: "Kotlin",
        monaco: &["kotlin"],
        components: &["kotlin-lsp"],
        system_command: "kotlin-lsp",
        project_tools: &[],
    },
    Language {
        id: "rust",
        name: "Rust",
        monaco: &["rust"],
        components: &["rust-analyzer"],
        system_command: "rust-analyzer",
        project_tools: &[
            ProjectTool {
                command: "cargo",
                purpose: "analyser le projet (cargo metadata)",
            },
            ProjectTool {
                command: "rustc",
                purpose: "bibliothèque standard (rust-src)",
            },
        ],
    },
    Language {
        id: "typescript",
        name: "TypeScript / JavaScript",
        monaco: &["typescript", "javascript"],
        components: &["typescript"],
        // TypeScript 7 installé globalement (npm i -g typescript) ; les versions 6 et
        // antérieures n'ont pas de serveur de langage intégré.
        system_command: "tsc",
        project_tools: &[],
    },
];

pub fn language(id: &str) -> Result<&'static Language> {
    LANGUAGES
        .iter()
        .find(|l| l.id == id)
        .ok_or_else(|| Error::msg(format!("langage inconnu : {id}")))
}

// ---------------------------------------------------------------------------
// Emplacements
// ---------------------------------------------------------------------------

pub fn toolchain_dir() -> Result<PathBuf> {
    // Dossier local (même que `data_dir` sous Linux) : sous Windows, `AppData\Local` plutôt
    // que `Roaming`, synchronisé avec le profil alors que les runtimes pèsent des centaines de Mo.
    let base = dirs::data_local_dir().ok_or_else(|| Error::msg("dossier de données introuvable"))?;
    Ok(base.join("ideuh").join("toolchain"))
}

/// Dossier d'état persistant d'un serveur (caches, index), séparé de son installation.
pub fn state_dir(name: &str) -> Result<PathBuf> {
    let dir = toolchain_dir()?.join(".state").join(name);
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn install_dir(c: &Component) -> Result<PathBuf> {
    Ok(toolchain_dir()?.join(c.id).join(c.version))
}

const MARKER: &str = ".ideuh-installed";

fn is_installed(c: &Component) -> bool {
    install_dir(c).is_ok_and(|d| d.join(MARKER).exists())
}

/// Version (du catalogue) d'un composant.
pub fn component_version(id: &str) -> Option<&'static str> {
    component(id).ok().map(|c| c.version)
}

/// Chemin dans l'installation d'un composant, s'il est installé.
pub fn installed_path(id: &str, rel: &str) -> Result<PathBuf> {
    let c = component(id)?;
    if !is_installed(c) {
        return Err(Error::msg(format!("{} n'est pas installé", c.name)));
    }
    Ok(install_dir(c)?.join(rel))
}

fn dir_size(path: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() => stack.push(e.path()),
                Ok(t) if t.is_file() => total += e.metadata().map(|m| m.len()).unwrap_or(0),
                _ => {}
            }
        }
    }
    total
}

// ---------------------------------------------------------------------------
// Détection sur le système (information seulement)
// ---------------------------------------------------------------------------

/// Dossiers où chercher un outil du système : PATH, puis emplacements utilisateur courants
/// (une app lancée depuis le bureau n'hérite pas toujours du PATH du shell).
fn search_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = crate::process::user_path()
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    if let Some(home) = dirs::home_dir() {
        for rel in [".cargo/bin", ".local/bin", ".dotnet/tools"] {
            dirs.push(home.join(rel));
        }
    }
    dirs
}

pub fn find_system(command: &str) -> Option<PathBuf> {
    crate::platform::find_in(search_dirs(), command)
}

/// PATH donné aux serveurs : celui du système complété des dossiers utilisateur courants,
/// pour qu'ils trouvent la chaîne d'outils du projet (cargo…).
pub fn server_path_env(prepend: &[PathBuf]) -> std::ffi::OsString {
    let mut all: Vec<PathBuf> = prepend.to_vec();
    let mut seen = HashSet::new();
    for d in search_dirs() {
        if seen.insert(d.clone()) {
            all.push(d);
        }
    }
    std::env::join_paths(all).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// État présenté à l'interface
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ComponentStatus {
    pub id: &'static str,
    pub name: &'static str,
    pub version: &'static str,
    pub kind: Kind,
    pub installed: bool,
    /// Taille du téléchargement (pour annoncer le coût avant installation).
    pub download_size: Option<u64>,
    /// Place occupée une fois installé.
    pub installed_size: Option<u64>,
    /// Autres versions présentes dans la boîte à outils (anciennes installations).
    pub other_versions: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LanguageStatus {
    pub id: &'static str,
    pub name: &'static str,
    pub monaco: &'static [&'static str],
    pub components: Vec<ComponentStatus>,
    /// Tous les composants gérés sont installés.
    pub installed: bool,
    /// Serveur trouvé sur le système (information ; utilisé seulement sur option).
    pub system_server: Option<String>,
    pub use_system: bool,
    pub missing_project_tools: Vec<ProjectTool>,
}

fn component_status(c: &Component) -> ComponentStatus {
    let installed = is_installed(c);
    let dir = install_dir(c).ok();
    let installed_size = dir
        .as_ref()
        .filter(|_| installed)
        .and_then(|d| std::fs::read_to_string(d.join(MARKER)).ok())
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v["size"].as_u64());
    let other_versions = dir
        .as_ref()
        .and_then(|d| d.parent())
        .and_then(|p| std::fs::read_dir(p).ok())
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().slash())
                .filter(|v| v != c.version && !v.ends_with(".partial"))
                .collect()
        })
        .unwrap_or_default();
    ComponentStatus {
        id: c.id,
        name: c.name,
        version: c.version,
        kind: c.kind,
        installed,
        download_size: match c.source {
            Source::Download { size, .. } => Some(size),
            Source::Npm { .. } => None,
        },
        installed_size,
        other_versions,
    }
}

pub fn language_status(l: &Language, use_system: bool) -> LanguageStatus {
    let components: Vec<ComponentStatus> = l
        .components
        .iter()
        .filter_map(|id| component(id).ok())
        .map(component_status)
        .collect();
    LanguageStatus {
        id: l.id,
        name: l.name,
        monaco: l.monaco,
        installed: components.iter().all(|c| c.installed),
        components,
        system_server: find_system(l.system_command).map(|p| p.slash()),
        use_system,
        missing_project_tools: l
            .project_tools
            .iter()
            .filter(|t| find_system(t.command).is_none())
            .copied()
            .collect(),
    }
}

#[tauri::command]
pub fn toolchain_status(settings: State<'_, crate::settings::SettingsState>) -> Result<Vec<LanguageStatus>> {
    let s = settings.get();
    Ok(LANGUAGES
        .iter()
        .map(|l| language_status(l, s.lsp.get(l.id).is_some_and(|c| c.use_system)))
        .collect())
}

#[tauri::command]
pub fn toolchain_location() -> Result<String> {
    Ok(toolchain_dir()?.slash())
}

// ---------------------------------------------------------------------------
// Installation
// ---------------------------------------------------------------------------

/// Réception des événements d'installation (canal Tauri, ou sortie console pour `--install`).
type Emit = std::sync::Arc<dyn Fn(InstallEvent) + Send + Sync>;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase", tag = "phase")]
pub enum InstallEvent {
    Download {
        component: String,
        received: u64,
        total: u64,
    },
    Extract {
        component: String,
    },
    Setup {
        component: String,
        line: String,
    },
    Done {
        component: String,
    },
}

/// Composants en cours d'installation (évite deux installations simultanées du même).
#[derive(Default, Clone)]
pub struct Installing(Arc<Mutex<HashSet<&'static str>>>);

struct InstallGuard<'a>(&'a Installing, &'static str);
impl Drop for InstallGuard<'_> {
    fn drop(&mut self) {
        self.0.0.lock().unwrap().remove(self.1);
    }
}

#[tauri::command]
pub async fn toolchain_install(
    language: String,
    on_event: Channel<InstallEvent>,
    installing: State<'_, Installing>,
) -> Result<()> {
    install_components(language_lookup(&language)?.components, on_event, &installing).await
}

/// Installe, dans l'ordre, ceux des composants qui manquent.
async fn install_components(
    components: &'static [&'static str],
    on_event: Channel<InstallEvent>,
    installing: &Installing,
) -> Result<()> {
    for id in components {
        let c = component(id)?;
        if is_installed(c) {
            continue;
        }
        if !installing.0.lock().unwrap().insert(c.id) {
            return Err(Error::msg(format!("{} est déjà en cours d'installation", c.name)));
        }
        let _guard = InstallGuard(installing, c.id);
        let channel = on_event.clone();
        let events: Emit = std::sync::Arc::new(move |e| {
            let _ = channel.send(e);
        });
        blocking(move || install_component(c, &events)).await?;
        let _ = on_event.send(InstallEvent::Done { component: c.id.into() });
    }
    Ok(())
}

fn language_lookup(id: &str) -> Result<&'static Language> {
    language(id)
}

fn install_component(c: &'static Component, events: &Emit) -> Result<()> {
    let final_dir = install_dir(c)?;
    let partial = final_dir.with_extension("partial");
    if partial.exists() {
        std::fs::remove_dir_all(&partial)?;
    }
    std::fs::create_dir_all(&partial)?;

    let result = (|| -> Result<()> {
        match c.source {
            Source::Download {
                url,
                size,
                checksum,
                archive,
            } => {
                let file = download(c, url, size, checksum, events)?;
                events(InstallEvent::Extract { component: c.id.into() });
                extract(&file, archive, &partial)?;
                let _ = std::fs::remove_file(&file);
            }
            Source::Npm { package } => npm_install(c, package, &partial, events)?,
        }
        let marker = serde_json::json!({
            "version": c.version,
            "installedAt": chrono::Utc::now().to_rfc3339(),
            "size": dir_size(&partial),
        });
        std::fs::write(partial.join(MARKER), marker.to_string())?;
        Ok(())
    })();

    match result {
        Ok(()) => {
            // Bascule atomique : un composant à moitié installé n'est jamais vu comme installé.
            if final_dir.exists() {
                std::fs::remove_dir_all(&final_dir)?;
            }
            std::fs::rename(&partial, &final_dir)?;
            Ok(())
        }
        Err(e) => {
            let _ = std::fs::remove_dir_all(&partial);
            Err(Error::msg(format!("{} : {e}", c.name)))
        }
    }
}

enum Hasher {
    Sha256(sha2::Sha256),
    Sha512(sha2::Sha512),
}

impl Hasher {
    fn new(c: Checksum) -> Self {
        match c {
            Checksum::Sha256(_) => Self::Sha256(sha2::Sha256::new()),
            Checksum::Sha512(_) => Self::Sha512(sha2::Sha512::new()),
        }
    }
    fn update(&mut self, data: &[u8]) {
        match self {
            Self::Sha256(h) => h.update(data),
            Self::Sha512(h) => h.update(data),
        }
    }
    fn hex(self) -> String {
        match self {
            Self::Sha256(h) => hex::encode(h.finalize()),
            Self::Sha512(h) => hex::encode(h.finalize()),
        }
    }
}

fn expected_hex(c: Checksum) -> &'static str {
    match c {
        Checksum::Sha256(h) | Checksum::Sha512(h) => h,
    }
}

fn download(c: &Component, url: &str, expected_size: u64, checksum: Checksum, events: &Emit) -> Result<PathBuf> {
    let dir = toolchain_dir()?.join(".downloads");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}-{}.part", c.id, c.version));

    let client = reqwest::blocking::Client::builder()
        .user_agent(concat!("IDEuh/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(20))
        .timeout(None)
        .build()
        .map_err(|e| Error::msg(e.to_string()))?;
    let mut resp = client
        .get(url)
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| Error::msg(format!("téléchargement impossible : {e}")))?;
    let total = resp.content_length().unwrap_or(expected_size);

    let mut out = File::create(&path)?;
    let mut hasher = Hasher::new(checksum);
    let mut buf = vec![0u8; 256 * 1024];
    let mut received = 0u64;
    let mut last = Instant::now() - Duration::from_secs(1);
    loop {
        let n = resp
            .read(&mut buf)
            .map_err(|e| Error::msg(format!("téléchargement interrompu : {e}")))?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])?;
        hasher.update(&buf[..n]);
        received += n as u64;
        if last.elapsed() >= Duration::from_millis(150) {
            last = Instant::now();
            events(InstallEvent::Download {
                component: c.id.into(),
                received,
                total,
            });
        }
    }
    out.flush()?;
    events(InstallEvent::Download {
        component: c.id.into(),
        received,
        total,
    });

    let actual = hasher.hex();
    if !actual.eq_ignore_ascii_case(expected_hex(checksum)) {
        let _ = std::fs::remove_file(&path);
        return Err(Error::msg(format!(
            "empreinte invalide pour {} (attendu {}…, obtenu {}…) : téléchargement corrompu ou modifié",
            c.name,
            &expected_hex(checksum)[..12],
            &actual[..12]
        )));
    }
    Ok(path)
}

/// Chemin relatif sûr : pas de `..`, pas de racine. Renvoie `None` pour les entrées à ignorer.
fn safe_relative(path: &Path, strip: usize) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for (i, comp) in path.components().enumerate() {
        match comp {
            PathComponent::Normal(p) if i >= strip => out.push(p),
            PathComponent::Normal(_) | PathComponent::CurDir => {}
            _ => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

fn extract(archive_path: &Path, archive: Archive, dest: &Path) -> Result<()> {
    match archive {
        Archive::TarGz { strip } => {
            let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(File::open(archive_path)?));
            tar.set_preserve_permissions(true);
            for entry in tar.entries()? {
                let mut entry = entry?;
                let Some(rel) = safe_relative(&entry.path()?, strip) else {
                    continue;
                };
                let target = dest.join(rel);
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                entry.unpack(&target)?;
            }
        }
        Archive::Zip { prefix } => {
            let mut zip = zip::ZipArchive::new(File::open(archive_path)?).map_err(|e| Error::msg(e.to_string()))?;
            for i in 0..zip.len() {
                let mut f = zip.by_index(i).map_err(|e| Error::msg(e.to_string()))?;
                let name = f.name().to_string();
                let Some(stripped) = name.strip_prefix(prefix) else {
                    continue;
                };
                let Some(rel) = safe_relative(Path::new(stripped), 0) else {
                    continue;
                };
                let target = dest.join(rel);
                if f.is_dir() {
                    std::fs::create_dir_all(&target)?;
                    continue;
                }
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                let mut out = File::create(&target)?;
                std::io::copy(&mut f, &mut out)?;
                #[cfg(unix)]
                if let Some(mode) = f.unix_mode() {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode & 0o7777))?;
                }
            }
        }
        Archive::Gz { file } => {
            let target = dest.join(file);
            let mut input = flate2::read::GzDecoder::new(File::open(archive_path)?);
            let mut out = File::create(&target)?;
            std::io::copy(&mut input, &mut out)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755))?;
            }
        }
    }
    Ok(())
}

/// Installe un paquet npm avec le Node *géré*, sans lire ni écrire la configuration npm de
/// l'utilisateur (cache et npmrc propres à la boîte à outils).
fn npm_install(c: &Component, package: &str, dest: &Path, events: &Emit) -> Result<()> {
    let node_dir = install_dir(component("node")?)?;
    if !node_dir.join(MARKER).exists() {
        return Err(Error::msg("Node.js géré n'est pas installé"));
    }
    let tc = toolchain_dir()?;
    // Configurations npm vides et distinctes (npm refuse de charger deux fois le même fichier) :
    // celles de l'utilisateur (~/.npmrc, registre privé…) ne s'appliquent pas ici.
    let user_rc = tc.join(".npm/user.npmrc");
    let global_rc = tc.join(".npm/global.npmrc");
    std::fs::create_dir_all(tc.join(".npm"))?;
    for rc in [&user_rc, &global_rc] {
        if !rc.exists() {
            std::fs::write(rc, "")?;
        }
    }
    let mut child = crate::process::child_env(&mut Command::new(node_dir.join(bin::NODE)))
        .arg(node_dir.join(bin::NPM_CLI))
        .args([
            "install",
            "--omit=dev",
            "--no-audit",
            "--no-fund",
            "--no-save",
            "--prefix",
        ])
        .arg(dest)
        .arg(package)
        .env("PATH", server_path_env(&[node_dir.join(bin::NODE_DIR)]))
        .env("npm_config_cache", tc.join(".npm/cache"))
        .env("npm_config_userconfig", &user_rc)
        .env("npm_config_globalconfig", &global_rc)
        .env("npm_config_update_notifier", "false")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Error::msg(format!("npm : {e}")))?;

    let stderr = child.stderr.take().unwrap();
    let id = c.id.to_string();
    let ev = events.clone();
    let err_lines = std::thread::spawn(move || {
        let mut tail = Vec::new();
        for line in BufReader::new(stderr).lines().map_while(std::result::Result::ok) {
            ev(InstallEvent::Setup {
                component: id.clone(),
                line: line.clone(),
            });
            tail.push(line);
            if tail.len() > 20 {
                tail.remove(0);
            }
        }
        tail
    });
    if let Some(stdout) = child.stdout.take() {
        for line in BufReader::new(stdout).lines().map_while(std::result::Result::ok) {
            events(InstallEvent::Setup {
                component: c.id.into(),
                line,
            });
        }
    }
    let status = child.wait()?;
    let tail = err_lines.join().unwrap_or_default();
    if !status.success() {
        return Err(Error::msg(format!("npm a échoué ({status}) :\n{}", tail.join("\n"))));
    }
    Ok(())
}

/// `ideuh --install <langage>` : même installation que le bouton « Installer », en console
/// (préparer une machine, scripts). Renvoie le code de sortie du processus.
pub fn install_cli(language: &str) -> i32 {
    let lang = match self::language(language) {
        Ok(l) => l,
        Err(_) => {
            let ids: Vec<&str> = LANGUAGES.iter().map(|l| l.id).collect();
            eprintln!("langage inconnu : {language} (disponibles : {})", ids.join(", "));
            return 2;
        }
    };
    let last = std::sync::Mutex::new(Instant::now() - Duration::from_secs(1));
    let events: Emit = std::sync::Arc::new(move |e| match e {
        InstallEvent::Download {
            component,
            received,
            total,
        } => {
            let mut last = last.lock().unwrap();
            if last.elapsed() >= Duration::from_secs(1) || received >= total {
                *last = Instant::now();
                println!("  {component} : {} / {} Mo", received / 1_048_576, total / 1_048_576);
            }
        }
        InstallEvent::Extract { component } => println!("  {component} : extraction…"),
        InstallEvent::Setup { component, line } => println!("  {component} | {line}"),
        InstallEvent::Done { component } => println!("  {component} : installé"),
    });
    println!(
        "Installation du support {} dans {}",
        lang.name,
        toolchain_dir().map(|d| d.display().to_string()).unwrap_or_default()
    );
    for id in lang.components {
        let Ok(c) = component(id) else { return 1 };
        if is_installed(c) {
            println!("  {} {} : déjà installé", c.name, c.version);
            continue;
        }
        println!("  {} {}…", c.name, c.version);
        if let Err(e) = install_component(c, &events) {
            eprintln!("échec : {e}");
            return 1;
        }
        events(InstallEvent::Done { component: c.id.into() });
    }
    0
}

/// Désinstalle un langage : son serveur, et les runtimes qu'aucun autre langage installé n'utilise.
#[tauri::command]
pub fn toolchain_uninstall(language: String) -> Result<()> {
    let lang = language_lookup(&language)?;
    let still_needed: HashSet<&str> = LANGUAGES
        .iter()
        .filter(|l| l.id != lang.id)
        .filter(|l| l.components.iter().all(|id| component(id).is_ok_and(is_installed)))
        .flat_map(|l| l.components.iter().copied())
        // Le Node géré sert aussi à js-debug.
        .chain(
            DEBUGGERS
                .iter()
                .filter(|d| d.components.iter().all(|id| component(id).is_ok_and(is_installed)))
                .flat_map(|d| d.components.iter().copied()),
        )
        .collect();
    for id in lang.components {
        if still_needed.contains(id) {
            continue;
        }
        let dir = toolchain_dir()?.join(id);
        if dir.exists() {
            std::fs::remove_dir_all(&dir)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unsafe_archive_paths() {
        assert_eq!(
            safe_relative(Path::new("node-v1/bin/node"), 1),
            Some(PathBuf::from("bin/node"))
        );
        assert_eq!(safe_relative(Path::new("node-v1"), 1), None);
        assert_eq!(safe_relative(Path::new("../evil"), 0), None);
        assert_eq!(safe_relative(Path::new("a/../../evil"), 0), None);
        assert_eq!(safe_relative(Path::new("/etc/passwd"), 0), None);
        assert_eq!(
            safe_relative(Path::new("./lib/x.jar"), 0),
            Some(PathBuf::from("lib/x.jar"))
        );
    }

    #[test]
    fn catalog_is_consistent() {
        for l in LANGUAGES {
            assert!(!l.components.is_empty());
            for id in l.components {
                component(id).unwrap();
            }
        }
        for c in COMPONENTS {
            if let Source::Download { checksum, .. } = c.source {
                let (h, len) = match checksum {
                    Checksum::Sha256(h) => (h, 64),
                    Checksum::Sha512(h) => (h, 128),
                };
                assert_eq!(h.len(), len, "{}", c.id);
                assert!(h.chars().all(|ch| ch.is_ascii_hexdigit()), "{}", c.id);
            }
        }
    }

    #[test]
    fn extracts_tar_gz_with_strip() {
        let tmp = std::env::temp_dir().join(format!("ideuh-tc-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        let archive = tmp.join("a.tar.gz");
        {
            let enc = flate2::write::GzEncoder::new(File::create(&archive).unwrap(), flate2::Compression::fast());
            let mut b = tar::Builder::new(enc);
            let data = b"#!/bin/sh\n";
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o755);
            h.set_cksum();
            b.append_data(&mut h, "top/bin/tool", &data[..]).unwrap();
            b.into_inner().unwrap().finish().unwrap();
        }
        let dest = tmp.join("out");
        extract(&archive, Archive::TarGz { strip: 1 }, &dest).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let meta = std::fs::metadata(dest.join("bin/tool")).unwrap();
            assert_eq!(meta.permissions().mode() & 0o777, 0o755);
        }
        assert!(dest.join("bin/tool").is_file());
        crate::test_util::remove_dir(tmp);
    }
}
