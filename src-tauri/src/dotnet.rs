//! Projets .NET ciblant une version antérieure au SDK géré par IDEuh (ex. un jeu Godot en
//! `net8.0`, restauré par le SDK 8 du système) : le SDK géré n'embarque que le « targeting
//! pack » de sa propre version, et csharp-ls échoue alors à charger le projet (NETSDK1127 :
//! même `System` est introuvable). On télécharge les packs manquants dans le cache NuGet en
//! restaurant un projet jetable, une fois par version, sans rien écrire dans le projet.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::error::{Error, Result};
use crate::platform::Slash;
use crate::toolchain;

/// Version de .NET ciblée (`net8.0` → (8, 0)).
type Framework = (u32, u32);

/// `net8.0`, `net8.0-windows` → (8, 0) ; ni `netstandard2.0` ni `net48`.
fn parse_framework(tfm: &str) -> Option<Framework> {
    let version = tfm.trim().split('-').next()?.strip_prefix("net")?;
    let (major, minor) = version.split_once('.')?;
    let major: u32 = major.parse().ok()?;
    (major >= 5).then_some((major, minor.parse().ok()?))
}

/// Frameworks déclarés dans un fichier de projet (`<TargetFramework(s)>`) ; un projet Godot
/// sans déclaration cible `net8.0` (Godot 4).
fn frameworks_in(text: &str) -> Vec<Framework> {
    let mut out = Vec::new();
    for tag in ["TargetFramework", "TargetFrameworks"] {
        let open = format!("<{tag}>");
        let mut rest = text;
        while let Some(start) = rest.find(&open) {
            rest = &rest[start + open.len()..];
            let Some(end) = rest.find('<') else { break };
            out.extend(rest[..end].split(';').filter_map(parse_framework));
            rest = &rest[end..];
        }
    }
    if out.is_empty() && text.contains("Godot.NET.Sdk") {
        out.push((8, 0));
    }
    out
}

/// Frameworks ciblés par les projets du dossier (quelques niveaux, hors sorties de build).
pub fn project_frameworks(root: &Path) -> BTreeSet<Framework> {
    let mut found = BTreeSet::new();
    let mut stack = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().slash();
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                let skip = name.starts_with('.') || matches!(name.as_str(), "bin" | "obj" | "node_modules" | "target");
                if depth < 4 && !skip {
                    stack.push((path, depth + 1));
                }
            } else if (name.ends_with(".csproj") || name.ends_with(".fsproj") || name == "Directory.Build.props")
                && let Ok(text) = std::fs::read_to_string(&path)
            {
                found.extend(frameworks_in(&text));
            }
        }
    }
    found
}

/// Version majeure du SDK géré.
fn managed_major() -> u32 {
    toolchain::component_version("dotnet-sdk")
        .and_then(|v| v.split('.').next()?.parse().ok())
        .unwrap_or(0)
}

fn marker_dir() -> Result<PathBuf> {
    let dir = dirs::cache_dir()
        .ok_or_else(|| Error::msg("dossier de cache introuvable"))?
        .join("ideuh")
        .join("dotnet-packs");
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Télécharge (restauration d'un projet jetable) les targeting packs des frameworks du
/// projet plus anciens que le SDK géré. Une fois fait, un marqueur évite de recommencer.
pub fn ensure_targeting_packs(root: &Path, dotnet: &Path, env: &[(&str, std::ffi::OsString)]) -> Result<()> {
    let major = managed_major();
    let sdk = toolchain::component_version("dotnet-sdk").unwrap_or_default();
    for (fw_major, fw_minor) in project_frameworks(root) {
        if fw_major >= major {
            continue;
        }
        let tfm = format!("net{fw_major}.{fw_minor}");
        let marker = marker_dir()?.join(format!("{sdk}-{tfm}.ok"));
        if marker.exists() {
            continue;
        }
        let dir = marker_dir()?.join(&tfm);
        std::fs::create_dir_all(&dir)?;
        std::fs::write(
            dir.join("packs.csproj"),
            format!(
                "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFramework>{tfm}</TargetFramework></PropertyGroup></Project>"
            ),
        )?;
        let mut cmd = Command::new(dotnet);
        cmd.current_dir(&dir).args(["restore", "--nologo", "-v", "quiet"]);
        for (k, v) in env {
            cmd.env(k, v);
        }
        let out = crate::process::Run::new("dotnet restore", Duration::from_secs(300)).finish(cmd)?;
        if !out.success {
            return Err(Error::msg(format!(
                "targeting pack {tfm} : restauration en échec\n{}",
                out.stdout.trim()
            )));
        }
        std::fs::write(marker, "")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_target_frameworks() {
        assert_eq!(parse_framework("net8.0"), Some((8, 0)));
        assert_eq!(parse_framework("net9.0-windows"), Some((9, 0)));
        assert_eq!(parse_framework("netstandard2.0"), None);
        assert_eq!(parse_framework("net48"), None);
        assert_eq!(
            frameworks_in("<TargetFrameworks>net8.0;net6.0;netstandard2.1</TargetFrameworks>"),
            [(8, 0), (6, 0)]
        );
        assert_eq!(
            frameworks_in(r#"<Project Sdk="Godot.NET.Sdk/4.7.2"></Project>"#),
            [(8, 0)]
        );
        assert!(frameworks_in("<Project Sdk=\"Microsoft.NET.Sdk\"></Project>").is_empty());

        let root = std::env::temp_dir().join(format!("ideuh-dotnet-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("src/Lib/obj")).unwrap();
        std::fs::write(
            root.join("Jeu.csproj"),
            r#"<Project Sdk="Godot.NET.Sdk/4.7.2"></Project>"#,
        )
        .unwrap();
        std::fs::write(
            root.join("src/Lib/Lib.csproj"),
            "<Project><PropertyGroup><TargetFramework>net9.0</TargetFramework></PropertyGroup></Project>",
        )
        .unwrap();
        std::fs::write(
            root.join("src/Lib/obj/Faux.csproj"),
            "<TargetFramework>net6.0</TargetFramework>",
        )
        .unwrap();
        assert_eq!(project_frameworks(&root), BTreeSet::from([(8, 0), (9, 0)]));
        std::fs::remove_dir_all(root).unwrap();
    }
}
