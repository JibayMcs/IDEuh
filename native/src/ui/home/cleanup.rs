//! Confirmation d'un nettoyage : la liste de ce qui sera supprimé.

use std::sync::Arc;

use gpui::{
    App, Entity, InteractiveElement, ParentElement, StatefulInteractiveElement, Styled, Window,
    div, px,
};
use gpui_component::button::ButtonVariant;
use gpui_component::dialog::DialogButtonProps;
use gpui_component::{ActiveTheme, WindowExt, h_flex};
use ideuh_core::disk::{RecoverKind, human};

use super::super::i18n::{t, t_with};
use crate::app::{CleanupPlan, Home};

fn kind_key(kind: RecoverKind) -> &'static str {
    match kind {
        RecoverKind::IntegratedTask => "native.cleanup.integrated_task",
        RecoverKind::ClosedRun => "native.cleanup.closed_run",
        RecoverKind::StaleBuild => "native.cleanup.stale_build",
        RecoverKind::Orphan => "native.cleanup.orphan",
    }
}

pub fn confirm(home: Entity<Home>, plan: Arc<CleanupPlan>, window: &mut Window, cx: &mut App) {
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let muted = cx.theme().muted_foreground;
        let items = plan.items.iter().map(|item| {
            h_flex()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().child(item.label.clone()))
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .child(t(kind_key(item.kind))),
                        ),
                )
                .child(div().text_color(muted).child(human(item.bytes)))
        });
        let summary = t_with(
            "native.cleanup.summary",
            &[
                ("count", &plan.items.len().to_string()),
                ("size", &human(plan.bytes)),
            ],
        );
        let (home, approved) = (home.clone(), plan.clone());
        alert
            .title(t_with("native.cleanup.title", &[("name", &plan.name)]))
            .description(summary)
            .child(
                div()
                    .id("elements-a-supprimer")
                    .flex()
                    .flex_col()
                    .gap_2()
                    .max_h(px(320.))
                    .overflow_y_scroll()
                    .text_sm()
                    .children(items),
            )
            .button_props(
                DialogButtonProps::default()
                    .ok_text(t("native.cleanup.accept"))
                    .ok_variant(ButtonVariant::Danger)
                    .cancel_text(t("common.actions.cancel")),
            )
            .confirm()
            .on_ok(move |_, _, cx| {
                home.update(cx, |home, cx| home.cleanup(approved.clone(), cx));
                true
            })
    });
}
