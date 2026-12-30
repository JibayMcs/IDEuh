//! Barre de zoom, en bas à gauche du canevas, et ce que le reste de l'application demande à la
//! caméra d'un graphe.

use gpui::{
    Context, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::button::{Button, ButtonCustomVariant, ButtonVariants};
use gpui_component::kbd::Kbd;
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};

use super::GraphView;
use super::state::Board;
use crate::theme::{self, color};
use crate::ui::i18n::{t, t_with};
use crate::ui::icons::IconName;
use crate::ui::style;

impl GraphView {
    /// Coin bas gauche du canevas : la légende des liens, puis la barre de zoom.
    pub(super) fn corner(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        v_flex()
            .absolute()
            .left_4()
            .bottom_4()
            .items_start()
            .gap_2()
            .children(self.legend(cx))
            .children(self.zoom_bar(cx))
    }

    fn zoom_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let board = self.board.as_ref()?;
        let camera = board.camera()?;
        let reading = board.is_reading();
        let percent = format!("{:.0}", camera.zoom * 100.);
        let roles = theme::roles(cx);
        let (selection, focus) = (color(roles.selection), color(roles.focus));
        let lit = ButtonCustomVariant::new(cx)
            .color(selection)
            .foreground(focus)
            .hover(selection)
            .active(selection);
        let button = |id: &'static str, name: SharedString, act: fn(&mut Board)| {
            Button::new(id)
                .small()
                .tooltip(name.clone())
                .accessibility_label(name)
                .on_click(cx.listener(move |this, _, window, cx| this.look_from(act, window, cx)))
        };
        let less = button("zoom-moins", t("native.graphView.zoomOut"), |board| {
            board.zoom_step(false);
        });
        let more = button("zoom-plus", t("native.graphView.zoomIn"), |board| {
            board.zoom_step(true);
        });
        let all = button("zoom-tout", t("orchestrator.fit"), Board::fit);
        let read = button("zoom-lecture", t("native.graphView.readHint"), Board::read);
        Some(
            h_flex()
                .id("barre-zoom")
                .role(Role::Toolbar)
                .aria_label(t("native.graphView.zoomBar"))
                .occlude()
                .gap_1()
                .p_1()
                .rounded(px(f32::from(style::RADIUS_CARD)))
                .border_1()
                .border_color(color(roles.outline))
                .bg(color(roles.panel))
                .child(less.ghost().icon(IconName::Minus))
                .child(
                    div()
                        .min_w_12()
                        .text_center()
                        .text_xs()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_color(color(roles.text_soft))
                        .child(t_with("native.graphView.zoom", &[("value", &percent)])),
                )
                .child(more.ghost().icon(IconName::Plus))
                .child(div().w_px().h_4().mx_1().bg(color(roles.separator)))
                .child(
                    all.ghost()
                        .icon(IconName::Scan)
                        .label(t("native.graphView.all"))
                        .child(Kbd::label("F").outline()),
                )
                .child(
                    read.icon(IconName::Focus)
                        .label(t("native.graphView.read"))
                        .map(|read| {
                            if reading {
                                read.custom(lit)
                            } else {
                                read.ghost()
                            }
                        }),
                ),
        )
    }

    /// Change la vue depuis la barre ; les touches du canevas répondent ensuite.
    fn look_from(&mut self, act: fn(&mut Board), window: &mut Window, cx: &mut Context<Self>) {
        if let Some(board) = &mut self.board {
            act(board);
        }
        self.focus.clone().focus(window, cx);
        cx.notify();
    }

    /// Sélectionne un nœud et l'amène au milieu, lisible.
    pub(in crate::ui) fn read_node(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(board) = self
            .board
            .as_mut()
            .filter(|board| board.gesture().is_none())
        {
            board.read_node(id);
            cx.notify();
        }
    }

    /// Sélectionne un nœud en ne bougeant que ce qu'il faut pour le montrer.
    pub(in crate::ui) fn walk_to(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(board) = self
            .board
            .as_mut()
            .filter(|board| board.gesture().is_none())
        {
            board.walk_to(id);
            cx.notify();
        }
    }
}
