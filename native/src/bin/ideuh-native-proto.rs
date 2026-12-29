//! Prototype natif d'IDEuh et ses bancs de mesure : une fenêtre gpui à trois volets. Voir
//! `PROTO.md`.

use std::io::Write;
use std::process::ExitCode;
use std::time::Instant;

use gpui::{
    App, AppContext, Bounds, TitlebarOptions, Window, WindowBounds, WindowOptions, px, size,
};
use gpui_component::{Root, Theme, ThemeMode};
use ideuh_native::{editor, graph, shell, stack, terminal};

const EXIT_AFTER_FIRST_FRAME: &str = "--exit-after-first-frame";

fn main() -> ExitCode {
    // Origine de la mesure de démarrage : à prendre avant tout le reste.
    let started = Instant::now();
    stack::enlarge_threads();

    let usage = || {
        eprintln!(
            "usage : ideuh-native-proto [{EXIT_AFTER_FIRST_FRAME}] [{}] [{}editeur|terminal|graphe] \
             [{}] {}",
            shell::LOAD_ALL_PANES,
            shell::PANE_OPTION,
            graph::BENCH_OPTION,
            terminal::USAGE
        );
        ExitCode::from(2)
    };
    let args = match terminal::take_options(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(error) => {
            eprintln!("{error}");
            return usage();
        }
    };
    let mut exit_after_first_frame = false;
    let mut load_all_panes = false;
    for arg in args {
        if arg == EXIT_AFTER_FIRST_FRAME {
            exit_after_first_frame = true;
        } else if arg == shell::LOAD_ALL_PANES {
            load_all_panes = true;
        } else if arg != graph::BENCH_OPTION
            && !editor::owns_arg(&arg)
            && arg
                .strip_prefix(shell::PANE_OPTION)
                .and_then(shell::pane_index)
                .is_none()
        {
            // Les volets Graphe et Éditeur lisent eux-mêmes leurs options.
            eprintln!("option inconnue : {arg}");
            return usage();
        }
    }

    gpui_platform::application()
        .with_assets(gpui_kit_assets::Assets)
        .run(move |cx: &mut App| {
            gpui_component::init(cx);
            ideuh_native::fonts::register(cx);
            Theme::change(ThemeMode::Dark, None, cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1280.), px(800.)),
                    cx,
                ))),
                titlebar: Some(TitlebarOptions {
                    title: Some("IDEuh (prototype natif)".into()),
                    ..Default::default()
                }),
                app_id: Some("fr.jibaymcs.ideuh.native-proto".into()),
                ..Default::default()
            };
            let opening = cx.open_window(options, move |window, cx| {
                if exit_after_first_frame {
                    report_first_frame(started, window);
                }
                let shell = cx.new(|cx| shell::Shell::new(window, cx));
                if load_all_panes {
                    shell.update(cx, |shell, cx| shell.load_all_panes(window, cx));
                }
                cx.new(|cx| Root::new(shell, window, cx))
            });
            cx.spawn(async move |cx| {
                match opening.await {
                    Ok(_) => cx.update(|cx| cx.activate(true)),
                    Err(error) => {
                        // Sans fenêtre il n'y a rien à faire : on sort avec un code d'erreur.
                        eprintln!("ouverture de la fenêtre impossible : {error:#}");
                        std::process::exit(1);
                    }
                }
            })
            .detach();
        });
    ExitCode::SUCCESS
}

/// Imprime le temps écoulé entre le lancement et la première image, puis quitte.
///
/// gpui exécute les rappels « image suivante » au début d'une demande d'image, avant de dessiner.
/// Le premier rappel précède donc la première présentation ; seul le second la suit à coup sûr.
/// La valeur majore ainsi le temps réel d'au plus un intervalle de rafraîchissement.
fn report_first_frame(started: Instant, window: &mut Window) {
    window.on_next_frame(move |window, _| {
        window.on_next_frame(move |_, cx| {
            let elapsed = started.elapsed().as_secs_f64() * 1000.;
            let mut stdout = std::io::stdout();
            let _ = writeln!(stdout, "first_frame_ms={elapsed:.1}");
            let _ = stdout.flush();
            cx.quit();
        });
    });
}
