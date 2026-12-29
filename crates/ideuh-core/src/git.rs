use std::collections::{HashMap, HashSet};
use std::path::Path;

use git2::{
    BranchType, Delta, DiffFindOptions, DiffOptions, Oid, Patch, Repository, RepositoryState, Sort, Status,
    StatusOptions,
};
use serde::Serialize;

use crate::core::Core;
use crate::error::{Error, Result, blocking};
use crate::fs::{FileContent, decode_text};
use crate::git_cli::Hunk;
use crate::guard;
use crate::platform::Canonicalize;
use crate::platform::Slash;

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
    /// Ancien chemin (absolu) d'un fichier renommé dans l'index.
    pub old_path: Option<String>,
}

#[derive(Debug, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct GitStatus {
    pub is_repo: bool,
    pub branch: Option<String>,
    /// HEAD détachée : `branch` contient alors le hash court.
    pub detached: bool,
    pub changes: Vec<FileChange>,
    /// Branche distante suivie (`origin/main`) et écart avec elle.
    pub upstream: Option<String>,
    pub ahead: usize,
    pub behind: usize,
    /// Opération en cours : `merge`, `rebase`, `cherry-pick`, `revert`…
    pub operation: Option<String>,
    pub stashes: usize,
    /// Le dépôt a au moins un commit.
    pub has_commits: bool,
}

pub async fn git_status(core: &Core, root: &str) -> Result<GitStatus> {
    let root = guard::check(core, root)?;
    blocking(move || status(&root)).await
}

pub fn status(root: &Path) -> Result<GitStatus> {
    let Ok(mut repo) = Repository::open(root) else {
        return Ok(GitStatus::default());
    };
    let workdir = repo.workdir().unwrap_or(root).to_path_buf();

    let mut opts = StatusOptions::new();
    opts.include_untracked(true)
        .recurse_untracked_dirs(true)
        .include_ignored(false)
        .renames_head_to_index(true);

    // Checkout partiel : les fichiers exclus ne sont pas supprimés.
    let hidden = crate::tasks::sparse::hidden(&repo);
    let mut changes: Vec<FileChange> = repo
        .statuses(Some(&mut opts))?
        .iter()
        .filter_map(|entry| {
            let rel = String::from_utf8_lossy(entry.path_bytes()).into_owned();
            let mut s = entry.status();
            if hidden.contains(&rel) {
                s.remove(Status::WT_DELETED);
            }
            let old_path = entry
                .head_to_index()
                .filter(|_| s.is_index_renamed())
                .and_then(|d| d.old_file().path().map(|p| workdir.join(p).slash()));
            Some(FileChange {
                path: workdir.join(&rel).slash(),
                rel_path: rel,
                old_path,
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

    let head = repo.head().ok();
    let detached = repo.head_detached().unwrap_or(false);
    let (mut upstream, mut ahead, mut behind) = (None, 0, 0);
    if let Some(name) = head
        .as_ref()
        .filter(|h| h.is_branch())
        .and_then(|h| h.shorthand().ok().map(String::from))
        && let Ok(up) = repo.find_branch(&name, BranchType::Local).and_then(|b| b.upstream())
    {
        upstream = up.name().ok().flatten().map(String::from);
        if let (Some(local), Some(remote)) = (head.as_ref().and_then(|h| h.target()), up.get().target()) {
            (ahead, behind) = repo.graph_ahead_behind(local, remote).unwrap_or((0, 0));
        }
    }
    let operation = match repo.state() {
        RepositoryState::Clean => None,
        RepositoryState::Merge => Some("merge"),
        RepositoryState::Revert | RepositoryState::RevertSequence => Some("revert"),
        RepositoryState::CherryPick | RepositoryState::CherryPickSequence => Some("cherry-pick"),
        RepositoryState::Bisect => Some("bisect"),
        _ => Some("rebase"),
    }
    .map(String::from);
    let has_commits = head.as_ref().and_then(|h| h.target()).is_some();
    let branch = branch_name(&repo);
    drop(head);
    let mut stashes = 0;
    let _ = repo.stash_foreach(|_, _, _| {
        stashes += 1;
        true
    });

    Ok(GitStatus {
        is_repo: true,
        branch,
        detached,
        changes,
        upstream,
        ahead,
        behind,
        operation,
        stashes,
        has_commits,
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
    } else if s
        .intersects(Status::INDEX_MODIFIED | Status::WT_MODIFIED | Status::INDEX_TYPECHANGE | Status::WT_TYPECHANGE)
    {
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
        Err(_) => repo.find_reference("HEAD").ok().and_then(|r| {
            r.symbolic_target()
                .ok()
                .flatten()
                .map(|t| t.trim_start_matches("refs/heads/").to_string())
        }),
    }
}

/// Contenu du fichier dans HEAD, utilisé comme côté « original » du diff.
/// `None` si le fichier n'existe pas dans HEAD (nouveau fichier, dépôt vide…).
pub async fn git_head_content(core: &Core, root: &str, path: String) -> Result<Option<FileContent>> {
    let root = guard::check(core, root)?;
    let path = guard::check(core, &path)?;
    blocking(move || head_content(&root, &path)).await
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

/// Retire de `.git/info/exclude` la ligne `/<dir>/` ajoutée jadis par IDEuh (et son commentaire
/// « Ajouté par IDEuh » juste au-dessus), sans toucher aux autres.
pub fn unexclude_locally(root: &Path, dir: &str) -> Result<()> {
    let Ok(repo) = Repository::discover(root) else {
        return Ok(());
    };
    let Some(workdir) = repo.workdir() else {
        return Ok(());
    };
    let rel = root
        .canonical()?
        .strip_prefix(workdir.canonical()?)
        .map(|p| p.join(dir))
        .unwrap_or_else(|_| std::path::PathBuf::from(dir));
    let line = format!("/{}/", rel.to_string_lossy());
    let exclude = repo.commondir().join("info").join("exclude");
    let Ok(text) = std::fs::read_to_string(&exclude) else {
        return Ok(());
    };
    let lines: Vec<&str> = text.lines().collect();
    if !lines.contains(&line.as_str()) {
        return Ok(());
    }
    let mut kept: Vec<&str> = Vec::new();
    for l in lines {
        if l == line {
            if kept.last() == Some(&"# Ajouté par IDEuh") {
                kept.pop();
            }
            continue;
        }
        kept.push(l);
    }
    let mut out = kept.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    std::fs::write(&exclude, out)?;
    Ok(())
}

/// Résultat de [`git_ignore_path`].
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Ignored {
    /// Motif ajouté (`/chemin/` pour un dossier).
    pub pattern: String,
    /// Fichier modifié (`.gitignore` ou `.git/info/exclude`).
    pub file: String,
    /// Déjà suivi par Git : l'ignorer ne le retire pas de l'index.
    pub tracked: bool,
}

/// Motif à ajouter pour ignorer `rel` (chemin relatif au dépôt) : ancré à la racine, avec un
/// `/` final pour un dossier.
fn ignore_pattern(rel: &Path, is_dir: bool) -> String {
    let rel = rel.to_string_lossy().replace('\\', "/");
    // Caractères spéciaux des motifs de Git échappés.
    let escaped: String = rel
        .chars()
        .flat_map(|c| match c {
            '*' | '?' | '[' | '!' | '#' | '\\' => vec!['\\', c],
            _ => vec![c],
        })
        .collect();
    format!("/{escaped}{}", if is_dir { "/" } else { "" })
}

/// Ignore un fichier ou un dossier : dans le `.gitignore` de la racine du dépôt (partagé), ou
/// localement dans `.git/info/exclude`.
fn ignore_path(path: &Path, local: bool) -> Result<Ignored> {
    use std::io::Write;
    let repo = Repository::discover(path).map_err(|_| Error::msg("ce dossier n'est pas dans un dépôt Git"))?;
    let workdir = repo
        .workdir()
        .ok_or_else(|| Error::msg("dépôt sans copie de travail"))?
        .canonical()?;
    let rel = path
        .canonical()?
        .strip_prefix(&workdir)
        .map_err(|_| Error::msg("chemin hors du dépôt"))?
        .to_path_buf();
    if rel.as_os_str().is_empty() {
        return Err(Error::msg("impossible d'ignorer la racine du dépôt"));
    }
    let pattern = ignore_pattern(&rel, path.is_dir());
    let file = if local {
        repo.commondir().join("info").join("exclude")
    } else {
        workdir.join(".gitignore")
    };
    std::fs::create_dir_all(file.parent().unwrap_or(&workdir))?;
    let existing = std::fs::read_to_string(&file).unwrap_or_default();
    if !existing.lines().any(|l| l.trim() == pattern) {
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&file)?;
        if !existing.is_empty() && !existing.ends_with('\n') {
            writeln!(f)?;
        }
        writeln!(f, "{pattern}")?;
    }
    let tracked = repo.index().is_ok_and(|index| {
        let prefix = rel.to_string_lossy().replace('\\', "/");
        index.iter().any(|e| {
            let p = String::from_utf8_lossy(&e.path);
            p == prefix || p.starts_with(&format!("{prefix}/"))
        })
    });
    Ok(Ignored {
        pattern,
        file: file.slash(),
        tracked,
    })
}

pub async fn git_ignore_path(core: &Core, path: String, local: bool) -> Result<Ignored> {
    let path = guard::check(core, &path)?;
    blocking(move || ignore_path(&path, local)).await
}

// ---------------------------------------------------------------------------
// Branches
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchInfo {
    /// `main` ou `origin/main`.
    pub name: String,
    pub remote: bool,
    pub current: bool,
    pub upstream: Option<String>,
    pub ahead: usize,
    pub behind: usize,
    pub summary: String,
    /// Date du dernier commit (secondes Unix).
    pub time: i64,
}

pub async fn git_branches(core: &Core, root: &str) -> Result<Vec<BranchInfo>> {
    let root = guard::check(core, root)?;
    blocking(move || branches(&root)).await
}

pub fn branches(root: &Path) -> Result<Vec<BranchInfo>> {
    let repo = Repository::open(root)?;
    let mut out = Vec::new();
    for item in repo.branches(None)? {
        let (branch, kind) = item?;
        let Some(name) = branch.name().ok().flatten().map(String::from) else {
            continue;
        };
        // `origin/HEAD` n'est qu'un alias.
        if kind == BranchType::Remote && name.ends_with("/HEAD") {
            continue;
        }
        let commit = branch.get().peel_to_commit().ok();
        let (mut upstream, mut ahead, mut behind) = (None, 0, 0);
        if kind == BranchType::Local
            && let Ok(up) = branch.upstream()
        {
            upstream = up.name().ok().flatten().map(String::from);
            if let (Some(l), Some(r)) = (branch.get().target(), up.get().target()) {
                (ahead, behind) = repo.graph_ahead_behind(l, r).unwrap_or((0, 0));
            }
        }
        out.push(BranchInfo {
            name,
            remote: kind == BranchType::Remote,
            current: branch.is_head(),
            upstream,
            ahead,
            behind,
            summary: commit
                .as_ref()
                .and_then(|c| c.summary().ok().flatten().map(String::from))
                .unwrap_or_default(),
            time: commit.map(|c| c.time().seconds()).unwrap_or(0),
        });
    }
    // Branche courante, puis les plus récentes.
    out.sort_by(|a, b| b.current.cmp(&a.current).then(b.time.cmp(&a.time)));
    Ok(out)
}

// ---------------------------------------------------------------------------
// Historique
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitInfo {
    pub id: String,
    pub short: String,
    pub summary: String,
    pub message: String,
    pub author: String,
    pub email: String,
    pub time: i64,
    pub parents: Vec<String>,
    /// Branches et tags pointant sur ce commit (`HEAD` compris).
    pub refs: Vec<String>,
    /// Parmi `refs`, les tags.
    pub tags: Vec<String>,
    /// Pas encore sur la branche distante suivie.
    pub unpushed: bool,
}

pub async fn git_log(
    core: &Core,
    root: &str,
    skip: usize,
    limit: usize,
    path: Option<String>,
    rev: Option<String>,
) -> Result<Vec<CommitInfo>> {
    let root = guard::check(core, root)?;
    let path = path.map(|p| guard::check(core, p)).transpose()?;
    blocking(move || log_from(&root, skip, limit, path.as_deref(), rev.as_deref())).await
}

/// Commits de la branche courante, ou ceux qui ont modifié `path` (renommages suivis).
#[cfg(test)]
pub fn log(root: &Path, skip: usize, limit: usize, path: Option<&Path>) -> Result<Vec<CommitInfo>> {
    log_from(root, skip, limit, path, None)
}

/// Valeur de `rev` pour l'historique de toutes les branches.
pub const ALL_BRANCHES: &str = "--all";

/// Comme `log`, depuis une autre branche (`rev`) que la courante, ou toutes (`--all`).
pub fn log_from(
    root: &Path,
    skip: usize,
    limit: usize,
    path: Option<&Path>,
    rev: Option<&str>,
) -> Result<Vec<CommitInfo>> {
    let repo = Repository::open(root)?;
    let Some(head) = repo.head().ok().and_then(|h| h.target()) else {
        return Ok(vec![]);
    };
    // `--all` : toutes les branches, locales et distantes (graphe complet).
    let all = rev == Some(ALL_BRANCHES);
    let start = match rev {
        Some(r) if !all => repo.revparse_single(r)?.peel_to_commit()?.id(),
        _ => head,
    };
    let mut refs: HashMap<Oid, Vec<String>> = HashMap::new();
    let mut tags: HashMap<Oid, Vec<String>> = HashMap::new();
    for r in repo.references()?.flatten() {
        if r.is_remote() && r.name().is_ok_and(|n| n.ends_with("/HEAD")) {
            continue;
        }
        if let (Some(name), Ok(target)) = (r.shorthand().ok().map(String::from), r.peel_to_commit().map(|c| c.id()))
            && (r.is_branch() || r.is_remote() || r.is_tag())
        {
            if r.is_tag() {
                tags.entry(target).or_default().push(name.clone());
            }
            refs.entry(target).or_default().push(name);
        }
    }
    // Commits locaux absents de la branche distante suivie.
    let mut unpushed = HashSet::new();
    let upstream = repo
        .head()
        .ok()
        .filter(|h| h.is_branch())
        .and_then(|h| h.shorthand().ok().map(String::from))
        .and_then(|n| repo.find_branch(&n, BranchType::Local).ok())
        .and_then(|b| b.upstream().ok())
        .and_then(|u| u.get().target());
    if let Some(up) = upstream.filter(|_| rev.is_none()) {
        let mut walk = repo.revwalk()?;
        walk.push(head)?;
        walk.hide(up)?;
        unpushed.extend(walk.flatten().take(5000));
    }

    let oids: Vec<Oid> = match path {
        // Historique d'un fichier : `git log --follow` suit ses renommages.
        Some(path) => {
            let workdir = repo.workdir().unwrap_or(root).to_path_buf();
            let rel = path.strip_prefix(&workdir).unwrap_or(path).slash();
            let start = start.to_string();
            let out = crate::git_cli::git(
                &workdir,
                &[
                    "log",
                    &start,
                    "--follow",
                    "--format=%H",
                    &format!("--skip={skip}"),
                    &format!("--max-count={limit}"),
                    "--",
                    &rel,
                ],
                crate::git_cli::LOCAL_TIMEOUT,
            )?;
            out.lines().filter_map(|l| Oid::from_str(l.trim()).ok()).collect()
        }
        None => {
            let mut walk = repo.revwalk()?;
            walk.set_sorting(Sort::TOPOLOGICAL | Sort::TIME)?;
            walk.push(start)?;
            if all {
                walk.push_glob("refs/heads")?;
                walk.push_glob("refs/remotes")?;
            }
            walk.skip(skip).take(limit).collect::<std::result::Result<_, _>>()?
        }
    };
    let mut out = Vec::new();
    for oid in oids {
        let c = repo.find_commit(oid)?;
        let author = c.author();
        let mut r = refs.remove(&c.id()).unwrap_or_default();
        if c.id() == head {
            r.insert(0, "HEAD".into());
        }
        out.push(CommitInfo {
            id: c.id().to_string(),
            short: c.id().to_string()[..7].to_string(),
            summary: c.summary().ok().flatten().unwrap_or_default().to_string(),
            message: c.message().ok().unwrap_or_default().trim_end().to_string(),
            author: author.name().ok().unwrap_or_default().to_string(),
            email: author.email().ok().unwrap_or_default().to_string(),
            time: c.time().seconds(),
            parents: c.parent_ids().map(|p| p.to_string()).collect(),
            refs: r,
            tags: tags.remove(&c.id()).unwrap_or_default(),
            unpushed: unpushed.contains(&c.id()),
        });
    }
    Ok(out)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitFile {
    pub path: String,
    pub rel_path: String,
    pub old_path: Option<String>,
    pub kind: ChangeKind,
}

/// Fichiers modifiés par un commit (par rapport à son premier parent).
pub async fn git_commit_files(core: &Core, root: &str, id: String) -> Result<Vec<CommitFile>> {
    let root = guard::check(core, root)?;
    blocking(move || commit_files(&root, &id)).await
}

pub fn commit_files(root: &Path, id: &str) -> Result<Vec<CommitFile>> {
    let repo = Repository::open(root)?;
    let workdir = repo.workdir().unwrap_or(root).to_path_buf();
    let commit = repo.find_commit(Oid::from_str(id)?)?;
    let parent_tree = commit.parent(0).ok().map(|p| p.tree()).transpose()?;
    let mut diff = repo.diff_tree_to_tree(parent_tree.as_ref(), Some(&commit.tree()?), None)?;
    diff.find_similar(Some(DiffFindOptions::new().renames(true)))?;
    let abs = |p: &Path| workdir.join(p).slash();
    let mut out: Vec<CommitFile> = diff
        .deltas()
        .filter_map(|d| {
            let new = d.new_file().path().or(d.old_file().path())?;
            let kind = match d.status() {
                Delta::Added | Delta::Copied => ChangeKind::Added,
                Delta::Deleted => ChangeKind::Deleted,
                Delta::Renamed => ChangeKind::Renamed,
                _ => ChangeKind::Modified,
            };
            Some(CommitFile {
                path: abs(new),
                rel_path: new.slash(),
                old_path: (kind == ChangeKind::Renamed)
                    .then(|| d.old_file().path().map(abs))
                    .flatten(),
                kind,
            })
        })
        .collect();
    out.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok(out)
}

/// Contenu d'un fichier à une révision (`<hash>`, `<hash>^`…). `None` s'il n'y existe pas.
pub async fn git_file_at(core: &Core, root: &str, rev: String, path: String) -> Result<Option<FileContent>> {
    let root = guard::check(core, root)?;
    blocking(move || file_at(&root, &rev, Path::new(&path))).await
}

pub fn file_at(root: &Path, rev: &str, path: &Path) -> Result<Option<FileContent>> {
    let repo = Repository::open(root)?;
    let workdir = repo.workdir().unwrap_or(root);
    let rel = path.strip_prefix(workdir).unwrap_or(path);
    let Ok(tree) = repo.revparse_single(rev).and_then(|o| o.peel_to_tree()) else {
        return Ok(None);
    };
    let Ok(entry) = tree.get_path(rel) else {
        return Ok(None);
    };
    let blob = entry.to_object(&repo)?.peel_to_blob()?;
    Ok(Some(decode_text(blob.content().to_vec())))
}

/// Un fichier avant et après un commit. `None` : il n'existait pas, ou n'existe plus.
#[derive(Debug)]
pub struct CommitFileDiff {
    pub old: Option<FileContent>,
    pub new: Option<FileContent>,
    /// Blocs modifiés, sans contexte ; aucun si le fichier n'est pas du texte.
    pub hunks: Vec<Hunk>,
}

/// Ce qu'un commit change dans un fichier, par rapport à son premier parent. `old_path` : ancien
/// chemin d'un fichier renommé.
pub async fn git_commit_file_diff(
    core: &Core,
    root: &str,
    id: String,
    path: String,
    old_path: Option<String>,
) -> Result<CommitFileDiff> {
    let root = guard::check(core, root)?;
    blocking(move || {
        let old_path = old_path.as_deref().unwrap_or(&path);
        commit_file_diff(&root, &id, Path::new(&path), Path::new(old_path))
    })
    .await
}

fn commit_file_diff(root: &Path, id: &str, path: &Path, old_path: &Path) -> Result<CommitFileDiff> {
    let old = file_at(root, &format!("{id}^"), old_path)?;
    let new = file_at(root, id, path)?;
    let text = |side: &Option<FileContent>| match side {
        None => Some(String::new()),
        Some(FileContent::Text { content }) => Some(content.clone()),
        Some(_) => None,
    };
    let hunks = match (text(&old), text(&new)) {
        (Some(old), Some(new)) => text_hunks(&old, &new)?,
        _ => Vec::new(),
    };
    Ok(CommitFileDiff { old, new, hunks })
}

/// Blocs modifiés entre deux textes, comme `git diff -U0`.
fn text_hunks(old: &str, new: &str) -> Result<Vec<Hunk>> {
    let mut options = DiffOptions::new();
    options.context_lines(0).force_text(true);
    let patch = Patch::from_buffers(old.as_bytes(), None, new.as_bytes(), None, Some(&mut options))?;
    (0..patch.num_hunks())
        .map(|index| {
            let (hunk, _) = patch.hunk(index)?;
            Ok(Hunk {
                old_start: hunk.old_start(),
                old_lines: hunk.old_lines(),
                new_start: hunk.new_start(),
                new_lines: hunk.new_lines(),
            })
        })
        .collect()
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StashInfo {
    pub index: usize,
    pub message: String,
    pub time: i64,
}

pub async fn git_stash_list(core: &Core, root: &str) -> Result<Vec<StashInfo>> {
    let root = guard::check(core, root)?;
    blocking(move || {
        let mut repo = Repository::open(&root)?;
        let mut found = Vec::new();
        repo.stash_foreach(|index, message, oid| {
            found.push((index, message.to_string(), *oid));
            true
        })?;
        Ok(found
            .into_iter()
            .map(|(index, message, oid)| StashInfo {
                index,
                message,
                time: repo.find_commit(oid).map(|c| c.time().seconds()).unwrap_or(0),
            })
            .collect())
    })
    .await
}

// ---------------------------------------------------------------------------
// Blame
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BlameCommit {
    pub short: String,
    pub author: String,
    pub time: i64,
    pub summary: String,
}

/// Auteur de chaque ligne du fichier tel qu'il est sur le disque ; une ligne pas encore
/// commitée a pour commit `0000000…`.
#[derive(Debug, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Blame {
    /// Commit de chaque ligne (index 0 = ligne 1).
    pub lines: Vec<String>,
    pub commits: HashMap<String, BlameCommit>,
}

pub async fn git_blame(core: &Core, root: &str, path: String) -> Result<Blame> {
    let root = guard::check(core, root)?;
    let path = guard::check(core, &path)?;
    blocking(move || blame(&root, &path)).await
}

pub fn blame(root: &Path, path: &Path) -> Result<Blame> {
    let repo = Repository::open(root)?;
    let workdir = repo.workdir().unwrap_or(root).to_path_buf();
    let rel = path.strip_prefix(&workdir).unwrap_or(path).slash();
    let out = crate::git_cli::git(
        &workdir,
        &["blame", "--porcelain", "--", &rel],
        crate::git_cli::LOCAL_TIMEOUT,
    )?;
    Ok(parse_blame(&out))
}

/// Sortie `git blame --porcelain` : un en-tête `<sha> <orig> <final> [<n>]` par ligne, les
/// détails du commit à sa première apparition, puis la ligne elle-même préfixée d'une tabulation.
fn parse_blame(out: &str) -> Blame {
    let mut blame = Blame::default();
    let mut current: Option<String> = None;
    for line in out.lines() {
        if let Some(_content) = line.strip_prefix('\t') {
            if let Some(id) = current.take() {
                blame.lines.push(id);
            }
            continue;
        }
        let mut parts = line.splitn(2, ' ');
        let (key, value) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        if key.len() == 40 && key.chars().all(|c| c.is_ascii_hexdigit()) {
            blame.commits.entry(key.to_string()).or_insert_with(|| BlameCommit {
                short: key[..7].to_string(),
                author: String::new(),
                time: 0,
                summary: String::new(),
            });
            current = Some(key.to_string());
            continue;
        }
        let Some(c) = current.as_ref().and_then(|id| blame.commits.get_mut(id)) else {
            continue;
        };
        match key {
            "author" => c.author = value.to_string(),
            "author-time" => c.time = value.parse().unwrap_or(0),
            "summary" => c.summary = value.to_string(),
            _ => {}
        }
    }
    blame
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hunks_of_two_texts() {
        let hunks = |old, new| -> Vec<_> {
            let found = text_hunks(old, new).unwrap();
            let sides = |h: &Hunk| (h.old_start, h.old_lines, h.new_start, h.new_lines);
            found.iter().map(sides).collect()
        };
        assert_eq!(hunks("a\nb\nc\n", "a\nB\nc\nd\n"), [(2, 1, 2, 1), (3, 0, 4, 1)]);
        // Fichier créé, puis supprimé.
        assert_eq!(hunks("", "a\nb\n"), [(0, 0, 1, 2)]);
        assert_eq!(hunks("a\nb\n", ""), [(1, 2, 0, 0)]);
        assert!(hunks("a\n", "a\n").is_empty());
    }

    #[test]
    fn status_of_fresh_repo() {
        let tmp = std::env::temp_dir().join(format!("ideuh-git-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        // Forme longue du dossier temporaire (sous Windows, il peut être en 8.3 : RUNNER~1), comme
        // la racine d'un projet ouvert dans IDEuh.
        let tmp = tmp.canonical().unwrap();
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

        crate::test_util::remove_dir(tmp);
    }

    #[test]
    fn ignores_paths_shared_or_locally() {
        let tmp = std::env::temp_dir().join(format!("ideuh-gitignore-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(tmp.join("storage/logs")).unwrap();
        Repository::init(&tmp).unwrap();
        std::fs::write(tmp.join("notes [old].txt"), "x").unwrap();
        let r = ignore_path(&tmp.join("storage/logs"), false).unwrap();
        assert_eq!(r.pattern, "/storage/logs/");
        assert!(!r.tracked);
        // Deux fois : une seule ligne.
        ignore_path(&tmp.join("storage/logs"), false).unwrap();
        assert_eq!(
            std::fs::read_to_string(tmp.join(".gitignore")).unwrap(),
            "/storage/logs/\n"
        );
        let r = ignore_path(&tmp.join("notes [old].txt"), true).unwrap();
        assert_eq!(r.pattern, "/notes \\[old].txt");
        assert!(
            std::fs::read_to_string(tmp.join(".git/info/exclude"))
                .unwrap()
                .contains("/notes \\[old].txt")
        );
        let repo = Repository::open(&tmp).unwrap();
        assert!(repo.is_path_ignored("notes [old].txt").unwrap());
        assert!(repo.is_path_ignored("storage/logs/a.log").unwrap());
        crate::test_util::remove_dir(tmp);
    }

    #[test]
    fn logs_all_branches() {
        let tmp = std::env::temp_dir().join(format!("ideuh-gitall-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        let git = |args: &[&str]| {
            let ok = std::process::Command::new("git")
                .current_dir(&tmp)
                .args([
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "git {args:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["commit", "-q", "--allow-empty", "-m", "base"]);
        git(&["checkout", "-q", "-b", "feature"]);
        git(&["commit", "-q", "--allow-empty", "-m", "sur feature"]);
        git(&["checkout", "-q", "main"]);
        git(&["commit", "-q", "--allow-empty", "-m", "sur main"]);
        let summaries = |rev: Option<&str>| -> Vec<String> {
            log_from(&tmp, 0, 50, None, rev)
                .unwrap()
                .into_iter()
                .map(|c| c.summary)
                .collect()
        };
        assert_eq!(summaries(None), ["sur main", "base"]);
        let all = summaries(Some(ALL_BRANCHES));
        assert_eq!(all.len(), 3);
        assert!(all.contains(&"sur feature".to_string()));
        assert_eq!(all.last().unwrap(), "base");
        crate::test_util::remove_dir(tmp);
    }

    #[test]
    fn parses_blame_porcelain() {
        let out = "\
aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa 1 1 2
author Ada
author-time 1700000000
summary Premier
filename a.txt
\tun
aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa 2 2
\tdeux
0000000000000000000000000000000000000000 3 3 1
author Not Committed Yet
author-time 1800000000
summary Version of a.txt from a.txt
filename a.txt
\ttrois
";
        let b = parse_blame(out);
        assert_eq!(b.lines.len(), 3);
        assert_eq!(b.lines[1], "a".repeat(40));
        let first = &b.commits[&"a".repeat(40)];
        assert_eq!(
            (first.author.as_str(), first.time, first.summary.as_str()),
            ("Ada", 1700000000, "Premier")
        );
        assert_eq!(b.commits[&"0".repeat(40)].short, "0000000");
    }

    #[test]
    fn commands_run_from_the_core_alone() {
        use crate::core::executor::block_on;

        let base = std::env::temp_dir().join(format!("ideuh-gitcore-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(base.join("projet")).unwrap();
        std::fs::create_dir_all(base.join("dehors")).unwrap();
        let base = base.canonical().unwrap();
        let root = base.join("projet");
        Repository::init(&root).unwrap();
        std::fs::write(root.join("a.txt"), "1").unwrap();
        let (core, _) = crate::core::testing::core_in(&base);
        crate::tabs::open_folder(&core, Some(&root)).unwrap();

        let st = block_on(git_status(&core, &root.slash())).unwrap();
        assert_eq!(st.changes.len(), 1);
        let repos = block_on(crate::repos::repo_list(&core, &root.slash())).unwrap();
        assert_eq!(repos.len(), 1);
        // Le garde-fou s'applique aussi : un dossier hors des onglets est refusé.
        assert!(block_on(git_status(&core, &base.join("dehors").slash())).is_err());
        crate::test_util::remove_dir(base);
    }
}
