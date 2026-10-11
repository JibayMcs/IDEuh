//! Presse-papiers riche (fichiers, images) : le module Tauri ne connaît que le texte et le
//! moteur web ne lit rien sous Linux. On passe par `arboard` (X11 ou Wayland), gardé ouvert
//! pour toute la vie de l'application : sous X11, c'est le propriétaire du presse-papiers qui
//! sert les données copiées, il doit survivre à la commande.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use arboard::{Clipboard, ImageData};
use serde::Serialize;
use tauri::AppHandle;

use crate::error::{Error, Result, blocking};
use crate::guard;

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

/// Contenu du presse-papiers, par ordre de préférence : fichiers copiés (gestionnaire de
/// fichiers), image (capture, navigateur), texte.
fn read() -> Result<ClipboardData> {
    if let Ok(paths) = with(|c| c.get().file_list())
        && !paths.is_empty()
    {
        return Ok(ClipboardData::Files {
            paths: paths.iter().map(|p| p.to_string_lossy().into_owned()).collect(),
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
        return Ok(ClipboardData::Image {
            path: path.to_string_lossy().into_owned(),
        });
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

#[tauri::command]
pub async fn clipboard_read() -> Result<ClipboardData> {
    blocking(read).await
}

/// Copie des fichiers ou dossiers, à coller dans le gestionnaire de fichiers.
#[tauri::command]
pub async fn clipboard_copy_files(paths: Vec<String>) -> Result<()> {
    blocking(move || with(|c| c.set().file_list(&paths))).await
}

/// Copie le contenu d'une image (et non son chemin), à coller dans un navigateur, une
/// messagerie, un éditeur d'images…
#[tauri::command]
pub async fn clipboard_copy_image(path: String, app: AppHandle) -> Result<()> {
    let path = guard::check(&app, &path)?;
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

/// Colle dans `dir` les fichiers copiés ou l'image du presse-papiers ; jamais par-dessus un
/// fichier existant (« nom (2).ext »). Renvoie les chemins créés.
#[tauri::command]
pub async fn clipboard_paste_into(dir: String, app: AppHandle) -> Result<Vec<String>> {
    let dir = guard::check(&app, &dir)?;
    blocking(move || {
        let created = match read()? {
            ClipboardData::Files { paths } => paths
                .iter()
                .map(|p| {
                    let from = Path::new(p);
                    let name = from
                        .file_name()
                        .ok_or_else(|| Error::msg(format!("chemin invalide : {p}")))?;
                    if from.is_dir() && dir.starts_with(from) {
                        return Err(Error::msg(format!("impossible de copier « {p} » dans lui-même")));
                    }
                    let to = free_name(&dir, Path::new(name));
                    copy_all(from, &to)?;
                    Ok(to)
                })
                .collect::<Result<Vec<_>>>()?,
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
        Ok(created.iter().map(|p| p.to_string_lossy().into_owned()).collect())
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
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn copies_folders() {
        let tmp = std::env::temp_dir().join(format!("ideuh-clip-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(tmp.join("src/sub")).unwrap();
        std::fs::write(tmp.join("src/sub/f.txt"), "contenu").unwrap();
        copy_all(&tmp.join("src"), &tmp.join("dst")).unwrap();
        assert_eq!(std::fs::read_to_string(tmp.join("dst/sub/f.txt")).unwrap(), "contenu");
        std::fs::remove_dir_all(&tmp).unwrap();
    }
}
