//! Fusion laissée en cours par l'agent : terminée par IDEuh, ou refusée s'il reste des conflits.

use super::worktree::{WorkCommit, commit_work};
use crate::git_cli::{LOCAL_TIMEOUT, git};
use std::path::PathBuf;

/// Dépôt temporaire dont `topic` et `main` modifient la même ligne de `a.txt`, positionné sur
/// `topic` avec la fusion de `main` lancée (donc en conflit).
fn merging_repo() -> (PathBuf, impl Fn(&[&str]) -> String) {
    let dir = std::env::temp_dir().join(format!("ideuh-merge-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let d = dir.clone();
    let g = move |args: &[&str]| git(&d, args, LOCAL_TIMEOUT).unwrap();
    g(&["init", "-q", "-b", "main"]);
    g(&["config", "user.email", "t@t"]);
    g(&["config", "user.name", "T"]);
    g(&["config", "commit.gpgsign", "false"]);
    std::fs::write(dir.join("a.txt"), "base\n").unwrap();
    g(&["add", "-A"]);
    g(&["commit", "-qm", "init"]);
    g(&["checkout", "-qb", "topic"]);
    std::fs::write(dir.join("a.txt"), "topic\n").unwrap();
    g(&["commit", "-qam", "topic"]);
    g(&["checkout", "-q", "main"]);
    std::fs::write(dir.join("a.txt"), "main\n").unwrap();
    g(&["commit", "-qam", "main"]);
    g(&["checkout", "-q", "topic"]);
    assert!(git(&dir, &["merge", "main"], LOCAL_TIMEOUT).is_err());
    (dir, g)
}

#[test]
fn resolved_and_staged_merge_is_finished() {
    let (dir, g) = merging_repo();
    std::fs::write(dir.join("a.txt"), "resolu\n").unwrap();
    g(&["add", "a.txt"]);
    assert_eq!(commit_work(&dir, "travail").unwrap(), WorkCommit::MergeFinished);
    assert!(g(&["status", "--porcelain"]).trim().is_empty());
    let parents = g(&["log", "-1", "--format=%p"]);
    assert_eq!(
        parents.split_whitespace().count(),
        2,
        "commit de fusion attendu : {parents}"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn merge_with_remaining_conflicts_is_left_alone() {
    let (dir, g) = merging_repo();
    let head = g(&["rev-parse", "HEAD"]);
    match commit_work(&dir, "travail").unwrap() {
        WorkCommit::Unresolved(why) => assert!(why.contains("a.txt"), "{why}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(g(&["rev-parse", "HEAD"]), head);
    assert!(dir.join(".git/MERGE_HEAD").is_file());
    // Fichier indexé avec ses marqueurs : toujours refusé.
    g(&["add", "a.txt"]);
    assert!(matches!(
        commit_work(&dir, "travail").unwrap(),
        WorkCommit::Unresolved(_)
    ));
    assert_eq!(g(&["rev-parse", "HEAD"]), head);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn markers_in_unrelated_files_do_not_block_the_merge() {
    let (dir, g) = merging_repo();
    // Fichier versionné sans rapport avec la fusion, qui contient des marqueurs (documentation).
    std::fs::write(dir.join("doc.md"), "<<<<<<< exemple\n=======\n>>>>>>> fin\n").unwrap();
    std::fs::write(dir.join("a.txt"), "resolu\n").unwrap();
    g(&["add", "-A"]);
    assert_eq!(commit_work(&dir, "travail").unwrap(), WorkCommit::MergeFinished);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn plain_work_is_committed_once() {
    let (dir, g) = merging_repo();
    g(&["merge", "--abort"]);
    assert_eq!(commit_work(&dir, "rien").unwrap(), WorkCommit::Clean);
    std::fs::write(dir.join("b.txt"), "b").unwrap();
    assert_eq!(commit_work(&dir, "travail").unwrap(), WorkCommit::Committed);
    assert_eq!(g(&["log", "-1", "--format=%s"]).trim(), "travail");
    std::fs::remove_dir_all(dir).unwrap();
}
