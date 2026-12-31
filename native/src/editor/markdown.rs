//! Fichiers Markdown : source, aperçu à côté de la source ou aperçu seul. L'aperçu lui-même est
//! dans `ui/markdown`.

use std::path::Path;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Bounds, Context, DispatchPhase, Entity, Focusable,
    InteractiveElement, IntoElement, MouseDownEvent, ParentElement, Pixels, ScrollEvent, Styled,
    Subscription, Window, canvas, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{EditorState, RopeExt};
use gpui_component::{ActiveTheme, Selectable, Sizable, h_flex};

use super::area::EditorView;
use crate::ui::commands::{MarkdownPreview, MarkdownSource, MarkdownSplit};
use crate::ui::i18n::t;
use crate::ui::icons::IconName;
use crate::ui::markdown::{
    self, Followed, Mode, Preview, images::Images, is_markdown, links::Place,
};

/// Écart de défilement ignoré, en lignes.
const SCROLL_STEP: f32 = 0.02;

/// Côté que l'utilisateur fait défiler : l'autre suit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Leader {
    Source,
    Preview,
}

/// Aperçu d'un onglet, créé la première fois qu'il est montré.
pub(super) struct Pane {
    pub preview: Entity<Preview>,
    /// Le texte a changé depuis le dernier envoi à l'aperçu.
    pub stale: bool,
    pub leader: Leader,
    /// Haut du texte dans la fenêtre, au dernier dessin côte à côte.
    top: Pixels,
    /// Présentation du dernier dessin : la position de lecture passe de celle-ci à la suivante.
    shown: Mode,
    /// Ligne du haut du côté qui mène et version de l'aperçu, au dernier alignement.
    seen: Option<(Leader, f32, usize)>,
    _followed: Subscription,
}

impl Pane {
    /// `leader` mène, et l'autre côté le rejoint aussitôt.
    pub fn restart(&mut self, leader: Leader) {
        self.leader = leader;
        self.seen = None;
    }

    /// Ligne en haut du côté qui mène.
    fn line(&self, state: &EditorState, cx: &App) -> Option<f32> {
        match self.leader {
            Leader::Source => top_line(state, self.top),
            Leader::Preview => self.preview.read(cx).top_line(),
        }
    }
}

impl EditorView {
    /// Présentation du fichier affiché ; `Source` pour tout autre fichier que du Markdown.
    pub fn markdown_mode(&self, cx: &App) -> Mode {
        let markdown = self.active_state().is_some() && self.path().is_some_and(is_markdown);
        match markdown {
            true => markdown::mode(cx),
            false => Mode::Source,
        }
    }

    /// Éditeur dessiné : aucun quand l'aperçu est seul.
    pub(super) fn drawn_state(&self, cx: &App) -> Option<&Entity<EditorState>> {
        let hidden = self.markdown_mode(cx) == Mode::Preview;
        self.active_state().filter(|_| !hidden)
    }

    /// Aperçu du fichier affiché, s'il a été montré.
    #[cfg(test)]
    pub fn preview(&self) -> Option<&Entity<Preview>> {
        self.tabs
            .active()?
            .data
            .markdown
            .as_ref()
            .map(|pane| &pane.preview)
    }

    fn set_markdown_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        markdown::set_mode(mode, &self.core, cx);
    }

    /// Le mode a changé. Le focus ne reste pas à un éditeur qui n'est plus dessiné, et y revient
    /// avec lui.
    pub(super) fn markdown_mode_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self
            .active_state()
            .map(|state| state.read(cx).focus_handle(cx));
        let text = text.is_some_and(|text| text.is_focused(window));
        if text || self.focus.contains_focused(window, cx) {
            self.focus_active(window, cx);
        }
        // La position de lecture suit au prochain dessin, voir `carry_line`.
        cx.notify();
    }

    fn pane(&mut self) -> Option<&mut Pane> {
        let id = self.tabs.active()?.id;
        self.tabs.get_mut(id)?.data.markdown.as_mut()
    }

    /// Donne la main à un côté. L'autre ne bouge qu'à partir du premier défilement.
    pub(super) fn lead(&mut self, leader: Leader, cx: &App) {
        let Some(state) = self.active_state().cloned() else {
            return;
        };
        if let Some(pane) = self.pane().filter(|pane| pane.leader != leader) {
            pane.leader = leader;
            let line = pane.line(state.read(cx), cx);
            let revision = pane.preview.read(cx).revision();
            pane.seen = line.map(|line| (leader, line, revision));
        }
    }

    /// La présentation de l'onglet n'est plus celle du dernier dessin : la ligne du haut est
    /// reportée sur ce qui va être montré.
    fn carry_line(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        let line_height = self.options.line_height;
        let Some(tab) = self.tabs.active() else {
            return;
        };
        let (id, state) = (tab.id, tab.data.state.clone());
        // Une position demandée l'emporte.
        let asked = tab.data.reveal.is_some();
        let Some(pane) = self.pane().filter(|pane| pane.shown != mode) else {
            return;
        };
        let read = match std::mem::replace(&mut pane.shown, mode) {
            Mode::Source => Leader::Source,
            Mode::Preview => Leader::Preview,
            Mode::Split => pane.leader,
        };
        pane.restart(read);
        let preview = pane.preview.clone();
        let line = match read {
            Leader::Source => Some(scrolled_line(state.read(cx), line_height)),
            Leader::Preview => preview.read(cx).top_line(),
        };
        let Some(line) = line.filter(|_| !asked) else {
            return;
        };
        if mode != Mode::Source {
            preview.update(cx, |preview, cx| preview.restore_line(line, cx));
        }
        // Côte à côte, l'éditeur mené par l'aperçu est placé par `align`.
        if mode == Mode::Source || (mode == Mode::Split && read == Leader::Source) {
            state.update(cx, |state, cx| scroll_source(state, line, line_height, cx));
            // Une fois dessiné à sa nouvelle largeur, ses retours à la ligne ont changé.
            cx.defer_in(window, move |this, _, cx| {
                let shown = this.tabs.active().is_some_and(|tab| tab.id == id);
                if shown && this.markdown_mode(cx) == mode {
                    state.update(cx, |state, cx| scroll_source(state, line, line_height, cx));
                }
            });
        }
    }

    /// Avant le dessin : l'aperçu montré reçoit le dernier texte, et la position de lecture suit un
    /// changement de présentation.
    pub(super) fn feed_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mode = self.markdown_mode(cx);
        if mode == Mode::Source {
            self.carry_line(mode, window, cx);
            return;
        }
        let workspace = self.workspace.clone();
        let root = self.workspace.read(cx).root().map(Path::to_path_buf);
        let id = self.tabs.active().map(|tab| tab.id);
        let Some(tab) = id.and_then(|id| self.tabs.get_mut(id)) else {
            return;
        };
        let pane = tab.data.markdown.get_or_insert_with(|| {
            let images = cx.new(|cx| Images::of(&workspace, cx));
            let place = Place::of(&tab.path, root.as_deref());
            let preview = cx.new(|_| Preview::new(place, images));
            let followed = |this: &mut Self,
                            _: &Entity<Preview>,
                            Followed(link): &Followed,
                            window: &mut Window,
                            cx: &mut Context<Self>| {
                markdown::open(link, &this.workspace.clone(), window, cx);
            };
            Pane {
                _followed: cx.subscribe_in(&preview, window, followed),
                preview,
                stale: true,
                leader: Leader::Source,
                top: px(0.),
                shown: Mode::Source,
                seen: None,
            }
        });
        let text = std::mem::take(&mut pane.stale).then(|| tab.data.state.read(cx).text().clone());
        pane.preview.update(cx, |preview, cx| {
            preview.set_place(&tab.path, root.as_deref(), cx);
            if let Some(text) = text {
                preview.set_text(text, cx);
            }
        });
        self.carry_line(mode, window, cx);
    }

    /// L'aperçu est seul : une position demandée s'y montre, faute d'éditeur dessiné.
    pub(super) fn reveal_in_preview(&mut self, cx: &mut Context<Self>) {
        let id = self.tabs.active().map(|tab| tab.id);
        let Some(tab) = id.and_then(|id| self.tabs.get_mut(id)) else {
            return;
        };
        let (Some(range), Some(pane)) = (tab.data.reveal.take(), &tab.data.markdown) else {
            return;
        };
        let line = tab
            .data
            .state
            .read(cx)
            .text()
            .offset_to_point(range.start)
            .row;
        pane.preview
            .update(cx, |preview, cx| preview.scroll_to_line(line as f32, cx));
    }

    /// La bascule Source, Côte à côte, Aperçu de l'en-tête d'un fichier Markdown.
    pub(super) fn mode_switch(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        self.active_state()?;
        self.path().filter(|path| is_markdown(path))?;
        let choose = |this: &mut Self, mode, window: &mut Window, cx: &mut Context<Self>| {
            this.set_markdown_mode(mode, cx);
            this.focus_active(window, cx);
        };
        Some(mode_buttons(markdown::mode(cx), choose, cx))
    }

    /// Commandes de palette, proposées sur un fichier Markdown seulement.
    pub(super) fn mode_actions<E: InteractiveElement + FluentBuilder>(
        &self,
        view: E,
        cx: &mut Context<Self>,
    ) -> E {
        let markdown = self.active_state().is_some() && self.path().is_some_and(is_markdown);
        view.when(markdown, |view| {
            view.on_action(cx.listener(|this, _: &MarkdownSource, _, cx| {
                this.set_markdown_mode(Mode::Source, cx);
            }))
            .on_action(cx.listener(|this, _: &MarkdownSplit, _, cx| {
                this.set_markdown_mode(Mode::Split, cx);
            }))
            .on_action(cx.listener(|this, _: &MarkdownPreview, _, cx| {
                this.set_markdown_mode(Mode::Preview, cx);
            }))
        })
    }

    /// Le texte et son aperçu, selon le mode.
    pub(super) fn with_preview(
        &self,
        text: impl FnOnce(&mut Context<Self>) -> AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pane = self
            .tabs
            .active()
            .and_then(|tab| tab.data.markdown.as_ref());
        let preview = pane.map(|pane| pane.preview.clone());
        match (self.markdown_mode(cx), preview) {
            (Mode::Source, _) | (_, None) => text(cx),
            (Mode::Preview, Some(preview)) => preview.into_any_element(),
            (Mode::Split, Some(preview)) => {
                let half = || div().flex_1().min_w_0().h_full();
                let border = cx.theme().border;
                h_flex()
                    .relative()
                    .size_full()
                    .child(half().child(text(cx)))
                    .child(half().border_l_1().border_color(border).child(preview))
                    // Dessiné en dernier : les deux côtés sont alors à leur place de cette image.
                    .child(self.scroll_link(cx))
                    .into_any_element()
            }
        }
    }

    /// Suit le côté que l'utilisateur fait défiler.
    fn scroll_link(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        canvas(
            |_, _, _| (),
            move |bounds, (), window, cx| {
                let lead = {
                    let this = this.clone();
                    move |position: gpui::Point<Pixels>, cx: &mut App| {
                        if bounds.contains(&position) {
                            let leader = match position.x < bounds.center().x {
                                true => Leader::Source,
                                false => Leader::Preview,
                            };
                            let _ = this.update(cx, |this, cx| this.lead(leader, cx));
                        }
                    }
                };
                // En capture : chaque côté garde pour lui sa molette et ses clics.
                window.on_mouse_event({
                    let lead = lead.clone();
                    move |event: &ScrollEvent, phase, _, cx| {
                        if phase == DispatchPhase::Capture {
                            lead(event.position, cx);
                        }
                    }
                });
                window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        lead(event.position, cx);
                    }
                });
                cx.defer(move |cx| {
                    let _ = this.update(cx, |this, cx| this.align(bounds, cx));
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    fn align(&mut self, bounds: Bounds<Pixels>, cx: &mut Context<Self>) {
        let line_height = self.options.line_height;
        let Some(state) = self.active_state().cloned() else {
            return;
        };
        let Some(pane) = self.pane() else { return };
        pane.top = bounds.top();
        let Some(line) = pane.line(state.read(cx), cx) else {
            return;
        };
        let preview = pane.preview.clone();
        let (leader, revision) = (pane.leader, preview.read(cx).revision());
        let settled = pane.seen.is_some_and(|(led, seen, at)| {
            (led, at) == (leader, revision) && (seen - line).abs() < SCROLL_STEP
        });
        if settled {
            return;
        }
        pane.seen = Some((leader, line, revision));
        match leader {
            Leader::Source => preview.update(cx, |preview, cx| preview.scroll_to_line(line, cx)),
            Leader::Preview => {
                state.update(cx, |state, cx| scroll_source(state, line, line_height, cx))
            }
        }
    }
}

/// La bascule Source, Côte à côte, Aperçu : celle de l'éditeur et de la page Skills.
pub fn mode_buttons<V: 'static>(
    current: Mode,
    choose: fn(&mut V, Mode, &mut Window, &mut Context<V>),
    cx: &mut Context<V>,
) -> impl IntoElement + use<V> {
    let modes = [
        (Mode::Source, "markdown-source", IconName::CodeXml, "source"),
        (Mode::Split, "markdown-split", IconName::Columns2, "split"),
        (Mode::Preview, "markdown-preview", IconName::Eye, "preview"),
    ];
    let buttons = modes.map(|(mode, id, icon, key)| {
        let button = Button::new(id)
            .ghost()
            .small()
            .icon(icon)
            .label(t(&format!("editor.markdown.{key}Label")))
            .selected(mode == current)
            .tooltip(t(&format!("editor.markdown.{key}")))
            .on_click(cx.listener(move |this, _, window, cx| choose(this, mode, window, cx)));
        div().debug_selector(move || id.to_string()).child(button)
    });
    h_flex().flex_none().gap_0p5().children(buttons)
}

/// Met une ligne (fractionnaire, à partir de 0) en haut de l'éditeur.
fn scroll_source(
    state: &mut EditorState,
    line: f32,
    line_height: f32,
    cx: &mut Context<EditorState>,
) {
    let row = (line as usize).min(state.text().lines_len().saturating_sub(1));
    // Rangées à l'écran : retours à la ligne et plis compris.
    let map = state.display_map();
    let first = map.buffer_line_to_display_row(row) as f32;
    let count = map
        .buffer_line_to_display_row_range(row)
        .map_or(0, |rows| rows.len()) as f32;
    let y = (first + line.fract() * count) * line_height;
    state.set_scroll_y_f64(-f64::from(y), cx);
}

/// Ligne en haut de l'éditeur, qu'il soit dessiné ou non ; inverse de [`scroll_source`].
fn scrolled_line(state: &EditorState, line_height: f32) -> f32 {
    let map = state.display_map();
    let last = map.display_row_count().saturating_sub(1);
    let row = (-state.scroll_y_f64() as f32 / line_height).clamp(0., last as f32);
    let line = map.display_row_to_buffer_line(row as usize);
    let part = map
        .buffer_line_to_display_row_range(line)
        .map_or(0., |rows| {
            (row - rows.start as f32) / rows.len().max(1) as f32
        });
    // Moins d'une ligne : la partie entière reste celle de la ligne trouvée.
    line as f32 + part.clamp(0., 0.99)
}

/// Ligne (fractionnaire, à partir de 0) à la hauteur `top` de la fenêtre.
fn top_line(state: &EditorState, top: Pixels) -> Option<f32> {
    state.visible_row_range()?.find_map(|row| {
        let line = state.row_bounds(row)?;
        (line.bottom() > top).then(|| {
            let part = (top - line.top()) / line.size.height.max(px(1.));
            row as f32 + part.clamp(0., 1.)
        })
    })
}
