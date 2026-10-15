//! Rebase interactif (Historique : « Rebase interactif depuis ce commit ») : IDEuh écrit la
//! liste d'opérations que Git demande d'éditer (pick, reword, squash, fixup, drop, dans
//! l'ordre choisi) puis laisse Git l'exécuter, sans aucun éditeur. Les messages reformulés
//! sont appliqués par `git commit --amend -F` (fichiers rangés dans `.git/ideuh-rebase/`,
//! encore utiles si le rebase s'arrête sur un conflit puis reprend).
//!
//! Garde-fou : la liste doit reprendre exactement les commits concernés, une fois chacun ;
//! un commit ne disparaît que par un « drop » explicite.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::AppHandle;

use crate::error::{Error, Result, blocking};
use crate::git_cli::{LOCAL_TIMEOUT, git, git_cmd, workdir};
use crate::guard;
use crate::platform::Slash;
use crate::process::Run;

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Pick,
    Reword,
    Squash,
    Fixup,
    Drop,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    pub action: Action,
    /// Identifiant complet du commit.
    pub id: String,
    /// Nouveau message (reword).
    #[serde(default)]
    pub message: Option<String>,
}

/// Fin du rebase : terminé, ou arrêté sur un conflit (bandeau « Continuer / Abandonner »).
#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum RebaseOutcome {
    Done,
    Stopped { message: String },
}

/// Liste d'opérations pour Git, et messages à écrire (`dir/msg-N`).
fn todo(steps: &[Step], dir: &Path) -> Result<(String, Vec<(PathBuf, String)>)> {
    let mut lines = Vec::new();
    let mut messages = Vec::new();
    for (i, step) in steps.iter().enumerate() {
        if !step.id.chars().all(|c| c.is_ascii_hexdigit()) || step.id.len() < 7 {
            return Err(Error::msg(format!("commit invalide : {}", step.id)));
        }
        let kept = steps[..i].iter().any(|s| s.action != Action::Drop);
        if matches!(step.action, Action::Squash | Action::Fixup) && !kept {
            return Err(Error::msg(
                "le premier commit gardé ne peut pas être fusionné avec le précédent",
            ));
        }
        match step.action {
            Action::Pick => lines.push(format!("pick {}", step.id)),
            Action::Squash => lines.push(format!("squash {}", step.id)),
            Action::Fixup => lines.push(format!("fixup {}", step.id)),
            Action::Drop => lines.push(format!("drop {}", step.id)),
            Action::Reword => {
                let message = step.message.as_deref().unwrap_or_default().trim();
                if message.is_empty() {
                    return Err(Error::msg("message vide pour un commit à reformuler"));
                }
                let file = dir.join(format!("msg-{i}"));
                lines.push(format!("pick {}", step.id));
                lines.push(format!(
                    "exec git commit --amend --allow-empty --no-verify --quiet -F '{}'",
                    file.slash()
                ));
                messages.push((file, format!("{message}\n")));
            }
        }
    }
    Ok((lines.join("\n") + "\n", messages))
}

/// Lignes utiles de la sortie de Git à l'arrêt : les conflits (pas les astuces ni le reste).
fn conflict_lines(stdout: &str, stderr: &str) -> String {
    stdout
        .lines()
        .chain(stderr.lines())
        .filter(|l| l.contains("CONFLI"))
        .take(8)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Commits concernés, du plus ancien au plus récent (`base` exclu ; sans base : depuis la racine).
fn range(workdir: &Path, base: Option<&str>) -> Result<Vec<String>> {
    let range = base.map_or_else(|| "HEAD".to_string(), |b| format!("{b}..HEAD"));
    Ok(git(workdir, &["rev-list", "--reverse", &range], LOCAL_TIMEOUT)?
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect())
}

pub fn rebase(workdir: &Path, base: Option<&str>, steps: &[Step]) -> Result<RebaseOutcome> {
    let mut expected = range(workdir, base)?;
    let mut given: Vec<String> = steps.iter().map(|s| s.id.clone()).collect();
    expected.sort();
    given.sort();
    if expected != given {
        return Err(Error::msg(
            "la liste ne correspond plus aux commits de la branche (actualisez l'historique)",
        ));
    }
    if steps.iter().all(|s| s.action == Action::Drop) {
        return Err(Error::msg("au moins un commit doit être gardé"));
    }
    let git_dir = PathBuf::from(git(workdir, &["rev-parse", "--absolute-git-dir"], LOCAL_TIMEOUT)?.trim());
    let dir = git_dir.join("ideuh-rebase");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    let (todo, messages) = todo(steps, &dir)?;
    for (file, message) in &messages {
        std::fs::write(file, message)?;
    }
    let todo_file = dir.join("todo");
    std::fs::write(&todo_file, todo)?;

    let mut cmd = git_cmd(workdir);
    cmd.args(["rebase", "--interactive", "--autostash"]);
    match base {
        Some(b) => cmd.arg(b),
        None => cmd.arg("--root"),
    };
    // Git appelle « $GIT_SEQUENCE_EDITOR <fichier> » : on y copie notre liste. Squash : le
    // message combiné est gardé tel quel (GIT_EDITOR=true).
    cmd.env("GIT_SEQUENCE_EDITOR", format!("cp '{}'", todo_file.display()))
        .env("GIT_EDITOR", "true");
    let out = Run::new("git rebase", Duration::from_secs(600)).finish(cmd)?;
    if out.success {
        let _ = std::fs::remove_dir_all(&dir);
        return Ok(RebaseOutcome::Done);
    }
    if git_dir.join("rebase-merge").exists() {
        return Ok(RebaseOutcome::Stopped {
            message: conflict_lines(&out.stdout, &out.stderr),
        });
    }
    Err(Error::msg(format!("rebase impossible : {}", out.stderr.trim())))
}

#[tauri::command]
pub async fn git_rebase_interactive(
    root: String,
    base: Option<String>,
    steps: Vec<Step>,
    app: AppHandle,
) -> Result<RebaseOutcome> {
    let root = guard::check(&app, &root)?;
    blocking(move || rebase(&workdir(&root)?, base.as_deref(), &steps)).await
}

/// Reprend l'opération arrêtée (conflits résolus) : rebase, fusion, cherry-pick, revert.
#[tauri::command]
pub async fn git_continue(root: String, operation: String, app: AppHandle) -> Result<RebaseOutcome> {
    let root = guard::check(&app, &root)?;
    blocking(move || continue_operation(&workdir(&root)?, &operation)).await
}

pub fn continue_operation(workdir: &Path, operation: &str) -> Result<RebaseOutcome> {
    if !matches!(operation, "merge" | "rebase" | "cherry-pick" | "revert") {
        return Err(Error::msg(format!("opération inconnue : {operation}")));
    }
    let mut cmd = git_cmd(workdir);
    cmd.args([operation, "--continue"]).env("GIT_EDITOR", "true");
    let out = Run::new("git continue", Duration::from_secs(600)).finish(cmd)?;
    let git_dir = PathBuf::from(git(workdir, &["rev-parse", "--absolute-git-dir"], LOCAL_TIMEOUT)?.trim());
    let in_progress = git_dir.join("rebase-merge").exists();
    if out.success && !in_progress {
        let _ = std::fs::remove_dir_all(git_dir.join("ideuh-rebase"));
        return Ok(RebaseOutcome::Done);
    }
    if in_progress {
        // Nouveau conflit plus loin dans le rebase.
        return Ok(RebaseOutcome::Stopped {
            message: conflict_lines(&out.stdout, &out.stderr),
        });
    }
    Err(Error::msg(format!("impossible de continuer : {}", out.stderr.trim())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(action: Action, id: &str, message: Option<&str>) -> Step {
        Step {
            action,
            id: id.into(),
            message: message.map(Into::into),
        }
    }

    #[test]
    fn writes_the_todo_list() {
        let dir = Path::new("/r");
        let (todo, messages) = todo(
            &[
                step(Action::Pick, "aaaaaaa1", None),
                step(Action::Reword, "bbbbbbb2", Some("Nouveau titre\n\nCorps")),
                step(Action::Fixup, "ccccccc3", None),
                step(Action::Drop, "ddddddd4", None),
            ],
            dir,
        )
        .unwrap();
        assert_eq!(
            todo,
            "pick aaaaaaa1\npick bbbbbbb2\nexec git commit --amend --allow-empty --no-verify --quiet -F '/r/msg-1'\nfixup ccccccc3\ndrop ddddddd4\n"
        );
        assert_eq!(
            messages,
            [(PathBuf::from("/r/msg-1"), "Nouveau titre\n\nCorps\n".into())]
        );
        assert!(todo_err(&[step(Action::Squash, "aaaaaaa1", None)]));
        assert!(todo_err(&[
            step(Action::Drop, "aaaaaaa1", None),
            step(Action::Fixup, "bbbbbbb2", None)
        ]));
        assert!(todo_err(&[step(Action::Pick, "pas-un-hash", None)]));
        assert!(todo_err(&[step(Action::Reword, "aaaaaaa1", Some("  "))]));
    }

    fn todo_err(steps: &[Step]) -> bool {
        todo(steps, Path::new("/r")).is_err()
    }

    #[test]
    fn rebases_for_real() {
        let tmp = std::env::temp_dir().join(format!("ideuh-rebase-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        let run = |args: &[&str]| -> String {
            let out = std::process::Command::new("git")
                .current_dir(&tmp)
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@t")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@t")
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {args:?} : {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        run(&["init", "-q", "-b", "main"]);
        // Configuration locale : le rebase lancé par IDEuh n'a pas l'environnement du test.
        run(&["config", "user.name", "t"]);
        run(&["config", "user.email", "t@t"]);
        run(&["config", "commit.gpgsign", "false"]);
        for (file, msg) in [
            ("a", "base"),
            ("b", "ajout b"),
            ("c", "ajout c"),
            ("d", "ajout d"),
            ("e", "ajout e"),
        ] {
            std::fs::write(tmp.join(file), file).unwrap();
            run(&["add", file]);
            run(&["commit", "-q", "-m", msg]);
        }
        let ids: Vec<String> = run(&["rev-list", "--reverse", "HEAD"])
            .lines()
            .map(String::from)
            .collect();
        let base = ids[0].clone();
        // e avant d (réordonné), b reformulé, c fondu dans b, d supprimé.
        let steps = [
            step(Action::Reword, &ids[1], Some("b et c ensemble")),
            step(Action::Fixup, &ids[2], None),
            step(Action::Pick, &ids[4], None),
            step(Action::Drop, &ids[3], None),
        ];
        // Liste incomplète : refusée.
        assert!(rebase(&tmp, Some(&base), &steps[..3]).is_err());
        assert_eq!(rebase(&tmp, Some(&base), &steps).unwrap(), RebaseOutcome::Done);
        assert_eq!(run(&["log", "--format=%s"]), "ajout e\nb et c ensemble\nbase");
        assert!(tmp.join("c").exists() && !tmp.join("d").exists());

        // Conflit : deux commits qui modifient la même ligne, inversés.
        std::fs::write(tmp.join("a"), "un").unwrap();
        run(&["commit", "-q", "-am", "a vaut un"]);
        std::fs::write(tmp.join("a"), "deux").unwrap();
        run(&["commit", "-q", "-am", "a vaut deux"]);
        let ids: Vec<String> = run(&["rev-list", "--reverse", "HEAD~2..HEAD"])
            .lines()
            .map(String::from)
            .collect();
        let base = run(&["rev-parse", "HEAD~2"]);
        let swapped = [step(Action::Pick, &ids[1], None), step(Action::Pick, &ids[0], None)];
        assert!(matches!(
            rebase(&tmp, Some(&base), &swapped).unwrap(),
            RebaseOutcome::Stopped { .. }
        ));
        // Résolution, puis reprise (un second conflit attend le commit suivant).
        std::fs::write(tmp.join("a"), "deux").unwrap();
        run(&["add", "a"]);
        let mut outcome = continue_operation(&tmp, "rebase").unwrap();
        if matches!(outcome, RebaseOutcome::Stopped { .. }) {
            std::fs::write(tmp.join("a"), "un").unwrap();
            run(&["add", "a"]);
            outcome = continue_operation(&tmp, "rebase").unwrap();
        }
        assert_eq!(outcome, RebaseOutcome::Done);
        assert_eq!(run(&["log", "-2", "--format=%s"]), "a vaut un\na vaut deux");
        std::fs::remove_dir_all(tmp).unwrap();
    }
}
