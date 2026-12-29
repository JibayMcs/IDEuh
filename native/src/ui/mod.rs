//! Les vues. Où ajouter une vue, une commande, une traduction ou une icône : voir
//! `native/README.md`.

pub mod commands;
pub mod home;
pub mod i18n;
pub mod icons;
pub mod main_window;
pub mod palette;
pub mod search;
pub mod tabs;
pub mod workspace;

use gpui::{
    App, AppContext, Bounds, Entity, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};
use gpui_component::Root;
use ideuh_core::core::CoreEvent;

use crate::app::AppState;
use main_window::MainWindow;

/// À appeler une fois, avant la première fenêtre : langue et commandes.
pub fn init(state: &Entity<AppState>, cx: &mut App) {
    i18n::set_language(state.read(cx).core().settings.get().appearance.language);
    cx.subscribe(state, |_, event: &CoreEvent, cx| {
        if let CoreEvent::SettingsChanged(settings) = event {
            i18n::set_language(settings.appearance.language);
            cx.refresh_windows();
        }
    })
    .detach();
    commands::init(cx);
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
