//! Vérifications du projet (gates) : celles de `.ideuh/gates.toml`, ou celles détectées tant qu'il
//! n'existe pas, et quand elles sont lancées. Elles se modifient dans ce fichier, que le cœur écrit
//! d'après la détection s'il manque.

use std::path::PathBuf;

use gpui::prelude::FluentBuilder;
use gpui::{
    Anchor, Context, Div, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::popover::Popover;
use gpui_component::spinner::Spinner;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};
use ideuh_core::core::executor;
use ideuh_core::gates::{Gate, GatesConfig};
use ideuh_core::tasks::{gates_config, gates_edit};

use super::TasksView;
use crate::app::commands::OpenFile;
use crate::ui::graph::flatten;
use crate::ui::i18n::{t, t_with};
use crate::ui::icons::IconName;

/// Liste affichée ; `config` vaut `None` pendant sa lecture.
#[derive(Default)]
pub(super) struct GatesMenu {
    pub config: Option<Result<GatesConfig, SharedString>>,
}

impl TasksView {
    /// Affiche les vérifications, relues à chaque fois : le fichier a pu changer.
    pub(super) fn show_gates(&mut self, open: bool, cx: &mut Context<Self>) {
        cx.notify();
        self.gates = None;
        let Some((core, root)) = self.project(cx).filter(|_| open) else {
            return;
        };
        self.gates = Some(GatesMenu::default());
        let reading = executor::spawn(async move { gates_config(&core, &root).await });
        cx.spawn(async move |this, cx| {
            let config = flatten(reading.await).map_err(SharedString::from);
            let _ = this.update(cx, |this, cx| {
                if let Some(menu) = &mut this.gates {
                    menu.config = Some(config);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Ouvre `.ideuh/gates.toml` dans l'éditeur, créé d'après la détection s'il n'existait pas.
    pub(super) fn edit_gates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.gates = None;
        let Some((core, root)) = self.project(cx) else {
            return;
        };
        let work = async move { gates_edit(&core, &root).await };
        self.run(None, work, window, cx, |this, path, _, cx| {
            let file = OpenFile {
                path: PathBuf::from(path),
                position: None,
            };
            this.workspace.update(cx, |_, cx| cx.emit(file));
        });
    }

    fn gate_line(index: usize, gate: &Gate, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let command = SharedString::from(gate.command.clone());
        let hint = match gate.dir.is_empty() {
            true => command.clone(),
            false => format!("{} : {command}", gate.dir).into(),
        };
        h_flex()
            .id(("gate-du-projet", index))
            .gap_2()
            .when(!gate.enabled, |line| line.opacity(0.5))
            .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
            .child(div().flex_none().child(gate.name.clone()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(theme.mono_font_family.clone())
                    .text_color(theme.muted_foreground)
                    .child(command),
            )
    }

    fn gates_list(&self, menu: &GatesMenu, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let list = v_flex().w(px(380.)).gap_2().text_xs();
        let list = match &menu.config {
            None => list.child(Spinner::new().xsmall()),
            // Le fichier est peut-être illisible : le modifier reste proposé.
            Some(Err(error)) => list.child(div().text_color(theme.danger).child(error.clone())),
            Some(Ok(config)) => {
                let source = match config.from_file {
                    true => "tasks.gates.fromFile",
                    false => "tasks.gates.detected",
                };
                let gates = config.gates.iter().enumerate();
                let lines: Vec<_> = gates
                    .map(|(index, gate)| Self::gate_line(index, gate, cx))
                    .collect();
                list.child(t(source))
                    .when(lines.is_empty(), |list| {
                        list.child(div().text_color(muted).child(t("tasks.gates.none")))
                    })
                    .child(
                        v_flex()
                            .id("gates-du-projet")
                            .max_h(px(320.))
                            .overflow_y_scroll()
                            .gap_1()
                            .children(lines),
                    )
            }
        };
        let tasks = self.workspace.read(cx).core().settings.get().tasks;
        let when = match tasks.auto_verify {
            true => {
                let max = tasks.max_attempts.to_string();
                t_with("tasks.gates.auto", &[("max", &max)])
            }
            false => t("tasks.gates.manual"),
        };
        list.child(div().text_color(muted).child(when)).child(
            h_flex().child(
                Button::new("modifier-gates")
                    .small()
                    .icon(IconName::Pencil)
                    .label(t("tasks.gates.edit"))
                    .on_click(cx.listener(|this, _, window, cx| this.edit_gates(window, cx))),
            ),
        )
    }

    pub(super) fn gates_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let view = cx.weak_entity();
        let list = self.gates.as_ref().map(|menu| self.gates_list(menu, cx));
        Popover::new("menu-gates")
            .anchor(Anchor::TopRight)
            .open(self.gates.is_some())
            .on_open_change(move |open, _, cx| {
                let _ = view.update(cx, |this, cx| this.show_gates(*open, cx));
            })
            .trigger(
                Button::new("gates")
                    .small()
                    .ghost()
                    .icon(IconName::ListChecks)
                    .tooltip(t("tasks.gates.title")),
            )
            .when_some(list, |popover, list| popover.child(list))
    }
}
