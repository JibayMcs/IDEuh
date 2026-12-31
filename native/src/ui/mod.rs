//! Les vues. Où ajouter une vue, une commande, une traduction ou une icône : voir
//! `native/README.md`.

pub mod activity_bar;
pub mod ask;
pub mod close;
pub mod commands;
pub mod confirm;
pub mod conversations;
pub mod debug;
pub mod explorer;
pub mod git;
pub mod graph;
pub mod handoff;
pub mod help;
pub mod home;
pub mod icons;
pub mod lsp;
pub mod main_window;
pub mod markdown;
pub mod media;
pub mod motion;
pub mod node;
pub mod orchestrate;
pub mod palette;
pub mod problems;
pub mod refactor;
pub mod run;
pub mod search;
pub mod settings;
pub mod skills;
pub mod state_style;
pub mod status;
pub mod statusbar;
pub mod style;
pub mod symbols;
pub mod tabs;
pub mod tasks;
pub mod terminal;
pub mod titlebar;
pub mod web;
pub mod workspace;

use gpui::{
    App, AppContext, Bounds, Entity, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};
use gpui_component::Root;
use ideuh_core::core::CoreEvent;

use crate::app::{AppState, CloseTarget};
pub use crate::i18n;
use crate::{fonts, theme};
use main_window::MainWindow;

/// À appeler une fois, avant la première fenêtre : langue, thème et commandes.
pub fn init(state: &Entity<AppState>, cx: &mut App) {
    let appearance = state.read(cx).core().settings.get().appearance;
    i18n::set_language(appearance.language);
    fonts::set_mono(&state.read(cx).core().settings.get().editor.font_family, cx);
    theme::apply(&appearance, cx.window_appearance(), cx);
    cx.subscribe(state, |_, event: &CoreEvent, cx| {
        if let CoreEvent::SettingsChanged(settings) = event {
            i18n::set_language(settings.appearance.language);
            fonts::set_mono(&settings.editor.font_family, cx);
            theme::apply(&settings.appearance, cx.window_appearance(), cx);
        }
    })
    .detach();
    commands::init(cx);
    confirm::init(cx);
    refactor::init(cx);
    orchestrate::init(cx);
    explorer::init(cx);
    terminal::init(cx);
    git::init(cx);
}

/// Fenêtre principale agrandie, comme celle de la version Tauri.
pub fn main_window_options(cx: &App) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Maximized(Bounds::centered(
            None,
            size(px(1440.), px(900.)),
            cx,
        ))),
        window_min_size: Some(size(px(900.), px(560.))),
        titlebar: Some(TitlebarOptions {
            title: Some("IDEuh".into()),
            ..Default::default()
        }),
        // Distinct de la version Tauri : le bureau ne mélange pas leurs fenêtres.
        app_id: Some(format!("{}.native", ideuh_core::core::APP_ID)),
        ..Default::default()
    }
}

pub fn open_main_window(state: Entity<AppState>, options: WindowOptions, cx: &mut App) {
    let opening = cx.open_window(options, move |window, cx| {
        // La croix ne ferme jamais d'elle-même : l'état vérifie d'abord que rien ne tourne,
        // puis retire la fenêtre.
        let closing = state.clone();
        window.on_window_should_close(cx, move |_, cx| {
            closing.update(cx, |state, cx| {
                state.request_close(CloseTarget::Application, cx)
            });
            false
        });
        let view = cx.new(|cx| MainWindow::new(state, window, cx));
        cx.new(|cx| Root::new(view, window, cx))
    });
    cx.spawn(async move |cx| match opening.await {
        Ok(_) => cx.update(|cx| cx.activate(true)),
        Err(error) => {
            eprintln!("[ideuh] ouverture de la fenêtre impossible : {error:#}");
            // Par `quit`, et non `exit` : les services déjà démarrés sont arrêtés proprement.
            cx.update(|cx| cx.quit());
        }
    })
    .detach();
}
