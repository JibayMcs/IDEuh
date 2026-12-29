//! La fenêtre des réglages sans affichage : lecture, saisie et écriture dans un fichier temporaire.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{AppContext, Entity, TestAppContext, VisualTestContext, Window};
use gpui_component::Root;
use ideuh_core::core::{AppPaths, Core};
use ideuh_core::settings::{DEFAULT_COMMIT_PROMPT, Settings, SettingsState};

use super::fields::Section;
use super::ladder::Ladder;
use super::{SettingsView, keys};
use crate::app::AppState;
use crate::app::commands::COMMANDS;
use crate::app::commands::keymap::Keymap;
use crate::ui::search::tests::{open_project, wait};

struct Bench {
    _base: tempfile::TempDir,
    file: PathBuf,
    core: Core,
    view: Entity<SettingsView>,
}

impl Bench {
    /// Les réglages seuls dans une fenêtre, sur un fichier temporaire qui contient `text`.
    fn open<'a>(text: &str, cx: &'a mut TestAppContext) -> (Self, &'a mut VisualTestContext) {
        cx.executor().allow_parking();
        let base = tempfile::tempdir().unwrap();
        let file = base.path().join("settings.toml");
        std::fs::write(&file, text).unwrap();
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
            let settings = cx.new(|cx| SettingsView::new(state, window, cx));
            view = Some(settings.clone());
            Root::new(settings, window, cx)
        });
        let bench = Self {
            _base: base,
            file,
            core,
            view: view.unwrap(),
        };
        (
            bench,
            VisualTestContext::from_window(window.into(), cx).into_mut(),
        )
    }

    fn update(
        &self,
        cx: &mut VisualTestContext,
        change: impl FnOnce(&mut SettingsView, &mut Window, &mut gpui::Context<SettingsView>),
    ) {
        self.view.update_in(cx, change);
        cx.run_until_parked();
    }

    /// Attend que les réglages du cœur, donc le fichier, soient ceux attendus.
    fn wait(&self, cx: &mut VisualTestContext, what: &str, ready: impl Fn(&Settings) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            cx.run_until_parked();
            if ready(&self.core.settings.get()) {
                return;
            }
            assert!(Instant::now() < deadline, "non enregistré : {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Le fichier contient chacune de ces lignes.
    fn assert_written(&self, lines: &[&str]) {
        let written = std::fs::read_to_string(&self.file).unwrap();
        for line in lines {
            assert!(written.lines().any(|l| l == *line), "{line}\n{written}");
        }
    }
}

#[gpui::test]
fn changes_are_written_without_losing_anything(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::open("[editor]\nreglage_inconnu = \"gardé\"\n", cx);
    bench.update(cx, |view, window, cx| {
        for (id, text) in [
            ("editor.font_size", "99"),
            ("terminal.shell", "/bin/fish"),
            ("tasks.memory_max", "beaucoup"),
            ("claude.args", "--model sonnet\n\n --effort high"),
            ("claude.handoff_timeout_min", "500"),
            ("git.commit_model", "haiku"),
            ("git.commit_prompt", "Une ligne.\nUne autre."),
            ("files.watch_exclude", "target\nsortie"),
            ("analysis.idle_stop_minutes", "3"),
        ] {
            view.inputs[id].type_in(text, window, cx);
        }
        view.languages.paths["rust"].type_in("/opt/rust-analyzer", window, cx);
        view.commit_all(window, cx);
    });
    bench.wait(cx, "champs saisis", |s| {
        s.lsp.get("rust").unwrap().system_path == "/opt/rust-analyzer"
    });
    // Hors bornes ramené, saisie refusée remplacée par la valeur en place.
    bench.view.read_with(cx, |view, cx| {
        assert_eq!(view.inputs["editor.font_size"].typed(cx), "32");
        assert_eq!(view.inputs["tasks.memory_max"].typed(cx), "");
    });
    bench.assert_written(&[
        "reglage_inconnu = \"gardé\"",
        "font_size = 32",
        "shell = \"/bin/fish\"",
        "memory_max = \"\"",
        "args = [\"--model sonnet\", \"--effort high\"]",
        "handoff_timeout_min = 120",
        "commit_model = \"haiku\"",
        "Une autre.'''",
        "watch_exclude = [\"target\", \"sortie\"]",
        "idle_stop_minutes = 3",
        "system_path = \"/opt/rust-analyzer\"",
    ]);

    bench.update(cx, |view, window, cx| {
        view.reset("git.commit_prompt", window, cx);
        let shown = view.inputs["git.commit_prompt"].typed(cx);
        assert_eq!(shown, DEFAULT_COMMIT_PROMPT);
    });
    bench.wait(cx, "consigne par défaut", |s| {
        s.git.commit_prompt == DEFAULT_COMMIT_PROMPT
    });
}

#[gpui::test]
fn shortcuts_are_captured_disabled_and_reset(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::open("", cx);
    let palette = COMMANDS.iter().find(|c| c.id == "palette").unwrap();
    let capture =
        |combo: &str, cx: &mut VisualTestContext| cx.update(|_, cx| keys::capture(combo, cx));
    let combos = |s: &Settings| Keymap::new(&s.keys).combos("palette").to_vec();
    // Sans saisie en cours, les raccourcis gardent leur effet.
    assert!(!capture("Ctrl+P", cx));

    bench.update(cx, |view, window, cx| {
        view.go_to(Section::Keys, window, cx);
        view.start_capture(palette, cx);
    });
    // Une lettre est refusée, la saisie continue.
    assert!(capture("P", cx));
    assert!(capture("Ctrl+P", cx));
    assert!(!capture("Ctrl+P", cx));
    bench.wait(cx, "nouveau raccourci", |s| combos(s) == ["Ctrl+P"]);
    let map = Keymap::new(&bench.core.settings.get().keys);
    assert_eq!(map.conflicts()["Ctrl+P"], ["file.quickOpen", "palette"]);
    bench.assert_written(&["\"palette\" = \"Ctrl+P\""]);

    // Échap abandonne ; le raccourci par défaut ressaisi n'est pas écrit.
    bench.update(cx, |view, _, cx| view.start_capture(palette, cx));
    assert!(capture("Escape", cx));
    assert!(!capture("Alt+P", cx));
    bench.update(cx, |view, _, cx| {
        view.set_key("palette", Some(String::new()), cx)
    });
    bench.wait(cx, "raccourci désactivé", |s| combos(s).is_empty());
    bench.update(cx, |view, _, cx| view.start_capture(palette, cx));
    assert!(capture("Ctrl+Shift+P", cx));
    bench.wait(cx, "raccourci par défaut", |s| s.keys.is_empty());
    let written = std::fs::read_to_string(&bench.file).unwrap();
    assert!(!written.contains("\"palette\" ="), "{written}");
}

#[gpui::test]
fn ladders_are_edited_rung_by_rung(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::open("", cx);
    let before = Settings::default().assistants;
    let (claude, codex) = (before.claude_ladder.len(), before.codex_ladder.len());
    bench.update(cx, |view, window, cx| {
        view.go_to(Section::Assistants, window, cx);
        // Saisi mais pas encore enregistré : gardé quand l'échelle change.
        let rungs = view.ladders.rungs(Ladder::Claude);
        rungs[1].model.type_in("claude-sonnet-5-6", window, cx);
        rungs[1].effort.type_in("high", window, cx);
        view.add_rung(Ladder::Claude, window, cx);
        view.remove_rung(Ladder::Claude, 0, window, cx);
        view.remove_rung(Ladder::Codex, 0, window, cx);
    });
    bench.wait(cx, "paliers", |s| {
        s.assistants.codex_ladder.len() == codex - 1
    });
    let after = bench.core.settings.get().assistants;
    assert_eq!(after.claude_ladder.len(), claude);
    assert_eq!(after.claude_ladder[0].model, "claude-sonnet-5-6");
    assert_eq!(after.claude_ladder[0].effort, "high");
    // Le nouveau palier part du dernier, accord compris.
    assert_eq!(
        after.claude_ladder[claude - 1],
        before.claude_ladder[claude - 1]
    );
    assert_eq!(after.codex_ladder, before.codex_ladder[1..]);
    bench.view.read_with(cx, |view, cx| {
        let rungs = view.ladders.rungs(Ladder::Claude);
        assert_eq!(rungs.len(), claude);
        assert_eq!(rungs[0].model.typed(cx), "claude-sonnet-5-6");
    });
}

/// Chaque section se dessine, y compris sans projet ouvert.
#[gpui::test]
fn every_section_is_drawn(cx: &mut TestAppContext) {
    let (bench, cx) = Bench::open("", cx);
    for section in Section::ALL {
        bench.update(cx, |view, window, cx| view.go_to(section, window, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        bench
            .view
            .read_with(cx, |view, _| assert_eq!(view.section, section));
    }
}

/// Dans la fenêtre principale, avec de vraies frappes : un raccourci saisi vaut aussitôt, et les
/// raccourcis globaux se taisent pendant la saisie.
#[gpui::test]
fn a_captured_shortcut_works_at_once(cx: &mut TestAppContext) {
    let (project, cx) = open_project(cx, &[("a.txt", "a\n")]);
    let settings = |cx: &mut VisualTestContext| project.main.read_with(cx, |m, _| m.settings());
    let command = COMMANDS.iter().find(|c| c.id == "app.preferences").unwrap();
    cx.simulate_keystrokes("ctrl-,");
    let view = wait(cx, "réglages", |cx| settings(cx));
    view.update_in(cx, |view, window, cx| {
        view.go_to(Section::Keys, window, cx);
        view.start_capture(command, cx);
    });
    // Ctrl+W fermerait les réglages : ici, c'est le raccourci choisi.
    cx.simulate_keystrokes("ctrl-w");
    assert!(settings(cx).is_some());
    let core = project.workspace.read_with(cx, |w, _| w.core().clone());
    wait(cx, "raccourci enregistré", |_| {
        let keys = core.settings.get().keys;
        (keys.get("app.preferences")? == "Ctrl+W").then_some(())
    });
    drop(view);
    cx.simulate_keystrokes("escape");
    wait(cx, "réglages fermés", |cx| {
        settings(cx).is_none().then_some(())
    });
    cx.simulate_keystrokes("ctrl-,");
    assert!(settings(cx).is_none());
    // En conflit avec « Fermer l'onglet », la première commande de la liste l'emporte.
    cx.simulate_keystrokes("ctrl-w");
    wait(cx, "réglages rouverts", |cx| settings(cx));
}

#[gpui::test]
fn handoff_documents_are_saved_in_the_project(cx: &mut TestAppContext) {
    let (project, cx) = open_project(cx, &[("a.txt", "a\n")]);
    cx.simulate_keystrokes("ctrl-,");
    let view = wait(cx, "réglages", |cx| {
        project.main.read_with(cx, |main, _| main.settings())
    });
    view.update_in(cx, |view, window, cx| {
        view.go_to(Section::ClaudePlugin, window, cx)
    });
    let shown = |cx: &mut VisualTestContext| {
        view.read_with(cx, |view, cx| {
            (
                view.plugin.handoff.typed(cx),
                view.plugin.decisions.typed(cx),
            )
        })
    };
    wait(cx, "chemins par défaut", |cx| {
        (shown(cx).0 == "docs/ai/HANDOFF.md").then_some(())
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let save = |handoff: &str, decisions: &str, cx: &mut VisualTestContext| {
        view.update_in(cx, |view, window, cx| {
            view.plugin.handoff.type_in(handoff, window, cx);
            view.plugin.decisions.type_in(decisions, window, cx);
            view.commit_handoff_paths(window, cx);
        });
    };
    // Un champ vidé reprend le chemin par défaut.
    save("notes/passation.md", "", cx);
    wait(cx, "chemins enregistrés", |cx| {
        let expected = ("notes/passation.md", "docs/ai/DECISIONS.md");
        let (handoff, decisions) = shown(cx);
        ((&*handoff, &*decisions) == expected).then_some(())
    });
    let file = project.root.join(".ideuh/handoff.toml");
    let written = std::fs::read_to_string(&file).unwrap();
    assert!(written.contains("notes/passation.md"), "{written}");
    // Un chemin refusé laisse la place à celui en vigueur.
    save("../ailleurs.md", "docs/ai/DECISIONS.md", cx);
    wait(cx, "chemin refusé", |cx| {
        (shown(cx).0 == "notes/passation.md").then_some(())
    });
    assert_eq!(std::fs::read_to_string(&file).unwrap(), written);
}
