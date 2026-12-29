//! Visionneuse d'une image : ajustée à la zone, zoom à la molette autour du pointeur, déplacement
//! en glissant, double-clic pour ajuster ou voir en taille réelle, copie dans le presse-papiers.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Bounds, ContentMask, Context, Corners, CursorStyle, DispatchPhase, Entity, FocusHandle,
    Focusable, HitboxBehavior, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, Render,
    RenderImage, ScrollEvent, SharedString, Styled, Subscription, Task, Window, canvas,
    checkerboard, div, fill, point, px, size,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, Selectable, Sizable, h_flex, v_flex};
use ideuh_core::clipboard;
use ideuh_core::core::Core;
use ideuh_core::disk::human;
use ideuh_core::error::Error;
use ideuh_core::open;

use super::decode::{self, Picture, Source};
use super::viewport::{STEP, Viewport};
use super::{Stamp, open_button, reveal_button, stamp};
use crate::ui::i18n::t;
use crate::ui::icons::IconName;

/// Zoom par pixel de molette, comme la version Tauri.
const WHEEL: f32 = 0.0015;
/// Pixels d'un cran de molette.
const LINE: Pixels = px(33.);
/// Côté des carreaux derrière une image transparente.
const CHECKER: f32 = 8.;

/// Ce qui a été décodé : le fichier dans cet état, ou ce texte.
#[derive(Clone, PartialEq)]
struct Version {
    stamp: Option<Stamp>,
    text: Option<String>,
}

pub struct ImageView {
    core: Core,
    path: PathBuf,
    focus: FocusHandle,
    viewport: Viewport,
    picture: Option<Picture>,
    error: Option<SharedString>,
    version: Option<Version>,
    /// Lecture en cours ; une nouvelle la remplace.
    loading: Option<Task<()>>,
    frame: usize,
    /// Attente de l'image suivante d'une animation.
    ticking: Option<Task<()>>,
    /// Place de l'image dans la fenêtre, au dernier dessin.
    area: Bounds<Pixels>,
    _release: Subscription,
}

impl Focusable for ImageView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn local(position: Point<Pixels>, area: Bounds<Pixels>) -> (f32, f32) {
    let at = position - area.origin;
    (f32::from(at.x), f32::from(at.y))
}

impl ImageView {
    pub fn new(core: Core, path: PathBuf, text: Option<String>, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            core,
            path,
            focus: cx.focus_handle(),
            viewport: Viewport::default(),
            picture: None,
            error: None,
            version: None,
            loading: None,
            frame: 0,
            ticking: None,
            area: Bounds::default(),
            _release: cx.on_release(|this, cx| this.forget(cx)),
        };
        this.reload(text, cx);
        this
    }

    #[cfg(test)]
    pub fn size(&self) -> Option<(u32, u32)> {
        self.picture.as_ref().map(|picture| picture.size)
    }

    #[cfg(test)]
    pub fn viewport(&self) -> &Viewport {
        &self.viewport
    }

    #[cfg(test)]
    pub fn area(&self) -> Bounds<Pixels> {
        self.area
    }

    /// L'image quitte la mémoire graphique.
    fn forget(&mut self, cx: &mut App) {
        for level in self.picture.take().into_iter().flat_map(|p| p.levels) {
            cx.drop_image(level, None);
        }
    }

    /// Relit l'image si le fichier (ou `text`, à sa place) a changé. L'ancienne reste affichée en
    /// attendant.
    pub fn reload(&mut self, text: Option<String>, cx: &mut Context<Self>) {
        let (path, renderer) = (self.path.clone(), cx.svg_renderer());
        let shown = self.version.clone();
        let work = cx.background_executor().spawn(async move {
            let version = Version {
                stamp: stamp(&path).ok(),
                text,
            };
            if shown.as_ref() == Some(&version) {
                return (version, None);
            }
            let source = Source {
                path: &path,
                text: version.text.as_deref(),
            };
            let picture = decode::picture(&source, &renderer);
            (version, Some(picture))
        });
        self.loading = Some(cx.spawn(async move |this, cx| {
            let (version, picture) = work.await;
            let _ = this.update(cx, |this, cx| {
                this.loading = None;
                this.version = Some(version);
                if let Some(picture) = picture {
                    this.show(picture, cx);
                }
            });
        }));
    }

    fn show(&mut self, picture: Result<Picture, String>, cx: &mut Context<Self>) {
        self.forget(cx);
        self.frame = 0;
        self.ticking = None;
        match picture {
            Ok(picture) => {
                #[allow(clippy::cast_precision_loss)]
                let (width, height) = (picture.size.0 as f32, picture.size.1 as f32);
                self.viewport.set_image(width, height);
                self.picture = Some(picture);
                self.error = None;
            }
            Err(error) => self.error = Some(error.into()),
        }
        cx.notify();
    }

    /// Prépare l'image suivante d'une animation. Relancé par chaque dessin : une vue cachée
    /// s'arrête d'elle-même.
    fn tick(&mut self, cx: &mut Context<Self>) {
        let Some(picture) = self.picture.as_ref().filter(|p| p.frames() > 1) else {
            return;
        };
        if self.ticking.is_some() || cx.reduce_motion() {
            return;
        }
        let (delay, next) = (
            picture.delay(self.frame),
            (self.frame + 1) % picture.frames(),
        );
        self.ticking = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |this, cx| {
                this.ticking = None;
                this.frame = next;
                cx.notify();
            });
        }));
    }

    /// Copie l'image (et non son chemin), à sa taille réelle.
    fn copy(&self, window: &mut Window, cx: &mut App) {
        if self.picture.is_none() {
            return;
        }
        let (path, renderer) = (self.path.clone(), cx.svg_renderer());
        let text = self.version.as_ref().and_then(|v| v.text.clone());
        let work = move || {
            let source = Source {
                path: &path,
                text: text.as_deref(),
            };
            let image = decode::pixels(&source, &renderer).map_err(Error::msg)?;
            let (width, height) = image.dimensions();
            clipboard::copy_pixels(width, height, image.into_raw())
        };
        super::run(work, Some(t("editor.mediaCopied")), window, cx);
    }

    fn zoom(&mut self, change: impl FnOnce(&mut Viewport), cx: &mut Context<Self>) {
        change(&mut self.viewport);
        cx.notify();
    }

    pub(super) fn key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = &event.keystroke;
        let keys = key.modifiers;
        if keys.secondary(cx) && !keys.alt && !keys.shift && key.key == "c" {
            self.copy(window, cx);
            cx.stop_propagation();
            return;
        }
        if keys.control || keys.alt || keys.platform {
            return;
        }
        // Le caractère tapé d'abord : sur un clavier français, les chiffres sont en majuscule.
        let typed = key.key_char.as_deref().unwrap_or(&key.key);
        match typed {
            "+" | "=" => self.zoom(|v| v.zoom_by(STEP, None), cx),
            "-" => self.zoom(|v| v.zoom_by(1. / STEP, None), cx),
            "0" => self.zoom(Viewport::fit, cx),
            "1" => self.zoom(|v| v.zoom_to(1., None), cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        let at = local(event.position, self.area);
        if event.button == MouseButton::Left && event.click_count == 2 {
            self.viewport.toggle(at);
        } else {
            self.viewport.press(at);
        }
        cx.notify();
    }

    fn stage(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (view, painted) = (cx.entity(), cx.entity());
        let colors = (cx.theme().muted, cx.theme().background);
        canvas(
            move |bounds, window, cx| {
                view.update(cx, |view, _| {
                    view.area = bounds;
                    let (width, height) = (bounds.size.width, bounds.size.height);
                    view.viewport.resize(width.into(), height.into());
                });
                window.insert_hitbox(bounds, HitboxBehavior::Normal)
            },
            move |bounds, hitbox, window, cx| {
                let cursor = match painted.read(cx).viewport.dragging() {
                    true => CursorStyle::ClosedHand,
                    false => CursorStyle::OpenHand,
                };
                window.set_cursor_style(cursor, &hitbox);
                listen(&painted, &hitbox, window);
                painted.read(cx).paint(bounds, colors, window);
            },
        )
        .size_full()
    }

    fn paint(&self, area: Bounds<Pixels>, colors: (gpui::Hsla, gpui::Hsla), window: &mut Window) {
        let Some(picture) = &self.picture else { return };
        let placed = self.viewport.placed();
        #[allow(clippy::cast_precision_loss)]
        let (width, height) = (
            picture.size.0 as f32 * placed.zoom,
            picture.size.1 as f32 * placed.zoom,
        );
        let origin = area.origin + point(px(placed.x), px(placed.y));
        let image_area = Bounds::new(origin, size(px(width), px(height)));
        let level: Arc<RenderImage> = picture.level(width * window.scale_factor()).clone();
        let frame = self.frame.min(level.frame_count() - 1);
        window.with_content_mask(Some(ContentMask { bounds: area }), |window| {
            let shown = image_area.intersect(&area);
            window.paint_quad(fill(shown, colors.1));
            window.paint_quad(fill(shown, checkerboard(colors.0, CHECKER)));
            let corners = Corners::default();
            let painted = window.paint_image(image_area, image_area, corners, level, frame, false);
            if let Err(error) = painted {
                eprintln!("[ideuh] image non dessinée : {error:#}");
            }
        });
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let zoom = self.viewport.placed().zoom;
        let mut facts = Vec::new();
        if let Some(picture) = &self.picture {
            facts.push(format!("{} × {} px", picture.size.0, picture.size.1));
        }
        if let Some(stamp) = self.version.as_ref().and_then(|v| v.stamp) {
            facts.push(human(stamp.bytes));
        }
        let button = |id: &'static str, icon: IconName, hint: &str| {
            let button = Button::new(id).ghost().xsmall().icon(icon);
            button.tooltip(t(hint))
        };
        h_flex()
            .flex_none()
            .gap_1()
            .px_2()
            .py_0p5()
            .border_t_1()
            .border_color(cx.theme().border)
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(div().flex_1().min_w_0().truncate().child(facts.join(" · ")))
            .child(
                button("zoom-moins", IconName::ZoomOut, "editor.mediaZoomOut").on_click(
                    cx.listener(|this, _, _, cx| this.zoom(|v| v.zoom_by(1. / STEP, None), cx)),
                ),
            )
            .child(
                div()
                    .w(px(52.))
                    .text_center()
                    .child(format!("{:.0} %", zoom * 100.)),
            )
            .child(
                button("zoom-plus", IconName::ZoomIn, "editor.mediaZoomIn").on_click(
                    cx.listener(|this, _, _, cx| this.zoom(|v| v.zoom_by(STEP, None), cx)),
                ),
            )
            .child(
                button("ajuster", IconName::Maximize, "editor.mediaFitKey")
                    .selected(self.viewport.is_fitted())
                    .on_click(cx.listener(|this, _, _, cx| this.zoom(Viewport::fit, cx))),
            )
            .child(
                Button::new("taille-reelle")
                    .ghost()
                    .xsmall()
                    .label("1:1")
                    .tooltip(t("editor.mediaActualKey"))
                    .selected((zoom - 1.).abs() < 0.001)
                    .on_click(cx.listener(|this, _, _, cx| this.zoom(|v| v.zoom_to(1., None), cx))),
            )
            .child(
                button("copier-image", IconName::Copy, "editor.mediaCopy")
                    .on_click(cx.listener(|this, _, window, cx| this.copy(window, cx))),
            )
    }

    fn failed(&self, error: &SharedString, path: &Path, cx: &App) -> impl IntoElement + use<> {
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .p_4()
            .text_color(cx.theme().muted_foreground)
            .child(t("native.media.unreadable"))
            .child(div().text_sm().child(error.clone()))
            // Le cœur refuse d'ouvrir un SVG : il s'exécuterait dans un navigateur.
            .child(match open::is_openable(path) {
                true => open_button(&self.core, path),
                false => reveal_button(&self.core, path),
            })
    }
}

/// Branche la souris. Un glissement est suivi même hors de la zone.
fn listen(view: &Entity<ImageView>, hitbox: &gpui::Hitbox, window: &mut Window) {
    let (entity, area) = (view.clone(), hitbox.clone());
    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
        let held = matches!(event.button, MouseButton::Left | MouseButton::Middle);
        if phase == DispatchPhase::Bubble && held && area.is_hovered(window) {
            entity.update(cx, |view, cx| view.mouse_down(event, window, cx));
            // Le clic ne doit pas rendre le focus à ce qui contient la visionneuse.
            window.prevent_default();
        }
    });
    let entity = view.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
        if phase != DispatchPhase::Bubble || !entity.read(cx).viewport.dragging() {
            return;
        }
        entity.update(cx, |view, cx| {
            if event.pressed_button.is_none() {
                // Bouton relâché hors de la fenêtre.
                view.viewport.release();
            } else {
                view.viewport.drag(local(event.position, view.area));
            }
            cx.notify();
        });
    });
    let entity = view.clone();
    window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
        if phase == DispatchPhase::Bubble && entity.read(cx).viewport.dragging() {
            entity.update(cx, |view, cx| view.zoom(Viewport::release, cx));
        }
    });
    let (entity, area) = (view.clone(), hitbox.clone());
    window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
        if phase == DispatchPhase::Bubble && area.should_handle_scroll(window) {
            let delta = f32::from(event.delta.pixel_delta(LINE).y);
            entity.update(cx, |view, cx| {
                let at = local(event.position, view.area);
                view.zoom(|v| v.zoom_by((delta * WHEEL).exp(), Some(at)), cx);
            });
            cx.stop_propagation();
        }
    });
}

impl Render for ImageView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.tick(cx);
        let body = v_flex()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down));
        if let Some(error) = &self.error {
            return body.child(self.failed(error, &self.path, cx));
        }
        let waiting = self.picture.is_none();
        body.child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .child(self.stage(cx))
                .when(waiting, |stage| {
                    stage.child(
                        v_flex()
                            .absolute()
                            .inset_0()
                            .items_center()
                            .justify_center()
                            .text_color(cx.theme().muted_foreground)
                            .child(t("editor.loading")),
                    )
                }),
        )
        .child(self.toolbar(cx))
    }
}
