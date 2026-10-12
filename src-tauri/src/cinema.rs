//! Statistiques du mode cinéma : lignes ajoutées et retirées, fichiers touchés par chaque
//! nœud d'un graphe, depuis la base de sa tâche. Travail commité, non commité et fichiers
//! non suivis compris. Appelée toutes les quelques secondes par le HUD : deux commandes
//! `git` par worktree, rien d'autre.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;
use std::time::UNIX_EPOCH;

use serde::Serialize;
use tauri::AppHandle;

use crate::error::{Result, blocking};
use crate::git_cli::{LOCAL_TIMEOUT, git};
use crate::guard;
use crate::tasks::{STATE_DIR, WORKTREES_DIR, open_db, repo_paths, sql};

/// Modifications d'un nœud depuis la base de sa tâche.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeChanges {
    pub node_id: String,
    pub added: u64,
    pub removed: u64,
    /// Du plus récemment modifié au plus ancien.
    pub files: Vec<FileChanges>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileChanges {
    /// Chemin relatif au projet.
    pub path: String,
    pub added: u64,
    pub removed: u64,
    /// Dernière modification dans le worktree (secondes Unix), 0 si le fichier n'existe plus.
    pub modified_at: i64,
}

#[tauri::command]
pub async fn graph_cinema_stats(root: String, id: i64, app: AppHandle) -> Result<Vec<NodeChanges>> {
    let root = guard::check(&app, &root)?;
    blocking(move || cinema_stats(&root, id)).await
}

pub fn cinema_stats(root: &Path, graph: i64) -> Result<Vec<NodeChanges>> {
    // Pas de base : aucun graphe, rien à créer pour une simple lecture.
    if !root.join(STATE_DIR).join("ideuh.db").exists() {
        return Ok(vec![]);
    }
    let (_, sub) = repo_paths(root)?;
    let db = open_db(root)?;
    let mut stmt = db
        .prepare(
            "SELECT n.node_id, t.slug, t.base_sha FROM graph_nodes n
             JOIN tasks t ON t.id = n.task_id AND t.removed_at IS NULL
             WHERE n.graph_id = ?1 ORDER BY n.position",
        )
        .map_err(sql)?;
    let rows = stmt
        .query_map([graph], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
        .map_err(sql)?;
    let mut out = Vec::new();
    for (node_id, slug, base_sha) in rows {
        let worktree = root.join(WORKTREES_DIR).join(&slug);
        if !worktree.is_dir() {
            continue;
        }
        let files = changes(&worktree, &base_sha, &sub)?;
        out.push(NodeChanges {
            node_id,
            added: files.iter().map(|f| f.added).sum(),
            removed: files.iter().map(|f| f.removed).sum(),
            files,
        });
    }
    Ok(out)
}

/// Fichiers d'un worktree modifiés depuis `base_sha`, avec leurs lignes. `sub` : chemin du
/// projet dans le dépôt (les chemins renvoyés lui sont relatifs).
fn changes(worktree: &Path, base_sha: &str, sub: &Path) -> Result<Vec<FileChanges>> {
    // Fichiers suivis : arbre de base contre la copie de travail (index et commits compris).
    // Sans renommages, chaque entrée tient en `ajouts\tretraits\tchemin\0` ; `-` pour un binaire.
    let numstat = git(
        worktree,
        &[
            "diff",
            "--numstat",
            "-z",
            "--no-renames",
            "--no-ext-diff",
            base_sha,
            "--",
        ],
        LOCAL_TIMEOUT,
    )?;
    let mut lines: HashMap<String, (u64, u64)> = HashMap::new();
    for entry in numstat.split('\0').filter(|e| !e.is_empty()) {
        let mut parts = entry.splitn(3, '\t');
        let (Some(a), Some(r), Some(path)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        lines.insert(path.to_string(), (a.parse().unwrap_or(0), r.parse().unwrap_or(0)));
    }
    // Fichiers non suivis (hors exclusions) : toutes leurs lignes sont ajoutées.
    let untracked = git(
        worktree,
        &["ls-files", "--others", "--exclude-standard", "-z"],
        LOCAL_TIMEOUT,
    )?;
    for path in untracked.split('\0').filter(|p| !p.is_empty()) {
        lines.insert(path.to_string(), (count_lines(&worktree.join(path)), 0));
    }
    let mut files: Vec<FileChanges> = lines
        .into_iter()
        .map(|(path, (added, removed))| {
            let modified_at = std::fs::symlink_metadata(worktree.join(&path))
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs() as i64);
            let path = Path::new(&path)
                .strip_prefix(sub)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or(path);
            FileChanges {
                path,
                added,
                removed,
                modified_at,
            }
        })
        .collect();
    files.sort_by(|a, b| b.modified_at.cmp(&a.modified_at).then_with(|| a.path.cmp(&b.path)));
    Ok(files)
}

/// Lignes d'un fichier (dernière ligne sans fin de ligne comprise) ; 0 pour un binaire
/// (octet nul dans les premiers 8 Ko, comme git) ou un fichier illisible.
fn count_lines(path: &Path) -> u64 {
    let Ok(mut file) = std::fs::File::open(path) else {
        return 0;
    };
    let mut buf = vec![0u8; 64 * 1024];
    let (mut count, mut first, mut last) = (0u64, true, b'\n');
    loop {
        let n = match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => return 0,
        };
        let chunk = &buf[..n];
        if first && chunk[..n.min(8000)].contains(&0) {
            return 0;
        }
        first = false;
        count += chunk.iter().filter(|&&b| b == b'\n').count() as u64;
        last = chunk[n - 1];
    }
    count + u64::from(last != b'\n')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_modified_and_untracked_files() {
        let dir = std::env::temp_dir().join(format!("ideuh-cinema-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let g = |cwd: &Path, args: &[&str]| git(cwd, args, LOCAL_TIMEOUT).unwrap();
        g(&dir, &["init", "-q", "-b", "main"]);
        g(&dir, &["config", "user.email", "t@t"]);
        g(&dir, &["config", "user.name", "T"]);
        g(&dir, &["config", "commit.gpgsign", "false"]);
        std::fs::write(dir.join("a.txt"), "1\n2\n3\n").unwrap();
        g(&dir, &["add", "-A"]);
        g(&dir, &["commit", "-qm", "init"]);
        let base = g(&dir, &["rev-parse", "HEAD"]).trim().to_string();

        // Base, tâche et nœud de graphe (la base crée aussi les exclusions locales).
        let db = open_db(&dir).unwrap();
        db.execute(
            "INSERT INTO tasks (id, slug, title, prompt, base_sha, autonomy, session_id, created_at)
             VALUES ('t1', 'tache', 'Tâche', '', ?1, 'auto', 's', 0)",
            [&base],
        )
        .unwrap();
        db.execute(
            "INSERT INTO graph_nodes (graph_id, node_id, position, spec, state, task_id)
             VALUES (1, 'n1', 0, '{}', 'running', 't1')",
            [],
        )
        .unwrap();
        let wt = dir.join(WORKTREES_DIR).join("tache");
        g(
            &dir,
            &["worktree", "add", "-q", "-b", "agent/tache", wt.to_str().unwrap()],
        );

        // a.txt : une ligne retirée, deux ajoutées (non commité) ; b.txt non suivi.
        std::fs::write(wt.join("a.txt"), "1\n2\nx\ny\n").unwrap();
        std::fs::write(wt.join("b.txt"), "un\ndeux\ntrois").unwrap();

        let stats = cinema_stats(&dir, 1).unwrap();
        assert_eq!(stats.len(), 1);
        let node = &stats[0];
        assert_eq!(node.node_id, "n1");
        let file = |p: &str| node.files.iter().find(|f| f.path == p).unwrap();
        assert_eq!((file("a.txt").added, file("a.txt").removed), (2, 1));
        assert_eq!((file("b.txt").added, file("b.txt").removed), (3, 0));
        assert!(file("b.txt").modified_at > 0);
        assert_eq!(node.files.len(), 2);
        assert_eq!((node.added, node.removed), (5, 1));

        // Un graphe sans nœud ne renvoie rien.
        assert!(cinema_stats(&dir, 2).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
