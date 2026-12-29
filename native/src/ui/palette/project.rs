//! Commandes d'un projet à l'écran, sans raccourci par défaut : panneaux, Git, tâches,
//! conversations, analyse. Chacune passe par la vue qui sait la faire.

use gpui::{Action, App, Context, Entity, InteractiveElement, Window};
use gpui_component::WindowExt;
use gpui_component::dock::DockPlacement;
use gpui_component::notification::Notification;
use ideuh_core::claude_cli::{McpState, mcp_list};
use ideuh_core::core::executor;
use ideuh_core::platform::Slash;

use super::super::commands::{
    AbortGitOperation, CloseAllTabs, CommitAndPush, CompactConversation, FocusCommit,
    GenerateCommitMessage, GitFetch, GitPull, GitPush, HandoffConversation, HideView, NewTask,
    RecheckMcp, ResetLayout, ReviewRun, ShowBranches, ShowHistory, SleepServers, StartAnalysis,
    StashChanges, ToggleBottom, ToggleClaude, ToggleEditor, ToggleFiles, ToggleLeft, ToggleRight,
    ToggleTerminal, ToggleView,
};
use super::super::git::changes::ChangesView;
use super::super::git::conflicts::ask_abort;
use super::super::graph::flatten;
use super::super::i18n::{t, t_with};
use super::super::run;
use super::super::titlebar;
use super::super::workspace::{View, WorkspaceView};

type Run<A> = fn(&mut WorkspaceView, &A, &mut Window, &mut Context<WorkspaceView>);

fn on<A: Action, E: InteractiveElement>(
    element: E,
    project: &Entity<WorkspaceView>,
    run: Run<A>,
) -> E {
    let project = project.clone();
    element.on_action(move |action: &A, window, cx| {
        project.update(cx, |project, cx| run(project, action, window, cx));
    })
}

/// Montre les modifications, puis agit sur elles.
fn on_changes<A: Action, E: InteractiveElement>(
    element: E,
    project: &Entity<WorkspaceView>,
    run: fn(&mut ChangesView, &mut Window, &mut Context<ChangesView>),
) -> E {
    let project = project.clone();
    element.on_action(move |_: &A, window, cx| {
        let changes = project.read(cx).changes().clone();
        project.update(cx, |project, cx| project.show(View::Changes, window, cx));
        changes.update(cx, |changes, cx| run(changes, window, cx));
    })
}

pub fn listen<E: InteractiveElement>(element: E, project: &Entity<WorkspaceView>) -> E {
    let element = panels(element, project);
    let element = git(element, project);
    let element = on(element, project, |project, _: &NewTask, window, cx| {
        project.show(View::Tasks, window, cx);
        project
            .tasks()
            .update(cx, |tasks, cx| tasks.new_task(window, cx));
    });
    let element = on(element, project, |project, _: &ReviewRun, window, cx| {
        let tasks = project.tasks().read(cx);
        let Some(repo) = tasks.lists().runs.first().map(|run| run.repo.clone()) else {
            return;
        };
        run::review(project.workspace(), repo, window, cx);
    });
    let element = on(
        element,
        project,
        |project, _: &CompactConversation, _, cx| {
            project
                .conversations()
                .update(cx, |conversations, cx| conversations.compact(cx));
        },
    );
    let element = on(
        element,
        project,
        |project, _: &HandoffConversation, window, cx| {
            project.conversations().update(cx, |conversations, cx| {
                let Some(id) = conversations.target() else {
                    return;
                };
                match conversations.handoff_blocked(&id) {
                    Some(why) => window.push_notification(Notification::warning(why), cx),
                    None => conversations.start_handoff(&id, cx),
                }
            });
        },
    );
    let element = on(element, project, |project, _: &RecheckMcp, window, cx| {
        recheck_mcp(project, window, cx)
    });
    let element = on(element, project, |project, _: &CloseAllTabs, window, cx| {
        project
            .editor()
            .update(cx, |editor, cx| editor.close_all(window, cx));
    });
    let element = on(element, project, |project, _: &StartAnalysis, _, cx| {
        let editor = project.editor().read(cx);
        let lsp = editor.lsp().read(cx);
        if let Some(language) = editor.path().and_then(|path| lsp.startable(path)) {
            lsp.start_now(language);
        }
    });
    on(element, project, |project, _: &SleepServers, _, cx| {
        project.editor().read(cx).lsp().read(cx).sleep_all();
    })
}

fn panels<E: InteractiveElement>(element: E, project: &Entity<WorkspaceView>) -> E {
    let element = on(
        element,
        project,
        |project, ToggleView(view): &ToggleView, window, cx| toggle(project, *view, window, cx),
    );
    let element = on(element, project, |project, _: &ToggleFiles, window, cx| {
        toggle(project, View::Files, window, cx)
    });
    let element = on(element, project, |project, _: &ToggleClaude, window, cx| {
        toggle(project, View::Claude, window, cx)
    });
    let element = on(
        element,
        project,
        |project, _: &ToggleTerminal, window, cx| {
            toggle(project, View::Terminal, window, cx);
            // Affiché, il reçoit aussitôt la saisie.
            if project
                .layout()
                .read(cx)
                .arrangement()
                .is_shown(View::Terminal)
            {
                project
                    .terminals()
                    .update(cx, |terminals, cx| terminals.focus_active(window, cx));
            }
        },
    );
    let element = on(
        element,
        project,
        |project, HideView(view): &HideView, window, cx| {
            project
                .layout()
                .update(cx, |layout, cx| layout.hide(*view, window, cx));
        },
    );
    let element = on(element, project, |project, _: &ResetLayout, window, cx| {
        titlebar::ask_reset(project.layout(), window, cx)
    });
    let element = on(element, project, |project, _: &ToggleEditor, window, cx| {
        project.layout().update(cx, |layout, cx| {
            layout.toggle_hidden(View::Editor, window, cx)
        });
    });
    let element = on(element, project, |project, _: &ToggleLeft, window, cx| {
        zone(project, DockPlacement::Left, window, cx)
    });
    let element = on(element, project, |project, _: &ToggleBottom, window, cx| {
        zone(project, DockPlacement::Bottom, window, cx)
    });
    on(element, project, |project, _: &ToggleRight, window, cx| {
        zone(project, DockPlacement::Right, window, cx)
    })
}

fn toggle(project: &WorkspaceView, view: View, window: &mut Window, cx: &mut App) {
    project
        .layout()
        .update(cx, |layout, cx| layout.toggle(view, window, cx));
}

fn zone(project: &WorkspaceView, placement: DockPlacement, window: &mut Window, cx: &mut App) {
    project
        .layout()
        .update(cx, |layout, cx| layout.toggle_zone(placement, window, cx));
}

fn git<E: InteractiveElement>(element: E, project: &Entity<WorkspaceView>) -> E {
    let element = on_changes::<FocusCommit, _>(element, project, |changes, window, cx| {
        changes.focus_message(window, cx)
    });
    let element =
        on_changes::<GenerateCommitMessage, _>(element, project, |changes, window, cx| {
            changes.generate(window, cx)
        });
    let element = on_changes::<CommitAndPush, _>(element, project, |changes, window, cx| {
        changes.commit(true, window, cx)
    });
    let element = on_changes::<GitPush, _>(element, project, |changes, window, cx| {
        changes.push(false, window, cx)
    });
    let element = on_changes::<GitPull, _>(element, project, ChangesView::pull);
    let element = on_changes::<GitFetch, _>(element, project, ChangesView::fetch);
    let element = on_changes::<StashChanges, _>(element, project, ChangesView::stash_all);
    let element = on_changes::<ShowBranches, _>(element, project, |changes, window, cx| {
        changes.open_branches(window, cx)
    });
    let element = on(element, project, |project, _: &ShowHistory, window, cx| {
        project.show(View::History, window, cx)
    });
    on(
        element,
        project,
        |project, _: &AbortGitOperation, window, cx| {
            let git = project.changes().read(cx).git().clone();
            ask_abort(&git, window, cx);
        },
    )
}

/// Teste les serveurs MCP du projet et annonce combien répondent.
fn recheck_mcp(project: &WorkspaceView, window: &mut Window, cx: &mut App) {
    let workspace = project.workspace().read(cx);
    let Some(root) = workspace.root().map(Slash::slash) else {
        return;
    };
    let core = workspace.core().clone();
    window.push_notification(Notification::info(t("mcp.launching")), cx);
    let listing = executor::spawn(async move { mcp_list(&core, &root).await });
    window
        .spawn(cx, async move |cx| {
            let result = flatten(listing.await);
            let _ = cx.update(|window, cx| {
                let note = match result {
                    Ok(servers) if servers.is_empty() => Notification::info(t("mcp.none")),
                    Ok(servers) => {
                        let count = |state| servers.iter().filter(|s| s.state == state).count();
                        let ko = count(McpState::Failed);
                        let text = t_with(
                            "mcp.summary",
                            &[
                                ("ok", &count(McpState::Connected).to_string()),
                                ("ko", &ko.to_string()),
                            ],
                        );
                        match ko {
                            0 => Notification::success(text),
                            _ => Notification::warning(text),
                        }
                    }
                    Err(error) => {
                        Notification::error(t_with("mcp.errorTitle", &[("error", &error)]))
                    }
                };
                window.push_notification(note, cx);
            });
        })
        .detach();
}
