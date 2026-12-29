//! Onglet « Médias » : les captures d'écran et autres médias de l'agent, du plus récent au plus
//! ancien ; les voir en grand, les ouvrir dans un onglet, les supprimer, relire les journaux.

use std::ops::Range;
use std::path::Path;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, img, px, uniform_list,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Disableable, Icon, Sizable, h_flex, v_flex};
use ideuh_core::media::MediaItem;

use super::{NodeData, NodePanel};
use crate::ui::i18n::{t, t_with};
use crate::ui::icons::IconName;
use crate::ui::media::MediaKind;
use crate::ui::media::lightbox::{ask_delete, facts, flags, media_name};
use crate::ui::tasks::confirm;

const ROW: f32 = 74.;
/// Vignette, aux proportions des miniatures des cartes.
const THUMB: (f32, f32) = (75., 57.);

impl NodePanel {
    pub(super) fn media(&self, data: &NodeData, cx: &mut Context<Self>) -> AnyElement {
        let scanning = self
            .view
            .upgrade()
            .is_some_and(|view| view.read(cx).is_scanning());
        let tools = h_flex()
            .flex_none()
            .justify_end()
            .gap_2()
            .px_3()
            .py_2()
            .child(
                Button::new("relire-journaux")
                    .small()
                    .icon(IconName::RefreshCw)
                    .label(t("orchestrator.media.scan"))
                    .tooltip(t("orchestrator.media.scanHint"))
                    .loading(scanning)
                    .disabled(scanning || data.read_only)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let _ = this.view.update(cx, |view, cx| view.scan_media(cx));
                    })),
            )
            .when(data.media > 0, |tools| {
                let title = SharedString::from(data.node.title.clone());
                tools.child(
                    Button::new("nettoyer-medias")
                        .small()
                        .danger()
                        .label(t("orchestrator.media.clean"))
                        .disabled(data.read_only)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.clean_media(&title, window, cx);
                        })),
                )
            });
        let body = v_flex().size_full().child(tools);
        if data.media == 0 {
            return body
                .child(
                    div()
                        .p_3()
                        .text_color(cx.theme().muted_foreground)
                        .child(t("orchestrator.media.none")),
                )
                .into_any_element();
        }
        let rows = uniform_list(
            "medias-noeud",
            data.media,
            cx.processor(|this, range: Range<usize>, _, cx| this.media_rows(range, cx)),
        );
        body.child(div().flex_1().min_h_0().child(rows.size_full()))
            .into_any_element()
    }

    /// Les lignes à l'écran ; leurs miniatures sont demandées en même temps.
    fn media_rows(&self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(view) = self.view.upgrade() else {
            return Vec::new();
        };
        let items: Vec<MediaItem> = {
            let media = view.read(cx).node_media(&self.node);
            // La liste a pu raccourcir depuis le dessin du panneau.
            let end = range.end.min(media.len());
            media[range.start.min(end)..end].to_vec()
        };
        let thumbs = items.iter().filter_map(|item| item.thumb.clone());
        let missing: Vec<String> = thumbs
            .filter(|path| view.read(cx).thumb(path).is_none())
            .collect();
        if !missing.is_empty() {
            let view = view.downgrade();
            cx.defer(move |cx| {
                let _ = view.update(cx, |view, cx| view.want_thumbs(missing, cx));
            });
        }
        items.into_iter().map(|item| self.row(item, cx)).collect()
    }

    fn row(&self, item: MediaItem, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let view = self.view.upgrade();
        let read_only = view.as_ref().is_none_or(|v| v.read(cx).is_read_only());
        let thumb = item
            .thumb
            .as_ref()
            .and_then(|path| view.as_ref()?.read(cx).thumb(path));
        let id = item.id;
        let picture = div()
            .relative()
            .flex_none()
            .w(px(THUMB.0))
            .h(px(THUMB.1))
            .rounded(theme.radius)
            .overflow_hidden()
            .bg(theme.muted)
            .flex()
            .items_center()
            .justify_center()
            .map(|tile| match thumb {
                Some(image) => tile.child(img(image).size_full()),
                None => tile.child(
                    Icon::new(MediaKind::of(Path::new(&item.path)).icon())
                        .text_color(theme.muted_foreground),
                ),
            })
            .when(!item.seen, |tile| {
                // Pas encore regardé.
                tile.child(
                    div()
                        .absolute()
                        .top(px(4.))
                        .right(px(4.))
                        .size(px(6.))
                        .rounded_full()
                        .bg(theme.primary),
                )
            });
        let (source, hovered) = (SharedString::from(item.source.clone()), theme.muted);
        let (opened, deleted) = (item.path.clone(), item.clone());
        h_flex()
            .id(("media", id.unsigned_abs()))
            .h(px(ROW))
            .w_full()
            .gap_2()
            .px_3()
            .cursor_pointer()
            .hover(move |row| row.bg(hovered))
            .on_click(cx.listener(move |this, _, window, cx| {
                let node = this.node.clone();
                let _ = this
                    .view
                    .update(cx, |view, cx| view.show_media(node, id, window, cx));
            }))
            .child(picture)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .id("nom-media")
                            .truncate()
                            .child(media_name(&item))
                            .tooltip(move |window, cx| {
                                Tooltip::new(source.clone()).build(window, cx)
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .truncate()
                            .text_color(theme.muted_foreground)
                            .child(facts(&item)),
                    )
                    .child(flags(&item, cx)),
            )
            .child(
                Button::new("ouvrir-media")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ExternalLink)
                    .tooltip(t("orchestrator.media.openTab"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        let _ = this
                            .view
                            .update(cx, |view, cx| view.open_media(&opened, cx));
                        this.raise(cx);
                    })),
            )
            .child(
                Button::new("supprimer-media")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Trash)
                    .tooltip(t("common.actions.delete"))
                    .disabled(read_only)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        ask_delete(&deleted, this.view.clone(), window, cx);
                    })),
            )
            .into_any_element()
    }

    /// Supprime tous les médias du nœud, après confirmation : ceux de la liste à cet instant.
    fn clean_media(&self, title: &str, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let Some(view) = self.view.upgrade() else {
            return;
        };
        let node = self.node.clone();
        let media = view.read(cx).node_media(&node);
        let ids: Vec<i64> = media.iter().map(|item| item.id).collect();
        let title = if title.trim().is_empty() {
            &node
        } else {
            title
        };
        let question = t_with("orchestrator.media.cleanNodeConfirm", &[("title", title)]);
        let accept = t("orchestrator.media.clean");
        confirm(question, accept, self.view.clone(), window, cx, {
            move |view, _, cx| view.delete_media(node.clone(), ids.clone(), cx)
        });
    }
}
