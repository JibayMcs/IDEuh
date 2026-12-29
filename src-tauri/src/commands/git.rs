//! Commandes Git : lecture (`git`), écriture (`git_cli`), rebase (`git_rebase`) et dépôts du
//! projet (`repos`).

use tauri::State;

use ideuh_core::core::Core;
use ideuh_core::error::Result;
use ideuh_core::fs::FileContent;
use ideuh_core::git::{self, Blame, BranchInfo, CommitFile, CommitInfo, GitStatus, Ignored, StashInfo};
use ideuh_core::git_cli::{self, ConflictSides, Generated, Hunk, PartialFile};
use ideuh_core::git_rebase::{self, RebaseOutcome, Step};
use ideuh_core::repos::{self, RepoRef};

#[tauri::command]
pub async fn git_status(root: String, core: State<'_, Core>) -> Result<GitStatus> {
    git::git_status(&core, &root).await
}

#[tauri::command]
pub async fn git_head_content(root: String, path: String, core: State<'_, Core>) -> Result<Option<FileContent>> {
    git::git_head_content(&core, &root, path).await
}

#[tauri::command]
pub async fn git_ignore_path(path: String, local: bool, core: State<'_, Core>) -> Result<Ignored> {
    git::git_ignore_path(&core, path, local).await
}

#[tauri::command]
pub async fn git_branches(root: String, core: State<'_, Core>) -> Result<Vec<BranchInfo>> {
    git::git_branches(&core, &root).await
}

#[tauri::command]
pub async fn git_log(
    root: String,
    skip: usize,
    limit: usize,
    path: Option<String>,
    rev: Option<String>,
    core: State<'_, Core>,
) -> Result<Vec<CommitInfo>> {
    git::git_log(&core, &root, skip, limit, path, rev).await
}

#[tauri::command]
pub async fn git_commit_files(root: String, id: String, core: State<'_, Core>) -> Result<Vec<CommitFile>> {
    git::git_commit_files(&core, &root, id).await
}

#[tauri::command]
pub async fn git_file_at(
    root: String,
    rev: String,
    path: String,
    core: State<'_, Core>,
) -> Result<Option<FileContent>> {
    git::git_file_at(&core, &root, rev, path).await
}

#[tauri::command]
pub async fn git_stash_list(root: String, core: State<'_, Core>) -> Result<Vec<StashInfo>> {
    git::git_stash_list(&core, &root).await
}

#[tauri::command]
pub async fn git_blame(root: String, path: String, core: State<'_, Core>) -> Result<Blame> {
    git::git_blame(&core, &root, path).await
}

#[tauri::command]
pub async fn git_hunks(root: String, path: String, core: State<'_, Core>) -> Result<Vec<Hunk>> {
    git_cli::git_hunks(&core, &root, path).await
}

#[tauri::command]
pub async fn git_revert_hunk(root: String, path: String, hunk: Hunk, core: State<'_, Core>) -> Result<()> {
    git_cli::git_revert_hunk(&core, &root, path, hunk).await
}

#[tauri::command]
pub async fn git_commit(
    root: String,
    message: String,
    paths: Vec<String>,
    amend: bool,
    partial: Option<Vec<PartialFile>>,
    core: State<'_, Core>,
) -> Result<String> {
    git_cli::git_commit(&core, &root, message, paths, amend, partial).await
}

#[tauri::command]
pub async fn git_last_message(root: String, core: State<'_, Core>) -> Result<String> {
    git_cli::git_last_message(&core, &root).await
}

#[tauri::command]
pub async fn git_rollback(root: String, paths: Vec<String>, core: State<'_, Core>) -> Result<()> {
    git_cli::git_rollback(&core, &root, paths).await
}

#[tauri::command]
pub async fn git_push(root: String, force: bool, core: State<'_, Core>) -> Result<String> {
    git_cli::git_push(&core, &root, force).await
}

#[tauri::command]
pub async fn git_pull(root: String, core: State<'_, Core>) -> Result<String> {
    git_cli::git_pull(&core, &root).await
}

#[tauri::command]
pub async fn git_fetch(root: String, core: State<'_, Core>) -> Result<()> {
    git_cli::git_fetch(&core, &root).await
}

#[tauri::command]
pub async fn git_fetch_background(root: String, core: State<'_, Core>) -> Result<bool> {
    git_cli::git_fetch_background(&core, &root).await
}

#[tauri::command]
pub async fn git_checkout(root: String, name: String, remote: bool, core: State<'_, Core>) -> Result<()> {
    git_cli::git_checkout(&core, &root, name, remote).await
}

#[tauri::command]
pub async fn git_branch_create(
    root: String,
    name: String,
    start: Option<String>,
    checkout: bool,
    core: State<'_, Core>,
) -> Result<()> {
    git_cli::git_branch_create(&core, &root, name, start, checkout).await
}

#[tauri::command]
pub async fn git_branch_rename(root: String, old: String, new: String, core: State<'_, Core>) -> Result<()> {
    git_cli::git_branch_rename(&core, &root, old, new).await
}

#[tauri::command]
pub async fn git_branch_delete(root: String, name: String, force: bool, core: State<'_, Core>) -> Result<()> {
    git_cli::git_branch_delete(&core, &root, name, force).await
}

#[tauri::command]
pub async fn git_merge(root: String, name: String, core: State<'_, Core>) -> Result<String> {
    git_cli::git_merge(&core, &root, name).await
}

#[tauri::command]
pub async fn git_revert(root: String, id: String, core: State<'_, Core>) -> Result<String> {
    git_cli::git_revert(&core, &root, id).await
}

#[tauri::command]
pub async fn git_cherry_pick(root: String, id: String, core: State<'_, Core>) -> Result<String> {
    git_cli::git_cherry_pick(&core, &root, id).await
}

#[tauri::command]
pub async fn git_tag_create(
    root: String,
    name: String,
    id: String,
    message: String,
    core: State<'_, Core>,
) -> Result<()> {
    git_cli::git_tag_create(&core, &root, name, id, message).await
}

#[tauri::command]
pub async fn git_tag_delete(root: String, name: String, core: State<'_, Core>) -> Result<()> {
    git_cli::git_tag_delete(&core, &root, name).await
}

#[tauri::command]
pub async fn git_tag_push(root: String, name: String, core: State<'_, Core>) -> Result<()> {
    git_cli::git_tag_push(&core, &root, name).await
}

#[tauri::command]
pub async fn git_conflict_sides(root: String, path: String, core: State<'_, Core>) -> Result<ConflictSides> {
    git_cli::git_conflict_sides(&core, &root, path).await
}

#[tauri::command]
pub async fn git_take_side(
    root: String,
    path: String,
    side: String,
    allow_delete: Option<bool>,
    core: State<'_, Core>,
) -> Result<()> {
    // Sans confirmation explicite de l'interface, rien n'est supprimé.
    git_cli::git_take_side(&core, &root, path, side, allow_delete.unwrap_or(false)).await
}

#[tauri::command]
pub async fn git_mark_resolved(root: String, path: String, core: State<'_, Core>) -> Result<()> {
    git_cli::git_mark_resolved(&core, &root, path).await
}

#[tauri::command]
pub async fn git_abort(root: String, operation: String, core: State<'_, Core>) -> Result<()> {
    git_cli::git_abort(&core, &root, operation).await
}

#[tauri::command]
pub async fn git_stash_push(
    root: String,
    message: String,
    include_untracked: bool,
    core: State<'_, Core>,
) -> Result<()> {
    git_cli::git_stash_push(&core, &root, message, include_untracked).await
}

#[tauri::command]
pub async fn git_stash_action(root: String, index: usize, action: String, core: State<'_, Core>) -> Result<()> {
    git_cli::git_stash_action(&core, &root, index, action).await
}

#[tauri::command]
pub async fn git_generate_message(
    root: String,
    paths: Vec<String>,
    amend: bool,
    core: State<'_, Core>,
) -> Result<Generated> {
    git_cli::git_generate_message(&core, &root, paths, amend).await
}

#[tauri::command]
pub fn git_generate_cancel(root: String) {
    git_cli::git_generate_cancel(&root)
}

#[tauri::command]
pub async fn git_rebase_interactive(
    root: String,
    base: Option<String>,
    steps: Vec<Step>,
    core: State<'_, Core>,
) -> Result<RebaseOutcome> {
    git_rebase::git_rebase_interactive(&core, &root, base, steps).await
}

#[tauri::command]
pub async fn git_continue(root: String, operation: String, core: State<'_, Core>) -> Result<RebaseOutcome> {
    git_rebase::git_continue(&core, &root, operation).await
}

#[tauri::command]
pub async fn repo_list(root: String, core: State<'_, Core>) -> Result<Vec<RepoRef>> {
    repos::repo_list(&core, &root).await
}
