//! Opérations Git qui modifient le dépôt, via la commande `git` du système : hooks
//! (pre-commit, commit-msg), signature, identifiants SSH et configuration de
//! l'utilisateur s'appliquent comme dans un terminal. La lecture passe par git2 (git.rs).
//!
//! Génération des messages de commit : `claude -p`, sans outils, sans MCP ni réglages
//! utilisateur, et sans transcript (n'apparaît pas dans les conversations).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use git2::{BranchType, Repository};
use serde::{Deserialize, Serialize};

use crate::core::Core;
use crate::error::{Error, Result, blocking};
use crate::git_model::messages::is_resumable;
use crate::guard;
use crate::platform::Slash;
use crate::process::{Cancel, Run, child_env};

pub(crate) const LOCAL_TIMEOUT: Duration = Duration::from_secs(120);
/// Réseau (push, pull, fetch) : assez long pour un gros dépôt, pas infini.
const NETWORK_TIMEOUT: Duration = Duration::from_secs(600);
const GENERATE_TIMEOUT: Duration = Duration::from_secs(180);
/// Au-delà, le diff envoyé à Claude est tronqué.
const MAX_DIFF: usize = 60_000;

/// Générations de message de commit en cours, avec le dépôt de chacune (bouton « Annuler ») : en
/// arrêter une ne touche pas à celle d'un autre projet.
static GENERATIONS: Mutex<Vec<(String, Arc<Cancel>)>> = Mutex::new(Vec::new());

/// Génération en cours ; l'abandonner la retire de [`GENERATIONS`].
struct Generation(Arc<Cancel>);

impl Generation {
    fn start(root: &str) -> Self {
        let cancel = Arc::new(Cancel::new());
        // Armée dès maintenant : une annulation reçue avant le premier travail n'est pas perdue.
        cancel.wait(|_| ());
        generations().push((root.to_string(), cancel.clone()));
        Self(cancel)
    }
}

impl Drop for Generation {
    fn drop(&mut self) {
        generations().retain(|(_, cancel)| !Arc::ptr_eq(cancel, &self.0));
    }
}

fn generations() -> MutexGuard<'static, Vec<(String, Arc<Cancel>)>> {
    GENERATIONS.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn git_cmd(root: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0")
        // Les chemins passés sont des noms de fichiers, pas des motifs.
        .env("GIT_LITERAL_PATHSPECS", "1")
        // Les lectures (status, diff…) ne réécrivent pas l'index au passage : le watcher le
        // verrait changer et relancerait un rafraîchissement, qui relancerait ces lectures.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE");
    child_env(&mut cmd);
    cmd
}

pub(crate) fn git(root: &Path, args: &[&str], timeout: Duration) -> Result<String> {
    let mut cmd = git_cmd(root);
    cmd.args(args);
    Ok(Run::new(&format!("git {}", args.first().unwrap_or(&"")), timeout)
        .exec(cmd)?
        .stdout)
}

/// `git add` ; en checkout partiel, `--sparse` accepte aussi les fichiers des dossiers exclus
/// (sans quoi la commande échoue), sans jamais indexer la suppression de ceux qui sont absents.
fn add_args(workdir: &Path, args: &[&'static str]) -> Vec<&'static str> {
    let mut out = vec!["add"];
    if crate::tasks::sparse::is_sparse(workdir) {
        out.push("--sparse");
    }
    out.extend(args);
    out
}

/// Indexe tout le travail d'un worktree.
pub(crate) fn add_all(workdir: &Path) -> Result<()> {
    git(workdir, &add_args(workdir, &["-A"]), LOCAL_TIMEOUT).map(|_| ())
}

/// Commande avec une liste de chemins passée sur l'entrée standard (pas de limite de longueur).
fn git_paths(root: &Path, args: &[&str], paths: &[String]) -> Result<String> {
    let mut cmd = git_cmd(root);
    cmd.args(args).args(["--pathspec-from-file=-", "--pathspec-file-nul"]);
    let mut input = Vec::new();
    for p in paths {
        input.extend_from_slice(p.as_bytes());
        input.push(0);
    }
    Ok(Run::new(&format!("git {}", args[0]), LOCAL_TIMEOUT)
        .stdin(&input)
        .exec(cmd)?
        .stdout)
}

pub(crate) fn workdir(root: &Path) -> Result<PathBuf> {
    let repo = Repository::open(root)?;
    Ok(repo.workdir().unwrap_or(root).to_path_buf())
}

/// Chemins absolus du frontend → chemins relatifs au dépôt (refus de tout chemin extérieur).
fn relative(workdir: &Path, paths: &[String]) -> Result<Vec<String>> {
    paths
        .iter()
        .map(|p| {
            Path::new(p)
                .strip_prefix(workdir)
                .map(|r| r.slash())
                .map_err(|_| Error::msg(format!("{p} : hors du dépôt")))
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Blocs (hunks) d'un fichier modifié
// ---------------------------------------------------------------------------

/// Un bloc de `git diff -U0` : lignes `old_start..+old_lines` de HEAD remplacées par
/// `new_start..+new_lines` du dossier de travail (`old_lines = 0` : insertion après
/// `old_start`).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Hunk {
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
}

/// `@@ -a[,b] +c[,d] @@` → bloc.
fn parse_hunk_header(line: &str) -> Option<Hunk> {
    let inner = line.strip_prefix("@@ -")?.split(" @@").next()?;
    let (old, new) = inner.split_once(" +")?;
    let range = |r: &str| -> Option<(u32, u32)> {
        match r.split_once(',') {
            Some((a, b)) => Some((a.parse().ok()?, b.parse().ok()?)),
            None => Some((r.parse().ok()?, 1)),
        }
    };
    let ((old_start, old_lines), (new_start, new_lines)) = (range(old)?, range(new)?);
    Some(Hunk {
        old_start,
        old_lines,
        new_start,
        new_lines,
    })
}

/// Blocs modifiés d'un fichier suivi par rapport à HEAD.
fn file_hunks(workdir: &Path, rel: &str) -> Result<Vec<Hunk>> {
    let out = git(
        workdir,
        &["diff", "--no-color", "--no-ext-diff", "-U0", "HEAD", "--", rel],
        LOCAL_TIMEOUT,
    )?;
    Ok(out.lines().filter_map(parse_hunk_header).collect())
}

/// Version de HEAD où seuls les blocs retenus par `keep` sont appliqués (fins de ligne et
/// dernière ligne conservées telles quelles).
fn compose(old: &str, new: &str, hunks: &[Hunk], keep: impl Fn(&Hunk) -> bool) -> String {
    let old_lines: Vec<&str> = old.split_inclusive('\n').collect();
    let new_lines: Vec<&str> = new.split_inclusive('\n').collect();
    let mut out = String::with_capacity(new.len());
    // Prochaine ligne de HEAD à recopier (index 0).
    let mut next = 0usize;
    for h in hunks {
        // Fin (exclue) des lignes de HEAD conservées avant le bloc.
        let before = if h.old_lines == 0 {
            h.old_start as usize
        } else {
            h.old_start.saturating_sub(1) as usize
        };
        for l in old_lines.iter().take(before).skip(next) {
            out.push_str(l);
        }
        if keep(h) {
            let start = h.new_start.saturating_sub(1) as usize;
            for l in new_lines.iter().skip(start).take(h.new_lines as usize) {
                out.push_str(l);
            }
        } else {
            for l in old_lines.iter().skip(before).take(h.old_lines as usize) {
                out.push_str(l);
            }
        }
        next = before + h.old_lines as usize;
    }
    for l in old_lines.iter().skip(next) {
        out.push_str(l);
    }
    out
}

/// Contenu de HEAD d'un fichier (vide s'il est nouveau).
fn head_content(workdir: &Path, rel: &str) -> String {
    git(workdir, &["show", &format!("HEAD:{rel}")], LOCAL_TIMEOUT).unwrap_or_default()
}

pub async fn git_hunks(core: &Core, root: &str, path: String) -> Result<Vec<Hunk>> {
    let root = guard::check(core, root)?;
    blocking(move || {
        let workdir = workdir(&root)?;
        let rel = relative(&workdir, std::slice::from_ref(&path))?.remove(0);
        file_hunks(&workdir, &rel)
    })
    .await
}

/// Annule un bloc dans le dossier de travail (les autres modifications restent).
pub async fn git_revert_hunk(core: &Core, root: &str, path: String, hunk: Hunk) -> Result<()> {
    let root = guard::check(core, root)?;
    blocking(move || {
        let workdir = workdir(&root)?;
        let rel = relative(&workdir, std::slice::from_ref(&path))?.remove(0);
        let hunks = file_hunks(&workdir, &rel)?;
        if !hunks.contains(&hunk) {
            return Err(Error::msg("le fichier a changé : bloc introuvable, rouvrez le diff"));
        }
        let new = std::fs::read_to_string(workdir.join(&rel))?;
        let content = compose(&head_content(&workdir, &rel), &new, &hunks, |h| *h != hunk);
        crate::fs::write_text_atomic(&workdir.join(&rel), &content)
    })
    .await
}

// ---------------------------------------------------------------------------
// Commit
// ---------------------------------------------------------------------------

/// Refuse un commit pendant une fusion, un rebase, un cherry-pick ou un revert (seul
/// [`crate::git_rebase::git_continue`] les conclut), ou si un des fichiers est en conflit : `git add`
/// le marquerait résolu avec ses marqueurs. À appeler avant de toucher à l'index. Même règle que
/// [`crate::git_model::draft::Draft::can_commit`].
fn check_can_commit(workdir: &Path, paths: &[String]) -> Result<()> {
    let repo = Repository::open(workdir)?;
    if let Some(operation) = crate::git::pending_operation(&repo).filter(|op| is_resumable(op)) {
        return Err(Error::msg(format!(
            "commit impossible : opération en cours ({operation}), à continuer ou à abandonner"
        )));
    }
    for conflict in repo.index()?.conflicts()? {
        let conflict = conflict?;
        let sides = [conflict.ancestor, conflict.our, conflict.their];
        for side in sides.into_iter().flatten() {
            let path = String::from_utf8_lossy(&side.path);
            if paths.iter().any(|p| *p == path) {
                return Err(Error::msg(format!("commit impossible : {path} est en conflit")));
            }
        }
    }
    Ok(())
}

/// Fichier commité en partie : les blocs écartés restent dans le dossier de travail.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PartialFile {
    pub path: String,
    pub excluded: Vec<Hunk>,
}

/// Commit des fichiers cochés, et d'eux seuls (`git commit --only`) : ce qui est déjà
/// indexé pour d'autres fichiers n'est pas emporté. Sans fichier, `amend` ne change
/// que le message. `partial` : fichiers dont seuls certains blocs partent.
pub async fn git_commit(
    core: &Core,
    root: &str,
    message: String,
    paths: Vec<String>,
    amend: bool,
    partial: Option<Vec<PartialFile>>,
) -> Result<String> {
    let root = guard::check(core, root)?;
    let partial = partial.unwrap_or_default();
    blocking(move || {
        if partial.is_empty() {
            commit(&root, &message, &paths, amend)
        } else {
            commit_partial(&root, &message, &paths, &partial, amend)
        }
    })
    .await
}

/// Commit à travers un index temporaire (HEAD + fichiers entiers + blocs retenus), pour ne
/// pas toucher à l'index de l'utilisateur ni au dossier de travail ; l'index réel est
/// ensuite réaligné sur le nouveau HEAD pour les fichiers commités.
pub fn commit_partial(
    root: &Path,
    message: &str,
    paths: &[String],
    partial: &[PartialFile],
    amend: bool,
) -> Result<String> {
    if message.trim().is_empty() {
        return Err(Error::msg("message de commit vide"));
    }
    let workdir = workdir(root)?;
    let rel = relative(&workdir, paths)?;
    let mut all = rel.clone();
    for f in partial {
        all.extend(relative(&workdir, std::slice::from_ref(&f.path))?);
    }
    check_can_commit(&workdir, &all)?;
    let index = std::env::temp_dir().join(format!("ideuh-index-{}", uuid::Uuid::new_v4()));
    let index_env = index.slash();
    let run = |args: &[&str], stdin: Option<&[u8]>| -> Result<String> {
        let mut cmd = git_cmd(&workdir);
        cmd.args(args).env("GIT_INDEX_FILE", &index_env);
        let what = format!("git {}", args[0]);
        let mut r = Run::new(&what, LOCAL_TIMEOUT);
        if let Some(input) = stdin {
            r = r.stdin(input);
        }
        Ok(r.exec(cmd)?.stdout)
    };
    let result = (|| -> Result<()> {
        if Repository::open(&workdir)?.head().is_ok() {
            run(&["read-tree", "HEAD"], None)?;
        }
        if !rel.is_empty() {
            let mut list = Vec::new();
            for p in &rel {
                list.extend_from_slice(p.as_bytes());
                list.push(0);
            }
            run(
                &add_args(&workdir, &["-A", "--pathspec-from-file=-", "--pathspec-file-nul"]),
                Some(&list),
            )?;
        }
        for f in partial {
            let path = relative(&workdir, std::slice::from_ref(&f.path))?.remove(0);
            let hunks = file_hunks(&workdir, &path)?;
            if f.excluded.iter().any(|h| !hunks.contains(h)) {
                return Err(Error::msg(format!(
                    "{path} a changé depuis le choix des blocs : revoyez-les dans son diff"
                )));
            }
            let new = std::fs::read_to_string(workdir.join(&path))?;
            let content = compose(&head_content(&workdir, &path), &new, &hunks, |h| {
                !f.excluded.contains(h)
            });
            let sha = run(
                &["hash-object", "-w", "--stdin", "--path", &path],
                Some(content.as_bytes()),
            )?;
            #[cfg(unix)]
            let exec = std::fs::metadata(workdir.join(&path))
                .is_ok_and(|m| std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o111 != 0);
            // Pas de bit d'exécution sous Windows : le mode déjà connu de l'index (celui de HEAD).
            #[cfg(windows)]
            let exec = Repository::open(&workdir)?
                .index()?
                .get_path(Path::new(&path), 0)
                .is_some_and(|e| e.mode == 0o100755);
            let mode = if exec { "100755" } else { "100644" };
            run(
                &[
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    &format!("{mode},{},{path}", sha.trim()),
                ],
                None,
            )?;
        }
        let msg_file = std::env::temp_dir().join(format!("ideuh-commit-{}.txt", uuid::Uuid::new_v4()));
        std::fs::write(&msg_file, message.trim())?;
        let msg_arg = msg_file.slash();
        let mut args = vec!["commit", "--cleanup=strip", "-F", &msg_arg];
        if amend {
            args.push("--amend");
        }
        let committed = run(&args, None);
        let _ = std::fs::remove_file(&msg_file);
        committed.map(|_| ())
    })();
    let _ = std::fs::remove_file(&index);
    result?;
    // Index réel : les fichiers commités reprennent la version du nouveau HEAD (le reste
    // de leurs modifications redevient non indexé).
    git_paths(&workdir, &["reset", "-q"], &all)?;
    git(&workdir, &["log", "-1", "--format=%h %s"], LOCAL_TIMEOUT).map(|s| s.trim().to_string())
}

pub fn commit(root: &Path, message: &str, paths: &[String], amend: bool) -> Result<String> {
    if message.trim().is_empty() {
        return Err(Error::msg("message de commit vide"));
    }
    if paths.is_empty() && !amend {
        return Err(Error::msg("aucun fichier coché"));
    }
    let workdir = workdir(root)?;
    let rel = relative(&workdir, paths)?;
    check_can_commit(&workdir, &rel)?;
    // Nouveaux fichiers et suppressions doivent être connus de l'index pour `--only`.
    if !rel.is_empty() {
        git_paths(&workdir, &add_args(&workdir, &["-A"]), &rel)?;
    }
    let msg_file = std::env::temp_dir().join(format!("ideuh-commit-{}.txt", uuid::Uuid::new_v4()));
    std::fs::write(&msg_file, message.trim())?;
    let msg_arg = msg_file.slash();
    let mut args = vec!["commit", "--cleanup=strip", "-F", &msg_arg];
    if amend {
        args.push("--amend");
    }
    let result = if rel.is_empty() {
        args.push("--only");
        git(&workdir, &args, LOCAL_TIMEOUT)
    } else {
        args.push("--only");
        git_paths(&workdir, &args, &rel)
    };
    let _ = std::fs::remove_file(&msg_file);
    result?;
    git(&workdir, &["log", "-1", "--format=%h %s"], LOCAL_TIMEOUT).map(|s| s.trim().to_string())
}

/// Message du dernier commit (pour « Amend »).
pub async fn git_last_message(core: &Core, root: &str) -> Result<String> {
    let root = guard::check(core, root)?;
    blocking(move || {
        let repo = Repository::open(&root)?;
        let commit = repo.head()?.peel_to_commit()?;
        Ok(commit.message().ok().unwrap_or_default().trim_end().to_string())
    })
    .await
}

/// Annule les modifications de fichiers : retour à HEAD pour les fichiers suivis,
/// corbeille pour les nouveaux fichiers (rien n'est perdu définitivement).
pub async fn git_rollback(core: &Core, root: &str, paths: Vec<String>) -> Result<()> {
    let root = guard::check(core, root)?;
    blocking(move || rollback(&root, &paths)).await
}

pub fn rollback(root: &Path, paths: &[String]) -> Result<()> {
    let workdir = workdir(root)?;
    let rel = relative(&workdir, paths)?;
    let repo = Repository::open(&workdir)?;
    let head_tree = repo.head().ok().and_then(|h| h.peel_to_tree().ok());
    let (mut in_head, mut new_files) = (Vec::new(), Vec::new());
    for r in rel {
        if head_tree.as_ref().is_some_and(|t| t.get_path(Path::new(&r)).is_ok()) {
            in_head.push(r);
        } else {
            new_files.push(r);
        }
    }
    if !in_head.is_empty() {
        git_paths(
            &workdir,
            &["restore", "--source=HEAD", "--staged", "--worktree"],
            &in_head,
        )?;
    }
    if !new_files.is_empty() {
        // Retirés de l'index s'ils y étaient (fichier ajouté ou renommé), puis à la corbeille.
        let _ = git_paths(&workdir, &["rm", "--cached", "-q", "--ignore-unmatch"], &new_files);
        for r in &new_files {
            let p = workdir.join(r);
            if p.exists() {
                trash::delete(&p).map_err(|e| Error::msg(format!("{r} : corbeille : {e}")))?;
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Dépôt distant
// ---------------------------------------------------------------------------

/// Push de la branche courante ; sans branche suivie, publication sur le dépôt distant
/// par défaut (`-u`).
pub async fn git_push(core: &Core, root: &str, force: bool) -> Result<String> {
    let root = guard::check(core, root)?;
    blocking(move || push(&root, force)).await
}

pub fn push(root: &Path, force: bool) -> Result<String> {
    let workdir = workdir(root)?;
    let repo = Repository::open(&workdir)?;
    let head = repo.head()?;
    if !head.is_branch() {
        return Err(Error::msg("HEAD détachée : basculez sur une branche pour publier"));
    }
    let branch = head.shorthand()?.to_string();
    let has_upstream = repo.find_branch(&branch, BranchType::Local)?.upstream().is_ok();
    let mut args = vec!["push"];
    if force {
        args.push("--force-with-lease");
    }
    let remote;
    if !has_upstream {
        remote = default_remote(&repo, &branch)?;
        args.extend(["-u", &remote, &branch]);
    }
    let mut cmd = git_cmd(&workdir);
    cmd.args(&args);
    let out = Run::new("git push", NETWORK_TIMEOUT).exec(cmd)?;
    Ok(format!("{}{}", out.stdout, out.stderr).trim().to_string())
}

fn default_remote(repo: &Repository, branch: &str) -> Result<String> {
    let config = repo.config()?;
    for key in [format!("branch.{branch}.pushRemote"), "remote.pushDefault".into()] {
        if let Ok(r) = config.get_string(&key) {
            return Ok(r);
        }
    }
    let remotes = repo.remotes()?;
    let names: Vec<&str> = remotes.iter().flatten().flatten().collect();
    match names.as_slice() {
        [] => Err(Error::msg(
            "aucun dépôt distant configuré (git remote add origin <url>)",
        )),
        [only] => Ok(only.to_string()),
        _ if names.contains(&"origin") => Ok("origin".into()),
        _ => Err(Error::msg(format!(
            "plusieurs dépôts distants ({}) : précisez remote.pushDefault",
            names.join(", ")
        ))),
    }
}

/// Pull selon la configuration de l'utilisateur (`pull.rebase`, `pull.ff`).
pub async fn git_pull(core: &Core, root: &str) -> Result<String> {
    let root = guard::check(core, root)?;
    blocking(move || {
        let workdir = workdir(&root)?;
        let mut c = git_cmd(&workdir);
        c.arg("pull");
        let out = Run::new("git pull", NETWORK_TIMEOUT).exec(c)?;
        Ok(format!("{}{}", out.stdout, out.stderr).trim().to_string())
    })
    .await
}

pub async fn git_fetch(core: &Core, root: &str) -> Result<()> {
    let root = guard::check(core, root)?;
    blocking(move || git(&workdir(&root)?, &["fetch", "--all", "--prune"], NETWORK_TIMEOUT).map(|_| ())).await
}

/// Récupération en arrière-plan : sans aucune demande (mot de passe, phrase de passe SSH,
/// hôte inconnu), délai court. Renvoie false si le dépôt n'a pas de dépôt distant.
pub async fn git_fetch_background(core: &Core, root: &str) -> Result<bool> {
    let root = guard::check(core, root)?;
    blocking(move || {
        let workdir = workdir(&root)?;
        if git(&workdir, &["remote"], LOCAL_TIMEOUT)?.trim().is_empty() {
            return Ok(false);
        }
        let mut cmd = git_cmd(&workdir);
        cmd.args(["fetch", "--all", "--prune", "--quiet"]);
        if std::env::var_os("GIT_SSH_COMMAND").is_none() {
            cmd.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes -o ConnectTimeout=15");
        }
        Run::new("git fetch", Duration::from_secs(120)).exec(cmd)?;
        Ok(true)
    })
    .await
}

// ---------------------------------------------------------------------------
// Branches
// ---------------------------------------------------------------------------

/// Bascule sur une branche. Branche distante (`origin/feat`) : la branche locale du même
/// nom si elle existe, sinon une nouvelle branche qui la suit.
pub async fn git_checkout(core: &Core, root: &str, name: String, remote: bool) -> Result<()> {
    let root = guard::check(core, root)?;
    blocking(move || {
        let workdir = workdir(&root)?;
        if remote {
            let repo = Repository::open(&workdir)?;
            let local = name.split_once('/').map(|(_, b)| b).unwrap_or(&name);
            if repo.find_branch(local, BranchType::Local).is_ok() {
                return git(&workdir, &["switch", local], LOCAL_TIMEOUT).map(|_| ());
            }
            return git(&workdir, &["switch", "--track", &name], LOCAL_TIMEOUT).map(|_| ());
        }
        git(&workdir, &["switch", &name], LOCAL_TIMEOUT).map(|_| ())
    })
    .await
}

pub async fn git_branch_create(
    core: &Core,
    root: &str,
    name: String,
    start: Option<String>,
    checkout: bool,
) -> Result<()> {
    let root = guard::check(core, root)?;
    blocking(move || {
        let workdir = workdir(&root)?;
        let name = name.trim().to_string();
        git(&workdir, &["check-ref-format", "--branch", &name], LOCAL_TIMEOUT)
            .map_err(|_| Error::msg(format!("« {name} » n'est pas un nom de branche valide")))?;
        let mut args = if checkout {
            vec!["switch", "-c", &name]
        } else {
            vec!["branch", &name]
        };
        // `--no-track` : une branche créée depuis origin/x ne suit pas origin/x par défaut.
        if let Some(s) = start.as_deref() {
            args.extend(["--no-track", s]);
        }
        git(&workdir, &args, LOCAL_TIMEOUT).map(|_| ())
    })
    .await
}

pub async fn git_branch_rename(core: &Core, root: &str, old: String, new: String) -> Result<()> {
    let root = guard::check(core, root)?;
    blocking(move || rename_branch(&workdir(&root)?, &old, new.trim())).await
}

/// `--` : un nom qui commence par un tiret est refusé par Git comme nom, jamais lu comme une option.
fn rename_branch(dir: &Path, old: &str, new: &str) -> Result<()> {
    git(dir, &["branch", "-m", "--", old, new], LOCAL_TIMEOUT).map(|_| ())
}

/// Supprime une branche locale ; sans `force`, Git refuse si elle n'est pas fusionnée.
pub async fn git_branch_delete(core: &Core, root: &str, name: String, force: bool) -> Result<()> {
    let root = guard::check(core, root)?;
    blocking(move || {
        git(
            &workdir(&root)?,
            &["branch", if force { "-D" } else { "-d" }, "--", &name],
            LOCAL_TIMEOUT,
        )
        .map(|_| ())
    })
    .await
}

/// Vrai si `git branch -d` refuse la branche `name` parce que des commits manquent ailleurs, seul cas
/// qui justifie de proposer de la supprimer quand même. Comme Git : sa pointe n'est pas atteinte
/// depuis la branche distante qu'elle suit, ou depuis HEAD si elle n'en suit pas.
pub async fn git_branch_unmerged(core: &Core, root: &str, name: String) -> Result<bool> {
    let root = guard::check(core, root)?;
    blocking(move || unmerged(&workdir(&root)?, &name)).await
}

fn unmerged(dir: &Path, name: &str) -> Result<bool> {
    let repo = Repository::open(dir)?;
    let branch = repo.find_branch(name, BranchType::Local)?;
    let tip = branch.get().peel_to_commit()?.id();
    let reference = match branch.upstream() {
        Ok(upstream) => upstream.get().peel_to_commit()?.id(),
        Err(_) => repo.head()?.peel_to_commit()?.id(),
    };
    Ok(tip != reference && !repo.graph_descendant_of(reference, tip)?)
}

/// Fusionne une branche dans la branche courante. En cas de conflit, la fusion reste en
/// cours (fichiers en conflit dans Changes) : à terminer par un commit ou à abandonner.
pub async fn git_merge(core: &Core, root: &str, name: String) -> Result<String> {
    let root = guard::check(core, root)?;
    blocking(move || git(&workdir(&root)?, &["merge", "--no-edit", &name], LOCAL_TIMEOUT).map(|s| s.trim().to_string()))
        .await
}

/// Crée un commit qui annule un commit (`git revert`).
pub async fn git_revert(core: &Core, root: &str, id: String) -> Result<String> {
    let root = guard::check(core, root)?;
    check_commit_id(&id)?;
    blocking(move || {
        let workdir = workdir(&root)?;
        git(&workdir, &["revert", "--no-edit", &id], LOCAL_TIMEOUT)?;
        git(&workdir, &["log", "-1", "--format=%h %s"], LOCAL_TIMEOUT).map(|s| s.trim().to_string())
    })
    .await
}

fn check_commit_id(id: &str) -> Result<()> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(Error::msg("identifiant de commit invalide"));
    }
    Ok(())
}

/// Applique un commit sur la branche courante (`git cherry-pick`). Conflits : opération en
/// cours (fichiers en conflit dans Changes), à terminer par un commit ou à abandonner.
pub async fn git_cherry_pick(core: &Core, root: &str, id: String) -> Result<String> {
    let root = guard::check(core, root)?;
    check_commit_id(&id)?;
    blocking(move || {
        let workdir = workdir(&root)?;
        git(&workdir, &["cherry-pick", &id], LOCAL_TIMEOUT)?;
        git(&workdir, &["log", "-1", "--format=%h %s"], LOCAL_TIMEOUT).map(|s| s.trim().to_string())
    })
    .await
}

/// Nom de tag acceptable pour Git (refuse aussi ce qui ressemblerait à une option).
fn check_tag_name(workdir: &Path, name: &str) -> Result<()> {
    if name.starts_with('-')
        || git(
            workdir,
            &["check-ref-format", &format!("refs/tags/{name}")],
            LOCAL_TIMEOUT,
        )
        .is_err()
    {
        return Err(Error::msg(format!("nom de tag invalide : « {name} »")));
    }
    Ok(())
}

/// Crée un tag annoté sur un commit (signé si la configuration Git le demande).
pub async fn git_tag_create(core: &Core, root: &str, name: String, id: String, message: String) -> Result<()> {
    let root = guard::check(core, root)?;
    check_commit_id(&id)?;
    blocking(move || {
        let workdir = workdir(&root)?;
        let name = name.trim();
        check_tag_name(&workdir, name)?;
        // Toujours annoté (message par défaut : le nom) : avec `tag.gpgSign`, Git refuse
        // un tag léger sans message.
        let message = if message.trim().is_empty() {
            name
        } else {
            message.trim()
        };
        git(&workdir, &["tag", "-a", name, "-m", message, &id], LOCAL_TIMEOUT).map(|_| ())
    })
    .await
}

pub async fn git_tag_delete(core: &Core, root: &str, name: String) -> Result<()> {
    let root = guard::check(core, root)?;
    blocking(move || {
        let workdir = workdir(&root)?;
        check_tag_name(&workdir, &name)?;
        git(&workdir, &["tag", "-d", &name], LOCAL_TIMEOUT).map(|_| ())
    })
    .await
}

/// Publie un tag sur le dépôt distant de la branche (ou `origin`).
pub async fn git_tag_push(core: &Core, root: &str, name: String) -> Result<()> {
    let root = guard::check(core, root)?;
    blocking(move || {
        let workdir = workdir(&root)?;
        check_tag_name(&workdir, &name)?;
        // Dépôt distant de la branche suivie (`origin/main` → `origin`), sinon `origin`.
        let remote = git(&workdir, &["rev-parse", "--abbrev-ref", "@{upstream}"], LOCAL_TIMEOUT)
            .ok()
            .and_then(|u| u.trim().split_once('/').map(|(r, _)| r.to_string()))
            .unwrap_or_else(|| "origin".into());
        git(
            &workdir,
            &["push", &remote, &format!("refs/tags/{name}")],
            NETWORK_TIMEOUT,
        )
        .map(|_| ())
    })
    .await
}

// ---------------------------------------------------------------------------
// Conflits
// ---------------------------------------------------------------------------

/// Les trois versions d'un fichier en conflit (index Git : 1 = ancêtre commun, 2 = la nôtre,
/// 3 = la leur) ; absente si le fichier n'existe pas de ce côté.
#[derive(Debug, Serialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ConflictSides {
    pub base: Option<String>,
    pub ours: Option<String>,
    pub theirs: Option<String>,
}

pub fn conflict_sides(workdir: &Path, rel: &str) -> ConflictSides {
    let stage = |n: u8| git(workdir, &["show", &format!(":{n}:{rel}")], LOCAL_TIMEOUT).ok();
    ConflictSides {
        base: stage(1),
        ours: stage(2),
        theirs: stage(3),
    }
}

pub async fn git_conflict_sides(core: &Core, root: &str, path: String) -> Result<ConflictSides> {
    let root = guard::check(core, root)?;
    blocking(move || {
        let workdir = workdir(&root)?;
        let rel = relative(&workdir, std::slice::from_ref(&path))?.remove(0);
        Ok(conflict_sides(&workdir, &rel))
    })
    .await
}

/// Résout un conflit en prenant tout un côté (`ours` ou `theirs`), puis le marque résolu. Un côté qui
/// a supprimé le fichier le retire du disque, avec ses retouches : refusé sans `allow_delete`, à ne
/// donner qu'après une confirmation qui l'annonce. Un fichier qui n'est plus en conflit est refusé.
pub async fn git_take_side(core: &Core, root: &str, path: String, side: String, allow_delete: bool) -> Result<()> {
    let root = guard::check(core, root)?;
    let (flag, stage) = match side.as_str() {
        "ours" => ("--ours", "2"),
        "theirs" => ("--theirs", "3"),
        other => return Err(Error::msg(format!("côté inconnu : {other}"))),
    };
    blocking(move || {
        let workdir = workdir(&root)?;
        let rel = relative(&workdir, std::slice::from_ref(&path))?;
        take_side(&workdir, &rel, flag, stage, allow_delete)
    })
    .await
}

fn take_side(workdir: &Path, rel: &[String], flag: &str, stage: &str, allow_delete: bool) -> Result<()> {
    // `<mode> <sha> <étape>\t<chemin>` pour chaque version présente ; aucune : plus en conflit.
    let versions = git(workdir, &["ls-files", "--unmerged", "--", &rel[0]], LOCAL_TIMEOUT)?;
    if versions.is_empty() {
        return Err(Error::msg(format!("{} n'est plus en conflit", rel[0])));
    }
    let mut stages = versions
        .lines()
        .filter_map(|line| line.split('\t').next()?.split(' ').nth(2));
    if !stages.any(|found| found == stage) {
        if !allow_delete {
            return Err(Error::msg(format!(
                "ce côté a supprimé {} : le prendre retire le fichier du disque, à confirmer d'abord",
                rel[0]
            )));
        }
        return git(workdir, &["rm", "--quiet", "--force", "--", &rel[0]], LOCAL_TIMEOUT).map(|_| ());
    }
    git_paths(workdir, &["checkout", flag], rel)?;
    git_paths(workdir, &add_args(workdir, &[]), rel).map(|_| ())
}

/// Marque un fichier comme résolu (`git add`) : refusé s'il reste des marqueurs de conflit.
pub async fn git_mark_resolved(core: &Core, root: &str, path: String) -> Result<()> {
    let root = guard::check(core, root)?;
    blocking(move || {
        let workdir = workdir(&root)?;
        let rel = relative(&workdir, std::slice::from_ref(&path))?;
        let text = std::fs::read_to_string(workdir.join(&rel[0])).unwrap_or_default();
        if text
            .lines()
            .any(|l| l.starts_with("<<<<<<<") || l.starts_with(">>>>>>>"))
        {
            return Err(Error::msg("il reste des marqueurs de conflit dans le fichier"));
        }
        git_paths(&workdir, &add_args(&workdir, &[]), &rel).map(|_| ())
    })
    .await
}

/// Abandonne la fusion, le rebase, le cherry-pick ou le revert en cours.
pub async fn git_abort(core: &Core, root: &str, operation: String) -> Result<()> {
    let root = guard::check(core, root)?;
    let op = match operation.as_str() {
        "merge" | "rebase" | "cherry-pick" | "revert" => operation,
        other => return Err(Error::msg(format!("opération inconnue : {other}"))),
    };
    blocking(move || git(&workdir(&root)?, &[&op, "--abort"], LOCAL_TIMEOUT).map(|_| ())).await
}

// ---------------------------------------------------------------------------
// Stash
// ---------------------------------------------------------------------------

pub async fn git_stash_push(core: &Core, root: &str, message: String, include_untracked: bool) -> Result<()> {
    let root = guard::check(core, root)?;
    blocking(move || stash_push(&workdir(&root)?, &message, include_untracked)).await
}

fn stash_push(workdir: &Path, message: &str, include_untracked: bool) -> Result<()> {
    let mut cmd = git_cmd(workdir);
    // Aucun chemin n'est passé, mais avec `--include-untracked` Git retire les nouveaux fichiers
    // mis de côté par un `git clean` interne sur le motif `:/`, qui hérite de la variable. Pris à la
    // lettre, ce motif ne désigne rien : les fichiers restent en place et le `pop` échoue
    // (constaté avec Git 2.43, couvert par `branches_and_stash`).
    cmd.env_remove("GIT_LITERAL_PATHSPECS").args(["stash", "push"]);
    if include_untracked {
        cmd.arg("--include-untracked");
    }
    let message = message.trim();
    if !message.is_empty() {
        cmd.args(["-m", message]);
    }
    Run::new("git stash", LOCAL_TIMEOUT).exec(cmd).map(|_| ())
}

/// `apply` (garde le stash), `pop` (l'applique puis le retire) ou `drop`.
pub async fn git_stash_action(core: &Core, root: &str, index: usize, action: String) -> Result<()> {
    let root = guard::check(core, root)?;
    let action = match action.as_str() {
        "apply" | "pop" | "drop" => action,
        other => return Err(Error::msg(format!("action inconnue : {other}"))),
    };
    blocking(move || {
        git(
            &workdir(&root)?,
            &["stash", &action, &format!("stash@{{{index}}}")],
            LOCAL_TIMEOUT,
        )
        .map(|_| ())
    })
    .await
}

// ---------------------------------------------------------------------------
// Génération du message de commit
// ---------------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Generated {
    pub message: String,
    /// Le diff envoyé a été tronqué.
    pub truncated: bool,
}

pub async fn git_generate_message(core: &Core, root: &str, paths: Vec<String>, amend: bool) -> Result<Generated> {
    let key = root.to_string();
    let root = guard::check(core, root)?;
    let settings = core.settings.get();
    let generation = Generation::start(&key);
    blocking(move || {
        let cancel = &*generation.0;
        // Une annulation reçue pendant la lecture du diff est gardée : l'assistant n'est pas lancé.
        let _batch = cancel.batch();
        let workdir = workdir(&root)?;
        let rel = relative(&workdir, &paths)?;
        let (diff, truncated) = diff_for(&workdir, &rel, amend)?;
        if diff.trim().is_empty() {
            return Err(Error::msg(
                "rien à décrire : aucune modification dans les fichiers cochés",
            ));
        }
        let recent = git(&workdir, &["log", "-n", "12", "--format=%s"], LOCAL_TIMEOUT).unwrap_or_default();
        let mut prompt = settings.git.commit_prompt.trim().to_string();
        if !recent.trim().is_empty() {
            prompt += &format!("\n\n## Commits récents du dépôt (style à suivre)\n{}", recent.trim());
        }
        if amend {
            let last = git(&workdir, &["log", "-1", "--format=%B"], LOCAL_TIMEOUT).unwrap_or_default();
            prompt += &format!(
                "\n\n## Message actuel du commit, à réviser (le diff couvre ce commit et les ajouts)\n{}",
                last.trim()
            );
        }
        prompt += &format!("\n\n## Modifications\n```diff\n{diff}\n```");
        if truncated {
            prompt += "\n(diff tronqué : seul le début est montré, le résumé --stat couvre tout)";
        }

        if cancel.requested() {
            return Err(Error::Cancelled);
        }
        let out = crate::claude_cli::Oneshot {
            what: "message de commit",
            engine: settings.assistants.commit,
            effort: "",
            model: settings.git.commit_model.trim(),
            tools: crate::claude_cli::Tools::None,
            schema: None,
            timeout: GENERATE_TIMEOUT,
            cancel: Some(cancel),
            record: None,
        }
        .run(&settings, &workdir, &prompt)?;
        let message = clean_message(&out);
        Ok(Generated { message, truncated })
    })
    .await
}

/// Retire un éventuel bloc de code autour du message.
fn clean_message(text: &str) -> String {
    let t = text.trim();
    let t = t
        .strip_prefix("```")
        .map(|rest| rest.split_once('\n').map(|(_, body)| body).unwrap_or(rest))
        .and_then(|body| body.trim_end().strip_suffix("```"))
        .unwrap_or(t);
    t.trim().to_string()
}

/// Arrête la rédaction en cours pour le dépôt `root`, tel que donné à [`git_generate_message`].
pub fn git_generate_cancel(root: &str) {
    for (_, cancel) in generations().iter().filter(|(of, _)| of == root) {
        cancel.cancel();
    }
}

/// Diff des fichiers cochés par rapport à HEAD (ou au parent de HEAD pour un amend),
/// précédé d'un `--stat` ; les nouveaux fichiers sont montrés en entier.
fn diff_for(workdir: &Path, rel: &[String], amend: bool) -> Result<(String, bool)> {
    let repo = Repository::open(workdir)?;
    let has_head = repo.head().ok().and_then(|h| h.target()).is_some();
    let base = if amend && has_head {
        let has_parent = repo.head()?.peel_to_commit()?.parent_count() > 0;
        if has_parent {
            "HEAD~1"
        } else {
            "4b825dc642cb6eb9a060e54bf8d69288fbee4904"
        } // arbre vide
    } else if has_head {
        "HEAD"
    } else {
        "4b825dc642cb6eb9a060e54bf8d69288fbee4904"
    };
    // Suivis : dans l'index ou dans la base ; les autres sont de nouveaux fichiers.
    let index = repo.index()?;
    let base_tree = repo.revparse_single(base).ok().and_then(|o| o.peel_to_tree().ok());
    let (tracked, untracked): (Vec<String>, Vec<String>) = rel.iter().cloned().partition(|r| {
        index.get_path(Path::new(r), 0).is_some()
            || base_tree.as_ref().is_some_and(|t| t.get_path(Path::new(r)).is_ok())
    });
    let mut out = String::new();
    if !tracked.is_empty() || (amend && has_head) {
        let mut args = vec!["diff", "--no-color", "--no-ext-diff", base];
        let stat_args = [&args[..], &["--stat"]].concat();
        if tracked.is_empty() {
            // Amend sans fichier : diff du commit lui-même.
            out += &git(workdir, &[&stat_args[..], &["HEAD"]].concat(), LOCAL_TIMEOUT)?;
            args.push("HEAD");
            out += &git(workdir, &args, LOCAL_TIMEOUT)?;
        } else {
            let mut stat = stat_args.clone();
            stat.push("--");
            out += &git_paths_args(workdir, &stat, &tracked)?;
            args.push("--");
            out += "\n";
            out += &git_paths_args(workdir, &args, &tracked)?;
        }
    }
    for r in &untracked {
        let p = workdir.join(r);
        match std::fs::read(&p) {
            Ok(bytes) if !bytes.contains(&0) && bytes.len() < 200_000 => {
                let text = String::from_utf8_lossy(&bytes);
                out += &format!("\nnouveau fichier : {r}\n--- /dev/null\n+++ b/{r}\n");
                for line in text.lines() {
                    out += "+";
                    out += line;
                    out += "\n";
                }
            }
            Ok(_) => out += &format!("\nnouveau fichier (binaire ou volumineux) : {r}\n"),
            Err(_) => {}
        }
    }
    let truncated = out.len() > MAX_DIFF;
    if truncated {
        let mut cut = MAX_DIFF;
        while !out.is_char_boundary(cut) {
            cut -= 1;
        }
        out.truncate(cut);
    }
    Ok((out, truncated))
}

/// `git diff … -- <chemins>` : les chemins suivent `--` en arguments (diff n'a pas
/// `--pathspec-from-file`), par paquets pour rester sous la limite de la ligne de commande.
fn git_paths_args(workdir: &Path, args: &[&str], paths: &[String]) -> Result<String> {
    let mut out = String::new();
    for chunk in paths.chunks(500) {
        let mut all: Vec<&str> = args.to_vec();
        all.extend(chunk.iter().map(String::as_str));
        out += &git(workdir, &all, LOCAL_TIMEOUT)?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::Canonicalize;

    fn repo() -> (PathBuf, Repository) {
        let tmp = std::env::temp_dir().join(format!("ideuh-gitcli-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        // Forme longue du dossier temporaire (sous Windows, il peut être en 8.3 : RUNNER~1), comme
        // la racine d'un projet ouvert dans IDEuh.
        let tmp = tmp.canonical().unwrap();
        let repo = Repository::init(&tmp).unwrap();
        let mut cfg = repo.config().unwrap();
        cfg.set_str("user.name", "Test").unwrap();
        cfg.set_str("user.email", "t@t").unwrap();
        cfg.set_bool("commit.gpgsign", false).unwrap();
        // Fins de ligne telles quelles (Git pour Windows convertit par défaut).
        cfg.set_bool("core.autocrlf", false).unwrap();
        cfg.set_bool("tag.gpgsign", false).unwrap();
        (tmp, repo)
    }

    #[test]
    fn commit_only_checked_files() {
        let (tmp, _repo) = repo();
        let p = |n: &str| tmp.join(n).slash();
        std::fs::write(tmp.join("a.txt"), "a").unwrap();
        std::fs::write(tmp.join("b [x].txt"), "b").unwrap();
        commit(&tmp, "init", &[p("a.txt"), p("b [x].txt")], false).unwrap();

        // a modifié et coché, b modifié et indexé mais pas coché, c nouveau et coché.
        std::fs::write(tmp.join("a.txt"), "a2").unwrap();
        std::fs::write(tmp.join("b [x].txt"), "b2").unwrap();
        git(&tmp, &["add", "b [x].txt"], LOCAL_TIMEOUT).unwrap();
        std::fs::write(tmp.join("c.txt"), "c").unwrap();
        let summary = commit(&tmp, "Deuxième\n\n- détail", &[p("a.txt"), p("c.txt")], false).unwrap();
        assert!(summary.ends_with("Deuxième"), "{summary}");

        let st = crate::git::status(&tmp).unwrap();
        let names: Vec<_> = st.changes.iter().map(|c| (c.rel_path.as_str(), c.staged)).collect();
        assert_eq!(names, [("b [x].txt", true)], "b reste indexé, hors du commit");
        let files = crate::git::commit_files(&tmp, &crate::git::log(&tmp, 0, 1, None).unwrap()[0].id).unwrap();
        let committed: Vec<_> = files.iter().map(|f| f.rel_path.as_str()).collect();
        assert_eq!(committed, ["a.txt", "c.txt"]);

        // Amend sans fichier : message seul.
        commit(&tmp, "Deuxième, revu", &[], true).unwrap();
        let log = crate::git::log(&tmp, 0, 5, None).unwrap();
        assert_eq!(log.len(), 2);
        assert_eq!(log[0].summary, "Deuxième, revu");
        assert_eq!(log[0].message, "Deuxième, revu");
        assert!(commit(&tmp, "x", &[], false).is_err());
        crate::test_util::remove_dir(tmp);
    }

    #[test]
    fn a_branch_with_commits_missing_from_head_is_unmerged() {
        let (tmp, _repo) = repo();
        let p = |n: &str| tmp.join(n).slash();
        std::fs::write(tmp.join("a.txt"), "a").unwrap();
        commit(&tmp, "init", &[p("a.txt")], false).unwrap();
        git(&tmp, &["branch", "fusionnee"], LOCAL_TIMEOUT).unwrap();
        // « perdue » porte un commit que HEAD n'a pas.
        git(&tmp, &["checkout", "-q", "-b", "perdue"], LOCAL_TIMEOUT).unwrap();
        std::fs::write(tmp.join("b.txt"), "b").unwrap();
        commit(&tmp, "sur perdue", &[p("b.txt")], false).unwrap();
        git(&tmp, &["checkout", "-q", "-"], LOCAL_TIMEOUT).unwrap();

        assert!(unmerged(&tmp, "perdue").unwrap());
        assert!(!unmerged(&tmp, "fusionnee").unwrap());
        assert!(unmerged(&tmp, "absente").is_err());

        // Branche suivie : c'est elle qui compte pour Git, pas HEAD.
        git(&tmp, &["branch", "publiee", "perdue"], LOCAL_TIMEOUT).unwrap();
        git(
            &tmp,
            &["branch", "-q", "--set-upstream-to=publiee", "perdue"],
            LOCAL_TIMEOUT,
        )
        .unwrap();
        assert!(!unmerged(&tmp, "perdue").unwrap());
        git(
            &tmp,
            &["branch", "-q", "--set-upstream-to=fusionnee", "publiee"],
            LOCAL_TIMEOUT,
        )
        .unwrap();
        assert!(unmerged(&tmp, "publiee").unwrap());
        // Et Git est du même avis.
        assert!(git(&tmp, &["branch", "-d", "publiee"], LOCAL_TIMEOUT).is_err());
        git(&tmp, &["branch", "-d", "perdue"], LOCAL_TIMEOUT).unwrap();
        crate::test_util::remove_dir(tmp);
    }

    #[test]
    fn a_branch_name_is_never_read_as_an_option() {
        let (tmp, _repo) = repo();
        std::fs::write(tmp.join("a.txt"), "a").unwrap();
        commit(&tmp, "init", &[tmp.join("a.txt").slash()], false).unwrap();
        git(&tmp, &["branch", "x"], LOCAL_TIMEOUT).unwrap();
        git(&tmp, &["branch", "y"], LOCAL_TIMEOUT).unwrap();
        // Lu comme une option, `-f` renommerait la branche courante par-dessus `y`.
        assert!(rename_branch(&tmp, "-f", "y").is_err());
        rename_branch(&tmp, "x", "z").unwrap();
        let names: Vec<String> = crate::git::branches(&tmp)
            .unwrap()
            .into_iter()
            .map(|b| b.name)
            .collect();
        assert!(
            names.contains(&"y".into()) && names.contains(&"z".into()) && names.len() == 3,
            "{names:?}"
        );
        crate::test_util::remove_dir(tmp);
    }

    /// Dépôt où « autre » et la branche courante changent la même ligne de `a.txt` ; `b.txt` est
    /// modifié et pas commité.
    fn diverged() -> PathBuf {
        let (tmp, _repo) = repo();
        let p = |n: &str| tmp.join(n).slash();
        let run = |args: &[&str]| git(&tmp, args, LOCAL_TIMEOUT).unwrap();
        std::fs::write(tmp.join("a.txt"), "base\n").unwrap();
        std::fs::write(tmp.join("b.txt"), "b\n").unwrap();
        commit(&tmp, "init", &[p("a.txt"), p("b.txt")], false).unwrap();
        run(&["branch", "autre"]);
        std::fs::write(tmp.join("a.txt"), "nôtre\n").unwrap();
        commit(&tmp, "nôtre", &[p("a.txt")], false).unwrap();
        run(&["checkout", "-q", "autre"]);
        std::fs::write(tmp.join("a.txt"), "leur\n").unwrap();
        commit(&tmp, "leur", &[p("a.txt")], false).unwrap();
        run(&["checkout", "-q", "-"]);
        tmp
    }

    /// Le commit de `paths` est refusé de toutes les façons, sans toucher à HEAD ni à l'index.
    fn assert_refused(tmp: &Path, paths: &[String]) {
        let state = || {
            let run = |args: &[&str]| git(tmp, args, LOCAL_TIMEOUT).unwrap();
            (run(&["rev-parse", "HEAD"]), run(&["ls-files", "--stage"]))
        };
        let before = state();
        let partial: Vec<PartialFile> = paths
            .iter()
            .map(|path| PartialFile {
                path: path.clone(),
                excluded: Vec::new(),
            })
            .collect();
        for amend in [false, true] {
            assert!(commit(tmp, "m", paths, amend).is_err());
            assert!(commit_partial(tmp, "m", &[], &partial, amend).is_err());
        }
        assert_eq!(state(), before);
    }

    #[test]
    fn no_commit_while_an_operation_is_stopped() {
        let stops: [(&[&str], &str); 4] = [
            (&["merge", "autre"], "merge"),
            (&["rebase", "autre"], "rebase"),
            (&["rebase", "--apply", "autre"], "rebase"),
            (&["cherry-pick", "autre"], "cherry-pick"),
        ];
        for (start, operation) in stops {
            let tmp = diverged();
            let p = |n: &str| tmp.join(n).slash();
            assert!(git(&tmp, start, LOCAL_TIMEOUT).is_err());
            let status = crate::git::status(&tmp).unwrap();
            assert_eq!(status.operation.as_deref(), Some(operation));
            std::fs::write(tmp.join("b.txt"), "b2\n").unwrap();
            assert_refused(&tmp, &[p("a.txt")]);
            // Même un fichier sans rapport, et même une fois le conflit résolu.
            assert_refused(&tmp, &[p("b.txt")]);
            std::fs::write(tmp.join("a.txt"), "résolu\n").unwrap();
            git(&tmp, &["add", "a.txt"], LOCAL_TIMEOUT).unwrap();
            assert_refused(&tmp, &[p("a.txt")]);
            crate::test_util::remove_dir(tmp);
        }
    }

    /// La seule façon de conclure une fusion garde ses deux parents.
    #[test]
    fn continuing_a_merge_keeps_both_parents() {
        let tmp = diverged();
        assert!(git(&tmp, &["merge", "autre"], LOCAL_TIMEOUT).is_err());
        take_side(&tmp, &["a.txt".into()], "--ours", "2", false).unwrap();
        crate::git_rebase::continue_operation(&tmp, "merge").unwrap();
        assert_eq!(crate::git::log(&tmp, 0, 1, None).unwrap()[0].parents.len(), 2);
        commit(&tmp, "m", &[], true).unwrap();
        crate::test_util::remove_dir(tmp);
    }

    /// Une mise de côté réappliquée laisse un conflit sans opération en cours : le fichier en conflit
    /// est refusé, les autres partent sans toucher au conflit.
    #[test]
    fn a_conflict_left_by_a_stash_is_not_committed() {
        let tmp = diverged();
        let p = |n: &str| tmp.join(n).slash();
        let run = |args: &[&str]| git(&tmp, args, LOCAL_TIMEOUT);
        std::fs::write(tmp.join("a.txt"), "de côté\n").unwrap();
        stash_push(&tmp, "", false).unwrap();
        std::fs::write(tmp.join("a.txt"), "entre-temps\n").unwrap();
        commit(&tmp, "entre-temps", &[p("a.txt")], false).unwrap();
        assert!(run(&["stash", "pop"]).is_err());
        assert_eq!(crate::git::status(&tmp).unwrap().operation, None);
        assert_refused(&tmp, &[p("a.txt")]);

        let conflict = run(&["ls-files", "--unmerged"]).unwrap();
        assert_ne!(conflict, "");
        std::fs::write(tmp.join("b.txt"), "b2\n").unwrap();
        commit(&tmp, "b seul", &[p("b.txt")], false).unwrap();
        assert_eq!(run(&["ls-files", "--unmerged"]).unwrap(), conflict);
        assert_eq!(run(&["show", "HEAD:a.txt"]).unwrap(), "entre-temps\n");
        // Résolu : il part comme les autres.
        std::fs::write(tmp.join("a.txt"), "résolu\n").unwrap();
        run(&["add", "a.txt"]).unwrap();
        commit(&tmp, "a", &[p("a.txt")], false).unwrap();
        crate::test_util::remove_dir(tmp);
    }

    #[test]
    fn cancelling_a_message_leaves_the_other_repositories_alone() {
        let (a, b) = (Generation::start("/annuler/a"), Generation::start("/annuler/b"));
        git_generate_cancel("/annuler/a");
        assert!(a.0.requested() && !b.0.requested());
        drop(a);
        // La suivante du même dépôt n'hérite pas de l'annulation.
        let a = Generation::start("/annuler/a");
        assert!(!a.0.requested());
        drop((a, b));
        assert!(!generations().iter().any(|(root, _)| root.starts_with("/annuler/")));
    }

    #[test]
    fn file_history_follows_renames_and_tags() {
        let (tmp, _repo) = repo();
        let p = |n: &str| tmp.join(n).slash();
        std::fs::write(tmp.join("a.txt"), "un\n").unwrap();
        std::fs::write(tmp.join("autre.txt"), "x").unwrap();
        commit(&tmp, "init", &[p("a.txt"), p("autre.txt")], false).unwrap();
        git(&tmp, &["mv", "a.txt", "b.txt"], LOCAL_TIMEOUT).unwrap();
        git(&tmp, &["commit", "-qm", "renommage"], LOCAL_TIMEOUT).unwrap();
        std::fs::write(tmp.join("autre.txt"), "y").unwrap();
        commit(&tmp, "sans rapport", &[p("autre.txt")], false).unwrap();
        std::fs::write(tmp.join("b.txt"), "un\ndeux\n").unwrap();
        commit(&tmp, "suite", &[p("b.txt")], false).unwrap();
        let history: Vec<String> = crate::git::log(&tmp, 0, 10, Some(&tmp.join("b.txt")))
            .unwrap()
            .into_iter()
            .map(|c| c.summary)
            .collect();
        assert_eq!(history, ["suite", "renommage", "init"]);

        let head = crate::git::log(&tmp, 0, 1, None).unwrap().remove(0);
        assert!(check_tag_name(&tmp, "v1.0").is_ok());
        assert!(check_tag_name(&tmp, "-f").is_err() && check_tag_name(&tmp, "a..b").is_err());
        git(&tmp, &["tag", "v1.0", &head.id], LOCAL_TIMEOUT).unwrap();
        assert_eq!(crate::git::log(&tmp, 0, 1, None).unwrap()[0].tags, ["v1.0"]);
        crate::test_util::remove_dir(tmp);
    }

    #[test]
    fn commits_only_selected_hunks() {
        let (tmp, _repo) = repo();
        let p = |n: &str| tmp.join(n).slash();
        std::fs::write(tmp.join("a.txt"), "un\ndeux\ntrois\n").unwrap();
        std::fs::write(tmp.join("b.txt"), "b").unwrap();
        commit(&tmp, "init", &[p("a.txt"), p("b.txt")], false).unwrap();
        // Deux blocs modifiés dans a, b modifié en entier, c indexé à part (non coché).
        std::fs::write(tmp.join("a.txt"), "UN\ndeux\nTROIS\n").unwrap();
        std::fs::write(tmp.join("b.txt"), "b2").unwrap();
        std::fs::write(tmp.join("c.txt"), "c").unwrap();
        git(&tmp, &["add", "c.txt"], LOCAL_TIMEOUT).unwrap();
        let hunks = file_hunks(&tmp, "a.txt").unwrap();
        assert_eq!(hunks.len(), 2);
        let partial = [PartialFile {
            path: p("a.txt"),
            excluded: vec![hunks[1]],
        }];
        commit_partial(&tmp, "premier bloc", &[p("b.txt")], &partial, false).unwrap();
        let show = |rev: &str| git(&tmp, &["show", rev], LOCAL_TIMEOUT).unwrap();
        assert_eq!(show("HEAD:a.txt"), "UN\ndeux\ntrois\n");
        assert_eq!(show("HEAD:b.txt"), "b2");
        // Le second bloc reste à committer, c reste indexé, hors du commit.
        assert_eq!(std::fs::read_to_string(tmp.join("a.txt")).unwrap(), "UN\ndeux\nTROIS\n");
        let st = crate::git::status(&tmp).unwrap();
        let names: Vec<_> = st.changes.iter().map(|c| (c.rel_path.as_str(), c.staged)).collect();
        assert_eq!(names, [("a.txt", false), ("c.txt", true)]);
        crate::test_util::remove_dir(tmp);
    }

    #[test]
    fn composes_hunks() {
        let old = "a\nb\nc\nd\n";
        let new = "a\nB\nc\nx\ny\nd";
        let hunks = [
            parse_hunk_header("@@ -2 +2 @@ fn").unwrap(),
            parse_hunk_header("@@ -3,0 +4,2 @@").unwrap(),
            parse_hunk_header("@@ -4 +6 @@").unwrap(),
        ];
        assert_eq!(
            hunks[1],
            Hunk {
                old_start: 3,
                old_lines: 0,
                new_start: 4,
                new_lines: 2
            }
        );
        assert_eq!(compose(old, new, &hunks, |_| true), new);
        assert_eq!(compose(old, new, &hunks, |_| false), old);
        assert_eq!(compose(old, new, &hunks, |h| h.old_lines == 0), "a\nb\nc\nx\ny\nd\n");
        // Suppression pure : `-2,2 +1,0`.
        let del = [parse_hunk_header("@@ -2,2 +1,0 @@").unwrap()];
        assert_eq!(compose("a\nb\nc\nd\n", "a\nd\n", &del, |_| true), "a\nd\n");
        assert_eq!(compose("a\nb\nc\nd\n", "a\nd\n", &del, |_| false), "a\nb\nc\nd\n");
    }

    #[test]
    fn conflict_sides_and_resolution() {
        let (tmp, _repo) = repo();
        let p = |n: &str| tmp.join(n).slash();
        std::fs::write(tmp.join("a.txt"), "base\n").unwrap();
        commit(&tmp, "init", &[p("a.txt")], false).unwrap();
        let main = git(&tmp, &["rev-parse", "--abbrev-ref", "HEAD"], LOCAL_TIMEOUT).unwrap();
        git(&tmp, &["checkout", "-qb", "autre"], LOCAL_TIMEOUT).unwrap();
        std::fs::write(tmp.join("a.txt"), "leur\n").unwrap();
        commit(&tmp, "leur", &[p("a.txt")], false).unwrap();
        git(&tmp, &["checkout", "-q", main.trim()], LOCAL_TIMEOUT).unwrap();
        std::fs::write(tmp.join("a.txt"), "nôtre\n").unwrap();
        commit(&tmp, "nôtre", &[p("a.txt")], false).unwrap();
        assert!(git(&tmp, &["merge", "autre"], LOCAL_TIMEOUT).is_err());
        let sides = conflict_sides(&tmp, "a.txt");
        assert_eq!(sides.base.as_deref(), Some("base\n"));
        assert_eq!(sides.ours.as_deref(), Some("nôtre\n"));
        assert_eq!(sides.theirs.as_deref(), Some("leur\n"));
        assert!(std::fs::read_to_string(tmp.join("a.txt")).unwrap().contains("<<<<<<<"));
        crate::test_util::remove_dir(tmp);
    }

    /// Fichier modifié ici et supprimé là-bas : prendre l'autre côté le supprime, le nôtre le garde.
    #[test]
    fn taking_the_side_that_deleted_a_file_deletes_it() {
        let (tmp, _repo) = repo();
        let run = |args: &[&str]| git(&tmp, args, LOCAL_TIMEOUT);
        let p = |n: &str| tmp.join(n).slash();
        let rel = ["a.txt".to_string()];
        std::fs::write(tmp.join("a.txt"), "base\n").unwrap();
        std::fs::write(tmp.join("b.txt"), "b\n").unwrap();
        commit(&tmp, "init", &[p("a.txt"), p("b.txt")], false).unwrap();
        let main = run(&["rev-parse", "--abbrev-ref", "HEAD"]).unwrap();
        run(&["checkout", "-qb", "autre"]).unwrap();
        std::fs::remove_file(tmp.join("a.txt")).unwrap();
        commit(&tmp, "supprimé", &[p("a.txt")], false).unwrap();
        run(&["checkout", "-q", main.trim()]).unwrap();
        std::fs::write(tmp.join("a.txt"), "nôtre\n").unwrap();
        commit(&tmp, "nôtre", &[p("a.txt")], false).unwrap();
        for (flag, stage, kept) in [("--ours", "2", true), ("--theirs", "3", false)] {
            assert!(run(&["merge", "autre"]).is_err());
            if !kept {
                // Sans accord explicite : refusé, le fichier et ses retouches restent.
                std::fs::write(tmp.join("a.txt"), "retouché\n").unwrap();
                assert!(take_side(&tmp, &rel, flag, stage, false).is_err());
                assert_eq!(std::fs::read_to_string(tmp.join("a.txt")).unwrap(), "retouché\n");
                assert_ne!(run(&["ls-files", "--unmerged"]).unwrap(), "");
            }
            take_side(&tmp, &rel, flag, stage, !kept).unwrap();
            assert_eq!(tmp.join("a.txt").exists(), kept);
            assert_eq!(run(&["ls-files", "--unmerged"]).unwrap(), "");
            // Plus en conflit : le fichier n'est pas remplacé.
            if kept {
                std::fs::write(tmp.join("a.txt"), "retouché\n").unwrap();
                assert!(take_side(&tmp, &rel, flag, stage, true).is_err());
                assert_eq!(std::fs::read_to_string(tmp.join("a.txt")).unwrap(), "retouché\n");
            }
            run(&["reset", "--hard", "-q"]).unwrap();
        }
        crate::test_util::remove_dir(tmp);
    }

    #[test]
    fn rollback_restores_and_trashes() {
        let (tmp, _repo) = repo();
        let p = |n: &str| tmp.join(n).slash();
        std::fs::write(tmp.join("a.txt"), "a").unwrap();
        commit(&tmp, "init", &[p("a.txt")], false).unwrap();
        std::fs::write(tmp.join("a.txt"), "modifié").unwrap();
        git(&tmp, &["add", "a.txt"], LOCAL_TIMEOUT).unwrap();
        rollback(&tmp, &[p("a.txt")]).unwrap();
        assert_eq!(std::fs::read_to_string(tmp.join("a.txt")).unwrap(), "a");
        assert!(crate::git::status(&tmp).unwrap().changes.is_empty());
        crate::test_util::remove_dir(tmp);
    }

    #[test]
    fn diff_includes_new_files_and_stat() {
        let (tmp, _repo) = repo();
        let p = |n: &str| tmp.join(n).slash();
        std::fs::write(tmp.join("a.txt"), "un\n").unwrap();
        commit(&tmp, "init", &[p("a.txt")], false).unwrap();
        std::fs::write(tmp.join("a.txt"), "deux\n").unwrap();
        std::fs::write(tmp.join("neuf.txt"), "contenu\n").unwrap();
        let (diff, truncated) = diff_for(&tmp, &["a.txt".into(), "neuf.txt".into()], false).unwrap();
        assert!(!truncated);
        assert!(diff.contains("a.txt | 2"), "{diff}");
        assert!(diff.contains("-un\n+deux"), "{diff}");
        assert!(diff.contains("+++ b/neuf.txt\n+contenu"), "{diff}");
        crate::test_util::remove_dir(tmp);
    }

    #[test]
    fn branches_and_stash() {
        let (tmp, _repo) = repo();
        let p = |n: &str| tmp.join(n).slash();
        std::fs::write(tmp.join("a.txt"), "a").unwrap();
        commit(&tmp, "init", &[p("a.txt")], false).unwrap();
        let w = tmp.clone();
        git(&w, &["switch", "-c", "feat"], LOCAL_TIMEOUT).unwrap();
        let b = crate::git::branches(&w).unwrap();
        assert_eq!(b[0].name, "feat");
        assert!(b[0].current);
        std::fs::write(tmp.join("a.txt"), "wip").unwrap();
        std::fs::write(tmp.join("neuf.txt"), "neuf").unwrap();
        stash_push(&w, " essai ", true).unwrap();
        assert_eq!(crate::git::status(&w).unwrap().stashes, 1);
        // Les nouveaux fichiers sont partis avec le reste, et reviennent avec lui.
        assert!(crate::git::status(&w).unwrap().changes.is_empty());
        git(&w, &["stash", "pop"], LOCAL_TIMEOUT).unwrap();
        assert_eq!(crate::git::status(&w).unwrap().changes.len(), 2);
        crate::test_util::remove_dir(tmp);
    }

    #[test]
    fn cleans_code_fences() {
        assert_eq!(clean_message("```\nTitre\n\n- a\n```\n"), "Titre\n\n- a");
        assert_eq!(clean_message("```text\nTitre\n```"), "Titre");
        assert_eq!(clean_message("  Titre simple  "), "Titre simple");
    }
}
