//! Dessin de l'éditeur : barre des onglets, bandeau de conflit, aller à la ligne, texte et sa
//! colonne d'annotations, barre d'état.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, ClipboardItem, Context, Entity, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, ParentElement, Pixels, Render, SharedString, Styled, Subscription,
    TextRun, WeakEntity, Window, canvas, div, img, point, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{
    Editor, EditorState, Escape, GutterColumn, Input, InputEvent, InputHitArea, InputState,
    default_context_menu, spelling_context_menu,
};
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::notification::Notification;
use gpui_component::tab::{Tab, TabBar};
use gpui_component::{ActiveTheme, Icon, RopeExt, Sizable, WindowExt, h_flex, v_flex};
use ideuh_core::documents::Status as DocStatus;
use ideuh_core::fs::FileContent;
use ideuh_core::platform::Slash;

use super::area::{EditorEvent, EditorView, Requested};
use super::gutter::GutterArea;
use super::markdown::Leader;
use super::tabs::Side;
use super::text;
use crate::ui::commands::{
    self, FindInFile, FormatDocument, ReplaceInFile, SaveFile, SendToClaude, keymap,
};
use crate::ui::conversations::mention::{Mention, selected_lines};
use crate::ui::explorer::{RevealInTree, file_icon};
use crate::ui::i18n::{t, t_with};
use crate::ui::icons::IconName;
use crate::ui::lsp;

const KEY_CONTEXT: &str = "IdeuhFiles";
/// Largeur maximale d'un onglet : un nom plus long est coupé.
const TAB_WIDTH: f32 = 220.;
/// Caractères affichés dans la colonne d'annotations, au plus.
const ANNOTATION_CHARS: usize = 40;

/// Raccourcis rappelés quand aucun fichier n'est ouvert.
const WELCOME_KEYS: &[(&str, &str)] = &[
    ("view.files", "editor.shortcuts.explorer"),
    ("view.claude", "common.views.claude"),
    ("view.terminal", "common.views.terminal"),
    ("file.quickOpen", "editor.shortcuts.findFile"),
    ("symbol.search", "editor.shortcuts.findSymbol"),
    ("search.files", "editor.shortcuts.findInFiles"),
    ("palette", "editor.shortcuts.commandPalette"),
    ("claude.new", "editor.shortcuts.newConversation"),
    ("terminal.new", "editor.shortcuts.newTerminal"),
    ("app.preferences", "editor.shortcuts.preferences"),
];

/// Saisie de « aller à la ligne ».
pub(super) struct GoToLine {
    input: Entity<InputState>,
    /// La saisie n'est pas une position.
    wrong: bool,
    _events: Subscription,
}

impl EditorView {
    // -----------------------------------------------------------------------
    // Commandes
    // -----------------------------------------------------------------------

    /// Ouvre la recherche du fichier affiché, avec ou sans remplacement.
    pub fn find(&mut self, replace: bool, window: &mut Window, cx: &mut Context<Self>) {
        // La recherche porte sur le texte, pas sur son aperçu.
        self.show_source(true, window, cx);
        if let Some(state) = self.active_state() {
            state.update(cx, |state, cx| state.open_search(replace, cx));
        }
    }

    /// Demande la ligne où aller.
    pub fn ask_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_state().is_none() {
            return;
        }
        self.show_source(true, window, cx);
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t("native.editor.goToLinePlaceholder"))
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        let events = cx.subscribe_in(&input, window, |this, input, event, window, cx| {
            match event {
                InputEvent::PressEnter { .. } => {
                    match text::parse_position(&input.read(cx).value()) {
                        Some((line, column)) => this.go_to(line, column, window, cx),
                        None => {
                            if let Some(going) = &mut this.going {
                                going.wrong = true;
                            }
                        }
                    }
                }
                InputEvent::Change => {
                    if let Some(going) = &mut this.going {
                        going.wrong = false;
                    }
                }
                _ => return,
            }
            cx.notify();
        });
        self.going = Some(GoToLine {
            input,
            wrong: false,
            _events: events,
        });
        cx.notify();
    }

    fn relative(&self, path: &std::path::Path, cx: &App) -> String {
        let root = self.workspace.read(cx).root();
        let relative = root.and_then(|root| path.strip_prefix(root).ok());
        relative.unwrap_or(path).slash()
    }

    /// Envoie à Claude les lignes sélectionnées, ou le fichier sans sélection.
    pub fn send_selection(&mut self, cx: &mut Context<Self>) {
        let (Some(path), Some(state)) = (self.path(), self.active_state()) else {
            return;
        };
        let state = state.read(cx);
        let (range, text) = (state.selected_range(), state.text());
        let position = |offset| {
            let position = text.offset_to_position(offset);
            (position.line, position.character)
        };
        let mention = Mention {
            path: path.to_path_buf(),
            lines: selected_lines(position(range.start), position(range.end)),
        };
        self.send(mention, cx);
    }

    fn send(&self, mention: Mention, cx: &mut Context<Self>) {
        self.workspace.update(cx, |_, cx| cx.emit(mention));
    }

    /// Envoie à Claude le fichier affiché, texte ou non.
    pub fn send_file(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = self.path() {
            self.send(Mention::file(path), cx);
        }
    }

    fn copy(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let copied = t_with("files.copied", &[("text", &text)]);
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        window.push_notification(Notification::info(copied), cx);
    }

    // -----------------------------------------------------------------------
    // Onglets
    // -----------------------------------------------------------------------

    /// Onglets des fichiers, posés par le volet central à côté de ceux des graphes. `shown` : un
    /// fichier est à l'écran, et non un graphe ou une page.
    pub fn tab_bar(&self, shown: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (dark, dirty, conflict) = (theme.is_dark(), theme.muted_foreground, theme.warning);
        let mut items = Vec::new();
        for tab in self.tabs.iter() {
            let id = tab.id;
            let name = tab.path.file_name().unwrap_or_default().to_string_lossy();
            let icon = img(file_icon(&name, dark)).size(px(14.));
            // Pastille d'un fichier modifié ; en couleur d'alerte s'il l'est aussi sur le disque.
            // Un fichier supprimé du disque garde son onglet en couleur d'alerte.
            let mark = (tab.data.dirty || tab.data.gone).then(|| {
                match tab.data.gone || self.has_conflict(&tab.path) {
                    true => conflict,
                    false => dirty,
                }
            });
            let close = Button::new(("fermer-fichier", id))
                .ghost()
                .xsmall()
                .icon(IconName::X)
                .tooltip(t("native.tab.close"))
                .on_click(cx.listener(move |this, _, window, cx| {
                    // Sans cela, le clic activerait aussi l'onglet qui prend la place.
                    cx.stop_propagation();
                    this.close(vec![id], window, cx);
                }));
            items.push(
                Tab::new()
                    .label(name.into_owned())
                    .prefix(h_flex().pl_2().child(icon))
                    .suffix(
                        h_flex()
                            .pr_1()
                            .gap_1()
                            .children(mark.map(|color| {
                                div().size(px(6.)).flex_none().rounded_full().bg(color)
                            }))
                            .child(close),
                    )
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |this, _, window, cx| this.close(vec![id], window, cx)),
                    ),
            );
        }
        let active = self.tabs.active().filter(|_| shown);
        let active = active.and_then(|tab| self.tabs.index(tab.id));
        let menu = cx.weak_entity();
        TabBar::new("fichiers-ouverts")
            .when_some(active, |bar, index| bar.selected_index(index))
            .max_width(px(TAB_WIDTH))
            .track_scroll(&self.bar_scroll)
            .menu(true)
            .when_some(self.mode_buttons(cx).filter(|_| shown), |bar, modes| {
                bar.suffix(modes)
            })
            .children(items)
            .on_click(cx.listener(|this, index: &usize, window, cx| {
                if let Some(id) = this.tabs.at(*index).map(|tab| tab.id) {
                    this.going = None;
                    this.asked(id, cx);
                    this.activate(id, window, cx);
                    this.focus_active(window, cx);
                    // Un graphe pouvait être à l'écran.
                    cx.emit(Requested);
                }
            }))
            .on_reorder({
                let this = cx.weak_entity();
                move |from, to, _, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.tabs.reorder(from, to);
                        this.changed(cx);
                    });
                }
            })
            .context_menu(move |index, popup, _, cx| match menu.upgrade() {
                Some(view) => tab_menu(popup, view.read(cx), &menu, index, cx),
                None => popup,
            })
    }

    // -----------------------------------------------------------------------
    // Contenu
    // -----------------------------------------------------------------------

    /// Le fichier de l'onglet affiché a disparu du disque alors qu'il est modifié ici.
    fn gone_banner(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        self.path().filter(|path| self.is_gone(path))?;
        let theme = cx.theme();
        Some(
            h_flex()
                .flex_none()
                .gap_2()
                .px_3()
                .py_1()
                .text_sm()
                .bg(theme.muted)
                .child(Icon::new(IconName::TriangleAlert).text_color(theme.warning))
                .child(div().flex_1().min_w_0().child(t("editor.gone.message")))
                .child(
                    Button::new("enregistrer-supprime")
                        .small()
                        .label(t("editor.gone.save"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.save(window, cx);
                            this.focus_active(window, cx);
                        })),
                )
                .child(
                    Button::new("fermer-supprime")
                        .small()
                        .label(t("editor.gone.close"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.close_file(window, cx);
                        })),
                ),
        )
    }

    /// Le fichier a changé sur le disque alors qu'il est modifié ici.
    fn conflict_banner(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let path = self.path().filter(|path| self.has_conflict(path))?;
        let (reloaded, kept) = (path.to_path_buf(), path.to_path_buf());
        let theme = cx.theme();
        Some(
            h_flex()
                .flex_none()
                .gap_2()
                .px_3()
                .py_1()
                .text_sm()
                .bg(theme.muted)
                .child(Icon::new(IconName::TriangleAlert).text_color(theme.warning))
                .child(div().flex_1().min_w_0().child(t("editor.conflict.message")))
                .child(
                    Button::new("recharger")
                        .small()
                        .label(t("editor.conflict.reload"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.reload(&reloaded, window, cx);
                            this.focus_active(window, cx);
                        })),
                )
                .child(
                    Button::new("garder")
                        .small()
                        .label(t("editor.conflict.keep"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.keep(&kept, cx);
                            this.focus_active(window, cx);
                        })),
                ),
        )
    }

    /// Bandeau posé par une autre fonction ([`super::Notice`]).
    fn notice_banner(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let notice = self.notice()?.clone();
        let theme = cx.theme();
        Some(
            h_flex()
                .flex_none()
                .gap_2()
                .px_3()
                .py_1()
                .text_sm()
                .bg(theme.muted)
                .child(Icon::new(IconName::TriangleAlert).text_color(theme.warning))
                .child(div().flex_1().min_w_0().child(notice.text))
                .child(
                    Button::new("action-du-bandeau")
                        .small()
                        .label(notice.button)
                        .on_click(move |_, window, cx| (notice.action)(window, cx)),
                ),
        )
    }

    fn line_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let going = self.going.as_ref()?;
        let danger = cx.theme().danger;
        Some(
            h_flex()
                .flex_none()
                .gap_2()
                .px_3()
                .py_1()
                .border_b_1()
                .border_color(cx.theme().border)
                .text_sm()
                .on_action(cx.listener(|this, _: &Escape, window, cx| {
                    this.going = None;
                    this.focus_active(window, cx);
                    cx.notify();
                }))
                .child(t("native.editor.goToLine"))
                .child(
                    div()
                        .w(px(180.))
                        .when(going.wrong, |field| field.text_color(danger))
                        .child(Input::new(&going.input).small()),
                ),
        )
    }

    fn body(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(tab) = self.tabs.active() else {
            return welcome(cx).into_any_element();
        };
        if let Some(media) = self.active_media() {
            return media.element();
        }
        let message = match self.docs.status(&tab.path.slash()) {
            Some(DocStatus::Ready) => {
                return self.with_preview(|cx| self.text(&tab.data.state, window, cx), cx);
            }
            Some(DocStatus::Binary) => t("editor.binary"),
            Some(DocStatus::TooLarge { size }) => too_large(size),
            Some(DocStatus::Error { message }) => message.to_string().into(),
            Some(DocStatus::Loading) | None => t("editor.loading"),
        };
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .text_color(cx.theme().muted_foreground)
            .child(message)
            .into_any_element()
    }

    /// Texte d'un éditeur, avec la police réglée : pour le montrer ailleurs que dans cette vue.
    pub fn surface(&self, state: &Entity<EditorState>) -> Editor {
        Editor::new(state)
            .h_full()
            .appearance(false)
            .bordered(false)
            .text_size(px(self.options.font_size))
            .line_height(px(self.options.line_height))
    }

    fn text(
        &self,
        state: &Entity<EditorState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let width = self.annotations_width(window, cx);
        let menu = state.clone();
        let editor = self.surface(state).context_menu(move |popup, _, cx| {
            let state = menu.read(cx);
            let popup = spelling_context_menu(popup, state.context_menu_misspelling(cx).as_ref());
            default_context_menu(popup, state.context_menu_capabilities())
                .separator()
                .menu(t("editor.sendToClaude"), Box::new(SendToClaude))
        });
        let problems = self.tabs.active().map(|tab| &tab.data.problems);
        let underlined = problems.filter(|problems| !problems.is_empty());
        let underlined = underlined.map(|problems| problems.underlined());
        div()
            .relative()
            .size_full()
            .pl(width)
            // En capture : l'éditeur y verrait un clic dans le texte.
            .capture_any_mouse_down(cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                this.interacted(cx);
                this.gutter_clicked(event, cx);
            }))
            .capture_key_down(cx.listener(|this, _, _, cx| {
                this.lead(Leader::Source, cx);
                this.interacted(cx);
            }))
            .child(editor)
            .when(width > px(0.), |body| {
                // Après l'éditeur : les lignes sont alors à leur place de cette image.
                body.child(self.annotations(state, width, cx))
            })
            .when_some(underlined, |body, rows| {
                body.child(keep_underlined(state, rows, cx))
            })
            .into_any_element()
    }

    /// Largeur de la colonne d'annotations ; nulle sans annotation.
    fn annotations_width(&self, window: &mut Window, cx: &App) -> Pixels {
        let Some(marks) = self.path().and_then(|path| self.file_marks(path)) else {
            return px(0.);
        };
        let longest = marks.borrow().longest_annotation();
        if longest == 0 {
            return px(0.);
        }
        let font = gpui::font(cx.theme().mono_font_family.clone());
        let size = px(self.options.font_size);
        let text = window.text_system();
        let letter = text.advance(text.resolve_font(&font), size, 'm');
        let letter = letter.map_or(size * 0.6, |advance| advance.width);
        letter * (longest.min(ANNOTATION_CHARS) + 2) as f32
    }

    fn annotations(
        &self,
        state: &Entity<EditorState>,
        width: Pixels,
        cx: &App,
    ) -> impl IntoElement + use<> {
        let marks = self.path().and_then(|path| self.file_marks(path));
        let (state, options) = (state.clone(), self.options);
        let font = gpui::font(cx.theme().mono_font_family.clone());
        canvas(
            |_, _, _| (),
            move |bounds, (), window, cx| {
                let rows = state.read(cx).visible_row_range();
                let (Some(marks), Some(rows)) = (marks, rows) else {
                    return;
                };
                for note in marks.borrow().annotations(rows) {
                    let row = note.line.saturating_sub(1) as usize;
                    let Some(line) = state.read(cx).row_bounds(row) else {
                        continue;
                    };
                    let text: String = note.text.chars().take(ANNOTATION_CHARS).collect();
                    // Le dessin d'une seule ligne refuse les retours.
                    let text = SharedString::from(text.replace(['\n', '\r'], " "));
                    let run = TextRun {
                        len: text.len(),
                        font: font.clone(),
                        color: note.color,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let size = px(options.font_size);
                    let shaped = window.text_system().shape_line(text, size, &[run], None);
                    let origin = point(bounds.left() + px(8.), line.top());
                    window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
                        let _ = shaped.paint(
                            origin,
                            px(options.line_height),
                            gpui::TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                    });
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .w(width)
        .h_full()
    }

    fn gutter_clicked(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        if event.button != MouseButton::Left {
            return;
        }
        let (Some(state), Some(path)) = (self.active_state(), self.path()) else {
            return;
        };
        let state = state.read(cx);
        let clicked = match state.hit_test(event.position) {
            Some(hit) => match hit.area {
                InputHitArea::Gutter { column, .. }
                    if !matches!(
                        column,
                        Some(GutterColumn::LineNumbers | GutterColumn::FoldIcons)
                    ) =>
                {
                    hit.row
                        .filter(|_| !hit.spacer)
                        .map(|row| (row, GutterArea::Icons))
                }
                _ => None,
            },
            // À gauche de l'éditeur : la colonne d'annotations.
            None => state.visible_row_range().and_then(|mut rows| {
                let row = rows.find(|row| {
                    state.row_bounds(*row).is_some_and(|line| {
                        let y = event.position.y;
                        event.position.x < line.left() && y >= line.top() && y < line.bottom()
                    })
                });
                row.map(|row| (row, GutterArea::Annotations))
            }),
        };
        if let Some((row, area)) = clicked {
            let path = path.to_path_buf();
            let line = row as u32 + 1;
            cx.stop_propagation();
            cx.emit(EditorEvent::GutterClicked { path, line, area });
        }
    }

    /// Une position demandée avant le premier dessin est montrée juste après.
    fn reveal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.drawn_state(cx).is_none() {
            self.reveal_in_preview(cx);
            return;
        }
        let Some(state) = self.active_state().cloned() else {
            return;
        };
        let id = self.tabs.active().map(|tab| tab.id);
        let Some(tab) = id.and_then(|id| self.tabs.get_mut(id)) else {
            return;
        };
        let Some(range) = tab.data.reveal.clone() else {
            return;
        };
        if state.read(cx).visible_row_range().is_none() {
            // Pas encore dessiné : à l'image suivante.
            cx.on_next_frame(window, |_, _, cx| cx.notify());
            return;
        }
        tab.data.reveal = None;
        cx.defer_in(window, move |_, _, cx| {
            state.update(cx, |state, cx| {
                // Le curseur a bougé depuis : l'utilisateur est ailleurs.
                if state.selected_range() == range {
                    state.set_selected_range(range, cx);
                }
            });
        });
    }

    fn status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let choice = self.source_choice().map(|source| {
            let label = match source {
                true => "native.media.showPreview",
                false => "native.media.showSource",
            };
            Button::new("source-ou-apercu")
                .ghost()
                .xsmall()
                .label(t(label))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.show_source(!source, window, cx);
                }))
        });
        // Un aperçu n'a ni curseur ni fins de ligne.
        let text = self
            .active_state()
            .filter(|_| self.active_media().is_none());
        let server = self.path().and_then(|path| lsp::chip(&self.lsp, path, cx));
        let mut parts = Vec::new();
        if let Some(tab) = self.tabs.active() {
            let modified = match tab.data.dirty {
                true => format!(" ({})", t("native.editor.modified")),
                false => String::new(),
            };
            parts.push(format!("{}{modified}", self.relative(&tab.path, cx)));
        }
        if let (Some(tab), Some(state)) = (self.tabs.active(), text) {
            let cursor = state.read(cx).cursor_position();
            let line = (cursor.line + 1).to_string();
            let column = (cursor.character + 1).to_string();
            let position = [("line", line.as_str()), ("column", column.as_str())];
            parts.push(t_with("native.editor.position", &position).into());
            parts.push(tab.data.language.to_string());
            if tab.data.large {
                parts.push(t("native.editor.largeFile").into());
            }
            let crlf = self.docs.is_crlf(&tab.path.slash());
            parts.push(if crlf { "CRLF" } else { "LF" }.to_string());
        }
        let mut parts = parts.into_iter();
        let path = parts.next().unwrap_or_default();
        h_flex()
            .flex_none()
            .gap_4()
            .px_2()
            .py_0p5()
            .border_t_1()
            .border_color(cx.theme().border)
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(div().flex_1().min_w_0().truncate().child(path))
            .children(choice)
            .children(server)
            .children(parts.map(|part| div().flex_none().child(part)))
    }
}

/// Dessiné après l'éditeur, il en connaît les lignes affichées : sorties de `underlined`, leurs
/// diagnostics sont à souligner pour l'image suivante.
fn keep_underlined(
    state: &Entity<EditorState>,
    underlined: std::ops::Range<usize>,
    cx: &Context<EditorView>,
) -> impl IntoElement + use<> {
    let (state, this) = (state.clone(), cx.weak_entity());
    canvas(
        |_, _, _| (),
        move |_, (), _, cx| {
            let Some(rows) = state.read(cx).visible_row_range() else {
                return;
            };
            if underlined.start <= rows.start && rows.end <= underlined.end {
                return;
            }
            cx.defer(move |cx| {
                let _ = this.update(cx, |this, cx| {
                    if let Some(path) = this.path().map(std::path::Path::to_path_buf) {
                        this.underline(&path, cx);
                    }
                });
            });
        },
    )
    .absolute()
    .size_0()
}

fn too_large(size: u64) -> SharedString {
    let size = format!("{:.1}", size as f64 / 1024. / 1024.);
    t_with("editor.tooLarge", &[("size", &size)])
}

/// Pourquoi un contenu lu sur le disque ne peut pas être affiché, s'il ne peut pas l'être.
pub(super) fn unreadable(content: &FileContent) -> Option<SharedString> {
    match content {
        FileContent::Text { .. } => None,
        FileContent::Binary => Some(t("editor.binary")),
        FileContent::TooLarge { size } => Some(too_large(*size)),
    }
}

/// Aucun fichier ouvert : les raccourcis utiles.
fn welcome(cx: &App) -> impl IntoElement + use<> {
    let map = keymap(cx);
    let theme = cx.theme();
    let keys = WELCOME_KEYS.iter().filter_map(|(command, label)| {
        let combo = map.combos(command).first()?.to_string();
        Some(
            h_flex()
                .w(px(340.))
                .justify_between()
                .child(t(label))
                .child(
                    div()
                        .px_1p5()
                        .rounded(theme.radius)
                        .bg(theme.muted)
                        .child(combo),
                ),
        )
    });
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap_1()
        .text_sm()
        .text_color(theme.muted_foreground)
        .children(keys)
}

fn tab_menu(
    menu: PopupMenu,
    view: &EditorView,
    this: &WeakEntity<EditorView>,
    index: usize,
    cx: &App,
) -> PopupMenu {
    type Act = fn(&mut EditorView, u64, &mut Window, &mut Context<EditorView>);
    let Some(tab) = view.tabs.at(index) else {
        return menu;
    };
    let (id, gone, changed) = (tab.id, tab.data.gone, view.has_diff(&tab.path, cx));
    let count = view.tabs.iter().len();
    let item = |label: &str, act: Act| {
        let this = this.clone();
        PopupMenuItem::new(t(label)).on_click(move |_, window, cx| {
            let _ = this.update(cx, |this, cx| act(this, id, window, cx));
        })
    };
    menu.item(item("menu.tabs.close", |this, id, window, cx| {
        this.close(vec![id], window, cx)
    }))
    .item(
        item("menu.tabs.closeOthers", |this, id, window, cx| {
            this.close_beside(id, Side::Others, window, cx)
        })
        .disabled(count < 2),
    )
    .item(
        item("menu.tabs.closeLeft", |this, id, window, cx| {
            this.close_beside(id, Side::Left, window, cx)
        })
        .disabled(index == 0),
    )
    .item(
        item("menu.tabs.closeRight", |this, id, window, cx| {
            this.close_beside(id, Side::Right, window, cx)
        })
        .disabled(index + 1 >= count),
    )
    .item(item("menu.tabs.closeUnmodified", |this, _, window, cx| {
        let tabs = this.tabs.iter().filter(|tab| !tab.data.dirty);
        let ids = tabs.map(|tab| tab.id).collect();
        this.close(ids, window, cx)
    }))
    .item(item("menu.tabs.closeAll", |this, _, window, cx| {
        let ids = this.tabs.iter().map(|tab| tab.id).collect();
        this.close(ids, window, cx)
    }))
    .separator()
    .when(changed, |menu| {
        menu.item(item("menu.tabs.openDiff", |this, id, _, cx| {
            if let Some(tab) = this.tabs.get(id) {
                this.show_diff(&tab.path, cx);
            }
        }))
    })
    .item(
        item("menu.tabs.revealInTree", |this, id, _, cx| {
            if let Some(path) = this.tabs.get(id).map(|tab| tab.path.clone()) {
                this.workspace
                    .update(cx, |_, cx| cx.emit(RevealInTree(path)));
            }
        })
        .disabled(gone),
    )
    .item(
        item("menu.tabs.sendToClaude", |this, id, _, cx| {
            if let Some(path) = this.tabs.get(id).map(|tab| tab.path.clone()) {
                this.send(Mention::file(path), cx);
            }
        })
        .disabled(gone),
    )
    .separator()
    .item(item("common.actions.copyPath", |this, id, window, cx| {
        if let Some(path) = this.tabs.get(id).map(|tab| tab.path.slash()) {
            this.copy(path, window, cx);
        }
    }))
    .item(item(
        "common.actions.copyRelativePath",
        |this, id, window, cx| {
            if let Some(path) = this.tabs.get(id).map(|tab| this.relative(&tab.path, cx)) {
                this.copy(path, window, cx);
            }
        },
    ))
}

impl Render for EditorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.feed_preview(window, cx);
        self.reveal(window, cx);
        let ready = self.active_state().is_some();
        let drawn = self.drawn_state(cx).is_some();
        self.mode_actions(v_flex(), cx)
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            // Sans texte affiché, ces commandes n'ont pas d'objet : leur raccourci reste libre.
            .when(ready, |view| {
                view.on_action(cx.listener(|this, _: &SaveFile, window, cx| {
                    this.save(window, cx);
                }))
                .on_action(cx.listener(|this, _: &commands::GoToLine, window, cx| {
                    this.ask_line(window, cx);
                }))
                .on_action(cx.listener(
                    |this, _: &FormatDocument, window, cx| {
                        this.format(window, cx);
                    },
                ))
            })
            .when(drawn, |view| {
                view.on_action(cx.listener(|this, _: &SendToClaude, _, cx| {
                    this.send_selection(cx);
                }))
            })
            // La recherche a lieu dans le texte de l'éditeur : sans objet devant l'aperçu seul.
            .when(drawn, |view| {
                view.on_action(cx.listener(|this, _: &FindInFile, window, cx| {
                    this.find(false, window, cx);
                }))
                .on_action(cx.listener(|this, _: &ReplaceInFile, window, cx| {
                    this.find(true, window, cx);
                }))
            })
            .children(
                self.path()
                    .and_then(|path| lsp::banner(&self.lsp, path, cx)),
            )
            .children(self.gone_banner(cx))
            .children(self.conflict_banner(cx))
            .children(self.notice_banner(cx))
            .children(self.line_bar(cx))
            .child(div().flex_1().min_h_0().child(self.body(window, cx)))
            .when(self.tabs.iter().len() > 0, |view| {
                view.child(self.status_bar(cx))
            })
    }
}
