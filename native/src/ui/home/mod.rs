//! Accueil : ouvrir un dossier, et les projets récents avec leur poids sur le disque, triés par
//! date ou par poids, chacun avec son nettoyage. Les colonnes d'un projet ont la même largeur sur
//! toutes les lignes : les barres se comparent quels que soient les chemins, les textes et le tri.

mod chart;
mod cleanup;
mod format;

use gpui::{
    AnyElement, AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Subscription, Window,
    div, px, rems,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::kbd::Kbd;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::notification::Notification;
use gpui_component::skeleton::Skeleton;
use gpui_component::spinner::Spinner;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Disableable, Icon, Sizable, WindowExt, h_flex, v_flex};

use super::commands::{OpenFolder, Shortcuts};
use super::i18n::{byte_size, t, t_count, t_with};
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

/// Ligne de synthèse, d'après le poids et le récupérable de chaque projet (`None` : pas encore
/// mesuré). Un total partiel passerait pour le vrai : il n'est donné qu'une fois tout mesuré.
fn summary(measures: &[Option<(u64, u64)>]) -> SharedString {
    let measured: Option<Vec<(u64, u64)>> = measures.iter().copied().collect();
    let size: SharedString = match &measured {
        Some(all) => byte_size(all.iter().map(|m| m.0).sum()).into(),
        None => t("native.home.measuring"),
    };
    let summary = t_count(
        "native.home.summary",
        measures.len() as i64,
        &[("size", &size)],
    );
    let recoverable: u64 = measured.iter().flatten().map(|m| m.1).sum();
    if recoverable == 0 {
        return summary;
    }
    let size = byte_size(recoverable);
    let part = t_with("native.home.summary_recoverable", &[("size", &size)]);
    format!("{summary} · {part}").into()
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
                            &[("name", name), ("size", &byte_size(*freed))],
                        ))
                    }
                    HomeEvent::Cleaned { name, freed, kept } => Notification::warning(t_with(
                        "native.cleanup.partial",
                        &[
                            ("name", name),
                            ("size", &byte_size(*freed)),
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
    fn heading(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let keys = Shortcuts::now(cx).keys("project.open");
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
                    .children(keys.map(|keys| Kbd::label(keys).outline()))
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenFolder), cx)),
            )
    }

    /// Poids de l'ensemble, tri et nouvelle mesure : rien ici ne supprime.
    fn toolbar(&self, projects: &[RecentProject], cx: &Context<Self>) -> impl IntoElement + use<> {
        let home = self.home.read(cx);
        let measures: Vec<Option<(u64, u64)>> = projects
            .iter()
            .map(|p| p.report.as_ref().map(|r| (r.total, r.recoverable_bytes)))
            .collect();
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
                    .children((!projects.is_empty()).then(|| summary(&measures))),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("trier")
                            .outline()
                            .small()
                            .dropdown_caret(true)
                            .icon(IconName::ArrowDownWideNarrow)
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
                    .child(format::last_activity(at))
            }))
    }

    /// La barre à l'échelle commune et un éventuel échec de la mesure. Le détail chiffré est dans
    /// l'infobulle de la barre ; au clavier, il s'écrit sous elle quand elle a le focus.
    fn measure(
        index: usize,
        project: &RecentProject,
        largest: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let id = SharedString::from(format!("detail-{}", project.root));
        let focus = window.use_keyed_state(id, cx, |_, cx| cx.focus_handle().tab_stop(true));
        let focus = focus.read(cx).clone();
        let focused = focus.is_focused(window);
        let theme = cx.theme();
        let report = project.report.as_deref();
        let bar = match &project.report {
            Some(shared) => {
                let detail = shared.clone();
                div()
                    .id(("barre", index))
                    .track_focus(&focus)
                    .py_1()
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .rounded_md()
                    .focus(|bar| bar.border_color(theme.ring))
                    .child(chart::bar(shared, largest, cx))
                    .tooltip(move |window, cx| {
                        let detail = detail.clone();
                        Tooltip::element(move |_, cx| chart::breakdown(&detail, cx))
                            .build(window, cx)
                    })
                    .into_any_element()
            }
            None => Skeleton::new()
                .w_full()
                .h(px(10.))
                .rounded_full()
                .into_any_element(),
        };
        v_flex()
            .min_w_0()
            .gap_1p5()
            .child(bar)
            .children(
                report
                    .filter(|_| focused)
                    .map(|report| chart::breakdown(report, cx)),
            )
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
                    .child(byte_size(total)),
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
            t_with(
                "native.home.clean_size",
                &[("size", &byte_size(recoverable))],
            )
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let measure = Self::measure(index, project, largest, window, cx);
        let identity = self.identity(index, project, cx);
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
            .map(|(index, project)| self.row(index, project, largest, wide, window, cx))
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
                    h_flex()
                        .pt_3()
                        .gap_2()
                        .text_xs()
                        .text_color(muted)
                        .child(Icon::new(IconName::Info).small())
                        .child(div().flex_1().min_w_0().child(t("native.home.note"))),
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
                .child(self.heading(cx))
                .child(self.toolbar(&projects, cx))
                .child(list),
        )
    }
}

#[cfg(test)]
mod tests {
    use ideuh_core::settings::Language;

    use super::*;
    use crate::ui::i18n::set_language;

    #[test]
    fn the_total_waits_for_every_measure() {
        set_language(Language::Fr);
        let size = byte_size(3_000);
        assert_eq!(
            summary(&[Some((1_000, 0)), None]),
            "2 projets · Mesure en cours"
        );
        // Le récupérable d'un seul projet serait partiel lui aussi.
        assert_eq!(
            summary(&[None, Some((1_000, 500))]),
            "2 projets · Mesure en cours"
        );
        assert_eq!(
            summary(&[Some((1_000, 0)), Some((2_000, 0))]),
            format!("2 projets · {size}")
        );
        assert_eq!(
            summary(&[Some((3_000, 500))]),
            format!("1 projet · {size} · {} récupérables", byte_size(500))
        );
        set_language(Language::En);
        assert_eq!(summary(&[None]), "1 project · Measuring");
    }
}
