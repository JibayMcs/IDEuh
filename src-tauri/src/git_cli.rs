//! Opérations Git qui modifient le dépôt, via la commande `git` du système : hooks
//! (pre-commit, commit-msg), signature, identifiants SSH et configuration de
//! l'utilisateur s'appliquent comme dans un terminal. La lecture passe par git2 (git.rs).
//!
//! Génération des messages de commit : `claude -p`, sans outils, sans MCP ni réglages
//! utilisateur, et sans transcript (n'apparaît pas dans les conversations).

use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use git2::{BranchType, Repository};
use serde::Serialize;
use tauri::{AppHandle, State};

use crate::error::{Error, Result};
use crate::guard;
use crate::settings::SettingsState;

const LOCAL_TIMEOUT: Duration = Duration::from_secs(120);
/// Réseau (push, pull, fetch) : assez long pour un gros dépôt, pas infini.
const NETWORK_TIMEOUT: Duration = Duration::from_secs(600);
const GENERATE_TIMEOUT: Duration = Duration::from_secs(180);
/// Au-delà, le diff envoyé à Claude est tronqué.
const MAX_DIFF: usize = 60_000;

struct Output {
    stdout: String,
    stderr: String,
}

/// Lance un processus sans terminal de contrôle (`setsid`) : ssh ou git ne peuvent pas
/// rester bloqués à demander un mot de passe ; sans agent SSH ni `SSH_ASKPASS`, ils
/// échouent avec un message clair.
fn run(mut cmd: Command, stdin: Option<&[u8]>, timeout: Duration, what: &str) -> Result<Output> {
    cmd.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // SAFETY: setsid est sûr entre fork et exec (aucune allocation).
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = cmd.spawn().map_err(|e| Error::msg(format!("{what} : lancement impossible ({e})")))?;
    let pid = child.id();
    if let Some(input) = stdin {
        let mut pipe = child.stdin.take().unwrap();
        let input = input.to_vec();
        std::thread::spawn(move || {
            let _ = pipe.write_all(&input);
        });
    }
    let read = |mut r: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = r.read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).into_owned()
        })
    };
    let out = read(Box::new(child.stdout.take().unwrap()));
    let err = read(Box::new(child.stderr.take().unwrap()));
    RUNNING.lock().unwrap().push(pid);
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if Instant::now() > deadline => {
                // Tout le groupe (ssh lancé par git, etc.).
                unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
                let _ = child.wait();
                break Err(Error::msg(format!("{what} : pas de réponse au bout de {} s", timeout.as_secs())));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => break Err(e.into()),
        }
    };
    RUNNING.lock().unwrap().retain(|p| *p != pid);
    let status = status?;
    let output = Output {
        stdout: out.join().unwrap_or_default(),
        stderr: err.join().unwrap_or_default(),
    };
    if status.success() {
        Ok(output)
    } else if CANCELLED.lock().unwrap().remove(&pid) {
        Err(Error::msg("annulé"))
    } else {
        let text = if output.stderr.trim().is_empty() { &output.stdout } else { &output.stderr };
        // Les dernières lignes portent l'essentiel (« error: … », « hint: … »).
        let lines: Vec<&str> = text.trim().lines().collect();
        let tail = lines[lines.len().saturating_sub(12)..].join("\n");
        Err(Error::msg(format!("{what} : {}", if tail.is_empty() { status.to_string() } else { tail })))
    }
}

/// Processus en cours (pour l'annulation de la génération).
static RUNNING: Mutex<Vec<u32>> = Mutex::new(Vec::new());
static CANCELLED: Mutex<std::collections::BTreeSet<u32>> = Mutex::new(std::collections::BTreeSet::new());
static GENERATING: Mutex<Option<u32>> = Mutex::new(None);

fn git_cmd(root: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0")
        // Les chemins passés sont des noms de fichiers, pas des motifs.
        .env("GIT_LITERAL_PATHSPECS", "1")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE");
    for var in crate::pty::PARENT_SESSION_VARS {
        cmd.env_remove(var);
    }
    cmd
}

fn git(root: &Path, args: &[&str], timeout: Duration) -> Result<String> {
    let mut cmd = git_cmd(root);
    cmd.args(args);
    Ok(run(cmd, None, timeout, &format!("git {}", args.first().unwrap_or(&"")))?.stdout)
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
    Ok(run(cmd, Some(&input), LOCAL_TIMEOUT, &format!("git {}", args[0]))?.stdout)
}

fn workdir(root: &Path) -> Result<PathBuf> {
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
                .map(|r| r.to_string_lossy().into_owned())
                .map_err(|_| Error::msg(format!("{p} : hors du dépôt")))
        })
        .collect()
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| Error::msg(e.to_string()))?
}

// ---------------------------------------------------------------------------
// Commit
// ---------------------------------------------------------------------------

/// Commit des fichiers cochés, et d'eux seuls (`git commit --only`) : ce qui est déjà
/// indexé pour d'autres fichiers n'est pas emporté. Sans fichier, `amend` ne change
/// que le message.
#[tauri::command]
pub async fn git_commit(root: String, message: String, paths: Vec<String>, amend: bool, app: AppHandle) -> Result<String> {
    let root = guard::check(&app, &root)?;
    blocking(move || commit(&root, &message, &paths, amend)).await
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
    // Nouveaux fichiers et suppressions doivent être connus de l'index pour `--only`.
    if !rel.is_empty() {
        git_paths(&workdir, &["add", "-A"], &rel)?;
    }
    let msg_file = std::env::temp_dir().join(format!("ideuh-commit-{}.txt", uuid::Uuid::new_v4()));
    std::fs::write(&msg_file, message.trim())?;
    let msg_arg = msg_file.to_string_lossy().into_owned();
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
#[tauri::command]
pub async fn git_last_message(root: String, app: AppHandle) -> Result<String> {
    let root = guard::check(&app, &root)?;
    blocking(move || {
        let repo = Repository::open(&root)?;
        let commit = repo.head()?.peel_to_commit()?;
        Ok(commit.message().ok().unwrap_or_default().trim_end().to_string())
    })
    .await
}

/// Annule les modifications de fichiers : retour à HEAD pour les fichiers suivis,
/// corbeille pour les nouveaux fichiers (rien n'est perdu définitivement).
#[tauri::command]
pub async fn git_rollback(root: String, paths: Vec<String>, app: AppHandle) -> Result<()> {
    let root = guard::check(&app, &root)?;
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
        git_paths(&workdir, &["restore", "--source=HEAD", "--staged", "--worktree"], &in_head)?;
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
#[tauri::command]
pub async fn git_push(root: String, force: bool, app: AppHandle) -> Result<String> {
    let root = guard::check(&app, &root)?;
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
    let out = run(
        {
            let mut c = git_cmd(&workdir);
            c.args(&args);
            c
        },
        None,
        NETWORK_TIMEOUT,
        "git push",
    )?;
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
        [] => Err(Error::msg("aucun dépôt distant configuré (git remote add origin <url>)")),
        [only] => Ok(only.to_string()),
        _ if names.contains(&"origin") => Ok("origin".into()),
        _ => Err(Error::msg(format!("plusieurs dépôts distants ({}) : précisez remote.pushDefault", names.join(", ")))),
    }
}

/// Pull selon la configuration de l'utilisateur (`pull.rebase`, `pull.ff`).
#[tauri::command]
pub async fn git_pull(root: String, app: AppHandle) -> Result<String> {
    let root = guard::check(&app, &root)?;
    blocking(move || {
        let workdir = workdir(&root)?;
        let mut c = git_cmd(&workdir);
        c.arg("pull");
        let out = run(c, None, NETWORK_TIMEOUT, "git pull")?;
        Ok(format!("{}{}", out.stdout, out.stderr).trim().to_string())
    })
    .await
}

#[tauri::command]
pub async fn git_fetch(root: String, app: AppHandle) -> Result<()> {
    let root = guard::check(&app, &root)?;
    blocking(move || git(&workdir(&root)?, &["fetch", "--all", "--prune"], NETWORK_TIMEOUT).map(|_| ())).await
}

// ---------------------------------------------------------------------------
// Branches
// ---------------------------------------------------------------------------

/// Bascule sur une branche. Branche distante (`origin/feat`) : la branche locale du même
/// nom si elle existe, sinon une nouvelle branche qui la suit.
#[tauri::command]
pub async fn git_checkout(root: String, name: String, remote: bool, app: AppHandle) -> Result<()> {
    let root = guard::check(&app, &root)?;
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

#[tauri::command]
pub async fn git_branch_create(root: String, name: String, start: Option<String>, checkout: bool, app: AppHandle) -> Result<()> {
    let root = guard::check(&app, &root)?;
    blocking(move || {
        let workdir = workdir(&root)?;
        let name = name.trim().to_string();
        git(&workdir, &["check-ref-format", "--branch", &name], LOCAL_TIMEOUT)
            .map_err(|_| Error::msg(format!("« {name} » n'est pas un nom de branche valide")))?;
        let mut args = if checkout { vec!["switch", "-c", &name] } else { vec!["branch", &name] };
        // `--no-track` : une branche créée depuis origin/x ne suit pas origin/x par défaut.
        if let Some(s) = start.as_deref() {
            args.extend(["--no-track", s]);
        }
        git(&workdir, &args, LOCAL_TIMEOUT).map(|_| ())
    })
    .await
}

#[tauri::command]
pub async fn git_branch_rename(root: String, old: String, new: String, app: AppHandle) -> Result<()> {
    let root = guard::check(&app, &root)?;
    blocking(move || git(&workdir(&root)?, &["branch", "-m", &old, new.trim()], LOCAL_TIMEOUT).map(|_| ())).await
}

/// Supprime une branche locale ; sans `force`, Git refuse si elle n'est pas fusionnée.
#[tauri::command]
pub async fn git_branch_delete(root: String, name: String, force: bool, app: AppHandle) -> Result<()> {
    let root = guard::check(&app, &root)?;
    blocking(move || git(&workdir(&root)?, &["branch", if force { "-D" } else { "-d" }, &name], LOCAL_TIMEOUT).map(|_| ()))
        .await
}

/// Fusionne une branche dans la branche courante. En cas de conflit, la fusion reste en
/// cours (fichiers en conflit dans Changes) : à terminer par un commit ou à abandonner.
#[tauri::command]
pub async fn git_merge(root: String, name: String, app: AppHandle) -> Result<String> {
    let root = guard::check(&app, &root)?;
    blocking(move || git(&workdir(&root)?, &["merge", "--no-edit", &name], LOCAL_TIMEOUT).map(|s| s.trim().to_string()))
        .await
}

/// Crée un commit qui annule un commit (`git revert`).
#[tauri::command]
pub async fn git_revert(root: String, id: String, app: AppHandle) -> Result<String> {
    let root = guard::check(&app, &root)?;
    if !id.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(Error::msg("identifiant de commit invalide"));
    }
    blocking(move || {
        let workdir = workdir(&root)?;
        git(&workdir, &["revert", "--no-edit", &id], LOCAL_TIMEOUT)?;
        git(&workdir, &["log", "-1", "--format=%h %s"], LOCAL_TIMEOUT).map(|s| s.trim().to_string())
    })
    .await
}

/// Abandonne la fusion, le rebase, le cherry-pick ou le revert en cours.
#[tauri::command]
pub async fn git_abort(root: String, operation: String, app: AppHandle) -> Result<()> {
    let root = guard::check(&app, &root)?;
    let op = match operation.as_str() {
        "merge" | "rebase" | "cherry-pick" | "revert" => operation,
        other => return Err(Error::msg(format!("opération inconnue : {other}"))),
    };
    blocking(move || git(&workdir(&root)?, &[&op, "--abort"], LOCAL_TIMEOUT).map(|_| ())).await
}

// ---------------------------------------------------------------------------
// Stash
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn git_stash_push(root: String, message: String, include_untracked: bool, app: AppHandle) -> Result<()> {
    let root = guard::check(&app, &root)?;
    blocking(move || {
        let mut args = vec!["stash", "push"];
        if include_untracked {
            args.push("--include-untracked");
        }
        let message = message.trim().to_string();
        if !message.is_empty() {
            args.extend(["-m", &message]);
        }
        git(&workdir(&root)?, &args, LOCAL_TIMEOUT).map(|_| ())
    })
    .await
}

/// `apply` (garde le stash), `pop` (l'applique puis le retire) ou `drop`.
#[tauri::command]
pub async fn git_stash_action(root: String, index: usize, action: String, app: AppHandle) -> Result<()> {
    let root = guard::check(&app, &root)?;
    let action = match action.as_str() {
        "apply" | "pop" | "drop" => action,
        other => return Err(Error::msg(format!("action inconnue : {other}"))),
    };
    blocking(move || git(&workdir(&root)?, &["stash", &action, &format!("stash@{{{index}}}")], LOCAL_TIMEOUT).map(|_| ()))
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

#[tauri::command]
pub async fn git_generate_message(
    root: String,
    paths: Vec<String>,
    amend: bool,
    app: AppHandle,
    settings: State<'_, SettingsState>,
) -> Result<Generated> {
    let root = guard::check(&app, &root)?;
    let settings = settings.get();
    blocking(move || {
        let workdir = workdir(&root)?;
        let rel = relative(&workdir, &paths)?;
        let (diff, truncated) = diff_for(&workdir, &rel, amend)?;
        if diff.trim().is_empty() {
            return Err(Error::msg("rien à décrire : aucune modification dans les fichiers cochés"));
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

        let mut cmd = Command::new(crate::conversations::resolve_claude(&settings.claude.binary));
        cmd.current_dir(&workdir)
            .args(["-p", "--model", settings.git.commit_model.trim()])
            .args(["--tools", "", "--no-session-persistence", "--strict-mcp-config", "--setting-sources", ""])
            .args(["--output-format", "text"])
            .env("NO_COLOR", "1");
        for var in crate::pty::PARENT_SESSION_VARS {
            cmd.env_remove(var);
        }
        let message = generate(cmd, &prompt)?;
        Ok(Generated { message, truncated })
    })
    .await
}

fn generate(cmd: Command, prompt: &str) -> Result<String> {
    // Le pid est connu dès le lancement : on le retient pour pouvoir annuler.
    let before: Vec<u32> = RUNNING.lock().unwrap().clone();
    let handle = std::thread::spawn({
        let prompt = prompt.as_bytes().to_vec();
        move || run(cmd, Some(&prompt), GENERATE_TIMEOUT, "claude")
    });
    for _ in 0..100 {
        if let Some(pid) = RUNNING.lock().unwrap().iter().find(|p| !before.contains(p)) {
            *GENERATING.lock().unwrap() = Some(*pid);
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let result = handle.join().map_err(|_| Error::msg("claude : erreur interne"))?;
    *GENERATING.lock().unwrap() = None;
    Ok(clean_message(&result?.stdout))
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

#[tauri::command]
pub fn git_generate_cancel() {
    if let Some(pid) = GENERATING.lock().unwrap().take() {
        CANCELLED.lock().unwrap().insert(pid);
        unsafe { libc::kill(-(pid as i32), libc::SIGTERM) };
    }
}

/// Diff des fichiers cochés par rapport à HEAD (ou au parent de HEAD pour un amend),
/// précédé d'un `--stat` ; les nouveaux fichiers sont montrés en entier.
fn diff_for(workdir: &Path, rel: &[String], amend: bool) -> Result<(String, bool)> {
    let repo = Repository::open(workdir)?;
    let has_head = repo.head().ok().and_then(|h| h.target()).is_some();
    let base = if amend && has_head {
        let has_parent = repo.head()?.peel_to_commit()?.parent_count() > 0;
        if has_parent { "HEAD~1" } else { "4b825dc642cb6eb9a060e54bf8d69288fbee4904" } // arbre vide
    } else if has_head {
        "HEAD"
    } else {
        "4b825dc642cb6eb9a060e54bf8d69288fbee4904"
    };
    // Suivis : dans l'index ou dans la base ; les autres sont de nouveaux fichiers.
    let index = repo.index()?;
    let base_tree = repo.revparse_single(base).ok().and_then(|o| o.peel_to_tree().ok());
    let (tracked, untracked): (Vec<String>, Vec<String>) = rel.iter().cloned().partition(|r| {
        index.get_path(Path::new(r), 0).is_some() || base_tree.as_ref().is_some_and(|t| t.get_path(Path::new(r)).is_ok())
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

    fn repo() -> (PathBuf, Repository) {
        let tmp = std::env::temp_dir().join(format!("ideuh-gitcli-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        let repo = Repository::init(&tmp).unwrap();
        let mut cfg = repo.config().unwrap();
        cfg.set_str("user.name", "Test").unwrap();
        cfg.set_str("user.email", "t@t").unwrap();
        cfg.set_bool("commit.gpgsign", false).unwrap();
        (tmp, repo)
    }

    #[test]
    fn commit_only_checked_files() {
        let (tmp, _repo) = repo();
        let p = |n: &str| tmp.join(n).to_string_lossy().into_owned();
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
        let files = crate::git::commit_files(&tmp, &crate::git::log(&tmp, 0, 1).unwrap()[0].id).unwrap();
        let committed: Vec<_> = files.iter().map(|f| f.rel_path.as_str()).collect();
        assert_eq!(committed, ["a.txt", "c.txt"]);

        // Amend sans fichier : message seul.
        commit(&tmp, "Deuxième, revu", &[], true).unwrap();
        let log = crate::git::log(&tmp, 0, 5).unwrap();
        assert_eq!(log.len(), 2);
        assert_eq!(log[0].summary, "Deuxième, revu");
        assert_eq!(log[0].message, "Deuxième, revu");
        assert!(commit(&tmp, "x", &[], false).is_err());
        std::fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn rollback_restores_and_trashes() {
        let (tmp, _repo) = repo();
        let p = |n: &str| tmp.join(n).to_string_lossy().into_owned();
        std::fs::write(tmp.join("a.txt"), "a").unwrap();
        commit(&tmp, "init", &[p("a.txt")], false).unwrap();
        std::fs::write(tmp.join("a.txt"), "modifié").unwrap();
        git(&tmp, &["add", "a.txt"], LOCAL_TIMEOUT).unwrap();
        rollback(&tmp, &[p("a.txt")]).unwrap();
        assert_eq!(std::fs::read_to_string(tmp.join("a.txt")).unwrap(), "a");
        assert!(crate::git::status(&tmp).unwrap().changes.is_empty());
        std::fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn diff_includes_new_files_and_stat() {
        let (tmp, _repo) = repo();
        let p = |n: &str| tmp.join(n).to_string_lossy().into_owned();
        std::fs::write(tmp.join("a.txt"), "un\n").unwrap();
        commit(&tmp, "init", &[p("a.txt")], false).unwrap();
        std::fs::write(tmp.join("a.txt"), "deux\n").unwrap();
        std::fs::write(tmp.join("neuf.txt"), "contenu\n").unwrap();
        let (diff, truncated) = diff_for(&tmp, &["a.txt".into(), "neuf.txt".into()], false).unwrap();
        assert!(!truncated);
        assert!(diff.contains("a.txt | 2"), "{diff}");
        assert!(diff.contains("-un\n+deux"), "{diff}");
        assert!(diff.contains("+++ b/neuf.txt\n+contenu"), "{diff}");
        std::fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn branches_and_stash() {
        let (tmp, _repo) = repo();
        let p = |n: &str| tmp.join(n).to_string_lossy().into_owned();
        std::fs::write(tmp.join("a.txt"), "a").unwrap();
        commit(&tmp, "init", &[p("a.txt")], false).unwrap();
        let w = tmp.clone();
        git(&w, &["switch", "-c", "feat"], LOCAL_TIMEOUT).unwrap();
        let b = crate::git::branches(&w).unwrap();
        assert_eq!(b[0].name, "feat");
        assert!(b[0].current);
        std::fs::write(tmp.join("a.txt"), "wip").unwrap();
        git(&w, &["stash", "push", "-m", "essai"], LOCAL_TIMEOUT).unwrap();
        assert_eq!(crate::git::status(&w).unwrap().stashes, 1);
        assert!(crate::git::status(&w).unwrap().changes.is_empty());
        std::fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn cleans_code_fences() {
        assert_eq!(clean_message("```\nTitre\n\n- a\n```\n"), "Titre\n\n- a");
        assert_eq!(clean_message("```text\nTitre\n```"), "Titre");
        assert_eq!(clean_message("  Titre simple  "), "Titre simple");
    }
}
