//! Les fichiers ouverts dans l'éditeur, vus par `ideuh_core::refactor` : leurs modifications y sont
//! faites sur place (annulables, à enregistrer), et ils suivent les renommages et suppressions.
//!
//! Le cœur travaille sur un fil à part, disque compris. Seul ce qui touche un onglet revient au fil
//! principal, une demande à la fois ([`Request::serve`]) ; le fil de travail attend la réponse.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use gpui::{App, Entity, Window};
use gpui_component::input::Rope;
use ideuh_core::error::{Error, Result};
use ideuh_core::refactor::Buffers;
use smol::channel::{Receiver, Sender, bounded};

use crate::editor::EditorView;
use crate::ui::i18n::t_with;

/// Texte du fichier `path` s'il est dans un onglet et déjà lu, éventuellement non enregistré.
pub fn open_text(editor: &Entity<EditorView>, path: &Path, cx: &App) -> Option<String> {
    let state = editor.read(cx).state(path)?;
    Some(state.read(cx).value().to_string())
}

enum Change {
    SetText {
        path: PathBuf,
        /// Texte que l'éditeur doit encore avoir : l'utilisateur peut écrire pendant ce temps.
        expected: Rope,
        text: String,
    },
    Renamed {
        from: PathBuf,
        to: PathBuf,
    },
    Closed {
        path: PathBuf,
    },
}

/// Changement d'un onglet demandé par le fil de travail. Détruit sans réponse, il vaut un refus.
pub struct Request {
    change: Change,
    done: Sender<bool>,
}

impl Request {
    /// Fait le changement, sur le fil principal.
    pub fn serve(self, editor: &Entity<EditorView>, window: &mut Window, cx: &mut App) {
        let done = editor.update(cx, |editor, cx| match self.change {
            Change::SetText {
                path,
                expected,
                text,
            } => {
                let state = editor.state(&path);
                let same = state.is_some_and(|state| *state.read(cx).text() == expected);
                same && editor.replace_text(&path, &text, window, cx)
            }
            Change::Renamed { from, to } => {
                editor.renamed(&from, &to, window, cx);
                true
            }
            Change::Closed { path } => {
                editor.removed(&path, window, cx);
                true
            }
        });
        let _ = self.done.try_send(done);
    }
}

/// Demandes du fil de travail. Détruit, il refuse les suivantes et celle qui attendait.
pub struct Requests(Receiver<Request>);

impl Requests {
    /// `None` quand le travail est fini.
    pub async fn next(&self) -> Option<Request> {
        self.0.recv().await.ok()
    }
}

impl Drop for Requests {
    fn drop(&mut self) {
        // Une demande déjà envoyée resterait dans le canal, et le fil de travail attendrait sans
        // fin.
        self.0.close();
        while self.0.try_recv().is_ok() {}
    }
}

/// Fichiers ouverts, tenus par le fil de travail : leurs textes sont ceux du départ, puis ceux qu'il
/// y a mis.
pub struct RemoteBuffers {
    texts: BTreeMap<PathBuf, Rope>,
    requests: Sender<Request>,
}

/// Les fichiers ouverts, à confier au fil de travail, et les demandes à servir pendant ce temps.
pub fn remote(editor: &Entity<EditorView>, cx: &App) -> (RemoteBuffers, Requests) {
    let view = editor.read(cx);
    let texts = view.paths().filter_map(|path| {
        let text = view.state(path)?.read(cx).text().clone();
        Some((path.to_path_buf(), text))
    });
    let (requests, served) = bounded(1);
    let buffers = RemoteBuffers {
        texts: texts.collect(),
        requests,
    };
    (buffers, Requests(served))
}

impl RemoteBuffers {
    /// Attend que le fil principal ait fait le changement ; `false` s'il refuse ou n'est plus là.
    fn ask(&self, change: Change) -> bool {
        let (done, answer) = bounded(1);
        let request = Request { change, done };
        self.requests.send_blocking(request).is_ok() && answer.recv_blocking().unwrap_or(false)
    }
}

impl Buffers for RemoteBuffers {
    fn text(&self, path: &Path) -> Option<String> {
        self.texts.get(path).map(Rope::to_string)
    }

    fn set_text(&mut self, path: &Path, text: &str) -> Result<()> {
        let refused = |key| {
            let path = path.display().to_string();
            Err(Error::msg(t_with(key, &[("path", &path)]).to_string()))
        };
        let Some(expected) = self.texts.get(path).cloned() else {
            return refused("refactor.notOpen");
        };
        let set = self.ask(Change::SetText {
            path: path.to_path_buf(),
            expected,
            text: text.to_string(),
        });
        if !set {
            return refused("native.refactor.changed");
        }
        self.texts.insert(path.to_path_buf(), Rope::from(text));
        Ok(())
    }

    fn renamed(&mut self, from: &Path, to: &Path) {
        let texts = std::mem::take(&mut self.texts);
        let moved = |path: PathBuf| match path.strip_prefix(from) {
            Ok(rest) if rest.as_os_str().is_empty() => to.to_path_buf(),
            Ok(rest) => to.join(rest),
            Err(_) => path,
        };
        self.texts = texts
            .into_iter()
            .map(|(path, text)| (moved(path), text))
            .collect();
        self.ask(Change::Renamed {
            from: from.to_path_buf(),
            to: to.to_path_buf(),
        });
    }

    fn closed(&mut self, path: &Path) {
        self.texts.retain(|open, _| !open.starts_with(path));
        self.ask(Change::Closed {
            path: path.to_path_buf(),
        });
    }
}
