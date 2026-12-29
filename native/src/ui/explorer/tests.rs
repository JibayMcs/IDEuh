//! L'arbre dans la fenêtre d'un projet, à la souris. Jamais de presse-papiers ici : ce serait
//! celui de l'utilisateur (il est testé par le cœur, sur un serveur X à part).

use gpui::{
    ExternalPaths, FileDropEvent, Modifiers, Pixels, Point, TestAppContext, VisualTestContext,
    point,
};

use gpui_component::WindowExt;

use super::*;
use crate::ui::search::tests::{Project, open_in_editor, open_project, wait};

fn explorer(project: &Project, cx: &mut VisualTestContext) -> Entity<ExplorerView> {
    let view = project
        .view
        .read_with(cx, |view, _| view.explorer().clone());
    wait(cx, "arbre dessiné", |cx| {
        view.read_with(cx, |view, _| {
            let list = view.scroll.0.borrow().base_handle.bounds();
            let read = view.tree.as_ref().is_some_and(|tree| tree.rows().len() > 1);
            (read && list.size.height > px(0.)).then_some(())
        })
    });
    view
}

/// Milieu de la ligne d'un élément.
fn row_of(view: &Entity<ExplorerView>, path: &str, cx: &mut VisualTestContext) -> Point<Pixels> {
    wait(cx, path, |cx| {
        view.read_with(cx, |view, _| {
            let row = view.tree.as_ref()?.position(path)?;
            let list = view.scroll.0.borrow().base_handle.clone();
            let top = list.bounds().origin + list.offset();
            Some(top + point(px(60.), px((row as f32 + 0.5) * ROW_HEIGHT)))
        })
    })
}

fn drag(from: Point<Pixels>, to: Point<Pixels>, cx: &mut VisualTestContext) {
    let (left, none) = (MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_down(from, left, none);
    cx.simulate_mouse_move(from + point(px(8.), px(0.)), left, none);
    cx.simulate_mouse_move(to, left, none);
}

fn drop_at(at: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
}

fn wait_for(what: &str, check: impl Fn() -> bool, cx: &mut VisualTestContext) {
    wait(cx, what, |_| check().then_some(()));
}

#[gpui::test]
fn an_entry_is_moved_by_dragging_it(cx: &mut TestAppContext) {
    let files = [("a.txt", "a\n"), ("dossier/b.txt", "b\n"), ("z.txt", "z\n")];
    let (project, cx) = open_project(cx, &files);
    let (root, view) = (project.root.clone(), explorer(&project, cx));
    let at = |name: &str| root.join(name).slash();
    open_in_editor(&project, "a.txt", cx);

    let (file, dir) = (
        row_of(&view, &at("a.txt"), cx),
        row_of(&view, &at("dossier"), cx),
    );
    drag(file, dir, cx);
    assert_eq!(
        view.update(cx, |view, cx| view.drop_target(cx).map(String::from)),
        Some(at("dossier"))
    );
    // Resté au-dessus : le dossier se déplie.
    wait(cx, "déplié au survol", |cx| {
        view.read_with(cx, |view, _| {
            view.tree
                .as_ref()?
                .position(&at("dossier/b.txt"))
                .map(|_| ())
        })
    });
    drop_at(dir, cx);
    wait_for("déplacé", || root.join("dossier/a.txt").is_file(), cx);
    assert!(!root.join("a.txt").exists());
    // Le fichier ouvert et l'arbre suivent.
    let editor = project.view.read_with(cx, |view, _| view.editor().clone());
    wait(cx, "onglet suivi", |cx| {
        editor.read_with(cx, |editor, _| {
            (editor.path() == Some(&*root.join("dossier/a.txt"))).then_some(())
        })
    });
    row_of(&view, &at("dossier/a.txt"), cx);

    // Un dossier ne va pas dans lui-même.
    let (dir, inside) = (
        row_of(&view, &at("dossier"), cx),
        row_of(&view, &at("dossier/b.txt"), cx),
    );
    drag(dir, inside, cx);
    assert!(view.update(cx, |view, cx| view.drop_target(cx).is_none()));
    drop_at(inside, cx);
    cx.run_until_parked();
    assert!(root.join("dossier/b.txt").is_file());

    // Un nom déjà pris est refusé, et rien n'est écrasé.
    std::fs::write(root.join("dossier/z.txt"), "autre\n").unwrap();
    let (file, dir) = (
        row_of(&view, &at("z.txt"), cx),
        row_of(&view, &at("dossier"), cx),
    );
    drag(file, dir, cx);
    drop_at(dir, cx);
    wait(cx, "refus annoncé", |cx| {
        cx.update(|window, cx| (!window.notifications(cx).is_empty()).then_some(()))
    });
    assert_eq!(std::fs::read_to_string(root.join("z.txt")).unwrap(), "z\n");
    let kept = std::fs::read_to_string(root.join("dossier/z.txt")).unwrap();
    assert_eq!(kept, "autre\n");
}

#[gpui::test]
fn pasting_a_cut_file_with_unsaved_changes_is_refused(cx: &mut TestAppContext) {
    let files = [("a.txt", "a\n"), ("dossier/b.txt", "b\n")];
    let (project, cx) = open_project(cx, &files);
    let (root, view) = (project.root.clone(), explorer(&project, cx));
    open_in_editor(&project, "a.txt", cx);
    let editor = project.view.read_with(cx, |view, _| view.editor().clone());
    let state = editor.read_with(cx, |editor, _| editor.active_state().cloned().unwrap());
    state.update_in(cx, |state, window, cx| state.insert("modifié", window, cx));
    wait(cx, "modification vue", |cx| {
        editor.read_with(cx, |editor, _| editor.is_modified().then_some(()))
    });

    // Le presse-papiers n'est pas touché : la suite du collage reçoit ce qu'il dirait.
    let (cut, dir) = (root.join("a.txt").slash(), root.join("dossier").slash());
    view.update_in(cx, |view, window, cx| {
        view.paste_cut(dir, vec![cut], &[], window, cx)
    });
    cx.run_until_parked();
    cx.update(|window, cx| assert_eq!(window.notifications(cx).len(), 1));
    assert!(root.join("a.txt").is_file());
    assert!(!root.join("dossier/a.txt").exists());
}

#[gpui::test]
fn files_dropped_from_outside_are_copied(cx: &mut TestAppContext) {
    let files = [("a.txt", "a\n"), ("dossier/a.txt", "b\n")];
    let (project, cx) = open_project(cx, &files);
    let (root, view) = (project.root.clone(), explorer(&project, cx));
    let outside = tempfile::tempdir().unwrap();
    let source = outside.path().join("a.txt");
    std::fs::write(&source, "dehors\n").unwrap();

    let position = row_of(&view, &root.join("dossier").slash(), cx);
    let paths = ExternalPaths([source.clone()].into_iter().collect());
    cx.simulate_event(FileDropEvent::Entered { position, paths });
    cx.simulate_event(FileDropEvent::Pending { position });
    cx.simulate_event(FileDropEvent::Submit { position });
    wait_for(
        "copié",
        || std::fs::read_dir(root.join("dossier")).unwrap().count() == 2,
        cx,
    );
    let kept = std::fs::read_to_string(root.join("dossier/a.txt")).unwrap();
    assert_eq!(kept, "b\n");
    assert!(source.is_file());
}

#[gpui::test]
fn paths_are_ignored_and_the_tree_folds(cx: &mut TestAppContext) {
    let files = [("a/b/c.txt", "c\n"), ("journal.log", ""), ("prive.txt", "")];
    let (project, cx) = open_project(cx, &files);
    let (root, view) = (project.root.clone(), explorer(&project, cx));
    let at = |name: &str| root.join(name).slash();
    let init = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&root)
        .status();
    assert!(init.unwrap().success());
    view.update(cx, |view, cx| view.refresh_git(cx));
    wait(cx, "dépôt trouvé", |cx| {
        view.read_with(cx, |view, _| (view.repos.len() == 1).then_some(()))
    });

    let read = |name: &str| std::fs::read_to_string(root.join(name)).unwrap_or_default();
    for (name, local) in [("journal.log", false), ("prive.txt", true)] {
        view.update_in(cx, |view, window, cx| {
            view.ignore(at(name), local, window, cx)
        });
        wait(cx, name, |cx| {
            view.read_with(cx, |view, _| {
                let entry = view.tree.as_ref()?.entry(&at(name))?;
                entry.ignored.then_some(())
            })
        });
    }
    assert!(read(".gitignore").contains("journal.log"));
    assert!(!read(".gitignore").contains("prive.txt"));
    assert!(read(".git/info/exclude").contains("prive.txt"));

    // Révélé depuis un onglet : l'arbre se déplie jusqu'au fichier.
    project
        .workspace
        .update(cx, |_, cx| cx.emit(RevealInTree(root.join("a/b/c.txt"))));
    row_of(&view, &at("a/b/c.txt"), cx);
    view.read_with(cx, |view, _| {
        let cursor = view.tree.as_ref().unwrap().cursor();
        assert_eq!(cursor, Some(at("a/b/c.txt").as_str()));
    });
    assert!(view.update_in(cx, |view, window, _| view.focus.is_focused(window)));
    view.update(cx, |view, cx| view.collapse_all(cx));
    view.read_with(cx, |view, _| {
        let tree = view.tree.as_ref().unwrap();
        assert!(tree.position(&at("a/b")).is_none() && tree.position(&at("a")).is_some());
    });
}

/// « Ouvrir le diff » n'est proposé que pour un fichier modifié.
#[gpui::test]
fn a_changed_file_has_a_diff_to_open(cx: &mut TestAppContext) {
    let (project, cx) = open_project(cx, &[("a.txt", "a\n"), ("b.txt", "")]);
    let root = project.root.clone();
    let view = explorer(&project, cx);
    let editor = project.view.read_with(cx, |view, _| view.editor().clone());
    let file = root.join("a.txt");
    assert!(!editor.read_with(cx, |editor, cx| editor.has_diff(&file, cx)));
    let init = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&root)
        .status();
    assert!(init.unwrap().success());
    // Comme après « Ajouter au .gitignore » : les états Git sont relus.
    wait(cx, "modification vue", |cx| {
        view.update(cx, |_, cx| cx.emit(IgnoreChanged));
        editor.read_with(cx, |editor, cx| editor.has_diff(&file, cx).then_some(()))
    });
    editor.update(cx, |editor, cx| editor.show_diff(&file, cx));
    let center = project.view.read_with(cx, |view, _| view.center().clone());
    wait(cx, "diff affiché", |cx| {
        center.read_with(cx, |center, _| {
            center.active_page()?.contains("a.txt").then_some(())
        })
    });
}

/// L'onglet du projet montre son logo.
#[gpui::test]
fn the_project_tab_has_its_icon(cx: &mut TestAppContext) {
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"/>"#;
    let (project, cx) = open_project(cx, &[("icon.svg", svg)]);
    let icons = project.main.read_with(cx, |main, _| main.icons());
    let image = wait(cx, "icône lue", |cx| {
        icons.read_with(cx, |icons, _| icons.icon(&project.root.slash()).cloned())
    });
    assert_eq!(image.format(), gpui::ImageFormat::Svg);
}
