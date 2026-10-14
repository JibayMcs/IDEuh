use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use notify::RecursiveMode;
use serde::Serialize;
use tauri::{AppHandle, Manager, State};

use crate::conversations;
use crate::error::{Error, Result};
use crate::watch::{self, Watcher};

const MAX_RECENTS: usize = 12;

#[derive(Default)]
pub struct ProjectState {
    /// Watchers de chaque onglet : ils vivent tant que son projet est ouvert ; les remplacer
    /// arrête les anciens.
    watchers: Mutex<HashMap<String, Vec<Watcher>>>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectInfo {
    pub root: String,
    pub name: String,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct FsChanged {
    pub paths: Vec<String>,
    /// HEAD, index ou refs ont bougé : le statut Git doit être recalculé.
    pub git: bool,
    /// Le travail d'une tâche parallèle a bougé (fichiers ou Git de son worktree).
    pub tasks: bool,
}

#[tauri::command]
pub async fn project_open(
    path: String,
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, ProjectState>,
) -> Result<ProjectInfo> {
    let root = PathBuf::from(&path).canonicalize()?;
    if !root.is_dir() {
        return Err(Error::msg(format!("{} n'est pas un dossier", root.display())));
    }
    let label = webview.label().to_string();
    let previous = crate::tabs::root_of(&app, &label);
    crate::tabs::set_root(&app, &label, &root);
    // Projet remplacé dans cet onglet : son index s'arrête s'il n'est ouvert nulle part ailleurs.
    if let Some(old) = previous.filter(|o| o != &root) {
        crate::index::release(&app, &old);
    }
    // Annoncé aux serveurs MCP lancés à part (Claude dans un autre terminal).
    crate::mcp::announce(&app, &crate::tabs::roots(&app));
    // Images, vidéos et sons du projet lus par l'aperçu (protocole asset, lectures partielles
    // pour se déplacer dans une vidéo).
    if let Err(e) = app.asset_protocol_scope().allow_directory(&root, true) {
        eprintln!("[ideuh] aperçu des médias indisponible : {e}");
    }
    conversations::init(&root)?;
    // Sans surveillance, le projet s'ouvre quand même (rafraîchissements manuels).
    let watchers = [watch_project(&app, &root), watch_claude_sessions(&app, &root)]
        .into_iter()
        .filter_map(|w| w.inspect_err(|e| eprintln!("[ideuh] {e}")).ok())
        .collect();
    state.watchers.lock().unwrap().insert(label, watchers);
    crate::tasks::storage::watching(&root);
    crate::index::open(&app, &root);
    // Ménage (journaux des agents, dossier de build partagé), sans retarder l'ouverture.
    let (r, settings) = (root.clone(), app.state::<crate::settings::SettingsState>().get());
    std::thread::spawn(move || crate::tasks::storage::maintenance(&r, &settings));
    push_recent(&app, &root)?;

    Ok(ProjectInfo {
        name: root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| root.to_string_lossy().into_owned()),
        root: root.to_string_lossy().into_owned(),
    })
}

fn watch_project(app: &AppHandle, root: &Path) -> Result<Watcher> {
    let app = app.clone();
    let repo_root = root.to_path_buf();
    // Le dépôt est rouvert dans le thread du watcher (git2::Repository n'est pas Sync).
    let mut repo = None;
    let mut repo_opened = false;

    let excludes = app.state::<crate::settings::SettingsState>().get().files.watch_exclude;
    watch::watch_tree(
        root,
        Duration::from_millis(250),
        skip_dir(root, excludes),
        move |changed| {
            if !repo_opened {
                repo = git2::Repository::discover(&repo_root).ok();
                repo_opened = true;
            }
            let workdir = repo.as_ref().and_then(|r| r.workdir().map(Path::to_path_buf));
            // Hors dépôt Git, pas de .gitignore : on se rabat sur la liste des réglages.
            let excludes = if repo.is_none() {
                app.state::<crate::settings::SettingsState>().get().files.watch_exclude
            } else {
                Vec::new()
            };

            let mut git = false;
            let mut tasks = false;
            let mut paths = Vec::new();
            for p in changed {
                if let Some(rel) = workdir.as_ref().and_then(|wd| p.strip_prefix(wd).ok()) {
                    if rel.starts_with(".git") {
                        // Seuls les fichiers qui changent le statut nous intéressent (pas objects/, logs/…).
                        let r = rel.to_string_lossy();
                        // Opérations en cours (fusion, rebase…) et refs compactées comprises.
                        const STATE_FILES: [&str; 7] = [
                            "HEAD",
                            "index",
                            "packed-refs",
                            "MERGE_HEAD",
                            "ORIG_HEAD",
                            "CHERRY_PICK_HEAD",
                            "REVERT_HEAD",
                        ];
                        let name = r.trim_start_matches(".git/");
                        if name.starts_with("worktrees/") || name.starts_with("refs/heads/agent/") {
                            tasks = true;
                        }
                        if let Some(admin) = name.strip_prefix("worktrees/") {
                            // Index ou HEAD d'un worktree : son état seul est à recalculer (tout
                            // vider recalculait les 130 worktrees à chaque commit d'un agent).
                            let dir = admin.split('/').next().unwrap_or_default();
                            let gitdir = workdir
                                .as_ref()
                                .map(|wd| wd.join(".git/worktrees").join(dir).join("gitdir"));
                            match gitdir.and_then(|f| crate::tasks::storage::worktree_of_gitdir(&f)) {
                                Some(wt) => crate::tasks::storage::invalidate(Some(&wt)),
                                None => crate::tasks::storage::invalidate(None),
                            }
                        }
                        if STATE_FILES.contains(&name) || name.starts_with("refs") || name.starts_with("rebase-") {
                            git = true;
                        }
                        continue;
                    }
                    if let Ok(inner) = p
                        .strip_prefix(&repo_root)
                        .and_then(|r| r.strip_prefix(crate::tasks::WORKTREES_DIR))
                    {
                        // Travail d'un agent : seuls les fichiers suivis par Git comptent, pas
                        // les sorties de build (target/, node_modules/…) ni le dossier partagé.
                        let mut parts = inner.components();
                        let Some(slug) = parts.next().map(|c| c.as_os_str().to_owned()) else {
                            continue;
                        };
                        let rest = parts.as_path();
                        let noise = slug == crate::tasks::storage::SHARED_TARGET
                            || rest.starts_with(crate::tasks::REPORTS_DIR)
                            || (!rest.as_os_str().is_empty()
                                && repo.as_ref().is_some_and(|r| r.is_path_ignored(rest).unwrap_or(false)));
                        if !noise {
                            crate::tasks::storage::invalidate(Some(
                                &repo_root.join(crate::tasks::WORKTREES_DIR).join(&slug),
                            ));
                            tasks = true;
                        }
                        continue;
                    }
                    // Événements dans target/, node_modules/… : bruit pur pendant un build.
                    // `.conversations` est ignoré par Git mais reste affiché dans l'arbre.
                    if !rel.starts_with(".conversations")
                        && repo.as_ref().is_some_and(|r| r.is_path_ignored(rel).unwrap_or(false))
                    {
                        continue;
                    }
                } else if let Ok(rel) = p.strip_prefix(&repo_root)
                    && (rel.starts_with(crate::tasks::STATE_DIR)
                        || rel.starts_with(crate::tasks::WORKTREES_DIR)
                        || rel
                            .components()
                            .any(|c| excludes.iter().any(|e| c.as_os_str() == e.as_str())))
                {
                    // Hors Git : l'état d'IDEuh (base SQLite, journaux des agents) est écrit en
                    // continu ; le signaler relancerait l'arbre, le LSP… à chaque écriture.
                    continue;
                }
                paths.push(p.to_string_lossy().into_owned());
            }
            crate::index::files_changed(&app, &repo_root, &paths);
            if git || tasks || !paths.is_empty() {
                crate::tabs::emit_project(&app, &repo_root, "fs:changed", FsChanged { paths, git, tasks });
            }
        },
    )
}

/// Dossiers que la surveillance du projet ignore : le callback de [`watch_project`] jetterait
/// leurs événements, et chacun coûterait un watch inotify (sorties de build, `node_modules`
/// des worktrees d'agents…). Leur création ou suppression reste vue depuis le dossier parent.
fn skip_dir(root: &Path, excludes: Vec<String>) -> impl FnMut(&Path) -> bool + Send + 'static {
    let root = root.to_path_buf();
    let repo = git2::Repository::discover(&root).ok();
    move |dir| {
        let workdir = repo.as_ref().and_then(|r| r.workdir());
        let (Some(repo), Some(workdir)) = (repo.as_ref(), workdir) else {
            return dir.strip_prefix(&root).is_ok_and(|rel| {
                rel.starts_with(crate::tasks::STATE_DIR)
                    || rel.starts_with(crate::tasks::WORKTREES_DIR)
                    || rel
                        .components()
                        .any(|c| excludes.iter().any(|e| c.as_os_str() == e.as_str()))
            });
        };
        let Ok(rel) = dir.strip_prefix(workdir) else {
            return false;
        };
        // Le « / » final fait jouer les motifs `dossier/` même pour un dossier qui n'existe que
        // dans un worktree.
        let ignored = |p: &Path| repo.is_path_ignored(format!("{}/", p.display())).unwrap_or(false);
        if rel.starts_with(".git") {
            // Seuls HEAD, index, refs/, worktrees/ et les opérations en cours comptent.
            return rel.components().nth(1).is_some_and(|c| {
                let name = c.as_os_str().to_string_lossy();
                !(name == "refs" || name == "worktrees" || name.starts_with("rebase-"))
            });
        }
        if let Ok(inner) = dir
            .strip_prefix(&root)
            .and_then(|r| r.strip_prefix(crate::tasks::WORKTREES_DIR))
        {
            let mut parts = inner.components();
            let Some(slug) = parts.next() else { return false };
            let rest = parts.as_path();
            return slug.as_os_str() == crate::tasks::storage::SHARED_TARGET
                || rest.starts_with(crate::tasks::REPORTS_DIR)
                || (!rest.as_os_str().is_empty() && ignored(rest));
        }
        !rel.as_os_str().is_empty() && !rel.starts_with(".conversations") && ignored(rel)
    }
}

/// Surveille les transcripts de Claude pour ce projet : les titres (ai-title) arrivent
/// après le premier prompt, et des sessions peuvent être créées hors de l'IDE.
fn watch_claude_sessions(app: &AppHandle, root: &Path) -> Result<Watcher> {
    let dir = conversations::claude_sessions_dir(root).ok_or_else(|| Error::msg("HOME introuvable"))?;
    // Créer le dossier nous-mêmes est sans risque : Claude le créerait de toute façon.
    std::fs::create_dir_all(&dir)?;
    let app = app.clone();
    let root = root.to_path_buf();
    // Délai long : pendant qu'il répond, Claude écrit en continu dans le transcript.
    watch::watch(&dir, RecursiveMode::NonRecursive, Duration::from_secs(2), move |_| {
        crate::tabs::emit_project(&app, &root, "conversations:changed", ());
    })
}

fn recents_file(app: &AppHandle) -> Result<PathBuf> {
    let dir = app.path().app_config_dir().map_err(|e| Error::msg(e.to_string()))?;
    std::fs::create_dir_all(&dir)?;
    Ok(dir.join("recent-projects.json"))
}

fn load_recents(app: &AppHandle) -> Result<Vec<String>> {
    match std::fs::read_to_string(recents_file(app)?) {
        Ok(s) => Ok(serde_json::from_str(&s).unwrap_or_default()),
        Err(_) => Ok(vec![]),
    }
}

fn push_recent(app: &AppHandle, root: &Path) -> Result<()> {
    let root = root.to_string_lossy().into_owned();
    let mut list = load_recents(app)?;
    list.retain(|p| p != &root);
    list.insert(0, root);
    list.truncate(MAX_RECENTS);
    std::fs::write(recents_file(app)?, serde_json::to_string_pretty(&list)?)?;
    Ok(())
}

/// Projets récents qui existent encore.
pub fn recents(app: &AppHandle) -> Vec<String> {
    load_recents(app)
        .unwrap_or_default()
        .into_iter()
        .filter(|p| Path::new(p).is_dir())
        .collect()
}

#[tauri::command]
pub fn recent_projects(app: AppHandle) -> Result<Vec<String>> {
    Ok(load_recents(&app)?
        .into_iter()
        .filter(|p| Path::new(p).is_dir())
        .collect())
}

/// Dossier passé en argument (`ideuh ~/mon-projet`), s'il existe.
#[tauri::command]
pub fn startup_project() -> Option<String> {
    std::env::args()
        .skip(1)
        .find(|a| !a.starts_with('-') && Path::new(a).is_dir())
}

/// Onglet fermé : ses watchers et ses processus (terminaux, sessions, serveurs de langage,
/// débogueurs) s'arrêtent ; l'index de son projet aussi s'il n'est ouvert nulle part ailleurs.
pub fn closed(app: &AppHandle, label: &str, root: Option<&Path>) {
    app.state::<ProjectState>().watchers.lock().unwrap().remove(label);
    app.state::<crate::pty::PtyManager>().kill_owned(label);
    app.state::<crate::lsp::LspManager>().kill_owned(label);
    app.state::<crate::dap::DapManager>().kill_owned(label);
    if let Some(root) = root {
        crate::index::release(app, root);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skip_dir_spares_only_what_the_callback_uses() {
        let root = std::env::temp_dir().join(format!("ideuh-skip-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("wiki")).unwrap();
        git2::Repository::init(&root).unwrap();
        std::fs::write(root.join(".gitignore"), "/.agent-worktrees/\n").unwrap();
        std::fs::write(root.join("wiki/.gitignore"), "node_modules/\n").unwrap();
        let root = root.canonicalize().unwrap();
        let mut skip = skip_dir(&root, Vec::new());
        let wt = |p: &str| root.join(crate::tasks::WORKTREES_DIR).join(p);

        for kept in [
            root.clone(),
            root.join("src"),
            root.join("wiki"),
            root.join(".git"),
            root.join(".git/refs/heads"),
            root.join(".git/worktrees/a"),
            root.join(".conversations"),
            wt(""),
            wt("a"),
            wt("a/wiki/src"),
        ] {
            assert!(!skip(&kept), "{} écarté à tort", kept.display());
        }
        // Dossiers absents du dépôt principal compris : `node_modules/` vise un dossier.
        for skipped in [
            root.join(".git/objects"),
            root.join("wiki/node_modules"),
            wt("a/wiki/node_modules"),
            wt(crate::tasks::storage::SHARED_TARGET),
            wt(&format!("a/{}", crate::tasks::REPORTS_DIR)),
        ] {
            assert!(skip(&skipped), "{} surveillé à tort", skipped.display());
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
