//! Visionneuse des médias d'un nœud, par-dessus toute la fenêtre : précédent et suivant (flèches),
//! d'où vient le média et ce que l'agent en a fait, suppression, ouverture dans un onglet.

use std::path::Path;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, ParentElement, Render, SharedString, StatefulInteractiveElement,
    Styled, Subscription, WeakEntity, Window, anchored, deferred, div, point, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use ideuh_core::core::Core;
use ideuh_core::disk::human;
use ideuh_core::i18n::dates::relative_time;
use ideuh_core::media::MediaItem;

use super::{MediaView, date_time};
use crate::ui::graph::GraphView;
use crate::ui::i18n::{lang, t, t_with};
use crate::ui::icons::IconName;
use crate::ui::tasks::confirm;

/// Au-dessus des menus et infobulles de la fenêtre, sous les boîtes de dialogue (1000 et plus) : la
/// confirmation d'une suppression passe par-dessus.
const PRIORITY: usize = 500;

/// Nom du fichier d'origine, ou de l'outil qui a renvoyé l'image.
pub fn media_name(item: &MediaItem) -> SharedString {
    let name = item.source.rsplit(['/', '\\']).next();
    name.unwrap_or(&item.source).to_string().into()
}

/// Âge et poids.
pub fn facts(item: &MediaItem) -> String {
    let at = chrono::DateTime::from_timestamp(item.at, 0).unwrap_or_default();
    let size = human(u64::try_from(item.size).unwrap_or(0));
    format!("{} · {size}", relative_time(at, lang()))
}

/// Ce que l'agent a fait du média : écrit, lu, reçu d'un outil.
pub fn flags(item: &MediaItem, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let flags = [
        (item.written, "written", theme.success),
        (item.read, "read", theme.info),
        (item.received, "received", theme.warning),
    ];
    let flags = flags.into_iter().filter(|(on, ..)| *on);
    h_flex()
        .gap_2()
        .text_xs()
        .children(flags.map(|(_, name, color)| {
            let hint = t(&format!("orchestrator.media.{name}Hint"));
            div()
                .id(name)
                .text_color(color)
                .child(t(&format!("orchestrator.media.{name}")))
                .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
        }))
}

/// Supprime un média après confirmation.
pub fn ask_delete(
    item: &MediaItem,
    view: WeakEntity<GraphView>,
    window: &mut Window,
    cx: &mut App,
) {
    let name = media_name(item);
    let question = t_with("native.media.deleteConfirm", &[("name", &name)]);
    let (node, id) = (item.node_id.clone(), item.id);
    let accept = t("common.actions.delete");
    confirm(question, accept, view, window, cx, move |view, _, cx| {
        view.delete_media(node.clone(), vec![id], cx);
    });
}

pub struct Lightbox {
    core: Core,
    view: WeakEntity<GraphView>,
    node: String,
    items: Vec<MediaItem>,
    rank: usize,
    shown: MediaView,
    /// Focus à rendre en se fermant.
    before: Option<FocusHandle>,
    focus: FocusHandle,
    _graph: Subscription,
}

impl Focusable for Lightbox {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Lightbox {
    /// Montre `items[rank]` ; `items` n'est pas vide.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        core: Core,
        view: &Entity<GraphView>,
        node: String,
        items: Vec<MediaItem>,
        rank: usize,
        before: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let shown = MediaView::new(&core, Path::new(&items[rank].path), None, cx);
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Self {
            core,
            view: view.downgrade(),
            node,
            items,
            rank,
            shown,
            before,
            focus,
            _graph: cx.observe_in(view, window, |this, view, window, cx| {
                let items = view.read(cx).node_media(&this.node).to_vec();
                this.follow(items, window, cx);
            }),
        }
    }

    pub fn before(&self) -> Option<FocusHandle> {
        self.before.clone()
    }

    pub fn current(&self) -> &MediaItem {
        &self.items[self.rank]
    }

    #[cfg(all(test, unix))]
    pub fn count(&self) -> usize {
        self.items.len()
    }

    /// La liste du nœud a changé : le média affiché le reste ; supprimé, le suivant prend sa place.
    fn follow(&mut self, items: Vec<MediaItem>, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.current().id;
        if items.is_empty() {
            self.close(window, cx);
            return;
        }
        let kept = items.iter().position(|item| item.id == id);
        self.rank = kept.unwrap_or(self.rank.min(items.len() - 1));
        self.items = items;
        if kept.is_none() {
            self.show(cx);
            self.focus.focus(window, cx);
        }
        cx.notify();
    }

    fn show(&mut self, cx: &mut Context<Self>) {
        let path = self.current().path.clone();
        self.shown = MediaView::new(&self.core, Path::new(&path), None, cx);
        cx.notify();
    }

    /// Passe au suivant, ou au précédent, en boucle.
    pub fn step(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.items.len();
        if count > 1 {
            let by = if forward { 1 } else { count - 1 };
            self.rank = (self.rank + by) % count;
            self.show(cx);
        }
        // La vue remplacée avait peut-être le focus.
        self.focus.focus(window, cx);
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.view.clone();
        // Après cette mise à jour : la fermeture lit cette entité, et peut venir du graphe.
        window.defer(cx, move |window, cx| {
            let _ = view.update(cx, |view, cx| view.close_lightbox(window, cx));
        });
    }

    fn delete(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.read_only(cx) {
            ask_delete(self.current(), self.view.clone(), window, cx);
        }
    }

    fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.current().path.clone();
        self.close(window, cx);
        // Après la fermeture, qui rend le focus : le fichier ouvert le prend.
        let view = self.view.clone();
        window.defer(cx, move |_, cx| {
            let _ = view.update(cx, |view, cx| view.open_media(&path, cx));
        });
    }

    fn read_only(&self, cx: &App) -> bool {
        let view = self.view.upgrade();
        view.is_none_or(|view| view.read(cx).is_read_only())
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keys = event.keystroke.modifiers;
        if keys.control || keys.alt || keys.platform {
            // Copier une image : sa visionneuse n'a pas le focus tant qu'on n'y a pas cliqué.
            if let MediaView::Image(view) = &self.shown {
                view.update(cx, |view, cx| view.key_down(event, window, cx));
            }
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" => self.close(window, cx),
            "right" => self.step(true, window, cx),
            "left" => self.step(false, window, cx),
            "delete" => self.delete(window, cx),
            _ => {
                if let MediaView::Image(view) = &self.shown {
                    view.update(cx, |view, cx| view.key_down(event, window, cx));
                }
                return;
            }
        }
        cx.stop_propagation();
    }

    fn head(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let item = self.current();
        let theme = cx.theme();
        let at = chrono::DateTime::from_timestamp(item.at, 0).unwrap_or_default();
        let title = self
            .view
            .upgrade()
            .and_then(|view| view.read(cx).node_data(&self.node))
            .map(|data| data.node.title.clone())
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| self.node.clone());
        let facts = [
            title,
            date_time(at.into()),
            human(u64::try_from(item.size).unwrap_or(0)),
        ];
        let button = |id: &'static str, icon: IconName, hint: &str| {
            let button = Button::new(id).ghost().small().icon(icon);
            button.tooltip(t(hint))
        };
        h_flex()
            .flex_none()
            .gap_3()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .truncate()
                    .child(media_name(item)),
            )
            .child(
                div()
                    .text_sm()
                    .truncate()
                    .text_color(theme.muted_foreground)
                    .child(facts.join(" · ")),
            )
            .child(flags(item, cx))
            .child(div().flex_1())
            .child(
                div()
                    .flex_none()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(format!("{} / {}", self.rank + 1, self.items.len())),
            )
            .child(
                button(
                    "ouvrir-onglet",
                    IconName::ExternalLink,
                    "orchestrator.media.openTab",
                )
                .on_click(cx.listener(|this, _, window, cx| this.open(window, cx))),
            )
            .child(
                button("supprimer", IconName::Trash, "orchestrator.media.delete")
                    .disabled(self.read_only(cx))
                    .on_click(cx.listener(|this, _, window, cx| this.delete(window, cx))),
            )
            .child(
                button("fermer", IconName::X, "common.actions.close")
                    .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
            )
    }

    fn side(&self, forward: bool, cx: &mut Context<Self>) -> AnyElement {
        let (id, icon, hint) = if forward {
            ("suivant", IconName::ChevronRight, "native.media.next")
        } else {
            ("precedent", IconName::ChevronLeft, "native.media.previous")
        };
        v_flex()
            .flex_none()
            .h_full()
            .justify_center()
            .px_1()
            .child(
                Button::new(id)
                    .ghost()
                    .large()
                    .icon(icon)
                    .tooltip(t(hint))
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.step(forward, window, cx)),
                    ),
            )
            .into_any_element()
    }
}

impl Render for Lightbox {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let item = self.current();
        let source = if item.source == item.tool {
            t_with("orchestrator.media.fromTool", &[("tool", &item.tool)])
        } else {
            item.source.clone().into()
        };
        let several = self.items.len() > 1;
        let head = self.head(cx);
        let (previous, next) = (
            several.then(|| self.side(false, cx)),
            several.then(|| self.side(true, cx)),
        );
        let theme = cx.theme();
        v_flex()
            .size_full()
            .track_focus(&self.focus)
            .key_context("IdeuhLightbox")
            .on_key_down(cx.listener(Self::key_down))
            // Rien de ce qui est dessous ne reçoit la souris.
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(head)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .children(previous)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(self.shown.element()),
                    )
                    .children(next),
            )
            .child(
                div()
                    .flex_none()
                    .px_3()
                    .py_1()
                    .border_t_1()
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .when(!source.is_empty(), |foot| foot.truncate().child(source)),
            )
    }
}

/// La visionneuse sur toute la fenêtre, au-dessus de la vue qui la porte.
pub fn overlay(view: Entity<Lightbox>, window: &Window) -> impl IntoElement + use<> {
    let size = window.viewport_size();
    deferred(
        anchored()
            .position(point(px(0.), px(0.)))
            .child(div().w(size.width).h(size.height).child(view)),
    )
    .with_priority(PRIORITY)
}
