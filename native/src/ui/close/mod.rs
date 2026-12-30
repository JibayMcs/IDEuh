//! Boîte d'une fermeture refusée, par-dessus toute la fenêtre : les projets qui travaillent, et
//! les choix (voir `app::closing`).

use gpui::{
    AnyElement, App, Entity, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, h_flex, v_flex};
use ideuh_core::orchestrator::activity::ProjectActivity;

use super::i18n::{t, t_with};
use super::main_window::project_name;
use crate::app::{AppState, ClosePhase, CloseTarget, Closing};

/// Une ligne par travail en cours d'un projet.
fn lines(project: &ProjectActivity) -> Vec<SharedString> {
    let graphs = project
        .graphs
        .iter()
        .map(|g| t_with("native.close.graph", &[("name", &g.title)]));
    let checks = project
        .verifications
        .iter()
        .map(|name| t_with("native.close.verification", &[("name", name)]));
    let run = [
        (project.integration, "native.close.integration"),
        (project.merge, "native.close.merge"),
        (project.planning, "native.close.planning"),
    ];
    graphs
        .chain(checks)
        .chain(run.into_iter().filter(|(on, _)| *on).map(|(_, key)| t(key)))
        .collect()
}

fn button(
    id: impl Into<gpui::ElementId>,
    label: SharedString,
    state: &Entity<AppState>,
    on_click: impl Fn(&mut AppState, &mut gpui::Context<AppState>) + 'static,
) -> Button {
    let state = state.clone();
    Button::new(id)
        .label(label)
        .on_click(move |_, _: &mut Window, cx: &mut App| {
            state.update(cx, |state, cx| on_click(state, cx));
        })
}

fn projects(state: &Entity<AppState>, closing: &Closing, cx: &App) -> impl IntoElement + use<> {
    let muted = cx.theme().muted_foreground;
    let rows = closing.projects.iter().enumerate().map(|(index, project)| {
        let root = project.root.clone();
        h_flex()
            .items_start()
            .justify_between()
            .gap_3()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().child(project_name(&project.root)))
                    .children(
                        lines(project)
                            .into_iter()
                            .map(|line| div().text_sm().text_color(muted).truncate().child(line)),
                    ),
            )
            .child(button(
                ("aller-au-projet", index),
                t("native.close.go"),
                state,
                move |state, cx| state.go_to_busy(root.clone(), cx),
            ))
    });
    let stopped = match closing.target {
        CloseTarget::Application => "native.close.quit_stops",
        CloseTarget::Restart => "native.update.terminal",
        CloseTarget::Tab(_) => "native.close.terminal",
    };
    let terminals = closing.terminals.iter().map(|name| {
        let name = [("name", name.as_str())];
        div()
            .text_sm()
            .text_color(muted)
            .child(t_with(stopped, &name))
    });
    v_flex()
        .id("projets-occupes")
        .gap_3()
        .max_h(px(320.))
        .overflow_y_scroll()
        .children(rows)
        .children(terminals)
}

fn actions(state: &Entity<AppState>, closing: &Closing) -> impl IntoElement + use<> {
    let application = closing.target.is_application();
    let cancel = || {
        button(
            "annuler-fermeture",
            t("common.actions.cancel"),
            state,
            |state, cx| state.cancel_close(cx),
        )
    };
    let force = || {
        button(
            "forcer-fermeture",
            t("native.close.force"),
            state,
            |state, cx| state.ask_force(true, cx),
        )
        .danger()
    };
    let row = h_flex().justify_end().flex_wrap().gap_2();
    match closing.phase {
        ClosePhase::Choosing => {
            let pause = if application {
                "native.close.pause_app"
            } else {
                "native.close.pause_tab"
            };
            row.child(cancel()).child(force()).child(
                button("pause-puis-fermer", t(pause), state, |state, cx| {
                    state.pause_and_close(cx)
                })
                .primary(),
            )
        }
        ClosePhase::Pausing => row.child(cancel()).child(force()),
        ClosePhase::ConfirmingForce => row
            .child(button(
                "retour-choix",
                t("native.close.back"),
                state,
                |state, cx| state.ask_force(false, cx),
            ))
            .child(
                button(
                    "confirmer-forcer",
                    t("native.close.confirm_force"),
                    state,
                    |state, cx| state.force_close(cx),
                )
                .danger(),
            ),
    }
}

/// La boîte, ou rien quand aucune fermeture n'est refusée.
pub fn overlay(state: &Entity<AppState>, cx: &App) -> Option<AnyElement> {
    let closing = state.read(cx).closing()?;
    let application = closing.target.is_application();
    let title = match (closing.phase, application) {
        (ClosePhase::ConfirmingForce, _) => "native.close.force_title",
        (_, true) => "native.close.title_app",
        (_, false) => "native.close.title_tab",
    };
    let note = match closing.phase {
        ClosePhase::Choosing => None,
        ClosePhase::Pausing => Some("native.close.pausing"),
        ClosePhase::ConfirmingForce if application => Some("native.close.force_app"),
        ClosePhase::ConfirmingForce => Some("native.close.force_tab"),
    };
    let theme = cx.theme();
    let card = v_flex()
        .w(px(560.))
        .gap_4()
        .p_5()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .shadow_lg()
        .child(div().text_lg().child(t(title)))
        .child(projects(state, closing, cx))
        .children(note.map(|key| div().text_sm().child(t(key))))
        .children(
            closing
                .error
                .clone()
                .map(|error| div().text_sm().text_color(theme.danger).child(error)),
        )
        .child(actions(state, closing));
    Some(
        div()
            .absolute()
            .inset_0()
            // Rien derrière la boîte ne reçoit la souris.
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::black().opacity(0.5))
            .child(card)
            .into_any_element(),
    )
}
