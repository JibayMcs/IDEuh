//! Médias d'un nœud, sur un dépôt temporaire : retrouvés dans le journal de l'agent, parcourus
//! dans la visionneuse, supprimés, ouverts dans un onglet.

use std::path::Path;

use super::{MediaKind, is_also_text};

#[test]
fn files_are_known_by_their_extension() {
    let kind = |name: &str| MediaKind::of(Path::new(name));
    assert_eq!(kind("a.PNG"), MediaKind::Image);
    assert_eq!(kind("a.avif"), MediaKind::OtherImage);
    assert_eq!(kind("a.pdf"), MediaKind::Pdf);
    assert_eq!(kind("png"), MediaKind::Unknown);
    assert!(is_also_text(Path::new("a.svg")) && !is_also_text(Path::new("a.png")));
}

#[cfg(unix)]
mod window {
    use std::cell::RefCell;
    use std::path::Path;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use gpui::{AppContext, Entity, TestAppContext, VisualTestContext};
    use gpui_component::{Root, WindowExt};
    use ideuh_core::core::{AppPaths, ProjectEvent};
    use ideuh_core::platform::{Canonicalize, Slash};
    use ideuh_core::settings::{Settings, SettingsState};
    use ideuh_core::tabs;
    use serde_json::json;

    use crate::app::{self, AppState};
    use crate::ui;
    use crate::ui::graph::state_tests::planned;
    use crate::ui::main_window::MainWindow;
    use crate::ui::media::lightbox::media_name;
    use crate::ui::node::PanelTab;

    fn wait<T>(
        cx: &mut VisualTestContext,
        what: &str,
        mut check: impl FnMut(&mut VisualTestContext) -> Option<T>,
    ) -> T {
        let start = Instant::now();
        loop {
            cx.executor().advance_clock(Duration::from_millis(500));
            cx.run_until_parked();
            if let Some(value) = check(cx) {
                return value;
            }
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "attente : {what}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Journal d'un agent qui a écrit trois captures, encore sur le disque.
    fn journal(root: &Path, graph: i64, node: &str) {
        let lines = ["un", "deux", "trois"]
            .iter()
            .enumerate()
            .flat_map(|(rank, name)| {
                let path = root.join(format!("{name}.png"));
                let side = u32::try_from(rank).unwrap() + 4;
                image::RgbaImage::new(side, side).save(&path).unwrap();
                let id = format!("outil-{rank}");
                [
                    json!({"type": "assistant", "message": {"content": [{
                        "type": "tool_use", "id": id, "name": "Read",
                        "input": {"file_path": path.slash()},
                    }]}}),
                    json!({"type": "user", "message": {"content": [{
                        "type": "tool_result", "tool_use_id": id, "content": "",
                    }]}}),
                ]
            });
        let text: String = lines.map(|line| format!("{line}\n")).collect();
        let logs = root.join(".ideuh/logs");
        std::fs::create_dir_all(&logs).unwrap();
        std::fs::write(logs.join(format!("graph-{graph}-{node}.jsonl")), text).unwrap();
    }

    #[gpui::test]
    fn the_media_of_a_node_are_browsed_and_deleted(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("projet");
        std::fs::create_dir(&root).unwrap();
        let root = root.canonical().unwrap();
        let id = planned(&root).graph.id;
        journal(&root, id, "a");

        let mut settings = Settings::default();
        settings.analysis.index = false;
        settings.terminal.shell = "/bin/sh".into();
        let paths = AppPaths::under(base.path());
        let (core, requests) = app::core(paths, SettingsState::new(settings));
        let state = cx.update(|cx| {
            gpui_component::init(cx);
            let state = AppState::start(core.clone(), requests, cx);
            // Jamais le fichier de l'utilisateur.
            state.update(cx, |state, _| {
                state.set_settings_file(base.path().join("settings.toml"))
            });
            ui::init(&state, cx);
            state
        });
        let slot = Rc::new(RefCell::new(None));
        let (_, cx) = cx.add_window_view({
            let (state, slot) = (state.clone(), slot.clone());
            move |window, cx| {
                let view = cx.new(|cx| MainWindow::new(state, window, cx));
                *slot.borrow_mut() = Some(view.clone());
                Root::new(view, window, cx)
            }
        });
        let main: Entity<MainWindow> = slot.borrow_mut().take().unwrap();
        let tab = tabs::open_folder(&core, Some(&root)).unwrap();
        let project = wait(cx, "volets", |cx| {
            main.read_with(cx, |main, _| main.project_view(&tab))
        });
        let (center, editor) =
            project.read_with(cx, |p, _| (p.center().clone(), p.editor().clone()));
        tabs::emit_project(&core, &root, ProjectEvent::GraphOpen { graph_id: id });
        let graph = wait(cx, "graphe ouvert", |cx| {
            let view = center.read_with(cx, |c, _| c.active().cloned())?;
            view.read_with(cx, |v, _| v.board().map(|_| ()))?;
            Some(view)
        });
        graph.update(cx, |v, cx| v.select(vec!["a".into()], cx));
        let panel = wait(cx, "panneau", |cx| {
            graph.read_with(cx, |v, _| v.panel().cloned())
        });
        let counts = |cx: &mut VisualTestContext| {
            graph.read_with(cx, |v, _| {
                let data = v.node_data("a").unwrap();
                (data.media, data.fresh_media)
            })
        };

        // La relecture des journaux les retrouve ; l'onglet « Médias » les marque vus.
        graph.update(cx, |v, cx| v.scan_media(cx));
        wait(cx, "médias retrouvés", |cx| {
            (counts(cx) == (3, 3)).then_some(())
        });
        panel.update(cx, |p, cx| p.show_tab(PanelTab::Media, cx));
        wait(cx, "médias vus", |cx| (counts(cx) == (3, 0)).then_some(()));
        assert_eq!(
            panel.read_with(cx, |p, _| p.tab()),
            PanelTab::Media,
            "l'onglet existe pour ce nœud"
        );

        // Précédent et suivant, en boucle.
        let first = graph.read_with(cx, |v, _| v.node_media("a")[0].id);
        graph.update_in(cx, |v, window, cx| {
            v.show_media("a".into(), first, window, cx);
        });
        cx.run_until_parked();
        let shown = |cx: &mut VisualTestContext| {
            graph.read_with(cx, |v, cx| {
                let open = v.lightbox()?.read(cx);
                Some((media_name(open.current()).to_string(), open.count()))
            })
        };
        let names: Vec<String> = graph.read_with(cx, |v, _| {
            let media = v.node_media("a").iter();
            media.map(|m| media_name(m).to_string()).collect()
        });
        let at = |rank: usize| Some((names[rank].clone(), 3));
        assert_eq!(shown(cx), at(0));
        cx.simulate_keystrokes("right");
        assert_eq!(shown(cx), at(1));
        cx.simulate_keystrokes("left left");
        assert_eq!(shown(cx), at(2));
        cx.simulate_keystrokes("right");
        assert_eq!(shown(cx), at(0));

        // Supprimer demande d'abord. Échap laisse tout, et Entrée aussi : la question d'une
        // suppression s'ouvre sur « Fermer ». Il faut passer au bouton « Supprimer ».
        let file = graph.read_with(cx, |v, _| v.node_media("a")[0].path.clone());
        let closed = |cx: &mut VisualTestContext| {
            wait(cx, "question refermée", |cx| {
                cx.update(|window, cx| (!window.has_active_dialog(cx)).then_some(()))
            });
        };
        // Un bouton agit au relâchement de la touche.
        let press_enter = |cx: &mut VisualTestContext| {
            cx.simulate_keystrokes("enter");
            cx.simulate_event(gpui::KeyUpEvent {
                keystroke: gpui::Keystroke::parse("enter").unwrap(),
            });
        };
        cx.simulate_keystrokes("delete");
        cx.run_until_parked();
        cx.simulate_keystrokes("escape");
        closed(cx);
        cx.simulate_keystrokes("delete");
        cx.run_until_parked();
        press_enter(cx);
        closed(cx);
        assert_eq!(shown(cx), at(0));
        assert!(Path::new(&file).exists());
        cx.simulate_keystrokes("delete");
        cx.run_until_parked();
        cx.simulate_keystrokes("tab");
        press_enter(cx);
        wait(cx, "média supprimé", |cx| {
            (shown(cx) == Some((names[1].clone(), 2))).then_some(())
        });
        assert!(!Path::new(&file).exists());
        assert_eq!(counts(cx), (2, 0));

        // Le clavier répond encore. Ouvert dans un onglet, la visionneuse se ferme.
        cx.simulate_keystrokes("right");
        assert_eq!(shown(cx), Some((names[2].clone(), 2)));
        let path = graph.read_with(cx, |v, cx| {
            v.lightbox().unwrap().read(cx).current().path.clone()
        });
        cx.simulate_keystrokes("escape");
        wait(cx, "visionneuse fermée", |cx| {
            shown(cx).is_none().then_some(())
        });
        graph.update(cx, |v, cx| v.open_media(&path, cx));
        wait(cx, "onglet de l'éditeur", |cx| {
            let open = editor.read_with(cx, |e, _| {
                e.path() == Some(Path::new(&path)) && e.active_media().is_some()
            });
            (open && center.read_with(cx, |c, _| c.active().is_none())).then_some(())
        });
        core.pty.kill_all();
    }
}
