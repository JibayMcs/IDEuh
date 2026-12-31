//! Commandes d'un projet à l'écran, sans raccourci par défaut : panneaux, Git, tâches,
//! conversations, analyse. Chacune passe par la vue qui sait la faire.

use gpui::{Action, App, Context, Entity, InteractiveElement, Window};
use gpui_component::WindowExt;
use gpui_component::dock::DockPlacement;
use gpui_component::notification::Notification;

use super::super::commands::{
    AbortGitOperation, CloseAllTabs, CommitAndPush, CompactConversation, FocusCommit,
    GenerateCommitMessage, GitFetch, GitPull, GitPush, HandoffConversation, HideView, NewTask,
    RecheckMcp, ResetLayout, ReviewRun, ShowBranches, ShowHistory, ShowSkills, SleepServers,
    StartAnalysis, StashChanges, ToggleBottom, ToggleClaude, ToggleEditor, ToggleFiles, ToggleLeft,
    ToggleRight, ToggleTerminal, ToggleView,
};
use super::super::git::changes::ChangesView;
use super::super::git::conflicts::ask_abort;
use super::super::run;
use super::super::skills;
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
    let element = on(element, project, |project, _: &ShowSkills, _, cx| {
        skills::open(project.workspace(), project.editor(), cx);
    });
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
    let element = on(element, project, |project, _: &RecheckMcp, _, cx| {
        project.mcp().update(cx, |mcp, cx| mcp.check(cx));
    });
    let element = on(element, project, |project, _: &CloseAllTabs, window, cx| {
        project
            .center()
            .update(cx, |center, cx| center.close_all(window, cx));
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
