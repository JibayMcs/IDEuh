//! Ce que la palette propose selon l'état : une commande qui n'aurait rien à faire n'y est pas, et
//! une bascule dit dans quel sens elle va. Équivalent des `when` de `CommandPalette.tsx`.

use gpui::{App, SharedString};
use ideuh_core::git_model::messages::operation_label;

use super::super::commands::{
    AbortGitOperation, CloseAllTabs, CommitAndPush, CompactConversation, FocusCommit,
    GenerateCommitMessage, GitFetch, GitPull, GitPush, HandoffConversation, HideView, NewTask,
    ReviewRun, SetAnalysisMode, SetTheme, ShowBranches, ShowHistory, SleepServers, StartAnalysis,
    StashChanges, ToggleBypass, ToggleClaude, ToggleFiles, ToggleTerminal, ToggleView,
};
use super::super::i18n::{lang, t, t_with};
use super::super::titlebar;
use super::super::workspace::{View, WorkspaceView};
use crate::app;
use crate::app::commands::Command;

/// Titre sous lequel proposer une commande dont l'action est écoutée ; `None` si elle n'a rien à
/// faire maintenant.
pub fn offer(command: &Command, project: Option<&WorkspaceView>, cx: &App) -> Option<SharedString> {
    let action = command.action();
    let action = action.as_any();
    let settings = || app::state(cx).read(cx).core().settings.get();
    if let Some(SetTheme(theme)) = action.downcast_ref() {
        return (settings().appearance.theme != *theme).then(|| command.label());
    }
    if let Some(SetAnalysisMode(mode)) = action.downcast_ref() {
        return (settings().analysis.mode != *mode).then(|| command.label());
    }
    if action.is::<ToggleBypass>() {
        return Some(t(match titlebar::bypass(cx) {
            true => "palette.cmd.bypassOff",
            false => "palette.cmd.bypassOn",
        }));
    }
    // Sans projet à l'écran, les commandes d'un projet n'ont pas d'écouteur.
    let Some(project) = project else {
        return Some(command.label());
    };
    let toggled = match action.downcast_ref() {
        Some(ToggleView(view)) => Some(*view),
        None if action.is::<ToggleFiles>() => Some(View::Files),
        None if action.is::<ToggleClaude>() => Some(View::Claude),
        None if action.is::<ToggleTerminal>() => Some(View::Terminal),
        None => None,
    };
    let arrangement = project.layout().read(cx).arrangement();
    if let Some(view) = toggled {
        let key = match arrangement.is_shown(view) {
            true => "palette.cmd.collapseView",
            false => "palette.cmd.showView",
        };
        return Some(t_with(key, &[("view", &t(view.title()))]));
    }
    if let Some(HideView(view)) = action.downcast_ref() {
        return (!arrangement.is_hidden(*view)).then(|| command.label());
    }
    if action.is::<StartAnalysis>() {
        let editor = project.editor().read(cx);
        let language = editor.lsp().read(cx).startable(editor.path()?)?;
        return Some(t_with(
            "palette.cmd.startAnalysis",
            &[("language", language.name)],
        ));
    }
    let git = project.changes().read(cx).git().read(cx);
    if action.is::<AbortGitOperation>() {
        let operation = git.resumable()?;
        let key = match operation {
            "merge" => "palette.cmd.abortMerge",
            "rebase" => "palette.cmd.abortRebase",
            "cherry-pick" => "palette.cmd.abortCherryPick",
            "revert" => "palette.cmd.abortRevert",
            other => {
                let name = operation_label(other, lang());
                return Some(t_with(
                    "palette.cmd.abortOperation",
                    &[("operation", &name)],
                ));
            }
        };
        return Some(t(key));
    }
    let repo = git.status().is_repo;
    let conversations = project.conversations().read(cx);
    let offered = if action.is::<FocusCommit>()
        || action.is::<GenerateCommitMessage>()
        || action.is::<CommitAndPush>()
        || action.is::<GitPush>()
        || action.is::<GitFetch>()
        || action.is::<ShowBranches>()
        || action.is::<ShowHistory>()
    {
        repo
    } else if action.is::<GitPull>() {
        repo && git.status().upstream.is_some()
    } else if action.is::<StashChanges>() {
        repo && !git.changes().is_empty()
    } else if action.is::<NewTask>() {
        !git.repos().is_empty()
    } else if action.is::<ReviewRun>() {
        !project.tasks().read(cx).lists().runs.is_empty()
    } else if action.is::<CompactConversation>() {
        conversations.command_session().is_some()
    } else if action.is::<HandoffConversation>() {
        let target = conversations.target();
        target.is_some_and(|id| conversations.handoff_blocked(&id).is_none())
    } else if action.is::<CloseAllTabs>() {
        project.editor().read(cx).has_files() || project.center().read(cx).has_tabs()
    } else if action.is::<SleepServers>() {
        project.editor().read(cx).lsp().read(cx).is_running()
    } else {
        true
    };
    offered.then(|| command.label())
}
