//! L'interface gpui vue par le cœur : implémentation de `Host`, `Views` et `EventSink`.
//!
//! Le cœur appelle ces méthodes depuis n'importe quel fil, parfois en tenant le verrou des
//! onglets ; gpui ne se touche que depuis le fil principal. Chaque appel devient donc un
//! [`Request`] posé dans un canal unique, lu par [`AppState`](super::AppState) : l'ordre des appels
//! est gardé, et aucun n'attend le fil principal, sauf les dialogues, bloquants par contrat.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::ThreadId;

use gpui::{
    AnyWindowHandle, App, PathPromptOptions, PromptButton, PromptLevel, SystemNotification,
};
use ideuh_core::core::{Confirm, CoreEvent, EventSink, Host, SaveFile, Views, WorkspaceId};
use ideuh_core::error::{Error, Result};

use super::closing::CloseTarget;
use crate::i18n::t;

/// Canal des demandes du cœur, côté fil principal.
pub type Requests = smol::channel::Receiver<Request>;

/// Ce que le cœur demande au fil principal.
pub enum Request {
    /// Événement à distribuer selon sa portée.
    Event(CoreEvent),
    View(ViewRequest),
    Window(WindowRequest),
}

pub enum ViewRequest {
    Open {
        id: WorkspaceId,
        root: Option<String>,
    },
    Show(WorkspaceId),
    Close(WorkspaceId),
}

/// Les `reply` détruits sans réponse (fenêtre absente, application qui se ferme) valent un refus.
pub enum WindowRequest {
    PickFolder {
        title: String,
        reply: mpsc::Sender<Result<Option<PathBuf>>>,
    },
    SaveFile {
        request: SaveFile,
        reply: mpsc::Sender<Result<Option<PathBuf>>>,
    },
    Confirm {
        request: Confirm,
        reply: mpsc::Sender<bool>,
    },
    Notify {
        title: String,
        body: String,
    },
    /// Fichiers non enregistrés de toutes les fenêtres et de tous les onglets.
    UnsavedFiles {
        reply: mpsc::Sender<Result<Vec<PathBuf>>>,
    },
    Attention,
    Raise,
}

/// État de la fenêtre principale, lu par le cœur depuis tous les fils. Un seul par processus,
/// comme la fenêtre.
static WINDOW_OPEN: AtomicBool = AtomicBool::new(false);
static WINDOW_FOCUSED: AtomicBool = AtomicBool::new(false);

/// À appeler par la fenêtre principale, à l'ouverture et à chaque changement de focus.
pub fn window_changed(open: bool, focused: bool) {
    WINDOW_OPEN.store(open, Ordering::Relaxed);
    WINDOW_FOCUSED.store(focused, Ordering::Relaxed);
}

pub struct GpuiHost {
    requests: smol::channel::Sender<Request>,
    main_thread: ThreadId,
}

impl GpuiHost {
    /// À créer sur le fil principal : c'est lui que les dialogues ne doivent pas bloquer.
    pub fn new() -> (Self, Requests) {
        let (requests, receiver) = smol::channel::unbounded();
        let main_thread = std::thread::current().id();
        (
            Self {
                requests,
                main_thread,
            },
            receiver,
        )
    }

    fn send(&self, request: Request) {
        // Échec : l'application se ferme, plus personne ne lit.
        let _ = self.requests.try_send(request);
    }

    /// Pose une question à l'utilisateur et attend sa réponse.
    fn ask<T>(&self, request: impl FnOnce(mpsc::Sender<T>) -> WindowRequest) -> Result<T> {
        if std::thread::current().id() == self.main_thread {
            return Err(Error::msg(
                "dialogue demandé depuis le fil principal, qui doit l'afficher",
            ));
        }
        let (reply, answer) = mpsc::channel();
        self.send(Request::Window(request(reply)));
        answer
            .recv()
            .map_err(|_| Error::msg("la fenêtre d'IDEuh n'est pas disponible"))
    }
}

impl EventSink for GpuiHost {
    fn send(&self, event: CoreEvent) {
        self.send(Request::Event(event));
    }
}

impl Host for GpuiHost {
    fn pick_folder(&self, title: &str) -> Result<Option<PathBuf>> {
        let title = title.to_string();
        self.ask(|reply| WindowRequest::PickFolder { title, reply })?
    }

    fn save_file(&self, request: SaveFile) -> Result<Option<PathBuf>> {
        self.ask(|reply| WindowRequest::SaveFile { request, reply })?
    }

    fn confirm(&self, request: Confirm) -> bool {
        self.ask(|reply| WindowRequest::Confirm { request, reply })
            .unwrap_or_else(|e| {
                eprintln!("[ideuh] confirmation refusée d'office : {e}");
                false
            })
    }

    /// Demandé par l'extinction, hors du fil principal : sans réponse de l'application, erreur, donc
    /// pas d'extinction.
    fn unsaved_files(&self) -> Result<Vec<PathBuf>> {
        self.ask(|reply| WindowRequest::UnsavedFiles { reply })?
    }

    fn notify(&self, title: &str, body: &str) -> Result<()> {
        self.send(Request::Window(WindowRequest::Notify {
            title: title.into(),
            body: body.into(),
        }));
        Ok(())
    }

    fn request_attention(&self) {
        self.send(Request::Window(WindowRequest::Attention));
    }

    fn is_focused(&self) -> bool {
        WINDOW_FOCUSED.load(Ordering::Relaxed)
    }

    /// Une fenêtre réduite est rétablie par son activation (`raise_window`), que le cœur demande
    /// toujours ensuite : gpui n'a pas d'opération séparée.
    fn show_window(&self) -> bool {
        WINDOW_OPEN.load(Ordering::Relaxed)
    }

    fn raise_window(&self) {
        self.send(Request::Window(WindowRequest::Raise));
    }

    fn open_url(&self, url: &str) -> Result<()> {
        ideuh_core::fs::open_in_browser(url)
    }

    fn reveal(&self, path: &Path) -> Result<()> {
        ideuh_core::fs::reveal(path)
    }

    fn open_path(&self, path: &Path) -> Result<()> {
        ideuh_core::open::open_path(path)
    }

    /// Les vues natives lisent les fichiers elles-mêmes : rien à autoriser.
    fn allow_media(&self, _root: &Path) -> Result<()> {
        Ok(())
    }
}

impl Views for GpuiHost {
    fn open_workspace(&self, id: &WorkspaceId, root: Option<&str>) -> Result<()> {
        self.send(Request::View(ViewRequest::Open {
            id: id.clone(),
            root: root.map(str::to_string),
        }));
        Ok(())
    }

    fn show_workspace(&self, id: &WorkspaceId) {
        self.send(Request::View(ViewRequest::Show(id.clone())));
    }

    /// Seul l'onglet actif est dessiné : en montrer un masque les autres.
    fn hide_workspace(&self, _id: &WorkspaceId) {}

    fn close_workspace(&self, id: &WorkspaceId) {
        self.send(Request::View(ViewRequest::Close(id.clone())));
    }
}

/// Le cœur ne dit pas ce que ses questions risquent : toutes perdent quelque chose (fichiers,
/// travaux en cours), sauf celles dont le bouton d'accord est listé ici.
fn level(accept: &str) -> PromptLevel {
    let harmless = ["debug.install.ok"];
    if harmless.iter().any(|key| t(key).as_ref() == accept) {
        PromptLevel::Info
    } else {
        PromptLevel::Critical
    }
}

/// Exécute une demande adressée à la fenêtre principale `window`, sur le fil principal.
pub fn serve(request: WindowRequest, window: Option<AnyWindowHandle>, cx: &mut App) {
    match request {
        WindowRequest::PickFolder { title, reply } => {
            let picked = cx.prompt_for_paths(PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some(title.into()),
            });
            cx.spawn(async move |_| {
                if let Ok(picked) = picked.await {
                    let folder = picked.map(|paths| paths.and_then(|p| p.into_iter().next()));
                    let _ = reply.send(folder.map_err(failed));
                }
            })
            .detach();
        }
        // gpui ne sait ni titrer ce dialogue ni filtrer par type : le nom proposé porte déjà
        // l'extension.
        WindowRequest::SaveFile { request, reply } => {
            let folder = std::env::home_dir().unwrap_or_default();
            let picked = cx.prompt_for_new_path(&folder, Some(&request.file_name));
            cx.spawn(async move |_| {
                if let Ok(picked) = picked.await {
                    let _ = reply.send(picked.map_err(failed));
                }
            })
            .detach();
        }
        WindowRequest::Confirm { request, reply } => {
            let Some(window) = window else { return };
            let answer = window.update(cx, |_, window, cx| {
                window.request_attention();
                let level = level(&request.accept);
                let buttons = [
                    PromptButton::ok(request.accept),
                    PromptButton::cancel(request.cancel),
                ];
                let (title, message) = (&request.title, &request.message);
                window.prompt(level, title, Some(message), &buttons, cx)
            });
            let Ok(answer) = answer else { return };
            cx.spawn(async move |_| {
                if let Ok(button) = answer.await {
                    let _ = reply.send(button == 0);
                }
            })
            .detach();
        }
        WindowRequest::Notify { title, body } => {
            // Une étiquette par alerte : deux alertes de même titre ne se remplacent pas.
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            let tag = format!("alerte-{}", NEXT.fetch_add(1, Ordering::Relaxed));
            cx.show_system_notification(SystemNotification {
                tag: tag.into(),
                title: title.into(),
                body: body.into(),
                actions: Vec::new(),
            });
            let sound = cx.has_global::<super::state::Current>()
                && super::state(cx)
                    .read(cx)
                    .core()
                    .settings
                    .get()
                    .notifications
                    .sound;
            if sound {
                super::alerts::play_sound();
            }
        }
        WindowRequest::UnsavedFiles { reply } => {
            let files = if cx.has_global::<super::state::Current>() {
                let state = super::state(cx);
                Ok(state.read(cx).unsaved(&CloseTarget::Application, cx))
            } else {
                Err(failed("l'application n'est pas prête"))
            };
            let _ = reply.send(files);
        }
        WindowRequest::Attention => {
            let _ = window.map(|w| w.update(cx, |_, window, _| window.request_attention()));
        }
        WindowRequest::Raise => {
            let _ = window.map(|w| w.update(cx, |_, window, _| window.activate_window()));
        }
    }
}

fn failed(e: impl std::fmt::Display) -> Error {
    Error::msg(e.to_string())
}
