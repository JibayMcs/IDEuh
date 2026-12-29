//! Contexte de test : une interface factice qui note ce que le cœur lui demande.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::{AppPaths, Confirm, Core, CoreEvent, CoreParts, EventSink, Host, SaveFile, Views, WorkspaceId};
use crate::error::Result;
use crate::settings::{Settings, SettingsState};

/// Interface factice : aucun dialogue, une fenêtre sans focus, et le journal des appels.
#[derive(Default)]
pub(crate) struct Recorder {
    calls: Mutex<Vec<String>>,
    events: Mutex<Vec<CoreEvent>>,
}

impl Recorder {
    fn note(&self, call: impl Into<String>) {
        self.calls.lock().unwrap().push(call.into());
    }

    /// Appels reçus depuis la dernière lecture (`show tab-1`…).
    pub fn take_calls(&self) -> Vec<String> {
        std::mem::take(&mut self.calls.lock().unwrap())
    }

    /// Événements reçus depuis la dernière lecture.
    pub fn take_events(&self) -> Vec<CoreEvent> {
        std::mem::take(&mut self.events.lock().unwrap())
    }
}

impl EventSink for Recorder {
    fn send(&self, event: CoreEvent) {
        self.events.lock().unwrap().push(event);
    }
}

impl Views for Recorder {
    fn open_workspace(&self, id: &WorkspaceId, root: Option<&str>) -> Result<()> {
        self.note(format!("open {id} {}", root.unwrap_or("-")));
        Ok(())
    }
    fn show_workspace(&self, id: &WorkspaceId) {
        self.note(format!("show {id}"));
    }
    fn hide_workspace(&self, id: &WorkspaceId) {
        self.note(format!("hide {id}"));
    }
    fn close_workspace(&self, id: &WorkspaceId) {
        self.note(format!("close {id}"));
    }
    fn close_pages_of(&self, id: &WorkspaceId) {
        self.note(format!("close-pages {id}"));
    }
    fn hide_pages_of(&self, id: &WorkspaceId) {
        self.note(format!("hide-pages {id}"));
    }
    fn hide_global_pages(&self, except: Option<&str>) {
        self.note(format!("hide-global {}", except.unwrap_or("-")));
    }
    fn close_page(&self, page: &str) {
        self.note(format!("close-page {page}"));
    }
}

impl Host for Recorder {
    fn pick_folder(&self, _title: &str) -> Result<Option<PathBuf>> {
        Ok(None)
    }
    fn save_file(&self, _request: SaveFile) -> Result<Option<PathBuf>> {
        Ok(None)
    }
    fn confirm(&self, _request: Confirm) -> bool {
        false
    }
    fn notify(&self, title: &str, body: &str) -> Result<()> {
        self.note(format!("notify {title} : {body}"));
        Ok(())
    }
    fn request_attention(&self) {
        self.note("attention");
    }
    fn is_focused(&self) -> bool {
        false
    }
    fn show_window(&self) -> bool {
        self.note("show-window");
        true
    }
    fn raise_window(&self) {
        self.note("raise-window");
    }
    fn open_url(&self, url: &str) -> Result<()> {
        self.note(format!("url {url}"));
        Ok(())
    }
    fn reveal(&self, path: &Path) -> Result<()> {
        self.note(format!("reveal {}", path.display()));
        Ok(())
    }
    fn open_path(&self, path: &Path) -> Result<()> {
        self.note(format!("open-path {}", path.display()));
        Ok(())
    }
    fn allow_media(&self, _root: &Path) -> Result<()> {
        Ok(())
    }
}

/// Contexte complet dont les dossiers sont sous `base`, avec les réglages par défaut.
pub(crate) fn core_in(base: &Path) -> (Core, Arc<Recorder>) {
    core_with(base, Settings::default())
}

/// Comme [`core_in`], avec ces réglages.
pub(crate) fn core_with(base: &Path, settings: Settings) -> (Core, Arc<Recorder>) {
    let recorder = Arc::new(Recorder::default());
    let core = Core::new(CoreParts {
        paths: AppPaths::under(base),
        host: recorder.clone(),
        events: recorder.clone(),
        settings: SettingsState::new(settings),
    });
    (core, recorder)
}
