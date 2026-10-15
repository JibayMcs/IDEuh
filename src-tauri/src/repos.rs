//! Dépôts Git d'un projet. Un projet peut être un dépôt, se trouver dans un dépôt, ou contenir
//! plusieurs dépôts dans ses sous-dossiers (`api/`, `front/`…), voire les deux. Un dépôt est
//! désigné par son chemin relatif à la racine du projet, en `/` ; `""` est le dépôt de la
//! racine (ou celui qui la contient). L'état d'IDEuh (base, worktrees, journaux) reste à la
//! racine du projet ; tâches, runs, vérifications et fusions se font par dépôt.

use std::path::{Component, Path, PathBuf};

use git2::Repository;
use serde::Serialize;
use tauri::AppHandle;

use crate::error::{Error, Result, blocking};
use crate::platform::{Canonicalize, Slash};

/// Profondeur maximale où chercher des dépôts sous la racine du projet.
const DEPTH: usize = 3;
/// Dossiers jamais parcourus (dépendances, sorties de build, état d'IDEuh).
const SKIPPED: [&str; 7] = ["node_modules", "target", "dist", "vendor", "bin", "obj", "build"];

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RepoRef {
    /// Chemin relatif à la racine du projet, `""` pour le dépôt racine.
    pub id: String,
    /// Dossier du dépôt (absolu, en `/`).
    pub dir: String,
    /// Branche courante (absente : HEAD détachée ou dépôt sans commit).
    pub branch: Option<String>,
}

/// Contexte d'un dépôt pour les opérations Git : copie de travail, et sous-dossier où se trouve
/// le dossier visé (projet situé dans un dépôt).
#[derive(Debug, Clone)]
pub(crate) struct RepoCtx {
    pub workdir: PathBuf,
    pub sub: PathBuf,
}

fn branch_of(dir: &Path) -> Option<String> {
    let repo = Repository::discover(dir).ok()?;
    let head = repo.head().ok()?;
    head.is_branch()
        .then(|| head.shorthand().ok().map(str::to_string))
        .flatten()
}

/// Dépôts du projet : celui de la racine s'il existe, puis ceux des sous-dossiers (jusqu'à
/// trois niveaux, sans entrer dans un dépôt trouvé ni dans les dossiers de dépendances).
pub fn discover(root: &Path) -> Vec<RepoRef> {
    let mut out = Vec::new();
    if Repository::discover(root).is_ok() {
        out.push(RepoRef {
            id: String::new(),
            dir: root.slash(),
            branch: branch_of(root),
        });
    }
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if depth >= DEPTH {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        let mut subdirs: Vec<PathBuf> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                !name.starts_with('.') && !SKIPPED.contains(&name.as_str())
            })
            .map(|e| e.path())
            .collect();
        subdirs.sort();
        for sub in subdirs {
            if sub.join(".git").exists() {
                let id = sub.strip_prefix(root).map(|p| p.slash()).unwrap_or_default();
                out.push(RepoRef {
                    id,
                    dir: sub.slash(),
                    branch: branch_of(&sub),
                });
            } else {
                stack.push((sub, depth + 1));
            }
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// Identifiants des dépôts du projet (`""` en tête si la racine en est un).
pub fn ids(root: &Path) -> Vec<String> {
    discover(root).into_iter().map(|r| r.id).collect()
}

/// Dépôts du projet, ou une erreur s'il n'en contient aucun (graphes, tâches parallèles).
pub(crate) fn require(root: &Path) -> Result<Vec<String>> {
    let ids = ids(root);
    if ids.is_empty() {
        return Err(Error::msg("les tâches parallèles demandent un dépôt Git"));
    }
    Ok(ids)
}

/// Identifiant valide : relatif, sans remontée (`..`) ni racine.
fn valid_id(repo: &str) -> bool {
    Path::new(repo).components().all(|c| matches!(c, Component::Normal(_)))
}

/// Contexte du dépôt `repo` du projet `root`.
pub(crate) fn ctx(root: &Path, repo: &str) -> Result<RepoCtx> {
    if !valid_id(repo) {
        return Err(Error::msg(format!("dépôt invalide : {repo}")));
    }
    let dir = if repo.is_empty() {
        root.to_path_buf()
    } else {
        root.join(repo)
    };
    if !repo.is_empty() && !dir.join(".git").exists() {
        return Err(Error::msg(format!("« {repo} » n'est pas un dépôt Git du projet")));
    }
    let found = Repository::discover(&dir).map_err(|_| Error::msg("les tâches parallèles demandent un dépôt Git"))?;
    let workdir = found
        .workdir()
        .ok_or_else(|| Error::msg("dépôt sans copie de travail"))?
        .canonical()?;
    let sub = dir
        .canonical()?
        .strip_prefix(&workdir)
        .map(Path::to_path_buf)
        .unwrap_or_default();
    Ok(RepoCtx { workdir, sub })
}

/// Dépôts du projet, pour l'interface (panneau Git, tâches, graphes).
#[tauri::command]
pub async fn repo_list(root: String, app: AppHandle) -> Result<Vec<RepoRef>> {
    let root = crate::guard::check(&app, &root)?;
    blocking(move || Ok(discover(&root))).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn init(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        Repository::init(dir).unwrap();
    }

    #[test]
    fn finds_nested_repositories() {
        let root = std::env::temp_dir().join(format!("ideuh-repos-{}", uuid::Uuid::new_v4()));
        init(&root.join("api"));
        init(&root.join("apps/front"));
        // Dépendance qui embarque un dépôt, dépôt trop profond, dossier caché : ignorés.
        init(&root.join("node_modules/x"));
        init(&root.join("a/b/c/d"));
        init(&root.join(".cache/z"));
        // Pas d'exploration à l'intérieur d'un dépôt trouvé.
        init(&root.join("api/vendored"));
        let root = root.canonical().unwrap();
        let ids: Vec<String> = discover(&root).into_iter().map(|r| r.id).collect();
        assert_eq!(ids, ["api", "apps/front"]);

        // Racine elle-même dépôt : `""` en tête, les dépôts imbriqués ensuite.
        Repository::init(&root).unwrap();
        let ids: Vec<String> = discover(&root).into_iter().map(|r| r.id).collect();
        assert_eq!(ids, ["", "api", "apps/front"]);

        assert_eq!(ctx(&root, "api").unwrap().workdir, root.join("api"));
        assert!(ctx(&root, "../x").is_err());
        assert!(ctx(&root, "apps").is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
