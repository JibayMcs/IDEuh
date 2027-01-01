//! Défilement lié d'un texte Markdown et de son aperçu, pour l'éditeur et la page Skills : le côté
//! que l'utilisateur fait défiler mène, l'autre suit, et la ligne lue passe d'une présentation à
//! l'autre. La vue qui les montre implémente [`Linked`].

use gpui::{
    App, Bounds, Context, DispatchPhase, Entity, IntoElement, MouseDownEvent, Pixels, ScrollEvent,
    Styled, Window, canvas, px,
};
use gpui_component::input::{EditorState, RopeExt};

use crate::ui::markdown::{Mode, Preview};

/// Écart de défilement ignoré, en lignes.
const SCROLL_STEP: f32 = 0.02;

/// Côté que l'utilisateur fait défiler : l'autre suit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Leader {
    Source,
    Preview,
}

/// Ce que le lien retient d'un texte et de son aperçu.
pub(crate) struct Link {
    leader: Leader,
    /// Haut du texte dans la fenêtre, au dernier dessin côte à côte.
    top: Pixels,
    /// Présentation du dernier dessin : la position de lecture passe de celle-ci à la suivante.
    shown: Mode,
    /// Ligne du haut du côté qui mène et version de l'aperçu, au dernier alignement.
    seen: Option<(Leader, f32, usize)>,
    /// Le haut de l'aperçu vaut le début du fichier, même s'il commence par un en-tête que
    /// l'aperçu ne montre pas.
    from_start: bool,
}

impl Link {
    /// `shown` est la présentation dans laquelle le texte est d'abord montré.
    pub fn new(shown: Mode) -> Self {
        Self {
            leader: match shown {
                Mode::Preview => Leader::Preview,
                _ => Leader::Source,
            },
            top: px(0.),
            shown,
            seen: None,
            from_start: false,
        }
    }

    /// Voir `from_start`.
    pub fn starting_at_top(mut self) -> Self {
        self.from_start = true;
        self
    }

    /// `leader` mène, et l'autre côté le rejoint aussitôt.
    pub fn restart(&mut self, leader: Leader) {
        self.leader = leader;
        self.seen = None;
    }

    /// Ligne en haut de l'aperçu.
    fn previewed(&self, preview: &Entity<Preview>, cx: &App) -> Option<f32> {
        let preview = preview.read(cx);
        match self.from_start && preview.at_start() {
            true => Some(0.),
            false => preview.top_line(),
        }
    }

    /// Ligne en haut du côté qui mène.
    fn line(&self, state: &EditorState, preview: &Entity<Preview>, cx: &App) -> Option<f32> {
        match self.leader {
            Leader::Source => top_line(state, self.top),
            Leader::Preview => self.previewed(preview, cx),
        }
    }
}

/// Les deux côtés montrés par une vue, et leur lien.
pub(crate) type Sides<'a> = (&'a mut Link, Entity<EditorState>, Entity<Preview>);

/// Vue qui montre un texte Markdown et son aperçu.
pub(crate) trait Linked: Sized + 'static {
    /// `None` tant qu'il n'y a pas d'aperçu.
    fn sides(&mut self) -> Option<Sides<'_>>;
    /// Présentation actuelle.
    fn presentation(&self, cx: &App) -> Mode;
    fn line_height(&self, cx: &App) -> f32;
    /// Une position demandée l'emporte sur la position de lecture.
    fn position_asked(&self) -> bool {
        false
    }
}

/// Donne la main à un côté. L'autre ne bouge qu'à partir du premier défilement.
pub(crate) fn lead<V: Linked>(view: &mut V, leader: Leader, cx: &App) {
    let Some((link, state, preview)) = view.sides() else {
        return;
    };
    if link.leader != leader {
        link.leader = leader;
        let line = link.line(state.read(cx), &preview, cx);
        let revision = preview.read(cx).revision();
        link.seen = line.map(|line| (leader, line, revision));
    }
}

/// À appeler avant le dessin. La présentation n'est plus celle du dernier dessin : la ligne du haut
/// est reportée sur ce qui va être montré.
pub(crate) fn carry_line<V: Linked>(view: &mut V, window: &mut Window, cx: &mut Context<V>) {
    let mode = view.presentation(cx);
    let line_height = view.line_height(cx);
    let asked = view.position_asked();
    let Some((link, state, preview)) = view.sides() else {
        return;
    };
    if link.shown == mode {
        return;
    }
    let read = match std::mem::replace(&mut link.shown, mode) {
        Mode::Source => Leader::Source,
        Mode::Preview => Leader::Preview,
        Mode::Split => link.leader,
    };
    link.restart(read);
    let line = match read {
        Leader::Source => Some(scrolled_line(state.read(cx), line_height)),
        Leader::Preview => link.previewed(&preview, cx),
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
        cx.defer_in(window, move |view, _, cx| {
            let shown = view.sides().is_some_and(|(_, shown, _)| shown == state);
            if shown && view.presentation(cx) == mode {
                state.update(cx, |state, cx| scroll_source(state, line, line_height, cx));
            }
        });
    }
}

/// Suit le côté que l'utilisateur fait défiler. À dessiner par-dessus les deux côtés, la source à
/// gauche, et après eux : ils sont alors à leur place de cette image.
pub(crate) fn scroll_link<V: Linked>(cx: &mut Context<V>) -> impl IntoElement + use<V> {
    let this = cx.weak_entity();
    canvas(
        |_, _, _| (),
        move |bounds, (), window, cx| {
            let hand = {
                let this = this.clone();
                move |position: gpui::Point<Pixels>, cx: &mut App| {
                    if bounds.contains(&position) {
                        let leader = match position.x < bounds.center().x {
                            true => Leader::Source,
                            false => Leader::Preview,
                        };
                        let _ = this.update(cx, |this, cx| lead(this, leader, cx));
                    }
                }
            };
            // En capture : chaque côté garde pour lui sa molette et ses clics.
            window.on_mouse_event({
                let hand = hand.clone();
                move |event: &ScrollEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        hand(event.position, cx);
                    }
                }
            });
            window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    hand(event.position, cx);
                }
            });
            cx.defer(move |cx| {
                let _ = this.update(cx, |this, cx| align(this, bounds, cx));
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

fn align<V: Linked>(view: &mut V, bounds: Bounds<Pixels>, cx: &mut Context<V>) {
    let line_height = view.line_height(cx);
    let Some((link, state, preview)) = view.sides() else {
        return;
    };
    link.top = bounds.top();
    let Some(line) = link.line(state.read(cx), &preview, cx) else {
        return;
    };
    let (leader, revision) = (link.leader, preview.read(cx).revision());
    let settled = link.seen.is_some_and(|(led, seen, at)| {
        (led, at) == (leader, revision) && (seen - line).abs() < SCROLL_STEP
    });
    if settled {
        return;
    }
    link.seen = Some((leader, line, revision));
    match leader {
        Leader::Source => preview.update(cx, |preview, cx| preview.scroll_to_line(line, cx)),
        Leader::Preview => {
            state.update(cx, |state, cx| scroll_source(state, line, line_height, cx))
        }
    }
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
pub(crate) fn scrolled_line(state: &EditorState, line_height: f32) -> f32 {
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
