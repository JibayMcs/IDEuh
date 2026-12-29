use std::path::Path;
use std::process::Command;

use gpui::{AppContext, Entity, ParentElement, Styled, TestAppContext, VisualTestContext, div, px};
use gpui_component::WindowExt;
use ideuh_core::git_model::conflicts::{Choice, RegionKind, parse_conflicts};
use ideuh_core::platform::Slash;

use super::{ConflictsPage, Side, ask_abort, side_lines};
use crate::editor::Layer;
use crate::ui::git::changes::tests::{
    Opened, accept, confirm, frame, git, idle, lines, open, press, repository, wait,
};
use crate::ui::graph::tabs::CenterTabs;

/// Fusion arrêtée : `a.txt` change des deux côtés aux lignes 2 et 8, `b.txt` est supprimé par la
/// branche fusionnée.
pub(in crate::ui::git) fn stopped_merge(root: &Path) {
    repository(root);
    let write = |name: &str, text: String| std::fs::write(root.join(name), text).unwrap();
    write("b.txt", "b\n".into());
    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", "b"]);
    git(root, &["checkout", "-q", "-b", "autre"]);
    write("a.txt", lines(&[(2, "eux"), (8, "eux aussi")]));
    git(root, &["rm", "-q", "b.txt"]);
    git(root, &["commit", "-q", "-am", "eux"]);
    git(root, &["checkout", "-q", "main"]);
    write("a.txt", lines(&[(2, "nous"), (8, "nous aussi")]));
    write("b.txt", "b modifié\n".into());
    git(root, &["commit", "-q", "-am", "nous"]);
    let merge = Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(["merge", "autre"])
        .output()
        .unwrap();
    assert!(!merge.status.success(), "la fusion s'arrête");
}

fn shown(opened: &Opened, path: &str, cx: &mut VisualTestContext) -> Entity<ConflictsPage> {
    let (project, editor) = (opened.git.clone(), opened.editor(cx));
    let path = Some(path.to_string());
    let page = cx.update(|window, cx| {
        let page = cx.new(|cx| ConflictsPage::new(project, editor, path, window, cx));
        let view = page.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            dialog.child(div().w(px(900.)).h(px(400.)).child(view.clone()))
        });
        page
    });
    wait(cx, "versions lues", |cx| {
        page.read_with(cx, |p, _| {
            p.shown.as_ref().is_some_and(|s| s.sides.is_some())
        })
    });
    page
}

fn operation(opened: &Opened, cx: &mut VisualTestContext) -> Option<String> {
    opened
        .git
        .read_with(cx, |g, _| g.status().operation.clone())
}

#[test]
fn a_side_shows_the_same_lines_as_the_conflict() {
    let text = "a\n<<<<<<< HEAD\nnous\n=======\neux\neux 2\n>>>>>>> autre\nb\nb\n<<<<<<< HEAD\n=======\nnous\n>>>>>>> autre\nc";
    let blocks = parse_conflicts(text);
    let text: Vec<&str> = text.split('\n').collect();
    let find = |index, kind, side: &str| {
        let side: Vec<&str> = side.split('\n').collect();
        side_lines(&text, &blocks, index, kind, &side)
    };
    let (ours, theirs) = ("a\nnous\nb\nb\nc", "a\neux\neux 2\nb\nb\nnous\nc");
    assert_eq!(find(0, RegionKind::Ours, ours), 2..3);
    assert_eq!(find(0, RegionKind::Theirs, theirs), 2..4);
    // Rien de notre côté : la place, après la ligne qui précède.
    assert_eq!(find(1, RegionKind::Ours, ours), 5..5);
    assert_eq!(find(1, RegionKind::Theirs, theirs), 6..7);
}

/// Fermer la page demande confirmation tant qu'une résolution n'est pas marquée.
#[gpui::test]
fn closing_an_unfinished_resolution_is_confirmed(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", stopped_merge);
    let file = root.join("a.txt");
    let editor = opened.editor(cx);
    let workspace = opened.git.read_with(cx, |g, _| g.workspace().clone());
    let tabs =
        cx.update(|window, cx| cx.new(|cx| CenterTabs::new(workspace, editor.clone(), window, cx)));
    let show = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| super::open(&opened.git, &editor, Some(file.slash()), cx));
        wait(cx, "page ouverte", |cx| {
            tabs.read_with(cx, |t, _| t.active_page() == Some("conflits"))
                && editor.read_with(cx, |e, _| e.state(&file).is_some())
        });
    };
    let close = |cx: &mut VisualTestContext| {
        assert!(tabs.update_in(cx, |t, window, cx| t.close_active(window, cx)));
    };
    let closed = |cx: &mut VisualTestContext| tabs.read_with(cx, |t, _| t.active_page().is_none());
    let asked = |cx: &mut VisualTestContext| cx.update(|window, cx| window.has_active_dialog(cx));

    // Rien de commencé : rien à demander.
    show(cx);
    close(cx);
    assert!(closed(cx) && !asked(cx));

    show(cx);
    editor.update_in(cx, |e, window, cx| {
        e.replace_text(&file, "résolu à moitié\n", window, cx);
    });
    cx.run_until_parked();
    close(cx);
    frame(cx);
    press(cx, "escape");
    assert!(!closed(cx) && !asked(cx));
    close(cx);
    confirm(cx);
    wait(cx, "page fermée", closed);
    // Le texte reste dans l'éditeur.
    assert!(editor.read_with(cx, |e, _| e.is_dirty(&file)));
}

#[gpui::test]
fn a_merge_is_resolved_then_continued(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", stopped_merge);
    let (a, b) = (root.join("a.txt"), root.join("b.txt"));
    let project = &opened.git;
    let conflicted = |cx: &mut VisualTestContext| -> Vec<String> {
        project.read_with(cx, |g, _| {
            g.conflicted().map(|c| c.rel_path.clone()).collect()
        })
    };
    assert_eq!(operation(&opened, cx).as_deref(), Some("merge"));
    assert_eq!(conflicted(cx), ["a.txt", "b.txt"]);

    let page = shown(&opened, &a.slash(), cx);
    let left = |cx: &mut VisualTestContext| {
        page.read_with(cx, |p, _| p.shown.as_ref().unwrap().blocks.len())
    };
    wait(cx, "conflits comptés", |cx| left(cx) == 2);
    // Une fois dessinés, les trois textes montrent le conflit.
    wait(cx, "conflit montré", |cx| {
        frame(cx);
        page.read_with(cx, |p, _| !p.shown.as_ref().unwrap().reveal)
    });
    let colored = page.read_with(cx, |p, _| {
        let shown = p.shown.as_ref().unwrap();
        [&shown.ours, &shown.theirs].map(|side| side.marks(Layer::Conflicts)[0].line)
    });
    assert_eq!(colored, [2, 2]);
    let editor = opened.editor(cx);
    wait(cx, "conflits colorés", |cx| {
        !editor.read_with(cx, |e, _| e.marks(&a, Layer::Conflicts).is_empty())
    });

    // Reprendre est refusé tant qu'il reste des conflits, marquer résolu aussi.
    project.update_in(cx, |g, window, cx| g.resume(window, cx));
    assert!(project.read_with(cx, |g, _| g.busy().is_none()));
    assert!(!page.read_with(cx, |p, cx| p.can_resolve(cx)));

    // Le second d'abord, puis le premier ; rien n'est écrit avant « marquer résolu ».
    page.update(cx, |p, cx| p.go(true, cx));
    page.update_in(cx, |p, window, cx| p.accept(Choice::Both, window, cx));
    assert_eq!(left(cx), 1);
    page.update_in(cx, |p, window, cx| p.accept(Choice::Theirs, window, cx));
    assert_eq!(left(cx), 0);
    assert!(std::fs::read_to_string(&a).unwrap().contains("<<<<<<<"));
    cx.run_until_parked();
    page.update_in(cx, |p, window, cx| p.mark_resolved(window, cx));
    wait(cx, "a.txt résolu", |cx| conflicted(cx) == ["b.txt"]);
    let resolved = lines(&[(2, "eux"), (8, "nous aussi\neux aussi")]);
    assert_eq!(std::fs::read_to_string(&a).unwrap(), resolved);

    // Le suivant est montré ; la branche fusionnée l'a supprimé.
    wait(cx, "fichier suivant", |cx| {
        page.read_with(cx, |p, _| {
            let shown = p.shown.as_ref().unwrap();
            shown.path == b.slash() && shown.sides.as_ref().is_some_and(|s| s.theirs.is_none())
        })
    });
    frame(cx);
    // Versions pas encore lues : rien n'est proposé.
    let front = |cx: &mut VisualTestContext| cx.update(|window, cx| window.active_dialog(cx));
    let before = front(cx);
    let sides = page.update_in(cx, |p, window, cx| {
        let sides = p.shown.as_mut().unwrap().sides.take();
        p.take_all(Side::Theirs, window, cx);
        sides
    });
    assert_eq!(front(cx), before);
    page.update(cx, |p, _| p.shown.as_mut().unwrap().sides = sides);
    page.update_in(cx, |p, window, cx| p.take_all(Side::Theirs, window, cx));
    accept(cx);
    wait(cx, "b.txt résolu", |cx| conflicted(cx).is_empty());
    assert!(!b.exists());

    wait(cx, "dépôt libre", |cx| {
        project.read_with(cx, |g, _| g.busy().is_none())
    });
    project.update_in(cx, |g, window, cx| g.resume(window, cx));
    wait(cx, "fusion terminée", |cx| {
        operation(&opened, cx).is_none()
    });
    assert_eq!(
        git(&root, &["log", "-1", "--format=%P"]).split(' ').count(),
        2
    );
    assert_eq!(git(&root, &["status", "--porcelain"]), "");
    frame(cx);
}

#[gpui::test]
fn an_operation_is_abandoned_after_a_question(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", stopped_merge);
    let project = opened.git.clone();
    // Une résolution commencée et pas enregistrée est annoncée.
    let file = root.join("a.txt");
    let text = |cx: &mut VisualTestContext| {
        project.read_with(cx, |g, cx| super::ops::abort_text(g, "merge", cx))
    };
    assert!(!text(cx).contains("a.txt"));
    opened.edit(&file, "résolu à moitié\n", cx);
    assert!(text(cx).contains("a.txt"));
    let ask = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| ask_abort(&project, window, cx));
    };
    // Entrée seule garde l'opération.
    ask(cx);
    frame(cx);
    frame(cx);
    press(cx, "enter");
    assert_eq!(operation(&opened, cx).as_deref(), Some("merge"));

    let before = opened.revision(cx);
    ask(cx);
    accept(cx);
    idle(cx, &opened.git, before);
    assert_eq!(operation(&opened, cx), None);
    let text = std::fs::read_to_string(root.join("a.txt")).unwrap();
    assert_eq!(text, lines(&[(2, "nous"), (8, "nous aussi")]));
}

/// Un autre dossier affiché : le fichier montré n'est plus à lui, et la résolution commencée reste
/// protégée.
#[gpui::test]
fn a_resolution_survives_a_change_of_folder(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", |root| {
        stopped_merge(&root.join("api"));
        repository(&root.join("front"));
    });
    let file = root.join("api/a.txt");
    let page = shown(&opened, &file.slash(), cx);
    let editor = opened.editor(cx);
    let select = |repo: &str, cx: &mut VisualTestContext| {
        opened.git.update(cx, |g, cx| g.select(repo, cx));
        wait(cx, repo, |cx| {
            opened
                .git
                .read_with(cx, |g, _| g.is_read() && g.active() == Some(repo))
        });
    };
    let in_progress = |cx: &mut VisualTestContext| page.read_with(cx, |p, cx| p.in_progress(cx));
    let front = |cx: &mut VisualTestContext| cx.update(|window, cx| window.active_dialog(cx));

    select("front", cx);
    assert!(!in_progress(cx));
    let before = front(cx);
    page.update_in(cx, |p, window, cx| p.take_all(Side::Ours, window, cx));
    assert_eq!(front(cx), before);

    select("api", cx);
    wait(cx, "fichier lu", |cx| {
        editor.read_with(cx, |e, _| e.state(&file).is_some())
    });
    editor.update_in(cx, |e, window, cx| {
        e.replace_text(&file, "résolu à moitié\n", window, cx);
    });
    wait(cx, "résolution commencée", in_progress);
    select("front", cx);
    assert!(in_progress(cx));
}
