//! Plan du fichier et état de l'index, dans une fenêtre sans affichage.

use gpui::TestAppContext;
use ideuh_core::core::{CoreEvent, ProjectEvent};
use ideuh_core::index::IndexStatus;

use super::{IndexIndicator, status_text};
use crate::ui::search::tests::{open_in_editor, open_project, wait};

#[gpui::test]
fn outline_jumps_to_the_symbol_and_the_index_is_followed(cx: &mut TestAppContext) {
    let source = "struct Zed;\n\nfn alpha() {}\n";
    let (project, cx) = open_project(cx, &[("a.rs", source)]);
    open_in_editor(&project, "a.rs", cx);
    let tools = project.main.read_with(cx, |main, _| main.tools());

    cx.simulate_keystrokes("ctrl-f12");
    let outline = tools
        .read_with(cx, |tools, _| tools.picker())
        .expect("plan du fichier");
    wait(cx, "plan analysé", |cx| {
        (outline.read_with(cx, |p, _| p.labels()) == ["Zed", "alpha"]).then_some(())
    });
    cx.simulate_input("alp");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let editor = project.view.read_with(cx, |view, _| view.editor().clone());
    let cursor = editor.read_with(cx, |editor, cx| {
        let state = editor.active_state().unwrap();
        state.read(cx).cursor_position()
    });
    assert_eq!(cursor.line, 2);

    let indicator = cx.update(|_, cx| IndexIndicator::new(&project.workspace, cx));
    wait(cx, "état initial", |cx| {
        indicator.read_with(cx, |i, _| {
            i.status().is_some_and(|s| s.disabled).then_some(())
        })
    });
    let status = IndexStatus {
        disabled: false,
        truncated: false,
        max_files: 10,
        indexing: true,
        done: 1,
        total: 2,
        files: 1,
        symbols: 4,
    };
    let event = CoreEvent::Project {
        root: project.root.clone(),
        event: ProjectEvent::IndexStatus(status.clone()),
    };
    project.workspace.update(cx, |_, cx| cx.emit(event));
    cx.run_until_parked();
    assert_eq!(
        indicator.read_with(cx, |i, _| i.text()),
        status_text(&status)
    );
}
