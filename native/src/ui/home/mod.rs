//! Accueil : ouvrir un dossier, et les projets récents avec leur poids sur le disque, triés par
//! date ou par poids, chacun avec son nettoyage. Les colonnes d'un projet ont la même largeur sur
//! toutes les lignes : les barres se comparent quels que soient les chemins, les textes et le tri.

mod chart;
mod cleanup;
mod format;

use gpui::{
    AnyElement, AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Render, StatefulInteractiveElement, Styled, Subscription, Window, div, px, rems,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::notification::Notification;
use gpui_component::skeleton::Skeleton;
use gpui_component::spinner::Spinner;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Disableable, Sizable, WindowExt, h_flex, v_flex};
use ideuh_core::disk::human;

use super::commands::OpenFolder;
use super::i18n::{t, t_with};
use super::icons::IconName;
use crate::app::{AppState, Home, HomeEvent, RecentProject, Sort};

/// En deçà de cette largeur, en multiples de la taille du texte, la barre passe sous la ligne.
const WIDE_FROM: f32 = 62.;

fn sort_key(sort: Sort) -> &'static str {
    match sort {
        Sort::Date => "native.home.sort_date",
        Sort::Weight => "native.home.sort_weight",
    }
}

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

    /// Titre de la page et ouverture d'un dossier.
    fn heading(&self) -> impl IntoElement + use<> {
        h_flex()
            .justify_between()
            .flex_wrap()
            .gap_3()
            .child(
                div()
                    .text_2xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(t("native.home.recent")),
            )
            .child(
                Button::new("ouvrir-dossier")
                    .primary()
                    .icon(IconName::FolderOpen)
                    .label(t("native.home.open_folder"))
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenFolder), cx)),
            )
    }

    /// Poids de l'ensemble, tri et nouvelle mesure : rien ici ne supprime.
    fn toolbar(&self, projects: &[RecentProject], cx: &Context<Self>) -> impl IntoElement + use<> {
        let home = self.home.read(cx);
        let reports = projects.iter().filter_map(|p| p.report.as_deref());
        let (total, recoverable) = reports.fold((0, 0), |(total, recoverable), r| {
            (total + r.total, recoverable + r.recoverable_bytes)
        });
        let mut summary = t_with(
            "native.home.summary",
            &[
                ("count", &projects.len().to_string()),
                ("size", &human(total)),
            ],
        )
        .to_string();
        if recoverable > 0 {
            let size = human(recoverable);
            let part = t_with("native.home.summary_recoverable", &[("size", &size)]);
            summary = format!("{summary} · {part}");
        }
        let current = home.sort();
        let sorting = self.home.clone();
        let refresh = self.home.clone();
        h_flex()
            .justify_between()
            .flex_wrap()
            .gap_3()
            .child(
                div()
                    .text_color(cx.theme().muted_foreground)
                    .children((!projects.is_empty()).then_some(summary)),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("trier")
                            .outline()
                            .small()
                            .dropdown_caret(true)
                            .label(t(sort_key(current)))
                            .tooltip(t("native.home.sort"))
                            .dropdown_menu(move |menu, _, _| {
                                [Sort::Date, Sort::Weight]
                                    .into_iter()
                                    .fold(menu, |menu, by| {
                                        let home = sorting.clone();
                                        menu.item(
                                            PopupMenuItem::new(t(sort_key(by)))
                                                .checked(by == current)
                                                .on_click(move |_, _, cx| {
                                                    home.update(cx, |home, cx| {
                                                        home.set_sort(by, cx)
                                                    })
                                                }),
                                        )
                                    })
                            }),
                    )
                    .child(
                        Button::new("mesurer")
                            .outline()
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

    /// Nom, chemin raccourci (complet au survol) et dernier usage.
    fn identity(
        &self,
        index: usize,
        project: &RecentProject,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let open = {
            let (state, root) = (self.state.clone(), project.root.clone());
            move |_: &_, _: &mut Window, cx: &mut gpui::App| {
                let root = root.clone().into();
                state.update(cx, |state, cx| state.open_folder(root, cx));
            }
        };
        let root = project.root.clone();
        let last_used = project.report.as_deref().and_then(|r| r.last_used);
        v_flex()
            .min_w_0()
            .items_start()
            .child(
                Button::new(("ouvrir", index))
                    .link()
                    .max_w_full()
                    .icon(IconName::Folder)
                    .label(project.name.clone())
                    .tooltip(root.clone())
                    .on_click(open),
            )
            .child(
                div()
                    .id(("chemin", index))
                    .w_full()
                    .truncate()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(format::short_path(&root, format::home_dir().as_deref()))
                    .tooltip(move |window, cx| Tooltip::new(root.clone()).build(window, cx)),
            )
            .children(last_used.map(|at| {
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(format::ago(at, format::now()))
            }))
    }

    /// La barre à l'échelle commune, son détail et un éventuel échec de la mesure.
    fn measure(project: &RecentProject, largest: u64, cx: &Context<Self>) -> gpui::Div {
        let theme = cx.theme();
        let report = project.report.as_deref();
        v_flex()
            .min_w_0()
            .gap_1p5()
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
    }

    fn weight(project: &RecentProject, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        h_flex()
            .flex_none()
            .w(rems(8.))
            .justify_end()
            .gap_2()
            .children(project.computing.then(|| Spinner::new().small()))
            .child(match project.total() {
                Some(total) => div()
                    .font_family(theme.mono_font_family.clone())
                    .child(human(total)),
                None => div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t("native.home.measuring")),
            })
    }

    /// Le nettoyage, avec ce qu'il libérerait. Il montre son plan avant toute suppression.
    fn cleaning(
        &self,
        index: usize,
        project: &RecentProject,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let busy = self.home.read(cx).is_busy(&project.root);
        let report = project.report.as_deref();
        let recoverable = report.map_or(0, |r| r.recoverable_bytes);
        let label = if recoverable > 0 {
            t_with("native.home.clean_size", &[("size", &human(recoverable))])
        } else {
            t("native.home.clean")
        };
        let (home, root) = (self.home.clone(), project.root.clone());
        h_flex().flex_none().w(rems(13.)).justify_end().child(
            Button::new(("nettoyer", index))
                .outline()
                .small()
                .icon(IconName::Trash)
                .label(label)
                .loading(busy)
                .disabled(busy || recoverable == 0)
                .on_click(move |_, _, cx| {
                    let root = root.clone();
                    home.update(cx, |home, cx| home.plan_cleanup(root, cx));
                }),
        )
    }

    fn row(
        &self,
        index: usize,
        project: &RecentProject,
        largest: u64,
        wide: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let identity = self.identity(index, project, cx);
        let measure = Self::measure(project, largest, cx);
        let weight = Self::weight(project, cx);
        let cleaning = self.cleaning(index, project, cx);
        let row = div()
            .flex()
            .gap_3()
            .py_3()
            .border_b_1()
            .border_color(cx.theme().border);
        if wide {
            row.items_center()
                .child(div().flex_none().w(rems(17.)).child(identity))
                .child(measure.flex_1())
                .child(weight)
                .child(cleaning)
        } else {
            row.flex_col()
                .child(
                    h_flex()
                        .gap_3()
                        .child(div().flex_1().min_w_0().child(identity))
                        .child(weight)
                        .child(cleaning),
                )
                .child(measure.w_full())
        }
        .into_any_element()
    }
}

impl Render for HomeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let wide = window.viewport_size().width >= window.rem_size() * WIDE_FROM;
        let projects = self.home.read(cx).projects();
        let largest = projects.iter().filter_map(|p| p.total()).max().unwrap_or(0);
        let projects: Vec<RecentProject> = projects.into_iter().cloned().collect();
        let rows: Vec<AnyElement> = projects
            .iter()
            .enumerate()
            .map(|(index, project)| self.row(index, project, largest, wide, cx))
            .collect();
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let list = if rows.is_empty() {
            div()
                .text_color(muted)
                .child(t("native.home.no_recent"))
                .into_any_element()
        } else {
            v_flex()
                .child(v_flex().border_t_1().border_color(border).children(rows))
                .child(div().pt_3().child(chart::legend(cx)))
                .child(
                    div()
                        .pt_3()
                        .text_xs()
                        .text_color(muted)
                        .child(t("native.home.note")),
                )
                .into_any_element()
        };
        div().id("accueil").size_full().overflow_y_scroll().child(
            v_flex()
                .w_full()
                .max_w(px(1200.))
                .mx_auto()
                .p_6()
                .gap_4()
                .child(self.heading())
                .child(self.toolbar(&projects, cx))
                .child(list),
        )
    }
}
