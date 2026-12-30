//! Barre d'activité, tout à gauche d'un projet : les vues de travail, chacune à un clic, puis
//! l'accueil et l'aide. Chaque bouton lance une commande du registre et dit son raccourci.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Entity, InteractiveElement, IntoElement, ParentElement, SharedString, Styled,
    Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::dock::DockPlacement;
use gpui_component::{ActiveTheme, Icon, Selectable, v_flex};
use ideuh_core::graph_model::tab_status::GraphTabState;

use super::commands::{Shortcuts, run};
use super::i18n::{t, t_with};
use super::icons::IconName;
use super::palette::tools::Tools;
use super::style::{Frame, SPACE_SM, SPACE_XS};
use super::tasks::TasksView;
use super::workspace::{View, WorkspaceView};
use crate::theme::{color, roles};

const BUTTON: f32 = 38.;

/// Vues toujours proposées, dans l'ordre ; la recherche se place après la première.
const VIEWS: [View; 4] = [View::Files, View::Changes, View::History, View::Tasks];
/// Vues du bas : proposées ici quand elles ont été glissées sur un côté, où elles n'ont pas
/// d'onglet.
const MOVABLE: [View; 3] = [View::Terminal, View::Problems, View::Debug];

/// Un graphe du projet attend une décision.
fn decision(tasks: &TasksView) -> bool {
    let lists = tasks.lists();
    let mut graphs = lists.graphs.iter();
    graphs.any(|graph| lists.graph_state(graph) == GraphTabState::Decision)
}

struct Item {
    id: &'static str,
    icon: IconName,
    hint: SharedString,
    selected: bool,
    /// Quelque chose y attend l'utilisateur.
    attention: bool,
}

impl Item {
    fn draw(self, click: impl Fn(&mut Window, &mut App) + 'static, cx: &App) -> AnyElement {
        let theme = roles(cx);
        let (mark, dot, bar) = (theme.focus, theme.attention, theme.bar);
        let icon = Icon::new(self.icon).size(px(19.));
        let (text, chosen) = match self.selected {
            true => (theme.text, Some(color(theme.selection))),
            false => (theme.text_soft, None),
        };
        div()
            .relative()
            .w_full()
            .flex()
            .justify_center()
            .when(self.selected, |item| {
                item.child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(6.))
                        .bottom(px(6.))
                        .w(px(3.))
                        .rounded_r(px(2.))
                        .bg(color(mark)),
                )
            })
            .child(
                Button::new(self.id)
                    .debug_selector(move || format!("activite-{}", self.id))
                    .ghost()
                    .size(px(BUTTON))
                    .text_color(color(text))
                    .child(icon)
                    .selected(self.selected)
                    .when_some(chosen, |button, fill| button.bg(fill))
                    .tooltip(self.hint)
                    .on_click(move |_, window, cx| click(window, cx)),
            )
            .when(self.attention, |item| {
                item.child(
                    div()
                        .absolute()
                        .top(px(4.))
                        .right(px(8.))
                        .size(px(9.))
                        .rounded_full()
                        .border_1()
                        .border_color(color(bar))
                        .bg(color(dot)),
                )
            })
            .into_any_element()
    }
}

/// Bouton d'une vue : elle s'affiche, ou se replie si elle est déjà à l'écran.
fn view_item(view: View, project: &WorkspaceView, shortcuts: &Shortcuts, cx: &App) -> AnyElement {
    let attention = view == View::Tasks && decision(project.tasks().read(cx));
    let label = match attention {
        true => t_with("native.frame.decision", &[("name", &view.label())]),
        false => view.label(),
    };
    let item = Item {
        id: view.command(),
        icon: view.icon(),
        hint: shortcuts.hint(label, view.command()),
        selected: project.layout().read(cx).arrangement().is_shown(view),
        attention,
    };
    item.draw(move |window, cx| run(view.command(), window, cx), cx)
}

/// Bouton d'une commande qui n'a pas d'état.
fn command_item(
    id: &'static str,
    icon: IconName,
    label: &str,
    shortcuts: &Shortcuts,
    cx: &App,
) -> AnyElement {
    let item = Item {
        id,
        icon,
        hint: shortcuts.hint(t(label), id),
        selected: false,
        attention: false,
    };
    item.draw(move |window, cx| run(id, window, cx), cx)
}

/// `project` : celui à l'écran.
pub fn activity_bar(
    project: &Entity<WorkspaceView>,
    tools: &Entity<Tools>,
    frame: Frame,
    cx: &App,
) -> impl IntoElement + use<> {
    let shortcuts = Shortcuts::now(cx);
    let project = project.read(cx);
    let arrangement = project.layout().read(cx).arrangement();
    let beside = |view: &View| {
        let place = arrangement.place(*view);
        matches!(place, Some(DockPlacement::Left | DockPlacement::Right))
    };
    let searching = tools.read(cx).search_panel(cx).is_some();
    let search = Item {
        id: "search.files",
        icon: IconName::Search,
        hint: shortcuts.hint(t("common.views.search"), "search.files"),
        selected: searching,
        attention: false,
    };
    let tools = tools.clone();
    let search = search.draw(
        move |window, cx| match searching {
            true => tools.update(cx, |tools, cx| tools.hide_search(window, cx)),
            false => run("search.files", window, cx),
        },
        cx,
    );
    let mut views: Vec<_> = VIEWS
        .into_iter()
        .map(|view| view_item(view, project, &shortcuts, cx))
        .collect();
    views.insert(1, search);
    let moved = MOVABLE.into_iter().filter(beside);
    v_flex()
        .id("barre-activite")
        .flex_none()
        .w(frame.activity)
        .h_full()
        .py(SPACE_SM)
        .gap(SPACE_XS)
        .items_center()
        .bg(color(roles(cx).bar))
        .border_r_1()
        .border_color(cx.theme().border)
        .children(views)
        .child(
            div()
                .my(SPACE_XS)
                .w(px(26.))
                .h(px(1.))
                .flex_none()
                .bg(cx.theme().border),
        )
        .child(view_item(View::Claude, project, &shortcuts, cx))
        .children(moved.map(|view| view_item(view, project, &shortcuts, cx)))
        .child(div().flex_1())
        .child(command_item(
            "app.home",
            IconName::House,
            "native.frame.home",
            &shortcuts,
            cx,
        ))
        .child(command_item(
            "app.help",
            IconName::CircleQuestionMark,
            "native.frame.help",
            &shortcuts,
            cx,
        ))
}
