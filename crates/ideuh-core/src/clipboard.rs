//! Presse-papiers riche (fichiers, images) : le module Tauri ne connaît que le texte et le
//! moteur web ne lit rien sous Linux. On passe par `arboard` (X11 ou Wayland), gardé ouvert
//! pour toute la vie de l'application : sous X11, c'est le propriétaire du presse-papiers qui
//! sert les données copiées, il doit survivre à la commande.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use arboard::{Clipboard, ImageData};
use serde::Serialize;

use crate::core::Core;
use crate::error::{Error, Result, blocking};
use crate::guard;
use crate::platform::Slash;

static CLIPBOARD: Mutex<Option<Clipboard>> = Mutex::new(None);

/// Images collées depuis le presse-papiers, enregistrées pour être passées par leur chemin.
const PASTE_DIR: &str = "ideuh-clipboard";
/// Les images collées plus anciennes sont supprimées au collage suivant.
const PASTE_TTL: Duration = Duration::from_secs(24 * 3600);

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum ClipboardData {
    Files {
        paths: Vec<String>,
        /// Coupés (et non copiés) dans le gestionnaire de fichiers : à déplacer au collage.
        cut: bool,
    },
    /// Image enregistrée en PNG dans le dossier temporaire.
    Image {
        path: String,
    },
    Text {
        text: String,
    },
    Empty,
}

fn with<T>(f: impl FnOnce(&mut Clipboard) -> std::result::Result<T, arboard::Error>) -> Result<T> {
    let mut guard = CLIPBOARD.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        *guard = Some(Clipboard::new().map_err(clip_err)?);
    }
    f(guard.as_mut().expect("presse-papiers ouvert")).map_err(clip_err)
}

fn clip_err(e: arboard::Error) -> Error {
    Error::msg(format!("presse-papiers : {e}"))
}

/// Sortie d'un outil du presse-papiers (`xclip`, `wl-paste`), abandonné au bout d'une seconde
/// (le propriétaire du presse-papiers peut ne pas répondre).
fn clip_tool(program: &str, args: &[&str]) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut child = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) | Err(_) => return None,
            Ok(None) if start.elapsed() > Duration::from_secs(1) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    let mut out = Vec::new();
    child.stdout.take()?.read_to_end(&mut out).ok()?;
    Some(out)
}

/// Contenu du presse-papiers dans un format donné (`None` : liste des formats proposés).
fn clip_get(target: Option<&str>) -> Option<String> {
    let out = if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        match target {
            Some(t) => clip_tool("wl-paste", &["--no-newline", "--type", t]),
            None => clip_tool("wl-paste", &["--list-types"]),
        }
    } else {
        clip_tool(
            "xclip",
            &["-selection", "clipboard", "-o", "-t", target.unwrap_or("TARGETS")],
        )
    }?;
    Some(String::from_utf8_lossy(&out).into_owned())
}

/// `file:///chemin%20avec%20espaces` → `/chemin avec espaces`.
fn file_uri(uri: &str) -> Option<String> {
    let path = uri.trim().strip_prefix("file://")?;
    let path = path.strip_prefix("localhost").unwrap_or(path);
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(b) = u8::from_str_radix(&path[i + 1..i + 3], 16)
        {
            out.push(b);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok().filter(|p| p.starts_with('/'))
}

/// Fichiers copiés ou coupés dans le gestionnaire de fichiers : Nautilus et ses dérivés
/// (`x-special/gnome-copied-files`, première ligne `copy` ou `cut`), Dolphin et les autres
/// (`text/uri-list`, coupe signalée par `application/x-kde-cutselection`).
/// Sous Windows, arboard lit directement les fichiers copiés dans l'Explorateur.
fn file_manager_files() -> Option<(Vec<String>, bool)> {
    if cfg!(windows) {
        return None;
    }
    let targets = clip_get(None)?;
    let has = |t: &str| targets.lines().any(|l| l.trim() == t);
    let (uris, cut) = if has("x-special/gnome-copied-files") {
        let text = clip_get(Some("x-special/gnome-copied-files"))?;
        let mut lines = text.lines();
        let cut = lines.next().is_some_and(|l| l.trim() == "cut");
        (lines.map(str::to_string).collect::<Vec<_>>(), cut)
    } else if has("text/uri-list") {
        let text = clip_get(Some("text/uri-list"))?;
        let cut = has("application/x-kde-cutselection")
            && clip_get(Some("application/x-kde-cutselection")).is_some_and(|v| v.trim() == "1");
        (
            text.lines()
                .filter(|l| !l.starts_with('#'))
                .map(str::to_string)
                .collect(),
            cut,
        )
    } else {
        return None;
    };
    let paths: Vec<String> = uris.iter().filter_map(|u| file_uri(u)).collect();
    (!paths.is_empty()).then_some((paths, cut))
}

/// Contenu du presse-papiers, par ordre de préférence : fichiers copiés (gestionnaire de
/// fichiers), image (capture, navigateur), texte.
pub fn read() -> Result<ClipboardData> {
    if let Some((paths, cut)) = file_manager_files() {
        return Ok(ClipboardData::Files { paths, cut });
    }
    if let Ok(paths) = with(|c| c.get().file_list())
        && !paths.is_empty()
    {
        return Ok(ClipboardData::Files {
            paths: paths.iter().map(|p| p.slash()).collect(),
            cut: false,
        });
    }
    if let Ok(image) = with(|c| c.get_image()) {
        let dir = std::env::temp_dir().join(PASTE_DIR);
        std::fs::create_dir_all(&dir)?;
        prune(&dir);
        let path = dir.join(format!(
            "clipboard-{}.png",
            chrono::Local::now().format("%Y%m%d-%H%M%S-%3f")
        ));
        save_png(&image, &path)?;
        return Ok(ClipboardData::Image { path: path.slash() });
    }
    match with(|c| c.get_text()) {
        Ok(text) if !text.is_empty() => Ok(ClipboardData::Text { text }),
        _ => Ok(ClipboardData::Empty),
    }
}

fn prune(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let limit = SystemTime::now() - PASTE_TTL;
    for entry in entries.flatten() {
        if entry.metadata().and_then(|m| m.modified()).is_ok_and(|t| t < limit) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn save_png(image: &ImageData, path: &Path) -> Result<()> {
    let buffer = image::RgbaImage::from_raw(image.width as u32, image.height as u32, image.bytes.to_vec())
        .ok_or_else(|| Error::msg("image du presse-papiers invalide"))?;
    buffer
        .save_with_format(path, image::ImageFormat::Png)
        .map_err(|e| Error::msg(format!("enregistrement de l'image : {e}")))
}

/// Copie des fichiers ou dossiers, à coller dans le gestionnaire de fichiers.
pub async fn copy_files(paths: Vec<String>) -> Result<()> {
    blocking(move || with(|c| c.set().file_list(&paths))).await
}

/// Copie le contenu d'une image (et non son chemin), à coller dans un navigateur, une
/// messagerie, un éditeur d'images…
pub async fn copy_image(core: &Core, path: &str) -> Result<()> {
    let path = guard::check(core, path)?;
    blocking(move || {
        let rgba = image::open(&path)
            .map_err(|e| Error::msg(format!("lecture de l'image : {e}")))?
            .into_rgba8();
        let (width, height) = rgba.dimensions();
        with(|c| {
            c.set_image(ImageData {
                width: width as usize,
                height: height as usize,
                bytes: rgba.into_raw().into(),
            })
        })
    })
    .await
}

/// Copie une image déjà décodée : pixels RGBA, ligne par ligne (SVG, icônes…). Bloquant.
pub fn copy_pixels(width: u32, height: u32, rgba: Vec<u8>) -> Result<()> {
    if rgba.len() as u64 != u64::from(width) * u64::from(height) * 4 {
        return Err(Error::msg("image invalide"));
    }
    with(|c| {
        c.set_image(ImageData {
            width: width as usize,
            height: height as usize,
            bytes: rgba.into(),
        })
    })
}

/// Colle dans `dir` les fichiers copiés ou l'image du presse-papiers ; jamais par-dessus un
/// fichier existant (« nom (2).ext »). Des fichiers coupés sont déplacés, puis le
/// presse-papiers est vidé (comme dans le gestionnaire de fichiers). Renvoie les chemins créés.
pub async fn paste_into(core: &Core, dir: &str) -> Result<Vec<String>> {
    let dir = guard::check(core, dir)?;
    blocking(move || {
        let created = match read()? {
            ClipboardData::Files { paths, cut } => {
                let created = paths
                    .iter()
                    .map(|p| {
                        let from = Path::new(p);
                        let name = from
                            .file_name()
                            .ok_or_else(|| Error::msg(format!("chemin invalide : {p}")))?;
                        if from.is_dir() && dir.starts_with(from) {
                            return Err(Error::msg(format!("impossible de copier « {p} » dans lui-même")));
                        }
                        // Coupé puis collé à sa place : rien à faire.
                        if cut && from.parent() == Some(dir.as_path()) {
                            return Ok(from.to_path_buf());
                        }
                        let to = free_name(&dir, Path::new(name));
                        if cut {
                            move_to(from, &to)?;
                        } else {
                            copy_all(from, &to)?;
                        }
                        Ok(to)
                    })
                    .collect::<Result<Vec<_>>>()?;
                if cut {
                    let _ = with(|c| c.clear());
                }
                created
            }
            ClipboardData::Image { path } => {
                let name = format!("image-{}.png", chrono::Local::now().format("%Y%m%d-%H%M%S"));
                let to = free_name(&dir, Path::new(&name));
                std::fs::rename(&path, &to).or_else(|_| std::fs::copy(&path, &to).map(|_| ()))?;
                vec![to]
            }
            ClipboardData::Text { .. } | ClipboardData::Empty => {
                return Err(Error::msg("aucun fichier ni image dans le presse-papiers"));
            }
        };
        Ok(created.iter().map(|p| p.slash()).collect())
    })
    .await
}

/// `dir/name`, ou `dir/stem (2).ext`, `(3)`… s'il est déjà pris.
fn free_name(dir: &Path, name: &Path) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let stem = name.file_stem().unwrap_or_default().to_string_lossy();
    let ext = name
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    (2..)
        .map(|i| dir.join(format!("{stem} ({i}){ext}")))
        .find(|p| !p.exists())
        .expect("suite infinie")
}

/// Déplace un fichier ou un dossier, d'un système de fichiers à l'autre au besoin.
fn move_to(from: &Path, to: &Path) -> Result<()> {
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    copy_all(from, to)?;
    if from.is_dir() {
        std::fs::remove_dir_all(from)?;
    } else {
        std::fs::remove_file(from)?;
    }
    Ok(())
}

fn copy_all(from: &Path, to: &Path) -> Result<()> {
    if from.is_dir() {
        std::fs::create_dir(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_all(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else {
        std::fs::copy(from, to)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_taken_names() {
        let tmp = std::env::temp_dir().join(format!("ideuh-clip-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        assert_eq!(free_name(&tmp, Path::new("a.png")), tmp.join("a.png"));
        std::fs::write(tmp.join("a.png"), "x").unwrap();
        assert_eq!(free_name(&tmp, Path::new("a.png")), tmp.join("a (2).png"));
        std::fs::write(tmp.join("a (2).png"), "x").unwrap();
        assert_eq!(free_name(&tmp, Path::new("a.png")), tmp.join("a (3).png"));
        assert_eq!(free_name(&tmp, Path::new("dossier")), tmp.join("dossier"));
        crate::test_util::remove_dir(&tmp);
    }

    #[test]
    fn decodes_file_uris() {
        assert_eq!(
            file_uri("file:///home/a/mon%20fichier.txt").as_deref(),
            Some("/home/a/mon fichier.txt")
        );
        assert_eq!(file_uri("file:///tmp/%C3%A9t%C3%A9").as_deref(), Some("/tmp/été"));
        assert_eq!(file_uri("https://exemple.fr"), None);
    }

    #[test]
    fn copies_folders() {
        let tmp = std::env::temp_dir().join(format!("ideuh-clip-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(tmp.join("src/sub")).unwrap();
        std::fs::write(tmp.join("src/sub/f.txt"), "contenu").unwrap();
        copy_all(&tmp.join("src"), &tmp.join("dst")).unwrap();
        assert_eq!(std::fs::read_to_string(tmp.join("dst/sub/f.txt")).unwrap(), "contenu");
        crate::test_util::remove_dir(&tmp);
    }
}
