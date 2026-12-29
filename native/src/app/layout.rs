//! Disposition des panneaux enregistrée, commune à tous les projets : lue au démarrage, gardée en
//! mémoire pour les onglets ouverts ensuite, et écrite peu après chaque changement.

use std::path::PathBuf;
use std::time::Duration;

use gpui::Context;
use ideuh_core::core::executor;
use ideuh_core::layout;
use serde_json::{Map, Value};

use super::{AppState, CommandFailed};

/// Un glissement de bordure ne vaut qu'une écriture, comme dans la version Tauri.
const DELAY: Duration = Duration::from_millis(400);

#[derive(Default)]
pub(super) struct LayoutFile {
    /// `None` si le système n'a pas de dossier de configuration, et dans les tests qui n'en
    /// donnent pas : rien n'est alors lu ni écrit.
    path: Option<PathBuf>,
    content: Option<Value>,
    /// Une écriture est en attente ou en cours.
    saving: bool,
    /// Changé depuis la dernière écriture commencée.
    dirty: bool,
}

impl LayoutFile {
    /// Le fichier de l'utilisateur, lu avant que la fenêtre n'existe.
    pub(super) fn of_user() -> Self {
        // Jamais depuis un test : il réécrirait la disposition de l'utilisateur.
        if cfg!(test) {
            return Self::default();
        }
        layout::path().map(Self::read).unwrap_or_default()
    }

    fn read(path: PathBuf) -> Self {
        let content = layout::load(&path).unwrap_or_else(|e| {
            eprintln!("[ideuh] disposition non lue : {e}");
            None
        });
        Self {
            path: Some(path),
            content,
            ..Self::default()
        }
    }
}

impl AppState {
    /// Contenu de `layout.json`, à jour des changements pas encore écrits.
    pub fn layout(&self) -> Option<&Value> {
        self.layout.content.as_ref()
    }

    /// Retient la disposition native et l'enregistre, hors du fil principal.
    pub fn save_layout(&mut self, native: Value, cx: &mut Context<Self>) {
        let content = self.layout.content.get_or_insert_with(Value::default);
        if !content.is_object() {
            *content = Value::Object(Map::new());
        }
        if content.get(layout::NATIVE) == Some(&native) {
            return;
        }
        content[layout::NATIVE] = native;
        self.layout.dirty = true;
        let Some(path) = self.layout.path.clone() else {
            return;
        };
        if std::mem::replace(&mut self.layout.saving, true) {
            return;
        }
        // Une écriture à la fois : la dernière enregistrée est toujours la plus récente.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(DELAY).await;
                let next = this.update(cx, |this, _| {
                    let layout = &mut this.layout;
                    let changed = std::mem::take(&mut layout.dirty);
                    layout.saving = changed;
                    let native = layout.content.as_ref()?.get(layout::NATIVE)?;
                    changed.then(|| native.clone())
                });
                let Ok(Some(native)) = next else {
                    break;
                };
                let path = path.clone();
                let saved =
                    executor::spawn_blocking(move || layout::save_native(&path, native)).await;
                if let Ok(Err(e)) = saved {
                    let _ = this.update(cx, |_, cx| cx.emit(CommandFailed(e.to_string().into())));
                }
            }
        })
        .detach();
    }

    /// Autre fichier que celui de l'utilisateur, pour les tests.
    #[cfg(test)]
    pub(crate) fn set_layout_file(&mut self, file: PathBuf) {
        self.layout = LayoutFile::read(file);
    }
}
