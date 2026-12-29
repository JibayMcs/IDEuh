//! Accueil : ouvrir un dossier, et les projets récents avec leur poids sur le disque, triés par
//! date ou par poids, chacun avec son nettoyage.

mod chart;
mod cleanup;

use gpui::{
    AnyElement, AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement,
    Render, StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::notification::Notification;
use gpui_component::skeleton::Skeleton;
use gpui_component::spinner::Spinner;
use gpui_component::{ActiveTheme, Disableable, Selectable, Sizable, WindowExt, h_flex, v_flex};
use ideuh_core::disk::human;

use super::commands::OpenFolder;
use super::i18n::{t, t_with};
use super::icons::IconName;
use crate::app::{AppState, Home, HomeEvent, RecentProject, Sort};

pub struct HomeView {
    state: Entity<AppState>,
    home: Entity<Home>,
    _subscriptions: [Subscription; 2],
}

impl HomeView {
    pub fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let core = state.read(cx).core().clone();
        let home = cx.new(|_| Home::new(core));
        let subscriptions = [
            cx.observe(&home, |_, _, cx| cx.notify()),
            cx.subscribe_in(&home, window, |_, home, event: &HomeEvent, window, cx| {
                let note = match event {
                    HomeEvent::Planned(plan) => {
                        cleanup::confirm(home.clone(), plan.clone(), window, cx);
                        return;
                    }
                    HomeEvent::NothingToClean(name) => {
                        Notification::info(t_with("native.cleanup.nothing", &[("name", name)]))
                    }
                    HomeEvent::Cleaned { name, freed, kept } if kept.is_empty() => {
                        Notification::success(t_with(
                            "native.cleanup.done",
                            &[("name", name), ("size", &human(*freed))],
                        ))
                    }
                    HomeEvent::Cleaned { name, freed, kept } => Notification::warning(t_with(
                        "native.cleanup.partial",
                        &[
                            ("name", name),
                            ("size", &human(*freed)),
                            ("kept", &kept.join("\n")),
                        ],
                    )),
                    HomeEvent::Failed(message) => Notification::error(message.clone()),
                };
                window.push_notification(note, cx);
            }),
        ];
        Self {
            state,
            home,
            _subscriptions: subscriptions,
        }
    }

    /// L'accueil s'affiche, ou les onglets ont changé pendant qu'il l'était.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.home.update(cx, |home, cx| home.reload(false, cx));
    }

    fn toolbar(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let home = self.home.read(cx);
        let sort = |id: &'static str, key: &str, icon: IconName, by: Sort| {
            let entity = self.home.clone();
            Button::new(id)
                .ghost()
                .small()
                .icon(icon)
                .label(t(key))
                .selected(home.sort() == by)
                .on_click(move |_, _, cx| entity.update(cx, |home, cx| home.set_sort(by, cx)))
        };
        let refresh = self.home.clone();
        h_flex()
            .justify_between()
            .gap_3()
            .child(
                Button::new("ouvrir-dossier")
                    .primary()
                    .icon(IconName::FolderOpen)
                    .label(t("native.home.open_folder"))
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenFolder), cx)),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(sort(
                        "tri-date",
                        "native.home.sort_date",
                        IconName::Clock,
                        Sort::Date,
                    ))
                    .child(sort(
                        "tri-poids",
                        "native.home.sort_weight",
                        IconName::HardDrive,
                        Sort::Weight,
                    ))
                    .child(
                        Button::new("mesurer")
                            .ghost()
                            .small()
                            .icon(IconName::RefreshCw)
                            .tooltip(t("native.home.refresh"))
                            .disabled(home.measuring())
                            .on_click(move |_, _, cx| {
                                refresh.update(cx, |home, cx| home.reload(true, cx));
                            }),
                    ),
            )
    }

    fn card(
        &self,
        index: usize,
        project: &RecentProject,
        largest: u64,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let busy = self.home.read(cx).is_busy(&project.root);
        let report = project.report.as_deref();
        let recoverable = report.map_or(0, |r| r.recoverable_bytes);
        let open = {
            let (state, root) = (self.state.clone(), project.root.clone());
            move |_: &_, _: &mut Window, cx: &mut gpui::App| {
                let root = root.clone().into();
                state.update(cx, |state, cx| state.open_folder(root, cx));
            }
        };
        let cleaning = {
            let (home, root) = (self.home.clone(), project.root.clone());
            move |_: &_, _: &mut Window, cx: &mut gpui::App| {
                let root = root.clone();
                home.update(cx, |home, cx| home.plan_cleanup(root, cx));
            }
        };
        let clean_label = if recoverable > 0 {
            t_with("native.home.clean_size", &[("size", &human(recoverable))])
        } else {
            t("native.home.clean")
        };
        let weight = match report {
            Some(report) => div().child(human(report.total)).into_any_element(),
            None => div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(t("native.home.measuring"))
                .into_any_element(),
        };
        v_flex()
            .id(("projet", index))
            .gap_2()
            .p_3()
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius)
            .child(
                h_flex()
                    .justify_between()
                    .gap_3()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .items_start()
                            .child(
                                Button::new(("ouvrir", index))
                                    .link()
                                    .icon(IconName::Folder)
                                    .label(project.name.clone())
                                    .on_click(open),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .truncate()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(project.root.clone()),
                            ),
                    )
                    .children(project.computing.then(|| Spinner::new().small()))
                    .child(weight)
                    .child(
                        Button::new(("nettoyer", index))
                            .outline()
                            .small()
                            .icon(IconName::Trash)
                            .label(clean_label)
                            .loading(busy)
                            .disabled(busy || recoverable == 0)
                            .on_click(cleaning),
                    ),
            )
            .child(match report {
                Some(report) => chart::bar(report, largest, cx).into_any_element(),
                None => Skeleton::new()
                    .w_full()
                    .h(px(10.))
                    .rounded_full()
                    .into_any_element(),
            })
            .children(report.map(|report| chart::breakdown(report, cx)))
            .children(report.and_then(|r| r.warning.clone()).map(|warning| {
                div()
                    .text_xs()
                    .text_color(theme.warning)
                    .child(t_with("native.home.warning", &[("reason", &warning)]))
            }))
            .into_any_element()
    }
}

impl Render for HomeView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let projects = self.home.read(cx).projects();
        let largest = projects.iter().filter_map(|p| p.total()).max().unwrap_or(0);
        let projects: Vec<RecentProject> = projects.into_iter().cloned().collect();
        let cards: Vec<AnyElement> = projects
            .iter()
            .enumerate()
            .map(|(index, project)| self.card(index, project, largest, cx))
            .collect();
        let empty = cards.is_empty();
        div().id("accueil").size_full().overflow_y_scroll().child(
            v_flex()
                .w_full()
                .max_w(px(860.))
                .mx_auto()
                .p_6()
                .gap_4()
                .child(self.toolbar(cx))
                .child(
                    h_flex()
                        .justify_between()
                        .flex_wrap()
                        .gap_3()
                        .child(div().text_lg().child(t("native.home.recent")))
                        .child(chart::legend(cx)),
                )
                .children(empty.then(|| {
                    div()
                        .text_color(cx.theme().muted_foreground)
                        .child(t("native.home.no_recent"))
                }))
                .children(cards),
        )
    }
}
