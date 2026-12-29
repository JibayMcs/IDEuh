use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;

use crate::core::{Core, SaveFile};
use crate::error::{Error, Result, blocking};
use crate::guard;
use crate::platform::Slash;

/// Au-delà, on refuse d'ouvrir le fichier dans l'éditeur. Seule limite du genre : le natif et
/// la version Tauri l'appliquent par [`read_editable`].
pub const MAX_EDITABLE_SIZE: u64 = 10 * 1024 * 1024;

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
pub async fn read_dir(core: &Core, path: &str) -> Result<Vec<DirEntry>> {
    let path = guard::check(core, path)?;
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

pub async fn read_file(core: &Core, path: &str) -> Result<FileContent> {
    let path = guard::check(core, path)?;
    blocking(move || read_editable(&path)).await
}

/// Lit un fichier pour l'éditeur, sans contrôle d'accès : `path` est déjà autorisé (ou lu par un
/// outil du natif qui n'a pas de `Core`). Au-delà de [`MAX_EDITABLE_SIZE`], rien n'est lu.
pub fn read_editable(path: &Path) -> Result<FileContent> {
    let size = std::fs::metadata(path)?.len();
    if size > MAX_EDITABLE_SIZE {
        return Ok(FileContent::TooLarge { size });
    }
    Ok(decode_text(std::fs::read(path)?))
}

/// Écrit un fichier texte dans un fichier voisin, puis le renomme : jamais de fichier à moitié
/// écrit. Un lien symbolique reste un lien (on écrit dans sa cible), et les droits d'origine sont
/// gardés. Sans contrôle d'accès, comme [`read_editable`] : `path` est déjà autorisé par
/// l'appelant.
pub fn write_text_atomic(path: &Path, content: &str) -> Result<()> {
    use std::io::Write;

    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let name = target
        .file_name()
        .ok_or_else(|| Error::msg("chemin sans nom de fichier"))?
        .to_string_lossy()
        .into_owned();
    // Un nom par écriture : deux sauvegardes simultanées du même fichier ne se gênent pas.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let temporary = target.with_file_name(format!(".{name}.ideuh-{pid}-{number}"));
    let written = (|| -> Result<()> {
        let mut file = std::fs::File::create(&temporary)?;
        file.write_all(content.as_bytes())?;
        if let Ok(metadata) = std::fs::metadata(&target) {
            file.set_permissions(metadata.permissions())?;
        }
        file.sync_all()?;
        std::fs::rename(&temporary, &target)?;
        Ok(())
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written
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

pub async fn write_file(core: &Core, path: &str, content: &str) -> Result<()> {
    let path = guard::check(core, path)?;
    let content = content.to_owned();
    blocking(move || Ok(std::fs::write(path, content)?)).await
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
pub async fn write_file_bytes(core: &Core, path: &str, base64: &str) -> Result<()> {
    let target = guard::check(core, path)?;
    write_base64(&target, base64)
}

/// Export PNG : le dialogue d'enregistrement est ouvert ici, et seul le fichier qu'il renvoie
/// est écrit, sans passer par `guard::check` (qui reste inchangé pour les autres écritures).
/// Renvoie le chemin écrit, `None` si l'utilisateur annule.
pub async fn export_png(core: &Core, title: String, file_name: String, base64: String) -> Result<Option<String>> {
    let core = core.clone();
    blocking(move || {
        let request = SaveFile {
            title,
            file_name,
            filter: Some(("PNG".into(), vec!["png".into()])),
        };
        let Some(path) = core.host.save_file(request)? else {
            return Ok(None);
        };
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
pub fn fs_create(core: &Core, dir: &str, name: &str, is_dir: bool) -> Result<String> {
    valid_name(name)?;
    let target = guard::check(core, Path::new(dir).join(name))?;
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
pub fn fs_rename(core: &Core, path: &str, new_name: &str) -> Result<String> {
    valid_name(new_name)?;
    let from = guard::check(core, path)?;
    let to = guard::check(core, from.with_file_name(new_name))?;
    if to.exists() {
        return Err(Error::msg(format!("« {new_name} » existe déjà")));
    }
    std::fs::rename(&from, &to)?;
    Ok(to.slash())
}

/// Déplace (ou renomme) vers un chemin complet du projet, en créant les dossiers manquants ;
/// jamais par-dessus un fichier existant.
pub fn fs_move(core: &Core, from: &str, to: &str) -> Result<String> {
    let from = guard::check(core, from)?;
    let to = guard::check(core, to)?;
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
pub fn reveal_path(core: &Core, path: &str) -> Result<()> {
    core.host.reveal(&guard::check(core, path)?)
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
/// `https` et `mailto` sont acceptés : jamais un fichier ou un programme local. Sert aussi à
/// `Host::open_url`.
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

/// Déplace un fichier ou un dossier dans la corbeille du système. Jamais de suppression définitive :
/// sans corbeille, c'est une erreur.
pub(crate) fn to_trash(path: &Path) -> Result<()> {
    trash::delete(path).map_err(|e| Error::msg(format!("corbeille : {e}")))
}

/// Envoie à la corbeille (récupérable) plutôt que supprimer définitivement.
pub async fn fs_trash(core: &Core, path: &str) -> Result<()> {
    let path = guard::check(core, path)?;
    blocking(move || to_trash(&path)).await
}

/// Au-delà, la liste est tronquée (projets gigantesques) : la recherche reste utilisable.
const MAX_LISTED_FILES: usize = 100_000;

/// Tous les fichiers du projet (chemins relatifs), en respectant .gitignore et
/// .ignore comme ripgrep. Sert à la recherche rapide de fichiers (Ctrl+P).
pub async fn list_files(core: &Core, root: &str) -> Result<Vec<String>> {
    let root = guard::check(core, root)?;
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
pub fn paths_exist(core: &Core, paths: &[String]) -> Vec<bool> {
    paths
        .iter()
        .map(|p| guard::check(core, p).is_ok_and(|p| p.exists()))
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
    fn concurrent_atomic_writes_do_not_collide() {
        let dir = std::env::temp_dir().join(format!("ideuh-fs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("a.txt");
        let contents = ["a".repeat(100_000), "b".repeat(100_000)];
        std::thread::scope(|scope| {
            for content in &contents {
                scope.spawn(|| {
                    for _ in 0..20 {
                        write_text_atomic(&target, content).unwrap();
                    }
                });
            }
        });
        assert!(contents.contains(&std::fs::read_to_string(&target).unwrap()));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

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
