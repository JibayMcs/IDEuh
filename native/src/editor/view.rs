//! La vue du volet : liste des fichiers, éditeur, barre d'état.

use std::path::{Path, PathBuf};

use gpui::prelude::FluentBuilder;
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, InteractiveElement, IntoElement, KeyBinding,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Subscription, Window,
    actions, div, px,
};
use gpui_component::ActiveTheme;
use gpui_component::input::{Editor, EditorState, InputEvent, Position, Rope};

use super::file::{self, Format};
use crate::ui::commands::SaveFile;
use crate::ui::i18n::{t, t_with};

const KEY_CONTEXT: &str = "IdeuhEditor";

actions!(ideuh_editor, [Save]);

pub fn bind_keys(cx: &mut App) {
    let save = if cfg!(target_os = "macos") {
        "cmd-s"
    } else {
        "ctrl-s"
    };
    cx.bind_keys([KeyBinding::new(save, Save, Some(KEY_CONTEXT))]);
}

/// Le fichier ouvert, tel qu'il est sur le disque.
struct Document {
    path: PathBuf,
    format: Format,
    saved: Rope,
}

/// Un fichier a été demandé à l'éditeur : ce qui l'affiche le montre, même s'il était déjà ouvert.
pub struct Requested;

impl EventEmitter<Requested> for EditorView {}

pub struct EditorView {
    state: Entity<EditorState>,
    /// Liste des fichiers du prototype ; absente dans l'application, qui a son explorateur.
    files: Option<Vec<PathBuf>>,
    document: Option<Document>,
    modified: bool,
    /// Fichier demandé alors que le texte courant n'est pas enregistré : un second clic confirme.
    pending: Option<PathBuf>,
    /// Fermeture demandée alors que le texte n'est pas enregistré : une seconde confirme.
    closing: bool,
    error: Option<SharedString>,
    _subscriptions: [Subscription; 2],
}

impl EditorView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self::embedded(window, cx);
        this.files = Some(file::list(Path::new(".")));
        this
    }

    /// L'éditeur seul, sans sa liste de fichiers.
    pub fn embedded(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("plaintext")
                .line_number(true)
                .soft_wrap(false)
        });
        let subscriptions = [
            cx.subscribe(&state, |this: &mut Self, state, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.closing = false;
                    // La comparaison s'arrête à la longueur tant qu'elle diffère.
                    this.modified = match &this.document {
                        Some(document) => *state.read(cx).text() != document.saved,
                        None => false,
                    };
                    cx.notify();
                }
            }),
            // La barre d'état suit le curseur.
            cx.observe(&state, |_, _, cx| cx.notify()),
        ];
        Self {
            state,
            files: None,
            document: None,
            modified: false,
            pending: None,
            closing: false,
            error: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn state(&self) -> &Entity<EditorState> {
        &self.state
    }

    /// Fichier ouvert.
    pub fn path(&self) -> Option<&Path> {
        self.document
            .as_ref()
            .map(|document| document.path.as_path())
    }

    /// Le texte n'est pas enregistré.
    pub fn is_modified(&self) -> bool {
        self.modified
    }

    /// `old` (fichier ou dossier) s'appelle maintenant `new` : le fichier ouvert suit.
    pub fn renamed(&mut self, old: &Path, new: &Path, cx: &mut Context<Self>) {
        let Some(document) = &mut self.document else {
            return;
        };
        let Ok(rest) = document.path.strip_prefix(old) else {
            return;
        };
        // `join` d'un reste vide ajouterait un séparateur final.
        document.path = match rest.as_os_str().is_empty() {
            true => new.to_path_buf(),
            false => new.join(rest),
        };
        let language = file::language(&document.path);
        self.state
            .update(cx, |state, cx| state.set_highlighter(language, cx));
        cx.notify();
    }

    /// `path` (fichier ou dossier) a été supprimé : le fichier ouvert qu'il contient est refermé.
    pub fn removed(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        if self.path().is_some_and(|open| open.starts_with(path)) {
            self.clear(window, cx);
        }
    }

    /// Referme le fichier ouvert (Ctrl+W). Un texte non enregistré demande une seconde fois.
    pub fn close_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.modified && !self.closing {
            self.closing = true;
            self.error = Some(t("native.editor.unsavedClose"));
            cx.notify();
        } else {
            self.clear(window, cx);
        }
    }

    fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.document = None;
        self.state
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.modified = false;
        self.pending = None;
        self.closing = false;
        self.error = None;
        cx.notify();
    }

    /// Place le curseur, et le focus, à une ligne et une colonne à partir de 1 ; la colonne est en
    /// unités UTF-16, comme les donnent la recherche et l'index.
    pub fn go_to(&mut self, line: u32, column: u32, window: &mut Window, cx: &mut Context<Self>) {
        let line = line.saturating_sub(1);
        self.state.update(cx, |state, cx| {
            let text = state.text().to_string();
            let mut units = 0;
            // L'éditeur compte la colonne en caractères.
            let character = text
                .split('\n')
                .nth(line as usize)
                .unwrap_or_default()
                .chars()
                .take_while(|c| {
                    units += c.len_utf16() as u32;
                    units < column
                })
                .count();
            state.set_cursor_position(Position::new(line, character as u32), window, cx);
        });
    }

    /// Remplace le contenu de l'éditeur par celui du fichier. L'historique repart de zéro.
    pub fn open(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        match file::load(path) {
            Ok((text, format)) => {
                let saved = self.state.update(cx, |state, cx| {
                    state.set_highlighter(file::language(path), cx);
                    state.set_value(text, window, cx);
                    state.text().clone()
                });
                self.document = Some(Document {
                    path: path.to_path_buf(),
                    format,
                    saved,
                });
                self.modified = false;
                self.closing = false;
                self.error = None;
            }
            Err(error) => {
                self.error = Some(format!("{} : {error:#}", path.display()).into());
            }
        }
        self.pending = None;
        cx.notify();
    }

    /// Ouverture demandée depuis la liste ou l'explorateur : ne perd pas de texte sans
    /// confirmation. Le fichier déjà ouvert est gardé tel quel.
    pub fn request_open(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.path() == Some(path.as_path()) {
            self.pending = None;
            // Modifié ailleurs et rien à perdre ici : le contenu du disque est repris.
            if !self.modified && self.stale(&path) {
                self.open(&path, window, cx);
            }
        } else if self.modified && self.pending.as_deref() != Some(path.as_path()) {
            self.pending = Some(path);
            self.error = Some(t("native.editor.unsavedSwitch"));
            cx.notify();
        } else {
            self.open(&path, window, cx);
        }
        self.state.update(cx, |state, cx| state.focus(window, cx));
        cx.emit(Requested);
    }

    /// Le fichier sur le disque n'est plus celui qui a été lu.
    fn stale(&self, path: &Path) -> bool {
        self.document
            .as_ref()
            .is_some_and(|document| file::load(path).is_ok_and(|(text, _)| document.saved != text))
    }

    fn save(&mut self, _: &Save, _: &mut Window, cx: &mut Context<Self>) {
        let Some(document) = &mut self.document else {
            return;
        };
        let text = self.state.read(cx).text().clone();
        match file::save(&document.path, &text.to_string(), document.format) {
            Ok(()) => {
                document.saved = text;
                self.modified = false;
                self.pending = None;
                self.closing = false;
                self.error = None;
            }
            Err(error) => {
                self.error = Some(format!("{} : {error:#}", document.path.display()).into());
            }
        }
        cx.notify();
    }

    fn status(&self, cx: &App) -> String {
        let Some(document) = &self.document else {
            return t("native.editor.noFile").into();
        };
        let position = self.state.read(cx).cursor_position();
        let line = (position.line + 1).to_string();
        let column = (position.character + 1).to_string();
        format!(
            "{}{}   {}   {}   {}",
            document.path.display(),
            if self.modified {
                format!(" ({})", t("native.editor.modified"))
            } else {
                String::new()
            },
            file::language(&document.path),
            t_with(
                "native.editor.position",
                &[("line", &line), ("column", &column)]
            ),
            if document.format.crlf { "CRLF" } else { "LF" },
        )
    }

    fn file_list(&self, files: &[PathBuf], cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let current = self
            .document
            .as_ref()
            .and_then(|document| document.path.file_name());
        let hover = cx.theme().secondary;
        let selected = cx.theme().accent;
        div()
            .id("fichiers")
            .w(px(220.))
            .h_full()
            .flex_none()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(cx.theme().border)
            .text_sm()
            .children(files.iter().enumerate().map(|(index, path)| {
                let name = path.file_name().unwrap_or_default();
                let is_current = current == Some(name);
                let path = path.clone();
                div()
                    .id(("fichier", index))
                    .px_2()
                    .py_0p5()
                    .truncate()
                    .cursor_pointer()
                    .when(is_current, |item| item.bg(selected))
                    .hover(move |item| item.bg(hover))
                    .child(name.to_string_lossy().into_owned())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.request_open(path.clone(), window, cx);
                    }))
            }))
    }
}

impl Render for EditorView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .key_context(KEY_CONTEXT)
            .on_action(cx.listener(Self::save))
            // Dans l'application, Ctrl+S vient du registre des commandes.
            .on_action(cx.listener(|this, _: &SaveFile, window, cx| this.save(&Save, window, cx)))
            .size_full()
            .flex()
            .children(self.files.as_deref().map(|files| self.file_list(files, cx)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(
                        div().flex_1().min_h_0().child(
                            Editor::new(&self.state)
                                .h_full()
                                .appearance(false)
                                .bordered(false),
                        ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .px_2()
                            .py_0p5()
                            .border_t_1()
                            .border_color(cx.theme().border)
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(self.status(cx))
                            .when_some(self.error.clone(), |bar, error| {
                                bar.child(div().text_color(cx.theme().danger).child(error))
                            }),
                    ),
            )
    }
}
