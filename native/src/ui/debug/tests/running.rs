//! Lancer sans déboguer, arrêter, et éditer `run.toml`, de la palette au fichier.

use gpui::Focusable;
use gpui_component::WindowExt;
use ideuh_core::run;

use super::*;
use crate::ui::commands::{EditRunConfigs, RunWithoutDebugging, StopRun};

const RUN_TOML: &str = r#"
[[config]]
id = "serveur"
name = "Serveur"
command = "echo dir-$(basename \"$PWD\")-$ESSAI; sleep 60"
cwd = "web"
env = { ESSAI = "transmis" }
"#;

#[gpui::test]
fn a_configuration_runs_stops_and_is_edited(cx: &mut TestAppContext) {
    let files = [
        (".ideuh/run.toml", RUN_TOML),
        ("web/index.js", ""),
        ("outil.sh", "#!/bin/sh\n"),
    ];
    let (bench, cx) = open(&files, &[], cx);
    // Détecté seulement s'il est exécutable.
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    std::fs::set_permissions(bench.root.join("outil.sh"), mode).unwrap();
    let terminals = bench.project.read_with(cx, |p, _| p.terminals().clone());
    let running = |cx: &mut VisualTestContext| bench.debug.read_with(cx, |d, _| d.running);
    let active = |cx: &mut VisualTestContext| {
        terminals.read_with(cx, |t, cx| t.is_run_active("serveur", cx))
    };
    let dispatch = |action: Box<dyn gpui::Action>, cx: &mut VisualTestContext| {
        cx.update(|window, cx| window.dispatch_action(action, cx));
        cx.run_until_parked();
    };
    bench.editor.update_in(cx, |_, window, cx| {
        window.focus(&bench.debug.focus_handle(cx), cx);
    });

    // Les configurations ne sont pas encore lues : la demande attend leur lecture.
    dispatch(Box::new(RunWithoutDebugging), cx);
    wait(cx, "lancée", |cx| running(cx).then_some(()));
    let shown =
        |cx: &mut VisualTestContext| terminals.read_with(cx, |t, cx| t.run_contents("serveur", cx));
    wait(cx, "dossier et variables", |cx| {
        shown(cx)?.contains("dir-web-transmis").then_some(())
    });

    dispatch(Box::new(StopRun), cx);
    wait(cx, "arrêtée", |cx| {
        (!running(cx) && !active(cx)).then_some(())
    });

    // Relancée dans le même onglet ; arrêtée avant même d'avoir démarré, elle ne part pas.
    let count = terminals.read_with(cx, |t, _| t.tab_count());
    dispatch(Box::new(RunWithoutDebugging), cx);
    assert_eq!(terminals.read_with(cx, |t, _| t.tab_count()), count);
    wait(cx, "relancée", |cx| running(cx).then_some(()));
    terminals.update(cx, |t, cx| t.stop_run("serveur", cx));
    wait(cx, "arrêtée de nouveau", |cx| {
        (!running(cx)).then_some(())
    });

    // L'éditeur relit le fichier avant de s'ouvrir.
    dispatch(Box::new(EditRunConfigs), cx);
    let editor = wait(cx, "éditeur", |cx| {
        bench.debug.read_with(cx, |d, _| d.editor_dialog.clone())
    });
    assert!(cx.update(|window, cx| window.has_active_dialog(cx)));

    // Ajouter, copier un programme détecté, supprimer : rien n'est écrit avant d'enregistrer.
    editor.update_in(cx, |e, window, cx| {
        e.add(None, window, cx);
        e.save(window, cx);
    });
    let refused = editor.read_with(cx, |e, _| e.error.is_some());
    assert!(refused, "une configuration sans commande est refusée");
    assert_eq!(run::saved(&bench.root).unwrap().len(), 1);
    editor.update_in(cx, |e, window, cx| {
        e.remove(1, window, cx);
        let script = e.detected[0].clone();
        e.add(Some(&script), window, cx);
        e.env
            .update(cx, |input, cx| input.set_value("A=1\nB=deux", window, cx));
        e.remove(0, window, cx);
        e.save(window, cx);
    });
    let saved = wait(cx, "enregistrées", |cx| {
        let open = cx.update(|window, cx| window.has_active_dialog(cx));
        (!open).then(|| run::saved(&bench.root).unwrap())
    });
    assert_eq!(saved.len(), 1);
    assert_eq!(
        (saved[0].name.as_str(), saved[0].command.as_str()),
        ("outil.sh", "./outil.sh")
    );
    assert_eq!(saved[0].env.len(), 2);
}
