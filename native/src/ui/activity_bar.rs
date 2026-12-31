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
use super::skills;
use super::style::{Frame, SPACE_SM, SPACE_XS};
use super::tasks::TasksView;
use super::workspace::{View, WorkspaceView};
use crate::theme::{color, roles};

const BUTTON: f32 = 38.;

/// Vues toujours proposées, dans l'ordre.
const VIEWS: [View; 5] = [
    View::Files,
    View::Search,
    View::Changes,
    View::History,
    View::Tasks,
];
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
                        .debug_selector(move || format!("activite-active-{}", self.id))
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
fn view_item(
    view: View,
    entity: &Entity<WorkspaceView>,
    shortcuts: &Shortcuts,
    cx: &App,
) -> AnyElement {
    let project = entity.read(cx);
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
    let project = entity.clone();
    let click = move |window: &mut Window, cx: &mut App| match view {
        // Sa commande prend la sélection de l'éditeur : ici, la recherche revient telle quelle.
        View::Search => project.update(cx, |project, cx| project.toggle_search(window, cx)),
        _ => run(view.command(), window, cx),
    };
    item.draw(click, cx)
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

/// La page Skills, au centre : choisie quand elle est à l'écran.
fn skills_item(project: &Entity<WorkspaceView>, shortcuts: &Shortcuts, cx: &App) -> AnyElement {
    let center = project.read(cx).center().read(cx);
    let item = Item {
        id: "view.skills",
        icon: IconName::Sparkles,
        hint: shortcuts.hint(t("native.skills.title"), "view.skills"),
        selected: center.active_page() == Some(skills::KEY),
        attention: false,
    };
    item.draw(|window, cx| run("view.skills", window, cx), cx)
}

/// `project` : celui à l'écran.
pub fn activity_bar(
    project: &Entity<WorkspaceView>,
    frame: Frame,
    cx: &App,
) -> impl IntoElement + use<> {
    let shortcuts = Shortcuts::now(cx);
    let arrangement = project.read(cx).layout().read(cx).arrangement();
    let beside = |view: &View| {
        let place = arrangement.place(*view);
        matches!(place, Some(DockPlacement::Left | DockPlacement::Right))
    };
    let views = VIEWS.map(|view| view_item(view, project, &shortcuts, cx));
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
        .child(skills_item(project, &shortcuts, cx))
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
