//! La vue du prototype (`ideuh-native-proto`) et de ses mesures : un fichier à la fois, choisi dans
//! une liste. L'application a la sienne, `area.rs`.

use std::path::{Path, PathBuf};

use gpui::prelude::FluentBuilder;
use gpui::{
    App, AppContext, Context, Entity, InteractiveElement, IntoElement, KeyBinding, ParentElement,
    Render, SharedString, StatefulInteractiveElement, Styled, Subscription, Window, actions, div,
    px,
};
use gpui_component::ActiveTheme;
use gpui_component::input::{Editor, EditorState, InputEvent, Rope};

use ideuh_core::documents::Format;
use ideuh_core::fs::{self as core_fs, FileContent};

use super::{file, large};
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

pub struct ProtoView {
    state: Entity<EditorState>,
    files: Vec<PathBuf>,
    document: Option<Document>,
    modified: bool,
    /// Fichier demandé alors que le texte courant n'est pas enregistré : un second clic confirme.
    pending: Option<PathBuf>,
    error: Option<SharedString>,
    _subscriptions: [Subscription; 2],
}

impl ProtoView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("plaintext")
                .line_number(true)
                .soft_wrap(false)
        });
        let subscriptions = [
            cx.subscribe(&state, |this: &mut Self, state, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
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
            files: file::list(Path::new(".")),
            document: None,
            modified: false,
            pending: None,
            error: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn state(&self) -> &Entity<EditorState> {
        &self.state
    }

    /// Remplace le contenu de l'éditeur par celui du fichier. L'historique repart de zéro.
    pub fn open(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let loaded = match core_fs::read_editable(path) {
            Ok(FileContent::Text { content }) => Ok(Format::decode(&content)),
            Ok(FileContent::Binary) => Err("fichier binaire".to_string()),
            Ok(FileContent::TooLarge { size }) => {
                Err(format!("fichier trop volumineux ({size} octets)"))
            }
            Err(error) => Err(error.to_string()),
        };
        match loaded {
            Ok((text, format)) => {
                let saved = self.state.update(cx, |state, cx| {
                    let language = file::language(path);
                    state.set_highlighter(language, cx);
                    // Le langage vient d'être posé : le mode précédent est « petit fichier ».
                    large::adapt(state, &text, false, language, window, cx);
                    state.set_value(text, window, cx);
                    state.text().clone()
                });
                self.document = Some(Document {
                    path: path.to_path_buf(),
                    format,
                    saved,
                });
                self.modified = false;
                self.error = None;
            }
            Err(error) => {
                self.error = Some(format!("{} : {error}", path.display()).into());
            }
        }
        self.pending = None;
        cx.notify();
    }

    /// Ouverture demandée depuis la liste : ne perd pas de texte sans confirmation.
    fn request_open(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.modified && self.pending.as_deref() != Some(path.as_path()) {
            self.pending = Some(path);
            self.error = Some(t("native.editor.unsavedSwitch"));
            cx.notify();
        } else {
            self.open(&path, window, cx);
        }
        self.state.update(cx, |state, cx| state.focus(window, cx));
    }

    fn save(&mut self, _: &Save, _: &mut Window, cx: &mut Context<Self>) {
        let Some(document) = &mut self.document else {
            return;
        };
        let text = self.state.read(cx).text().clone();
        let content = document.format.encode(&text.to_string());
        match core_fs::write_text_atomic(&document.path, &content) {
            Ok(()) => {
                document.saved = text;
                self.modified = false;
                self.pending = None;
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
            if document.format.is_crlf() {
                "CRLF"
            } else {
                "LF"
            },
        )
    }

    fn file_list(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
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
            .children(self.files.iter().enumerate().map(|(index, path)| {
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

impl Render for ProtoView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .key_context(KEY_CONTEXT)
            .on_action(cx.listener(Self::save))
            .size_full()
            .flex()
            .child(self.file_list(cx))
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
