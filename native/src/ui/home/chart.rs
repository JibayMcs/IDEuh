//! Graphique des poids : une barre empilée par projet, à la même échelle pour tous, et sa légende.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt, App, Div, Hsla, IntoElement, ParentElement, SharedString, Styled, div,
    ease_out_quint, px, relative,
};
use gpui_component::{ActiveTheme, h_flex};
use ideuh_core::disk::ProjectDisk;

use super::super::i18n::{byte_size, t};
use crate::app::Category;

/// Durée de la croissance d'une barre quand sa mesure arrive.
const GROWTH: Duration = Duration::from_millis(600);

fn color(category: Category, cx: &App) -> Hsla {
    let theme = cx.theme();
    match category {
        Category::Project => theme.blue,
        Category::Ideuh => theme.magenta,
        Category::Worktrees => theme.cyan,
        Category::Target => theme.yellow,
        Category::NodeModules => theme.green,
        Category::Vendor => theme.red,
    }
}

fn label(category: Category) -> SharedString {
    t(match category {
        Category::Project => "native.disk.project",
        Category::Ideuh => "native.disk.ideuh",
        Category::Worktrees => "native.disk.worktrees",
        Category::Target => "native.disk.target",
        Category::NodeModules => "native.disk.node_modules",
        Category::Vendor => "native.disk.vendor",
    })
}

fn swatch(category: Category, cx: &App) -> impl IntoElement + use<> {
    div().size(px(8.)).rounded_full().bg(color(category, cx))
}

pub fn legend(cx: &App) -> impl IntoElement + use<> {
    h_flex()
        .flex_wrap()
        .gap_4()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .children(Category::ALL.map(|category| {
            h_flex()
                .gap_1p5()
                .child(swatch(category, cx))
                .child(label(category))
        }))
}

/// Barre d'un projet. `largest` est le poids du plus lourd : il occupe toute la largeur. La barre
/// grandit depuis zéro à chaque nouvelle mesure.
pub fn bar(report: &ProjectDisk, largest: u64, cx: &App) -> impl IntoElement + use<> {
    let share = ratio(report.total, largest);
    let segments = Category::ALL.into_iter().filter_map(|category| {
        let bytes = category.bytes(report);
        (bytes > 0).then(|| {
            div()
                .h_full()
                .w(relative(ratio(bytes, report.total)))
                .bg(color(category, cx))
        })
    });
    let id = SharedString::from(format!("barre-{}-{}", report.root, report.computed_at));
    div()
        .w_full()
        .h(px(10.))
        .rounded_full()
        .bg(cx.theme().muted)
        .child(
            h_flex()
                .h_full()
                .rounded_full()
                .overflow_hidden()
                .children(segments)
                .with_animation(
                    id,
                    Animation::new(GROWTH).with_easing(ease_out_quint()),
                    move |filled, progress| filled.w(relative(share * progress)),
                ),
        )
}

/// Détail chiffré des catégories présentes d'un projet : dans l'infobulle de sa barre, et sous
/// elle quand elle a le focus. La légende commune, elle, n'est qu'en bas de page.
pub fn breakdown(report: &ProjectDisk, cx: &App) -> Div {
    h_flex()
        .flex_wrap()
        .gap_3()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .children(Category::ALL.into_iter().filter_map(|category| {
            let bytes = category.bytes(report);
            (bytes > 0).then(|| {
                h_flex()
                    .gap_1()
                    .child(swatch(category, cx))
                    .child(label(category))
                    .child(byte_size(bytes))
            })
        }))
}

fn ratio(part: u64, whole: u64) -> f32 {
    if whole == 0 {
        0.
    } else {
        (part as f64 / whole as f64) as f32
    }
}
