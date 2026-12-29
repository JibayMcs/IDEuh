//! La fenêtre des réglages sans affichage : lecture, saisie et écriture dans un fichier temporaire.

use std::time::{Duration, Instant};

use gpui::{AppContext, TestAppContext};
use gpui_component::Root;
use ideuh_core::core::AppPaths;
use ideuh_core::settings::{Settings, SettingsState};

use super::SettingsView;
use crate::app::AppState;

#[gpui::test]
fn changes_are_written_without_losing_anything(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let base = tempfile::tempdir().unwrap();
    let file = base.path().join("settings.toml");
    std::fs::write(&file, "[editor]\nreglage_inconnu = \"gardé\"\n").unwrap();
    let mut settings = Settings::default();
    settings.analysis.index = false;
    let (core, requests) =
        crate::app::core(AppPaths::under(base.path()), SettingsState::new(settings));
    let state = cx.update(|cx| {
        gpui_component::init(cx);
        let state = AppState::start(core.clone(), requests, cx);
        state.update(cx, |state, _| state.set_settings_file(file.clone()));
        state
    });
    let mut view = None;
    let window = cx.add_window(|window, cx| {
        let settings = cx.new(|cx| SettingsView::new(state.clone(), window, cx));
        view = Some(settings.clone());
        Root::new(settings, window, cx)
    });
    let view = view.unwrap();
    let type_in = |id: &'static str, text: &str, cx: &mut TestAppContext| {
        let text = text.to_string();
        window
            .update(cx, |_, window, cx| {
                view.update(cx, |view, cx| {
                    let input = view.inputs[id].state.clone();
                    input.update(cx, |input, cx| input.set_value(text, window, cx));
                });
            })
            .unwrap();
    };
    type_in("editor.font_size", "99", cx);
    type_in("terminal.shell", "/bin/fish", cx);
    type_in("tasks.memory_max", "beaucoup", cx);
    window
        .update(cx, |_, window, cx| {
            view.update(cx, |view, cx| view.commit_all(window, cx));
        })
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        cx.run_until_parked();
        let s = core.settings.get();
        if s.editor.font_size == 32 && s.terminal.shell == "/bin/fish" {
            break;
        }
        assert!(Instant::now() < deadline, "réglages non enregistrés");
        std::thread::sleep(Duration::from_millis(10));
    }
    // Hors bornes ramené, saisie refusée remplacée par la valeur en place.
    view.read_with(cx, |view, cx| {
        assert_eq!(view.inputs["editor.font_size"].state.read(cx).value(), "32");
        assert_eq!(view.inputs["tasks.memory_max"].state.read(cx).value(), "");
    });
    assert_eq!(core.settings.get().tasks.memory_max, "");
    let written = std::fs::read_to_string(&file).unwrap();
    assert!(written.contains("reglage_inconnu = \"gardé\""), "{written}");
    assert!(written.contains("shell = \"/bin/fish\""), "{written}");
}
