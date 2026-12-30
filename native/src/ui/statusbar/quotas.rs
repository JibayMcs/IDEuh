//! Quotas des assistants : le résumé de la barre d'état, et leur détail.

use gpui::{
    App, Entity, InteractiveElement, IntoElement, ParentElement, Pixels, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px, rems,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::progress::Progress;
use gpui_component::{ActiveTheme, Disableable, Icon, Sizable, StyledExt, h_flex, v_flex};
use ideuh_core::claude_cli::UsageLimit;
use ideuh_core::quota::{self, Level};

use crate::ui::conversations::usage::{Meter, Meters, Reading};
use crate::ui::i18n::{lang, t, t_with};
use crate::ui::icons::IconName;
use crate::ui::status::mcp::ago;

/// Largeur d'une jauge dans la barre, en rem.
pub const GAUGE: f32 = 4.;

fn bar(id: SharedString, limit: &UsageLimit, cx: &App) -> Progress {
    let theme = cx.theme();
    let color = match quota::level(limit.percent) {
        Level::Low => theme.success,
        Level::Mid => theme.warning,
        Level::High => theme.danger,
    };
    Progress::new(id)
        .xsmall()
        .color(color)
        .value(limit.percent.min(100) as f32)
}

/// Valeur montrée dans la barre : un pourcentage, ou pourquoi il n'y en a pas.
pub fn value(meter: &Meter) -> SharedString {
    match meter.reading() {
        Reading::Used(limit) => t_with("usage.percent", &[("percent", &limit.percent.to_string())]),
        Reading::Pending => t("native.status.quotaPending"),
        Reading::Missing => t("native.status.quotaMissing"),
    }
}

/// Une infobulle qui dit tout sans ouvrir le détail.
pub fn hint(meters: &Meters) -> SharedString {
    let lines = meters.installed().map(|meter| {
        let quota = t_with("native.conversations.usage", &[("name", &meter.name)]);
        let state = match meter.reading() {
            Reading::Used(limit) => used(limit),
            _ => value(meter),
        };
        t_with(
            "native.status.server",
            &[("name", &quota), ("state", &state)],
        )
        .to_string()
    });
    let lines: Vec<_> = lines.collect();
    match lines.is_empty() {
        true => t("native.status.quotas"),
        false => lines.join("\n").into(),
    }
}

fn used(limit: &UsageLimit) -> SharedString {
    let percent = limit.percent.to_string();
    t_with("native.status.quotaUsed", &[("percent", &percent)])
}

/// Nom, jauge et pourcentage de chaque assistant installé ; sans aucun, de quoi ouvrir le détail.
pub fn summary(meters: &Meters, gauges: bool, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let items: Vec<_> = meters
        .installed()
        .map(|meter| {
            let item = h_flex()
                .flex_none()
                .gap_1p5()
                .child(div().child(meter.name.clone()));
            let item = match meter.reading() {
                Reading::Used(limit) => item
                    .when(gauges, |item| {
                        let id = format!("jauge-{}", meter.id).into();
                        item.child(div().w(rems(GAUGE)).child(bar(id, limit, cx)))
                    })
                    .child(div().text_color(theme.foreground).child(value(meter))),
                _ => item.child(div().text_color(theme.muted_foreground).child(value(meter))),
            };
            // La dernière mesure reste affichée, mais elle date.
            let stale = meter.error().is_some() && meter.measured().is_some();
            item.when(stale, |item| {
                let icon = Icon::new(IconName::TriangleAlert).xsmall();
                item.child(icon.text_color(theme.warning))
            })
        })
        .collect();
    let none = items.is_empty().then(|| t("native.status.quotas"));
    h_flex().gap_3().text_sm().children(items).children(none)
}

/// Une limite : ce qui est utilisé, sa jauge, et quand elle repart de zéro.
fn limit_row(meter: &Meter, index: usize, limit: &UsageLimit, cx: &App) -> gpui::Div {
    let resets = match limit.resets.as_deref() {
        Some(resets) => {
            let when = quota::resets_label(resets, lang());
            t_with("usage.resets", &[("when", &when)])
        }
        None => t("native.status.resetUnknown"),
    };
    v_flex()
        .gap_1()
        .child(
            h_flex()
                .justify_between()
                .gap_2()
                .child(quota::limit_label(&limit.label, lang()))
                .child(used(limit)),
        )
        .child(bar(
            format!("limite-{}-{index}", meter.id).into(),
            limit,
            cx,
        ))
        .child(div().text_color(cx.theme().muted_foreground).child(resets))
}

fn assistant(meter: &Meter, cx: &App) -> gpui::Div {
    let theme = cx.theme();
    let limits = meter.limits().iter().enumerate();
    let rows: Vec<_> = limits
        .map(|(index, limit)| limit_row(meter, index, limit, cx))
        .collect();
    let missing = match meter.reading() {
        _ if !meter.installed => Some(t("native.status.quotaNotInstalled")),
        Reading::Pending => Some(t("native.status.quotaPending")),
        Reading::Missing if meter.error().is_none() => Some(t("native.status.quotaEmpty")),
        _ => None,
    };
    let error = meter.error().map(|error| {
        let values = [("name", meter.name.as_ref()), ("error", error.as_ref())];
        let text = t_with("native.conversations.usage_unavailable", &values);
        div().text_color(theme.danger).child(text)
    });
    let age = meter
        .measured()
        .map(|at| t_with("native.status.quotaStale", &[("ago", &ago(at))]));
    v_flex()
        .gap_2()
        .child(
            h_flex()
                .justify_between()
                .gap_2()
                .child(div().font_semibold().child(meter.name.clone()))
                .children(age.map(|age| div().text_color(theme.muted_foreground).child(age))),
        )
        .children(rows)
        .children(missing.map(|text| div().text_color(theme.muted_foreground).child(text)))
        .children(error)
}

/// Chaque assistant du registre : ses limites, ou pourquoi il n'y en a pas.
pub fn details(meters: &Entity<Meters>, room: Pixels, cx: &App) -> impl IntoElement + use<> {
    let shown = meters.read(cx);
    let muted = cx.theme().muted_foreground;
    let loading = shown.is_loading();
    let refresh = {
        let meters = meters.clone();
        Button::new("mesurer-quotas")
            .link()
            .xsmall()
            .label(t(match loading {
                true => "usage.refreshing",
                false => "common.actions.refresh",
            }))
            .disabled(loading)
            .on_click(move |_, _, cx| meters.update(cx, |meters, cx| meters.refresh(cx)))
    };
    let metered: Vec<_> = shown.list().iter().map(|m| assistant(m, cx)).collect();
    let unmetered: Vec<_> = shown
        .unmetered()
        .iter()
        .map(|name| {
            v_flex()
                .child(div().font_semibold().child(name.clone()))
                .child(div().text_color(muted).child(t("native.status.quotaNever")))
        })
        .collect();
    v_flex()
        .id("detail-quotas")
        .debug_selector(|| "detail-quotas".into())
        .w(px(340.))
        .max_h(room.min(px(560.)))
        .overflow_y_scroll()
        .gap_3()
        .text_sm()
        .child(
            h_flex()
                .justify_between()
                .gap_2()
                .child(t("native.status.quotas"))
                .child(refresh),
        )
        .children(metered)
        .children(unmetered)
        .child(div().text_color(muted).child(t("native.status.quotaNote")))
}
