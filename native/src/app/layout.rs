//! Disposition des panneaux enregistrée, commune à tous les projets : lue au démarrage, gardée en
//! mémoire pour les onglets ouverts ensuite, et écrite peu après chaque changement.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use gpui::Context;
use ideuh_core::core::{Core, executor};
use ideuh_core::{layout, local_store};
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
    /// Une écriture est prévue ou en cours.
    saving: bool,
    pending: Pending,
}

/// Ce qui reste à écrire, partagé avec le fil d'écriture.
#[derive(Default, Clone)]
struct Pending {
    native: Arc<Mutex<Option<Value>>>,
    /// Tenu du choix de la valeur à la fin de son écriture : une autre ne la double pas.
    turn: Arc<Mutex<()>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Pending {
    /// Écrit ce qui attend, après l'écriture en cours. Bloquant.
    fn write(&self, path: &Path) -> ideuh_core::error::Result<()> {
        let _turn = lock(&self.turn);
        let native = lock(&self.native).take();
        native.map_or(Ok(()), |native| layout::save_native(path, native))
    }
}

impl LayoutFile {
    /// Le fichier de l'utilisateur, lu avant que la fenêtre n'existe.
    pub(super) fn of_user(core: &Core) -> Self {
        // Jamais depuis un test : il réécrirait la disposition de l'utilisateur.
        if cfg!(test) {
            return Self::default();
        }
        layout::path()
            .map(|path| Self::read(path, core))
            .unwrap_or_default()
    }

    fn read(path: PathBuf, core: &Core) -> Self {
        let content = layout::load(&path).unwrap_or_else(|e| {
            eprintln!("[ideuh] disposition non lue : {e}");
            None
        });
        // Une version Tauri d'avant `layout.json` n'a la sienne que dans son localStorage.
        let chosen = |layout: &Value| {
            [layout::NATIVE, "zones"]
                .iter()
                .any(|k| layout.get(k).is_some())
        };
        let content = match content {
            Some(layout) if chosen(&layout) => Some(layout),
            other => former(core).or(other),
        };
        Self {
            path: Some(path),
            content,
            ..Self::default()
        }
    }
}

/// Disposition gardée par la version Tauri dans son localStorage.
fn former(core: &Core) -> Option<Value> {
    let file = core.paths.data_dir().ok()?.join(local_store::FILE);
    local_store::tauri_layout(&file).unwrap_or_else(|e| {
        eprintln!("[ideuh] ancienne disposition non lue : {e}");
        None
    })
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
        content[layout::NATIVE] = native.clone();
        let Some(path) = self.layout.path.clone() else {
            return;
        };
        *lock(&self.layout.pending.native) = Some(native);
        if std::mem::replace(&mut self.layout.saving, true) {
            return;
        }
        let pending = self.layout.pending.clone();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(DELAY).await;
                let (writing, to) = (pending.clone(), path.clone());
                let saved = executor::spawn_blocking(move || writing.write(&to)).await;
                let again = this.update(cx, |this, cx| {
                    if let Ok(Err(e)) = saved {
                        cx.emit(CommandFailed(e.to_string().into()));
                    }
                    // Changé pendant l'écriture : un tour de plus.
                    let again = lock(&this.layout.pending.native).is_some();
                    this.layout.saving = again;
                    again
                });
                if !matches!(again, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    /// En quittant : écrit ici ce qui attend encore. Bloquant.
    pub(crate) fn flush_layout(&self) {
        if let Some(path) = &self.layout.path
            && let Err(e) = self.layout.pending.write(path)
        {
            eprintln!("[ideuh] disposition non enregistrée : {e}");
        }
    }

    /// Autre fichier que celui de l'utilisateur, pour les tests.
    #[cfg(test)]
    pub(crate) fn set_layout_file(&mut self, file: PathBuf) {
        self.layout = LayoutFile::read(file, self.core());
    }
}
