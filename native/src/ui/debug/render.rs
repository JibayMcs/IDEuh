//! Dessin du panneau : barre des commandes, puis pile et points d'arrêt, variables, console.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, ClipboardItem, Context, InteractiveElement, IntoElement, ParentElement,
    Render, SharedString, StatefulInteractiveElement, Styled, Window, div, list, px, uniform_list,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, MoveUp};
use gpui_component::kbd::Kbd;
use gpui_component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_component::scroll::Scrollbar;
use gpui_component::spinner::Spinner;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Disableable, Icon, Sizable, StyledExt, h_flex, v_flex};
use ideuh_core::dap_session::launch::adapter_for;
use ideuh_core::dap_session::{ConsoleKind, DebugStatus, Frame, Phase};
use ideuh_core::platform::Slash;

use super::variables::Row;
use super::{DebugView, file_name};
use crate::ui::commands::Shortcuts;
use crate::ui::i18n::{t, t_with};
use crate::ui::icons::IconName;

/// Hauteur d'une ligne de variable : la même pour toutes, condition de la virtualisation.
const ROW_HEIGHT: f32 = 22.;
/// Décalage d'un niveau de variables.
const INDENT: f32 = 14.;
/// Caractères d'une valeur gardés sur sa ligne ; l'infobulle en montre plus.
const VALUE_CHARS: usize = 300;

fn phase_text(phase: &Phase) -> SharedString {
    match phase {
        Phase::Install => t("debug.phase.install"),
        Phase::Download { component, percent } => {
            let values = [("name", component.as_str()), ("pct", &percent.to_string())];
            t_with("debug.phase.download", &values)
        }
        Phase::Extract { component } => t_with("debug.phase.extract", &[("name", component)]),
        Phase::Build => t("debug.phase.build"),
        Phase::Adapter => t("debug.phase.adapter"),
    }
}

/// Valeur sur une ligne, et coupée si elle est très longue.
fn one_line(value: &str) -> String {
    let line = value.replace(['\n', '\r'], " ");
    match line.char_indices().nth(VALUE_CHARS) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

/// Libellé suivi du raccourci de la commande, s'il y en a un.
fn hint(label: SharedString, command: &str, shortcuts: &Shortcuts) -> SharedString {
    match shortcuts.keys(command) {
        Some(keys) => format!("{label} ({keys})").into(),
        None => label,
    }
}

impl DebugView {
    fn config_choice(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let selected = self.configs.selected();
        let label = selected.map_or_else(|| t("run.choose"), |c| c.name.clone().into());
        let view = cx.weak_entity();
        Button::new("configuration")
            .small()
            .outline()
            .label(label)
            .dropdown_caret(true)
            .when_some(selected, |b, c| b.tooltip(c.command.clone()))
            .loading(self.configs.is_loading())
            .dropdown_menu(move |menu, window, cx| {
                let Some(this) = view.upgrade() else {
                    return menu;
                };
                // La liste affichée est la dernière lue ; elle est relue pour la prochaine fois.
                window.defer(cx, {
                    let this = this.clone();
                    move |window, cx| this.update(cx, |this, cx| this.load_configs(window, cx))
                });
                this.read(cx).config_menu(menu.scrollable(true), &view)
            })
    }

    fn config_menu(&self, mut menu: PopupMenu, view: &gpui::WeakEntity<Self>) -> PopupMenu {
        if let Some(error) = &self.configs.error {
            menu = menu.label(error.clone());
        }
        let groups = self.configs.groups();
        let edit = {
            let view = view.clone();
            PopupMenuItem::new(t("run.edit")).on_click(move |_, window, cx| {
                let _ = view.update(cx, |this, cx| this.edit_configs(window, cx));
            })
        };
        if groups.is_empty() {
            return menu.label(t("run.none")).separator().item(edit);
        }
        let selected = self.configs.selected().map(|c| c.id.clone());
        for (title, configs) in groups {
            menu = menu.label(t(&title));
            for config in configs {
                let (view, id) = (view.clone(), config.id.clone());
                let item = PopupMenuItem::new(config.name)
                    .checked(selected.as_ref() == Some(&config.id))
                    .on_click(move |_, _, cx| {
                        let _ = view.update(cx, |this, cx| this.select_config(&id, cx));
                    });
                menu = menu.item(item);
            }
        }
        menu.separator().item(edit)
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let status = self.state.status;
        let (stopped, idle) = (status == DebugStatus::Stopped, status == DebugStatus::Idle);
        let choice = self.config_choice(cx);
        let shortcuts = Shortcuts::now(cx);
        let config = self.configs.selected();
        let can_debug = config.is_some_and(|c| adapter_for(c).is_some());
        let start_hint = match config.filter(|_| can_debug) {
            Some(c) => t_with("debug.start", &[("name", &c.name)]),
            None => t("debug.unsupportedConfig"),
        };
        let button = |id: &'static str, icon: IconName, label: SharedString, command: &str| {
            let hint = hint(label, command, &shortcuts);
            Button::new(id).ghost().small().icon(icon).tooltip(hint)
        };
        let run = if stopped {
            button(
                "continuer",
                IconName::Play,
                t("debug.actions.continue"),
                "debug.start",
            )
            .on_click(cx.listener(|this, _, _, _| this.resume()))
        } else {
            button(
                "pause",
                IconName::Pause,
                t("debug.actions.pause"),
                "debug.pause",
            )
            .disabled(status != DebugStatus::Running)
            .on_click(cx.listener(|this, _, _, _| this.pause()))
        };
        let step = |id, icon, key: &str, command, act: fn(&Self)| {
            button(id, icon, t(key), command)
                .disabled(!stopped)
                .on_click(cx.listener(move |this, _, _, _| act(this)))
        };
        let muted = cx.theme().muted_foreground;
        let state = match (&self.state.phase, status) {
            // Au repos, seulement pour dire pourquoi « Démarrer » est grisé.
            (_, DebugStatus::Idle) => (!can_debug).then(|| t("debug.unsupportedConfig")),
            (Some(phase), DebugStatus::Starting) => Some(phase_text(phase)),
            (None, DebugStatus::Starting) => Some(t("debug.status.starting")),
            (_, DebugStatus::Running) => Some(t("debug.status.running")),
            (_, DebugStatus::Stopped) => Some(t("debug.status.stopped")),
        };
        let name = (!idle).then(|| self.state.name.clone());
        // Sans débogueur : lancer (ou relancer) la configuration choisie, et l'arrêter.
        let run_hint = match config {
            Some(c) if self.running => t_with("run.restart", &[("name", &c.name)]),
            Some(c) => t_with("run.run", &[("name", &c.name)]),
            None => t("run.none"),
        };
        let launch = button("lancer", IconName::CirclePlay, run_hint, "run.start")
            .disabled(config.is_none())
            .on_click(cx.listener(|this, _, window, cx| this.run(window, cx)));
        let halt = self.running.then(|| {
            let label = t("run.stop");
            button("arreter-lancement", IconName::CircleStop, label, "run.stop")
                .on_click(cx.listener(|this, _, _, cx| this.stop_run(cx)))
        });
        let row = || {
            h_flex()
                .flex_none()
                .gap_1()
                .px_2()
                .py_1()
                .border_b_1()
                .border_color(cx.theme().border)
        };
        let root = self.workspace.read(cx).root();
        let project = root.and_then(|root| root.file_name());
        let project = project.map(|name| name.to_string_lossy().into_owned());
        let project = project.unwrap_or_default();
        let keys = shortcuts.keys("debug.start");
        let start = idle.then(|| {
            Button::new("deboguer")
                .outline()
                .small()
                .icon(IconName::Play)
                .label(t("native.debug.startButton"))
                .children(keys.map(|keys| Kbd::label(keys).outline()))
                .tooltip(start_hint)
                .disabled(!can_debug)
                .on_click(cx.listener(|this, _, window, cx| this.start(window, cx)))
        });
        let header = row()
            .child(Icon::new(IconName::Bug))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_semibold()
                    .child(t_with("native.debug.header", &[("name", &project)])),
            )
            .child(div().w_2())
            .child(choice)
            .child(launch)
            .children(halt)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(muted)
                    .children(state.clone().filter(|_| idle)),
            )
            .children(start);
        // Les commandes d'une session n'ont d'objet que pendant une session.
        let session = (!idle).then(|| {
            row()
                .child(run)
                .child(step(
                    "pas-principal",
                    IconName::RedoDot,
                    "debug.actions.stepOver",
                    "debug.stepOver",
                    Self::step_over,
                ))
                .child(step(
                    "pas-entrant",
                    IconName::ArrowDownToDot,
                    "debug.actions.stepIn",
                    "debug.stepIn",
                    Self::step_in,
                ))
                .child(step(
                    "pas-sortant",
                    IconName::ArrowUpFromDot,
                    "debug.actions.stepOut",
                    "debug.stepOut",
                    Self::step_out,
                ))
                .child(
                    button(
                        "relancer",
                        IconName::RefreshCw,
                        t("debug.actions.restart"),
                        "debug.restart",
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.restart(window, cx))),
                )
                .child(
                    button(
                        "arreter",
                        IconName::Square,
                        t("debug.actions.stop"),
                        "debug.stop",
                    )
                    .on_click(cx.listener(|this, _, _, _| this.stop())),
                )
                .child(div().w_2())
                .children((status == DebugStatus::Starting).then(|| Spinner::new().small()))
                .children(name.map(|name| div().flex_none().max_w(px(260.)).truncate().child(name)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(muted)
                        .children(state),
                )
        });
        v_flex().flex_none().child(header).children(session)
    }

    fn title(&self, key: &str, cx: &App) -> gpui::Div {
        h_flex()
            .flex_none()
            .h(px(ROW_HEIGHT))
            .px_2()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(div().flex_1().child(t(key)))
    }

    fn frame(&self, index: usize, frame: &Frame, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (hover, muted) = (theme.list_hover, theme.muted_foreground);
        let id = frame.id;
        let active = self.state.frame_id == Some(id);
        let place = frame.path.as_deref();
        let place = place.map(|path| format!("{}:{}", file_name(path), frame.line));
        h_flex()
            .id(("cadre", index))
            .h(px(ROW_HEIGHT))
            .px_2()
            .gap_2()
            .cursor_pointer()
            .when(active, |row| row.bg(theme.list_active))
            // Source absente : le cadre se choisit, mais aucun fichier ne s'ouvre.
            .when(place.is_none(), |row| row.text_color(muted))
            .hover(move |row| row.bg(hover))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(frame.name.clone()),
            )
            .children(place.map(|place| div().flex_none().text_color(muted).child(place)))
            .on_click(cx.listener(move |this, _, _, _| this.select_frame(id)))
    }

    fn breakpoint(
        &self,
        index: usize,
        (path, line): (&str, u32),
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let hover = theme.list_hover;
        let root = self.workspace.read(cx).root().map(Slash::slash);
        let relative = root.and_then(|root| path.strip_prefix(&root)?.strip_prefix('/'));
        let relative = SharedString::from(relative.unwrap_or(path).to_string());
        let (shown, removed) = (path.to_string(), path.to_string());
        h_flex()
            .id(("point", index))
            .h(px(ROW_HEIGHT))
            .px_2()
            .gap_2()
            .cursor_pointer()
            .hover(move |row| row.bg(hover))
            .tooltip(move |window, cx| Tooltip::new(relative.clone()).build(window, cx))
            .child(
                Icon::new(IconName::CircleDot)
                    .xsmall()
                    .text_color(theme.danger),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(format!("{}:{line}", file_name(path))),
            )
            .child(
                Button::new(("retirer-point", index))
                    .ghost()
                    .xsmall()
                    .icon(IconName::X)
                    .tooltip(t("common.actions.delete"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        // Sans cela, le clic ouvrirait aussi le fichier.
                        cx.stop_propagation();
                        this.toggle_breakpoint(&removed, line, cx);
                    })),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.show_line(&shown, line, window, cx);
            }))
    }

    fn stack(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let muted = cx.theme().muted_foreground;
        let note = |key: &str| div().px_2().text_color(muted).child(t(key));
        let frames: Vec<AnyElement> = self
            .state
            .frames
            .iter()
            .enumerate()
            .map(|(index, frame)| self.frame(index, frame, cx).into_any_element())
            .collect();
        let points: Vec<AnyElement> = self
            .breakpoints
            .iter()
            .enumerate()
            .map(|(index, point)| self.breakpoint(index, point, cx).into_any_element())
            .collect();
        let clear = (!points.is_empty()).then(|| {
            Button::new("retirer-points")
                .ghost()
                .xsmall()
                .label(t("debug.clearBreakpoints"))
                .on_click(cx.listener(|this, _, _, cx| this.clear_breakpoints(cx)))
        });
        v_flex()
            .id("pile")
            .size_full()
            .overflow_y_scroll()
            .child(self.title("debug.callStack", cx))
            .children(frames.is_empty().then(|| note("debug.noFrames")))
            .children(frames)
            .child(self.title("debug.breakpoints", cx).mt_2().children(clear))
            .children(
                points
                    .is_empty()
                    .then(|| note("native.debug.noBreakpoints")),
            )
            .children(points)
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(row) = self.rows.get(index) else {
            return div().into_any_element();
        };
        let theme = cx.theme();
        let hover = theme.list_hover;
        let (reference, open) = row.reference();
        let icon = match open {
            true => IconName::ChevronDown,
            false => IconName::ChevronRight,
        };
        let chevron = (reference != 0).then(|| Icon::new(icon).xsmall());
        let line = h_flex()
            .id(("variable", index))
            .h(px(ROW_HEIGHT))
            .w_full()
            .px_2()
            .gap_1()
            .when(reference != 0, |row| row.cursor_pointer())
            .hover(move |row| row.bg(hover))
            .on_click(cx.listener(move |this, _, _, _| this.toggle_row(index)));
        let chevron = div().w(px(INDENT)).flex_none().children(chevron);
        match row {
            Row::Scope { scope, .. } => line
                .text_color(theme.muted_foreground)
                .child(chevron)
                .child(scope.name.clone())
                .into_any_element(),
            Row::Variable {
                variable, depth, ..
            } => {
                let kind = variable.type_name.as_deref().unwrap_or_default();
                let full: String = variable.value.chars().take(4 * VALUE_CHARS).collect();
                let hint = SharedString::from(format!("{kind}\n{full}").trim().to_string());
                line.font_family(theme.mono_font_family.clone())
                    .child(div().flex_none().w(px(INDENT * *depth as f32)))
                    .child(chevron)
                    .child(
                        div()
                            .flex_none()
                            .text_color(theme.primary)
                            .child(one_line(&variable.name)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(one_line(&variable.value)),
                    )
                    .when(!hint.is_empty(), |row| {
                        row.tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
                    })
                    .into_any_element()
            }
        }
    }

    fn variables(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let rows = uniform_list(
            "variables",
            self.rows.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range.map(|index| this.row(index, cx)).collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.variables_scroll)
        .size_full();
        v_flex()
            .size_full()
            .child(self.title("debug.variables", cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(rows)
                    .child(Scrollbar::vertical(&self.variables_scroll)),
            )
    }

    fn console_line(&self, index: usize, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let Some((kind, text)) = self.console.get(index) else {
            return div().into_any_element();
        };
        let color = match kind {
            ConsoleKind::Out | ConsoleKind::Result => theme.foreground,
            ConsoleKind::Err => theme.warning,
            ConsoleKind::Error => theme.danger,
            ConsoleKind::Info => theme.muted_foreground,
            ConsoleKind::Input => theme.primary,
        };
        div()
            .w_full()
            .px_2()
            .text_color(color)
            .child(text.clone())
            .into_any_element()
    }

    fn console(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let family = cx.theme().mono_font_family.clone();
        let lines = list(
            self.console.list.clone(),
            cx.processor(|this, index: usize, _, cx| this.console_line(index, cx)),
        )
        .size_full();
        let copy = Button::new("copier-console")
            .ghost()
            .xsmall()
            .icon(IconName::Copy)
            .tooltip(t("native.debug.copyConsole"))
            .on_click(cx.listener(|this, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(this.console.text()));
            }));
        v_flex()
            .size_full()
            .font_family(family)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(lines)
                    .child(Scrollbar::vertical(&self.console.list)),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .p_1()
                    // Avant le champ de saisie, qui ne ferait rien d'utile de cette touche.
                    .capture_action(cx.listener(|this, _: &MoveUp, window, cx| {
                        cx.stop_propagation();
                        this.recall(window, cx);
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.input).small()),
                    )
                    .child(copy),
            )
    }
}

impl Render for DebugView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let border = cx.theme().border;
        let column = || div().h_full().min_w_0();
        v_flex()
            .size_full()
            .track_focus(&self.focus)
            .text_sm()
            .child(self.toolbar(cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .child(column().w_1_4().child(self.stack(cx)))
                    .child(
                        column()
                            .w_1_3()
                            .border_l_1()
                            .border_r_1()
                            .border_color(border)
                            .child(self.variables(cx)),
                    )
                    .child(column().flex_1().child(self.console(cx))),
            )
    }
}
