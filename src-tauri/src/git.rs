use std::path::Path;

use git2::{Repository, Status, StatusOptions};
use serde::Serialize;

use tauri::AppHandle;

use crate::error::{Error, Result};
use crate::guard;
use crate::fs::{FileContent, decode_text};

#[derive(Debug, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ChangeKind {
    Modified,
    Added,
    Deleted,
    Renamed,
    Untracked,
    Conflicted,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileChange {
    pub path: String,
    pub rel_path: String,
    pub kind: ChangeKind,
    pub staged: bool,
}

#[derive(Debug, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct GitStatus {
    pub is_repo: bool,
    pub branch: Option<String>,
    pub changes: Vec<FileChange>,
}

#[tauri::command]
pub async fn git_status(root: String, app: AppHandle) -> Result<GitStatus> {
    let root = guard::check(&app, &root)?;
    tauri::async_runtime::spawn_blocking(move || status(&root))
        .await
        .map_err(|e| Error::msg(e.to_string()))?
}

pub fn status(root: &Path) -> Result<GitStatus> {
    let Ok(repo) = Repository::open(root) else {
        return Ok(GitStatus::default());
    };
    let workdir = repo.workdir().unwrap_or(root).to_path_buf();

    let mut opts = StatusOptions::new();
    opts.include_untracked(true)
        .recurse_untracked_dirs(true)
        .include_ignored(false)
        .renames_head_to_index(true);

    let mut changes: Vec<FileChange> = repo
        .statuses(Some(&mut opts))?
        .iter()
        .filter_map(|entry| {
            let rel = String::from_utf8_lossy(entry.path_bytes()).into_owned();
            let s = entry.status();
            Some(FileChange {
                path: workdir.join(&rel).to_string_lossy().into_owned(),
                rel_path: rel,
                kind: classify(s)?,
                staged: s.intersects(
                    Status::INDEX_NEW
                        | Status::INDEX_MODIFIED
                        | Status::INDEX_DELETED
                        | Status::INDEX_RENAMED
                        | Status::INDEX_TYPECHANGE,
                ),
            })
        })
        .collect();
    changes.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));

    Ok(GitStatus {
        is_repo: true,
        branch: branch_name(&repo),
        changes,
    })
}

/// Réduit les drapeaux index + arbre de travail à un seul état, vu depuis HEAD.
fn classify(s: Status) -> Option<ChangeKind> {
    if s.is_conflicted() {
        Some(ChangeKind::Conflicted)
    } else if s.is_index_new() {
        Some(ChangeKind::Added)
    } else if s.is_wt_new() {
        Some(ChangeKind::Untracked)
    } else if s.is_index_deleted() || s.is_wt_deleted() {
        Some(ChangeKind::Deleted)
    } else if s.is_index_renamed() || s.is_wt_renamed() {
        Some(ChangeKind::Renamed)
    } else if s.intersects(
        Status::INDEX_MODIFIED | Status::WT_MODIFIED | Status::INDEX_TYPECHANGE | Status::WT_TYPECHANGE,
    ) {
        Some(ChangeKind::Modified)
    } else {
        None
    }
}

fn branch_name(repo: &Repository) -> Option<String> {
    match repo.head() {
        Ok(head) if head.is_branch() => Some(String::from_utf8_lossy(head.shorthand_bytes()).into_owned()),
        Ok(head) => head.target().map(|oid| oid.to_string()[..7].to_string()),
        // Dépôt sans commit : HEAD pointe vers une branche qui n'existe pas encore.
        Err(_) => repo
            .find_reference("HEAD")
            .ok()
            .and_then(|r| r.symbolic_target().ok().flatten().map(|t| t.trim_start_matches("refs/heads/").to_string())),
    }
}

/// Contenu du fichier dans HEAD, utilisé comme côté « original » du diff.
/// `None` si le fichier n'existe pas dans HEAD (nouveau fichier, dépôt vide…).
#[tauri::command]
pub async fn git_head_content(root: String, path: String, app: AppHandle) -> Result<Option<FileContent>> {
    let root = guard::check(&app, &root)?;
    let path = guard::check(&app, &path)?;
    tauri::async_runtime::spawn_blocking(move || head_content(&root, &path))
        .await
        .map_err(|e| Error::msg(e.to_string()))?
}

fn head_content(root: &Path, path: &Path) -> Result<Option<FileContent>> {
    let repo = Repository::open(root)?;
    let workdir = repo.workdir().unwrap_or(root);
    let rel = path.strip_prefix(workdir).unwrap_or(path);
    let Ok(tree) = repo.head().and_then(|h| h.peel_to_tree()) else {
        return Ok(None);
    };
    let Ok(entry) = tree.get_path(rel) else {
        return Ok(None);
    };
    let blob = entry.to_object(&repo)?.peel_to_blob()?;
    Ok(Some(decode_text(blob.content().to_vec())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_of_fresh_repo() {
        let tmp = std::env::temp_dir().join(format!("ideuh-git-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        let repo = Repository::init(&tmp).unwrap();
        std::fs::write(tmp.join("a.txt"), "1").unwrap();

        let st = status(&tmp).unwrap();
        assert!(st.is_repo);
        assert_eq!(st.changes.len(), 1);
        assert_eq!(st.changes[0].kind, ChangeKind::Untracked);
        assert!(st.branch.is_some());

        // Commit puis modification : le fichier doit passer en « modifié » avec le contenu HEAD dispo.
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("a.txt")).unwrap();
        let tree_id = index.write_tree().unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(tree_id).unwrap();
        let sig = git2::Signature::now("t", "t@t").unwrap();
        repo.commit(Some("HEAD"), &sig, &sig, "init", &tree, &[]).unwrap();
        std::fs::write(tmp.join("a.txt"), "2").unwrap();

        let st = status(&tmp).unwrap();
        assert_eq!(st.changes[0].kind, ChangeKind::Modified);
        let head = head_content(&tmp, &tmp.join("a.txt")).unwrap();
        assert!(matches!(head, Some(FileContent::Text { ref content }) if content == "1"));

        std::fs::remove_dir_all(tmp).unwrap();
    }
}
