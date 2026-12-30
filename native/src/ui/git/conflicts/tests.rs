use std::path::Path;
use std::process::Command;

use gpui::{AppContext, Entity, ParentElement, Styled, TestAppContext, VisualTestContext, div, px};
use gpui_component::WindowExt;
use ideuh_core::git_model::conflicts::{Choice, RegionKind, parse_conflicts};
use ideuh_core::platform::Slash;

use super::render::Stage;
use super::{ConflictsPage, Side, ask_abort, side_lines};
use crate::editor::Layer;
use crate::ui::git::changes::tests::{
    Opened, accept, confirm, frame, git, idle, lines, open, press, repository, wait,
};
use crate::ui::graph::tabs::CenterTabs;
use crate::ui::i18n::{t, t_with};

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

/// `main.rs` et `lib.rs` changent des deux côtés ; `un.txt` seulement dans la branche fusionnée.
fn merge_of(root: &Path, conflicted: &[&str]) {
    let write = |name: &str, text: &str| std::fs::write(root.join(name), text).unwrap();
    let body = |call: &str| format!("fn main() {{\n    {call}();\n}}\n");
    repository(root);
    for name in conflicted {
        write(name, &body("départ"));
    }
    write("un.txt", "un\n");
    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", "fichiers"]);
    git(root, &["checkout", "-q", "-b", "autre"]);
    for name in conflicted {
        write(name, &body("salut"));
    }
    write("un.txt", "un, modifié\n");
    git(root, &["commit", "-q", "-am", "eux"]);
    git(root, &["checkout", "-q", "main"]);
    for name in conflicted {
        write(name, &body("hello"));
    }
    git(root, &["commit", "-q", "-am", "nous"]);
    let merge = Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(["merge", "autre"])
        .output()
        .unwrap();
    assert!(!merge.status.success(), "la fusion s'arrête");
}

fn stage(page: &Entity<ConflictsPage>, cx: &mut VisualTestContext) -> Stage {
    page.read_with(cx, |p, cx| p.stage(p.shown.as_ref().unwrap(), cx))
}

/// Un seul conflit, et un fichier modifié sans conflit : plus de marqueur ne termine rien, seul
/// l'état relu par Git permet de continuer.
#[gpui::test]
fn one_conflict_is_settled_by_git_only(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", |root| merge_of(root, &["main.rs"]));
    let project = opened.git.clone();
    let main = root.join("main.rs");
    let step = |cx: &mut VisualTestContext| {
        project.read_with(cx, |g, _| super::ops::next_step(g).unwrap().to_string())
    };
    let why = |cx: &mut VisualTestContext| {
        project.read_with(cx, |g, _| super::blocked::reasons(g)[0].to_string())
    };
    assert!(step(cx).contains("main.rs") && why(cx).contains("main.rs"));
    let locked = project.read_with(cx, |g, _| super::commit_locked(g));
    assert!(locked.is_some());

    let page = shown(&opened, &main.slash(), cx);
    wait(cx, "conflit compté", |cx| {
        stage(&page, cx) == Stage::Conflicts(1)
    });
    assert_eq!(
        page.read_with(cx, |p, _| p.shown.as_ref().unwrap().incoming.clone()),
        Some("autre".into())
    );
    assert_eq!(
        project.read_with(cx, |g, _| g.resolving.clone()),
        Some(main.slash())
    );
    frame(cx);

    page.update_in(cx, |p, window, cx| p.accept(Choice::Both, window, cx));
    assert_eq!(stage(&page, cx), Stage::ToConfirm);
    assert!(step(cx).contains("main.rs"), "Git le voit toujours");
    project.update_in(cx, |g, window, cx| g.resume(window, cx));
    assert!(project.read_with(cx, |g, _| g.busy().is_none()));
    frame(cx);

    cx.run_until_parked();
    page.update_in(cx, |p, window, cx| p.mark_resolved(window, cx));
    wait(cx, "résolu d'après Git", |cx| {
        stage(&page, cx) == Stage::Settled
    });
    assert_eq!(
        std::fs::read_to_string(&main).unwrap(),
        "fn main() {\n    hello();\n    salut();\n}\n"
    );
    assert!(!step(cx).contains("main.rs"));
    // Le commit attend encore « Continuer ».
    assert!(
        project
            .read_with(cx, |g, _| super::commit_locked(g))
            .is_some()
    );
    frame(cx);
    wait(cx, "dépôt libre", |cx| {
        project.read_with(cx, |g, _| g.busy().is_none())
    });
    project.update_in(cx, |g, window, cx| g.resume(window, cx));
    wait(cx, "fusion terminée", |cx| {
        operation(&opened, cx).is_none()
    });
    assert!(
        project
            .read_with(cx, |g, _| super::commit_locked(g))
            .is_none()
    );
    frame(cx);
}

/// Deux conflits à la fois : le premier résolu mène au second, et ne permet pas de continuer.
#[gpui::test]
fn two_conflicted_files_are_resolved_one_after_the_other(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", |root| merge_of(root, &["lib.rs", "main.rs"]));
    let project = opened.git.clone();
    let (lib, main) = (root.join("lib.rs").slash(), root.join("main.rs").slash());
    let page = shown(&opened, &lib, cx);
    wait(cx, "conflit compté", |cx| {
        stage(&page, cx) == Stage::Conflicts(1)
    });
    frame(cx);
    page.update_in(cx, |p, window, cx| p.accept(Choice::Ours, window, cx));
    cx.run_until_parked();
    page.update_in(cx, |p, window, cx| p.mark_resolved(window, cx));
    wait(cx, "fichier suivant", |cx| {
        page.read_with(cx, |p, _| p.shown.as_ref().unwrap().path == main)
            && stage(&page, cx) == Stage::Conflicts(1)
    });
    assert_eq!(
        project.read_with(cx, |g, _| g.resolving.clone()),
        Some(main)
    );
    wait(cx, "dépôt libre", |cx| {
        project.read_with(cx, |g, _| g.busy().is_none())
    });
    project.update_in(cx, |g, window, cx| g.resume(window, cx));
    assert!(project.read_with(cx, |g, _| g.busy().is_none()));
    assert_eq!(operation(&opened, cx).as_deref(), Some("merge"));
}

/// Enregistrement impossible : le fichier n'est pas marqué résolu, et le texte reste.
#[gpui::test]
fn a_failed_save_resolves_nothing(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", |root| merge_of(root, &["main.rs"]));
    let main = root.join("main.rs");
    let page = shown(&opened, &main.slash(), cx);
    wait(cx, "conflit compté", |cx| {
        stage(&page, cx) == Stage::Conflicts(1)
    });
    page.update_in(cx, |p, window, cx| p.accept(Choice::Theirs, window, cx));
    cx.run_until_parked();
    // Un dossier à la place du fichier : l'écriture échoue, quels que soient les droits.
    std::fs::remove_file(&main).unwrap();
    std::fs::create_dir(&main).unwrap();
    std::fs::write(main.join("x"), "x").unwrap();
    page.update_in(cx, |p, window, cx| p.mark_resolved(window, cx));
    for _ in 0..20 {
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let staged = git(&root, &["ls-files", "--unmerged", "main.rs"]);
    assert!(!staged.is_empty(), "toujours en conflit pour Git");
    assert_eq!(operation(&opened, cx).as_deref(), Some("merge"));
    let editor = opened.editor(cx);
    assert!(editor.read_with(cx, |e, _| e.is_dirty(&main)));
}

/// La page qui explique le blocage suit l'état Git.
#[gpui::test]
fn the_blocked_commit_is_explained(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", |root| merge_of(root, &["lib.rs", "main.rs"]));
    let editor = opened.editor(cx);
    let workspace = opened.git.read_with(cx, |g, _| g.workspace().clone());
    let tabs = cx.update(|window, cx| cx.new(|cx| CenterTabs::new(workspace, editor, window, cx)));
    opened.view.update(cx, |v, cx| v.explain(cx));
    cx.run_until_parked();
    let page = tabs.read_with(cx, |t, _| t.active_page().map(String::from));
    assert_eq!(page.as_deref(), Some("commit-bloque"));
    let title = |cx: &mut VisualTestContext| tabs.read_with(cx, |t, _| t.active_title().unwrap());
    assert_eq!(title(cx), t("native.git.operation.title.merge"));
    let reasons =
        |cx: &mut VisualTestContext| opened.git.read_with(cx, |g, _| super::blocked::reasons(g));
    assert_eq!(reasons(cx).len(), 3);
    assert!(reasons(cx)[0].contains('2'));
    git(&root, &["merge", "--abort"]);
    wait(cx, "fusion abandonnée", |cx| {
        operation(&opened, cx).is_none()
    });
    assert_eq!(reasons(cx).len(), 1);
    // Son onglet suit : la fusion n'est plus en cours.
    assert_eq!(title(cx), t("native.git.operation.none"));
}

/// L'onglet des conflits nomme le fichier montré, et la ligne repérée est celle de l'onglet affiché.
#[gpui::test]
fn the_tab_names_the_file_and_the_row_follows_the_tab(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", |root| merge_of(root, &["lib.rs", "main.rs"]));
    let editor = opened.editor(cx);
    let workspace = opened.git.read_with(cx, |g, _| g.workspace().clone());
    let tabs =
        cx.update(|window, cx| cx.new(|cx| CenterTabs::new(workspace, editor.clone(), window, cx)));
    let [lib, main, un] = ["lib.rs", "main.rs", "un.txt"].map(|name| root.join(name).slash());
    let viewed = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        opened
            .git
            .read_with(cx, |g, _| g.viewed().map(String::from))
    };
    let title = |cx: &mut VisualTestContext| tabs.read_with(cx, |t, _| t.active_title().unwrap());
    let conflict = |name: &str| t_with("native.git.conflicts.tab", &[("name", name)]);
    let show = |path: &str, cx: &mut VisualTestContext| {
        opened.view.update(cx, |v, cx| v.show(path, cx));
    };
    for (path, name) in [(&main, "main.rs"), (&lib, "lib.rs")] {
        show(path, cx);
        assert_eq!(viewed(cx).as_ref(), Some(path));
        assert_eq!(title(cx), conflict(name));
    }
    show(&un, cx);
    assert_eq!(viewed(cx), Some(un.clone()));
    // Un autre onglet, sans rien ouvrir ni fermer.
    editor.update_in(cx, |e, window, cx| {
        e.request_open(root.join("un.txt"), window, cx);
    });
    assert_eq!(viewed(cx), None);
    show(&un, cx);
    assert_eq!(viewed(cx), Some(un));
    tabs.update_in(cx, |t, window, cx| t.close_active(window, cx));
    assert_eq!(viewed(cx), Some(lib), "l'onglet voisin prend la place");
    show(&main, cx);
    cx.run_until_parked();
    git(&root, &["merge", "--abort"]);
    wait(cx, "onglet fermé", |cx| {
        tabs.read_with(cx, |t, _| t.active_page().is_none())
    });
}

/// Opération finie ou abandonnée : l'onglet se ferme, sauf tant qu'un texte n'est pas enregistré ;
/// il porte alors le nom du fichier.
#[gpui::test]
fn the_tab_closes_once_the_operation_is_over(cx: &mut TestAppContext) {
    let (opened, root, cx) = open(cx, "exit 1", |root| merge_of(root, &["main.rs"]));
    let main = root.join("main.rs");
    let editor = opened.editor(cx);
    let workspace = opened.git.read_with(cx, |g, _| g.workspace().clone());
    let tabs =
        cx.update(|window, cx| cx.new(|cx| CenterTabs::new(workspace, editor.clone(), window, cx)));
    cx.update(|_, cx| super::open(&opened.git, &editor, Some(main.slash()), cx));
    wait(cx, "fichier lu", |cx| {
        editor.read_with(cx, |e, _| e.state(&main).is_some())
    });
    editor.update_in(cx, |e, window, cx| {
        e.replace_text(&main, "résolu à moitié\n", window, cx);
    });
    cx.run_until_parked();
    git(&root, &["merge", "--abort"]);
    let title = |cx: &mut VisualTestContext| tabs.read_with(cx, |t, _| t.active_title());
    wait(cx, "onglet renommé", |cx| {
        title(cx).is_some_and(|title| title == "main.rs")
    });
    assert!(editor.read_with(cx, |e, _| e.is_dirty(&main)));

    // Enregistré : plus rien à perdre, il se ferme.
    editor.update_in(cx, |e, window, cx| e.save_path(&main, window, cx));
    wait(cx, "onglet fermé", |cx| title(cx).is_none());
}
