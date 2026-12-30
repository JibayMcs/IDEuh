//! Présentation des fichiers Markdown, la même pour tous les projets et retenue d'une session à
//! l'autre (`ideuh.markdownMode`, clé reprise de la version Tauri).

use gpui::{App, Global};
use ideuh_core::core::{Core, executor};
use ideuh_core::local_store;
pub use ideuh_core::local_store::MarkdownMode as Mode;

/// À observer pour suivre [`mode`].
#[derive(Default)]
pub struct ModeState {
    /// `None` tant qu'il n'est ni lu ni choisi.
    mode: Option<Mode>,
    reading: bool,
    saving: bool,
}

impl Global for ModeState {}

pub fn mode(cx: &App) -> Mode {
    let state = cx.try_global::<ModeState>();
    state.and_then(|state| state.mode).unwrap_or(Mode::Source)
}

/// Lit le mode retenu, une fois par exécution.
pub fn load_mode(core: &Core, cx: &mut App) {
    if std::mem::replace(&mut cx.default_global::<ModeState>().reading, true) {
        return;
    }
    let core = core.clone();
    let reading = executor::spawn_blocking(move || local_store::markdown_mode(&core));
    cx.spawn(async move |cx| {
        let found = match reading.await {
            Ok(Ok(found)) => found,
            Ok(Err(e)) => {
                eprintln!("[ideuh] mode Markdown non retrouvé : {e}");
                None
            }
            Err(_) => None,
        };
        cx.update(|cx| {
            // Choisi entre-temps : ce choix l'emporte.
            if found.is_some() && cx.default_global::<ModeState>().mode.is_none() {
                cx.global_mut::<ModeState>().mode = found;
            }
        });
    })
    .detach();
}

pub fn set_mode(mode: Mode, core: &Core, cx: &mut App) {
    if self::mode(cx) == mode {
        return;
    }
    let state = cx.default_global::<ModeState>();
    state.mode = Some(mode);
    if std::mem::replace(&mut state.saving, true) {
        return;
    }
    let core = core.clone();
    // Une écriture à la fois : la dernière enregistrée est toujours la plus récente.
    cx.spawn(async move |cx| {
        let mut wanted = mode;
        loop {
            let core = core.clone();
            let save = move || local_store::save_markdown_mode(&core, wanted);
            if let Ok(Err(e)) = executor::spawn_blocking(save).await {
                eprintln!("[ideuh] mode Markdown non enregistré : {e}");
            }
            let now = cx.update(|cx| self::mode(cx));
            if now == wanted {
                cx.update(|cx| cx.global_mut::<ModeState>().saving = false);
                break;
            }
            wanted = now;
        }
    })
    .detach();
}
