use std::path::Path;

use serde::Serialize;

use tauri::AppHandle;
use tauri_plugin_dialog::DialogExt;

use crate::error::{Error, Result, blocking};
use crate::guard;
use crate::platform::Slash;

/// Au-delà, on refuse d'ouvrir le fichier dans l'éditeur.
const MAX_EDITABLE_SIZE: u64 = 10 * 1024 * 1024;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DirEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    /// Ignoré par Git (affiché grisé dans l'explorateur).
    pub ignored: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum FileContent {
    Text { content: String },
    Binary,
    TooLarge { size: u64 },
}

/// Liste un dossier : dossiers d'abord, puis tri alphabétique insensible à la casse.
#[tauri::command]
pub async fn read_dir(path: String, app: AppHandle) -> Result<Vec<DirEntry>> {
    let path = guard::check(&app, &path)?;
    blocking(move || list_dir(&path)).await
}

fn list_dir(dir: &Path) -> Result<Vec<DirEntry>> {
    let repo = git2::Repository::discover(dir).ok();
    let workdir = repo.as_ref().and_then(|r| r.workdir().map(Path::to_path_buf));

    let mut entries = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().slash();
        if name == ".git" {
            continue;
        }
        let path = entry.path();
        // `file_type` ne suit pas les liens symboliques : on veut savoir si la cible est un dossier.
        let is_dir = std::fs::metadata(&path).map(|m| m.is_dir()).unwrap_or(false);
        let ignored = match (&repo, &workdir) {
            (Some(repo), Some(wd)) => path
                .strip_prefix(wd)
                .ok()
                // libgit2 n'applique les motifs `dossier/` que si le chemin finit par `/`.
                .map(|rel| if is_dir { rel.join("") } else { rel.to_path_buf() })
                .and_then(|rel| repo.is_path_ignored(rel).ok())
                .unwrap_or(false),
            _ => false,
        } || path.ends_with(crate::tasks::WORKTREES_DIR); // worktrees des tâches : exclus de Git, grisés
        entries.push(DirEntry {
            name,
            path: path.slash(),
            is_dir,
            ignored,
        });
    }
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(entries)
}

#[tauri::command]
pub async fn read_file(path: String, app: AppHandle) -> Result<FileContent> {
    let path = guard::check(&app, &path)?;
    let size = std::fs::metadata(&path)?.len();
    if size > MAX_EDITABLE_SIZE {
        return Ok(FileContent::TooLarge { size });
    }
    let bytes = std::fs::read(&path)?;
    Ok(decode_text(bytes))
}

/// Un octet nul dans les 8 premiers Ko signe un binaire (même heuristique que Git).
pub fn decode_text(bytes: Vec<u8>) -> FileContent {
    if bytes.iter().take(8000).any(|&b| b == 0) {
        return FileContent::Binary;
    }
    match String::from_utf8(bytes) {
        Ok(content) => FileContent::Text { content },
        Err(e) => FileContent::Text {
            content: String::from_utf8_lossy(e.as_bytes()).into_owned(),
        },
    }
}

#[tauri::command]
pub async fn write_file(path: String, content: String, app: AppHandle) -> Result<()> {
    std::fs::write(guard::check(&app, &path)?, content)?;
    Ok(())
}

/// Décode `base64` et écrit le résultat dans `target`, chemin déjà autorisé.
fn write_base64(target: &Path, base64: &str) -> Result<()> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(base64.trim())
        .map_err(|e| Error::msg(format!("données invalides : {e}")))?;
    std::fs::write(target, bytes)?;
    Ok(())
}

/// Écrit des octets (donnés en base64) : export d'images, que `write_file` (texte) ne sait pas faire.
#[tauri::command]
pub async fn write_file_bytes(path: String, base64: String, app: AppHandle) -> Result<()> {
    let target = guard::check(&app, &path)?;
    write_base64(&target, &base64)
}

/// Export PNG : le dialogue d'enregistrement est ouvert ici, et seul le fichier qu'il renvoie
/// est écrit, sans passer par `guard::check` (qui reste inchangé pour les autres écritures).
/// Renvoie le chemin écrit, `None` si l'utilisateur annule.
#[tauri::command]
pub async fn export_png(title: String, file_name: String, base64: String, app: AppHandle) -> Result<Option<String>> {
    blocking(move || {
        let Some(picked) = app
            .dialog()
            .file()
            .set_title(title)
            .add_filter("PNG", &["png"])
            .set_file_name(file_name)
            .blocking_save_file()
        else {
            return Ok(None);
        };
        let path = picked.into_path().map_err(|e| Error::msg(e.to_string()))?;
        if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) {
            return Err(Error::msg("le fichier exporté doit avoir l'extension .png"));
        }
        write_base64(&path, &base64)?;
        Ok(Some(path.slash()))
    })
    .await
}

/// Nom de fichier saisi par l'utilisateur : pas de séparateur ni de `..`,
/// sinon « renommer » pourrait déplacer le fichier n'importe où.
fn valid_name(name: &str) -> Result<()> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\0') {
        return Err(Error::msg(format!("nom invalide : « {name} »")));
    }
    Ok(())
}

/// Crée un fichier vide ou un dossier `name` dans `dir`. Échoue si le nom est déjà pris.
#[tauri::command]
pub fn fs_create(dir: String, name: String, is_dir: bool, app: AppHandle) -> Result<String> {
    valid_name(&name)?;
    let target = guard::check(&app, Path::new(&dir).join(&name))?;
    if target.exists() {
        return Err(Error::msg(format!("« {name} » existe déjà")));
    }
    if is_dir {
        std::fs::create_dir(&target)?;
    } else {
        std::fs::OpenOptions::new().write(true).create_new(true).open(&target)?;
    }
    Ok(target.slash())
}

/// Renomme sur place (même dossier). Renvoie le nouveau chemin.
#[tauri::command]
pub fn fs_rename(path: String, new_name: String, app: AppHandle) -> Result<String> {
    valid_name(&new_name)?;
    let from = guard::check(&app, &path)?;
    let to = guard::check(&app, from.with_file_name(&new_name))?;
    if to.exists() {
        return Err(Error::msg(format!("« {new_name} » existe déjà")));
    }
    std::fs::rename(&from, &to)?;
    Ok(to.slash())
}

/// Déplace (ou renomme) vers un chemin complet du projet, en créant les dossiers manquants ;
/// jamais par-dessus un fichier existant.
#[tauri::command]
pub fn fs_move(from: String, to: String, app: AppHandle) -> Result<String> {
    let from = guard::check(&app, &from)?;
    let to = guard::check(&app, &to)?;
    if to.exists() {
        return Err(Error::msg(format!("« {} » existe déjà", to.display())));
    }
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::rename(&from, &to)?;
    Ok(to.slash())
}

/// Ouvre le gestionnaire de fichiers du système : sur un dossier, ou sur le dossier d'un
/// fichier avec ce fichier sélectionné (quand le gestionnaire sait le faire).
#[tauri::command]
pub fn reveal_path(path: String, app: AppHandle) -> Result<()> {
    reveal(&guard::check(&app, &path)?)
}

/// Montre un chemin déjà autorisé dans le gestionnaire de fichiers.
pub fn reveal(path: &Path) -> Result<()> {
    let mut cmd = reveal_command(path);
    crate::process::child_env(&mut cmd);
    crate::platform::no_window(&mut cmd);
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let mut child = cmd
        .spawn()
        .map_err(|e| Error::msg(format!("gestionnaire de fichiers : {e}")))?;
    // Attendu à part : pas de processus zombie, et IDEuh ne bloque pas.
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(windows)]
fn reveal_command(path: &Path) -> std::process::Command {
    let mut cmd = std::process::Command::new("explorer");
    let native = path.to_string_lossy().replace('/', "\\");
    if path.is_dir() {
        cmd.arg(native);
    } else {
        cmd.arg(format!("/select,{native}"));
    }
    cmd
}

#[cfg(not(windows))]
fn reveal_command(path: &Path) -> std::process::Command {
    if path.is_dir() {
        let mut cmd = std::process::Command::new("xdg-open");
        cmd.arg(path);
        return cmd;
    }
    // Fichier : interface standard des gestionnaires de fichiers (Nautilus, Dolphin, Nemo…)
    // pour l'afficher sélectionné ; à défaut, le dossier parent.
    let uri = file_uri(path);
    let mut cmd = std::process::Command::new("sh");
    cmd.arg("-c")
        .arg(
            "gdbus call --session --dest org.freedesktop.FileManager1 \\
             --object-path /org/freedesktop/FileManager1 \\
             --method org.freedesktop.FileManager1.ShowItems \"['$1']\" '' >/dev/null 2>&1 \\
             || xdg-open \"$2\"",
        )
        .arg("ideuh")
        .arg(&uri)
        .arg(path.parent().unwrap_or(path));
    cmd
}

/// Ouvre un lien web dans le navigateur du système (liens d'un aperçu Markdown). Seuls `http`,
/// `https` et `mailto` sont acceptés : jamais un fichier ou un programme local.
#[tauri::command]
pub fn open_url(url: String) -> Result<()> {
    open_in_browser(&url)
}

/// Même filtre pour le cœur (`Host::open_url`).
pub fn open_in_browser(url: &str) -> Result<()> {
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")) {
        return Err(Error::msg(format!("lien refusé : {url}")));
    }
    #[cfg(windows)]
    let mut cmd = {
        let mut c = std::process::Command::new("explorer");
        c.arg(url);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(url);
        c
    };
    crate::process::child_env(&mut cmd);
    crate::platform::no_window(&mut cmd);
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let mut child = cmd.spawn().map_err(|e| Error::msg(format!("navigateur : {e}")))?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// URI `file://` d'un chemin, encodée (espaces, apostrophes, accents…).
#[cfg(not(windows))]
fn file_uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for b in path.to_string_lossy().bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => uri.push(b as char),
            _ => uri.push_str(&format!("%{b:02X}")),
        }
    }
    uri
}

/// Envoie à la corbeille (récupérable) plutôt que supprimer définitivement.
#[tauri::command]
pub async fn fs_trash(path: String, app: AppHandle) -> Result<()> {
    let path = guard::check(&app, &path)?;
    blocking(move || trash::delete(&path).map_err(|e| Error::msg(format!("corbeille : {e}")))).await
}

/// Au-delà, la liste est tronquée (projets gigantesques) : la recherche reste utilisable.
const MAX_LISTED_FILES: usize = 100_000;

/// Tous les fichiers du projet (chemins relatifs), en respectant .gitignore et
/// .ignore comme ripgrep. Sert à la recherche rapide de fichiers (Ctrl+P).
#[tauri::command]
pub async fn list_files(root: String, app: AppHandle) -> Result<Vec<String>> {
    let root = guard::check(&app, &root)?;
    blocking(move || Ok(walk_files(&root))).await
}

fn walk_files(root: &Path) -> Vec<String> {
    ignore::WalkBuilder::new(root)
        .hidden(false) // .env, .github… sont utiles ; .git est exclu ci-dessous
        .filter_entry(|e| e.file_name() != ".git")
        .build()
        .filter_map(std::result::Result::ok)
        .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
        .filter_map(|e| e.path().strip_prefix(root).ok().map(|p| p.slash()))
        .take(MAX_LISTED_FILES)
        .collect()
}

/// Existence de plusieurs chemins d'un coup (restauration de session). Un chemin
/// refusé par le garde-fou compte comme absent.
#[tauri::command]
pub fn paths_exist(paths: Vec<String>, app: AppHandle) -> Vec<bool> {
    paths
        .iter()
        .map(|p| guard::check(&app, p).is_ok_and(|p| p.exists()))
        .collect()
}

#[cfg(test)]
mod tests {

    #[cfg(not(windows))]
    #[test]
    fn file_uri_is_encoded() {
        assert_eq!(
            file_uri(Path::new("/a b/l'été.md")),
            "file:///a%20b/l%27%C3%A9t%C3%A9.md"
        );
    }

    use super::*;
    use crate::platform::Canonicalize;

    #[test]
    fn write_base64_rejects_invalid_data_and_writes_valid() {
        let dir = std::env::temp_dir().join(format!("ideuh-fs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("image.png");
        assert!(write_base64(&target, "pas du base64 !").is_err());
        assert!(!target.exists(), "rien ne doit être écrit");
        write_base64(&target, "aGVsbG8=").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"hello");
        crate::test_util::remove_dir(dir);
    }

    #[test]
    fn write_file_bytes_refuses_paths_outside_the_project() {
        let tmp = std::env::temp_dir().join(format!("ideuh-fs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(tmp.join("projet")).unwrap();
        std::fs::create_dir_all(tmp.join("dehors")).unwrap();
        let roots = [tmp.join("projet").canonical().unwrap()];
        // `write_file_bytes` n'écrit qu'après cette autorisation : hors des racines, elle échoue.
        let refused = tmp.join("dehors").join("image.png");
        assert!(guard::authorize(&refused, &roots).is_err());
        assert!(!refused.exists());
        let allowed = roots[0].join("image.png");
        assert_eq!(guard::authorize(&allowed, &roots).unwrap(), allowed);
        crate::test_util::remove_dir(tmp);
    }

    #[test]
    fn detects_binary() {
        assert!(matches!(decode_text(vec![b'a', 0, b'b']), FileContent::Binary));
        assert!(matches!(decode_text(b"hello".to_vec()), FileContent::Text { .. }));
    }

    #[test]
    fn lists_dirs_first() {
        let tmp = std::env::temp_dir().join(format!("ideuh-fs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(tmp.join("zdir")).unwrap();
        std::fs::write(tmp.join("a.txt"), "x").unwrap();
        let list = list_dir(&tmp).unwrap();
        assert_eq!(list[0].name, "zdir");
        assert!(list[0].is_dir);
        assert_eq!(list[1].name, "a.txt");
        crate::test_util::remove_dir(tmp);
    }

    #[test]
    fn walk_respects_gitignore() {
        let tmp = std::env::temp_dir().join(format!("ideuh-walk-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(tmp.join("src")).unwrap();
        std::fs::create_dir_all(tmp.join("target/debug")).unwrap();
        git2::Repository::init(&tmp).unwrap();
        std::fs::write(tmp.join(".gitignore"), "target/\n").unwrap();
        std::fs::write(tmp.join("src/main.rs"), "").unwrap();
        std::fs::write(tmp.join("target/debug/bin"), "").unwrap();
        std::fs::write(tmp.join(".env"), "").unwrap();
        let mut files = walk_files(&tmp);
        files.sort();
        assert_eq!(files, vec![".env", ".gitignore", "src/main.rs"]);
        crate::test_util::remove_dir(tmp);
    }

    #[test]
    fn rejects_bad_names() {
        for bad in ["", ".", "..", "a/b", "../x"] {
            assert!(valid_name(bad).is_err(), "{bad:?}");
        }
        assert!(valid_name("main.rs").is_ok());
        assert!(valid_name(".env").is_ok());
    }

    #[test]
    fn dir_only_ignore_patterns() {
        let tmp = std::env::temp_dir().join(format!("ideuh-ign-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(tmp.join("build")).unwrap();
        // Forme longue du dossier temporaire (sous Windows, il peut être en 8.3 : RUNNER~1), comme
        // la racine d'un projet ouvert dans IDEuh.
        let tmp = tmp.canonical().unwrap();
        git2::Repository::init(&tmp).unwrap();
        std::fs::write(tmp.join(".gitignore"), "build/\n").unwrap();
        let list = list_dir(&tmp).unwrap();
        assert!(list.iter().find(|e| e.name == "build").unwrap().ignored);
        crate::test_util::remove_dir(tmp);
    }

    #[test]
    fn shows_task_worktrees_greyed() {
        let tmp = std::env::temp_dir().join(format!("ideuh-wt-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(tmp.join(crate::tasks::WORKTREES_DIR)).unwrap();
        let list = list_dir(&tmp.join(crate::tasks::STATE_DIR)).unwrap();
        assert!(list.iter().find(|e| e.name == "worktrees").unwrap().ignored);
        crate::test_util::remove_dir(tmp);
    }
}
