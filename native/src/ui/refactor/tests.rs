//! Renommage textuel de bout en bout, aperçu périmé et annulation, sans affichage.

use gpui::TestAppContext;
use ideuh_core::lsp_client::position::{Position, Range, TextEdit};
use ideuh_core::lsp_client::types::FileEdit;
use ideuh_core::refactor::Plan;

use super::*;
use crate::ui::search::tests::{open_in_editor, open_project, wait};

#[test]
fn words_and_languages() {
    let text = "let été_2 = $x;";
    assert_eq!(word_at(text, 4).as_deref(), Some("été_2"));
    // Juste après le mot, comme un curseur en fin de saisie.
    assert_eq!(word_at(text, 11).as_deref(), Some("été_2"));
    assert_eq!(word_at(text, 15).as_deref(), Some("$x"));
    assert_eq!(word_at("a  b", 2), None);
    assert_eq!(same_language_globs(Path::new("a.rs")), "*.rs");
    assert!(same_language_globs(Path::new("a.ts")).contains("*.jsx"));
    assert_eq!(same_language_globs(Path::new("Makefile")), "");
}

#[gpui::test]
fn textual_rename_is_previewed_applied_and_undone(cx: &mut TestAppContext) {
    let a = "fn vieux() {}\nfn main() { vieux(); }\n";
    let (project, cx) = open_project(
        cx,
        &[
            ("a.rs", a),
            ("b.rs", "use a::vieux;\n"),
            ("c.rs", "vieux();\n"),
            ("notes.md", "vieux\n"),
        ],
    );
    let read = |name: &str| std::fs::read_to_string(project.root.join(name)).unwrap();
    // Un autre onglet, que l'éditeur n'affiche pas.
    open_in_editor(&project, "c.rs", cx);
    open_in_editor(&project, "a.rs", cx);
    let editor = project.view.read_with(cx, |view, _| view.editor().clone());
    editor.update_in(cx, |editor, window, cx| editor.go_to(1, 5, window, cx));
    let refactor = project
        .view
        .read_with(cx, |view, _| view.refactor().clone());
    let text = |name: &str, cx: &mut gpui::VisualTestContext| {
        let path = project.root.join(name);
        editor.read_with(cx, |e, cx| {
            e.state(&path).unwrap().read(cx).value().to_string()
        })
    };

    cx.simulate_keystrokes("f2");
    cx.run_until_parked();
    let input = refactor
        .read_with(cx, |view, _| view.name_input().cloned())
        .expect("nouveau nom demandé");
    input.update_in(cx, |input, window, cx| input.set_value("neuf", window, cx));
    cx.simulate_keystrokes("enter");
    let files = wait(cx, "aperçu", |cx| {
        refactor.read_with(cx, |view, _| view.plan().map(Plan::touched_paths))
    });
    // Le fichier courant d'abord ; les autres langages sont laissés.
    assert_eq!(
        files,
        ["a.rs", "b.rs", "c.rs"].map(|name| project.root.join(name))
    );
    cx.simulate_keystrokes("ctrl-enter");
    wait(cx, "appliqué", |cx| {
        refactor.read_with(cx, |view, _| (!view.is_open()).then_some(()))
    });
    // Les fichiers ouverts sont modifiés dans l'éditeur, les autres sur le disque.
    assert_eq!(text("a.rs", cx), a.replace("vieux", "neuf"));
    assert_eq!(text("c.rs", cx), "neuf();\n");
    assert!(editor.read_with(cx, |e, _| e.is_modified()));
    assert!(editor.read_with(cx, |e, _| e.is_dirty(&project.root.join("c.rs"))));
    assert_eq!(read("c.rs"), "vieux();\n");
    assert_eq!(read("a.rs"), a);
    assert_eq!(read("b.rs"), "use a::neuf;\n");
    assert_eq!(read("notes.md"), "vieux\n");

    refactor.update_in(cx, |view, window, cx| view.undo(window, cx));
    wait(cx, "annulé", |cx| {
        refactor.read_with(cx, |view, _| (!view.busy).then_some(()))
    });
    assert_eq!(text("a.rs", cx), a);
    assert_eq!(text("c.rs", cx), "vieux();\n");
    assert_eq!(read("b.rs"), "use a::vieux;\n");
}

#[gpui::test]
fn a_stale_preview_changes_nothing(cx: &mut TestAppContext) {
    let (project, cx) = open_project(cx, &[("a.rs", "vieux\n")]);
    let path = project.root.join("a.rs");
    let refactor = project
        .view
        .read_with(cx, |view, _| view.refactor().clone());
    let plan = Plan {
        title: "essai".into(),
        steps: vec![FileEdit::Edit {
            path: path.clone(),
            version: None,
            edits: vec![TextEdit {
                range: Range::new(Position::new(0, 0), Position::new(0, 5)),
                new_text: "neuf".into(),
            }],
        }],
        textual: false,
    };
    project
        .workspace
        .update(cx, |_, cx| cx.emit(PreviewRefactor(plan)));
    wait(cx, "aperçu", |cx| {
        refactor.read_with(cx, |view, _| view.plan().map(|_| ()))
    });
    std::fs::write(&path, "autre\n").unwrap();
    refactor.update_in(cx, |view, window, cx| view.apply(window, cx));
    wait(cx, "refusé", |cx| {
        refactor.read_with(cx, |view, _| (!view.busy).then_some(()))
    });
    assert!(refactor.read_with(cx, |view, _| view.is_open()));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "autre\n");
    cx.simulate_keystrokes("escape");
    assert!(!refactor.read_with(cx, |view, _| view.is_open()));
}

/// Remplace « vieux », au début de chaque fichier.
fn replace_first_word(paths: &[PathBuf]) -> Plan {
    let edit = |path: &PathBuf| FileEdit::Edit {
        path: path.clone(),
        version: None,
        edits: vec![TextEdit {
            range: Range::new(Position::new(0, 0), Position::new(0, 5)),
            new_text: "neuf".into(),
        }],
    };
    Plan {
        title: "essai".into(),
        steps: paths.iter().map(edit).collect(),
        textual: false,
    }
}

/// Le disque est écrit hors du fil principal, qui ne fait que les changements des onglets. Écrire
/// dans l'un d'eux avant son tour annule tout.
#[gpui::test]
fn typing_during_the_operation_cancels_it(cx: &mut TestAppContext) {
    let files = [("a.rs", "vieux\n"), ("b.rs", "vieux\n")];
    let (project, cx) = open_project(cx, &files);
    open_in_editor(&project, "b.rs", cx);
    let [a, b] = ["a.rs", "b.rs"].map(|name| project.root.join(name));
    let refactor = project
        .view
        .read_with(cx, |view, _| view.refactor().clone());
    let editor = project.view.read_with(cx, |view, _| view.editor().clone());
    let text = |cx: &mut gpui::VisualTestContext| {
        editor.read_with(cx, |e, cx| {
            e.state(&b).unwrap().read(cx).value().to_string()
        })
    };
    let on_disk = |path: &Path| std::fs::read_to_string(path).unwrap();
    let start = |cx: &mut gpui::VisualTestContext| {
        let plan = replace_first_word(&[a.clone(), b.clone()]);
        refactor.update_in(cx, |view, window, cx| {
            view.apply_now(plan, None, window, cx);
            assert!(view.busy);
        });
    };
    start(cx);
    // Sans le fil principal, le premier fichier s'écrit ; le second attend son tour.
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while on_disk(&a) != "neuf\n" {
        assert!(std::time::Instant::now() < limit, "jamais écrit");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    editor.update_in(cx, |e, window, cx| {
        assert_eq!(e.state(&b).unwrap().read(cx).value(), "vieux\n");
        e.replace_text(&b, "saisie\n", window, cx);
    });
    wait(cx, "abandonné", |cx| {
        refactor.read_with(cx, |view, _| (!view.busy).then_some(()))
    });
    assert_eq!(on_disk(&a), "vieux\n");
    assert_eq!(text(cx), "saisie\n");

    // Sans rien toucher, il aboutit ; une seconde demande pendant ce temps est refusée.
    editor.update_in(cx, |e, window, cx| {
        e.replace_text(&b, "vieux\n", window, cx);
    });
    start(cx);
    refactor.update_in(cx, |view, window, cx| view.undo(window, cx));
    wait(cx, "appliqué", |cx| {
        refactor.read_with(cx, |view, _| (!view.busy).then_some(()))
    });
    assert_eq!((on_disk(&a), text(cx)), ("neuf\n".into(), "neuf\n".into()));
    assert_eq!(on_disk(&b), "vieux\n");
}

/// Un fichier ouvert suit son renommage, et les éditions qui le visent ensuite.
#[gpui::test]
fn open_files_follow_a_rename(cx: &mut TestAppContext) {
    let (project, cx) = open_project(cx, &[("a.rs", "vieux\n")]);
    open_in_editor(&project, "a.rs", cx);
    let [a, b] = ["a.rs", "b.rs"].map(|name| project.root.join(name));
    let refactor = project
        .view
        .read_with(cx, |view, _| view.refactor().clone());
    let editor = project.view.read_with(cx, |view, _| view.editor().clone());
    let mut plan = replace_first_word(std::slice::from_ref(&b));
    let rename = FileEdit::Rename {
        from: a.clone(),
        to: b.clone(),
        overwrite: false,
        ignore_if_exists: false,
    };
    plan.steps.insert(0, rename);
    refactor.update_in(cx, |view, window, cx| {
        view.apply_now(plan, None, window, cx)
    });
    wait(cx, "appliqué", |cx| {
        refactor.read_with(cx, |view, _| (!view.busy).then_some(()))
    });
    assert!(!a.exists());
    assert_eq!(std::fs::read_to_string(&b).unwrap(), "vieux\n");
    editor.read_with(cx, |e, cx| {
        assert_eq!(e.path(), Some(&*b));
        assert_eq!(e.state(&b).unwrap().read(cx).value(), "neuf\n");
    });
}
