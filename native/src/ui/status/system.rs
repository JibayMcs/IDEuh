//! Ressources de la machine : processeur, mémoire
//! et disque du projet dans la barre d'état ; un clic ouvre le détail (cœurs, swap, disques, nœuds des
//! graphes en cours, processus les plus gourmands). Relevées toutes les deux secondes, hors du fil
//! principal, tant que la vue existe (réglage `appearance.showSystem`).

use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    Anchor, App, Context, Entity, EventEmitter, Hsla, InteractiveElement, IntoElement,
    ParentElement, Pixels, Render, SharedString, StatefulInteractiveElement, Styled, Task, Window,
    div, px, relative,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::popover::Popover;
use gpui_component::progress::Progress;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Icon, Sizable, h_flex, v_flex};
use ideuh_core::core::executor;
use ideuh_core::i18n::Lang;
use ideuh_core::quota::Level;
use ideuh_core::sysmon::{self, Disk, NodeUsage, SystemStats};

use crate::app::{AppState, Status};
use crate::ui::i18n::{lang, t, t_count, t_with};
use crate::ui::icons::IconName;
use crate::ui::main_window::project_name;

const PERIOD: Duration = Duration::from_secs(2);

/// Un nœud a été choisi dans le détail : la fenêtre le montre.
pub struct ShowNode(pub NodeUsage);

pub struct SystemView {
    state: Entity<AppState>,
    stats: Option<SystemStats>,
    open: bool,
    /// S'arrête avec la vue.
    _polling: Task<()>,
}

impl EventEmitter<ShowNode> for SystemView {}

/// Niveau d'une charge en pourcentage.
fn load_level(percent: f32) -> Level {
    match percent {
        p if p >= 85. => Level::High,
        p if p >= 60. => Level::Mid,
        _ => Level::Low,
    }
}

/// Niveau d'occupation d'un disque : avertissement au-delà de 85 %, critique au-delà de 95 %.
fn disk_level(percent: f32) -> Level {
    match percent {
        p if p > 95. => Level::High,
        p if p > 85. => Level::Mid,
        _ => Level::Low,
    }
}

fn color(level: Level, cx: &App) -> Hsla {
    let theme = cx.theme();
    match level {
        Level::Low => theme.success,
        Level::Mid => theme.warning,
        Level::High => theme.danger,
    }
}

fn ratio(used: u64, total: u64) -> f32 {
    match total {
        0 => 0.,
        total => (used as f64 * 100. / total as f64) as f32,
    }
}

fn percent(value: f32) -> SharedString {
    format!("{} %", value.round()).into()
}

/// Taille comme dans la version Tauri : une décimale à partir du Go, dans la forme de la langue.
pub(crate) fn size(bytes: u64, lang: Lang) -> String {
    const UNITS: [&str; 4] = ["o", "Ko", "Mo", "Go"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024. && unit < UNITS.len() - 1 {
        value /= 1024.;
        unit += 1;
    }
    let decimals = usize::from(unit > 1);
    let mut number = format!("{value:.decimals$}");
    if let Some(whole) = number.strip_suffix(".0") {
        number = whole.to_string();
    }
    if lang == Lang::Fr {
        number = number.replace('.', ",");
    }
    format!("{number} {}", UNITS[unit])
}

fn bytes(value: u64) -> String {
    size(value, lang())
}

fn bar(id: impl Into<SharedString>, value: f32, level: Level, cx: &App) -> Progress {
    Progress::new(id.into())
        .xsmall()
        .color(color(level, cx))
        .value(value.clamp(0., 100.))
}

/// Titre à gauche, valeur à droite.
fn line(left: impl IntoElement, right: impl IntoElement) -> gpui::Div {
    h_flex()
        .justify_between()
        .gap_3()
        .child(div().min_w_0().truncate().child(left))
        .child(div().flex_none().child(right))
}

/// Nom, processeur, mémoire.
fn process(name: SharedString, cpu: SharedString, mem: SharedString) -> gpui::Div {
    let number = |text| div().w(px(64.)).flex_none().text_right().child(text);
    h_flex()
        .gap_2()
        .child(div().flex_1().min_w_0().truncate().child(name))
        .child(number(cpu))
        .child(number(mem))
}

impl SystemView {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        let polling = cx.spawn(async move |this, cx| {
            // Un test ne dépend pas de la machine.
            while !cfg!(test) {
                let Ok((core, root)) = this.update(cx, |this, cx| {
                    let state = this.state.read(cx);
                    let root = state
                        .active()
                        .map(|workspace| workspace.read(cx))
                        .filter(|workspace| *workspace.status() == Status::Ready)
                        .and_then(|workspace| workspace.root())
                        .map(|root| root.to_string_lossy().into_owned());
                    (state.core().clone(), root)
                }) else {
                    break;
                };
                let reading =
                    executor::spawn(async move { sysmon::system_stats(&core, root).await });
                // Lecture manquée : la suivante rattrapera.
                if let Ok(Ok(stats)) = reading.await
                    && this
                        .update(cx, |this, cx| {
                            this.stats = Some(stats);
                            cx.notify();
                        })
                        .is_err()
                {
                    break;
                }
                cx.background_executor().timer(PERIOD).await;
            }
        });
        Self {
            state,
            stats: None,
            open: false,
            _polling: polling,
        }
    }

    /// Le détail est affiché.
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn open(&mut self, cx: &mut Context<Self>) {
        self.open = true;
        cx.notify();
    }

    /// Processeur, mémoire et disque du projet, dans la barre.
    fn summary(&self, cx: &App) -> gpui::Div {
        let Some(stats) = &self.stats else {
            return div().child("…");
        };
        let gauge = |id: &'static str, icon: IconName, value: f32, level: Level| {
            h_flex()
                .gap_1()
                .child(Icon::new(icon).xsmall())
                .child(div().w(px(28.)).child(bar(id, value, level, cx)))
                .child(div().text_color(color(level, cx)).child(percent(value)))
        };
        let memory = ratio(stats.mem_used, stats.mem_total);
        let disk = stats.disks.iter().find(|disk| disk.project).map(|disk| {
            let used = ratio(disk.used, disk.total);
            gauge("jauge-disque", IconName::HardDrive, used, disk_level(used))
        });
        h_flex()
            .gap_2()
            .text_sm()
            .child(gauge(
                "jauge-processeur",
                IconName::Cpu,
                stats.cpu,
                load_level(stats.cpu),
            ))
            .child(gauge(
                "jauge-memoire",
                IconName::MemoryStick,
                memory,
                load_level(memory),
            ))
            .children(disk)
    }

    fn processor(&self, stats: &SystemStats, cx: &App) -> gpui::Div {
        let cores = stats.cores.iter().enumerate().map(|(index, &load)| {
            let core = t_with("system.core", &[("n", &(index + 1).to_string())]);
            let hint = SharedString::from(format!("{core} : {}", percent(load)));
            div()
                .id(("coeur", index))
                // Toute la largeur, comme les autres barres ; à la ligne au-delà d'environ 75 cœurs.
                .flex_1()
                .min_w(px(3.))
                .h(px(24.))
                .flex()
                .flex_col()
                .justify_end()
                .bg(cx.theme().muted)
                .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
                .child(
                    div()
                        .w_full()
                        .h(relative(load.clamp(0., 100.) / 100.))
                        .bg(color(load_level(load), cx)),
                )
        });
        v_flex()
            .gap_1()
            .child(line(
                t_count("system.cpu", stats.cores.len() as i64, &[]),
                percent(stats.cpu),
            ))
            .child(bar(
                "detail-processeur",
                stats.cpu,
                load_level(stats.cpu),
                cx,
            ))
            .child(h_flex().flex_wrap().gap_0p5().children(cores))
    }

    fn memory(&self, stats: &SystemStats, cx: &App) -> gpui::Div {
        let used = ratio(stats.mem_used, stats.mem_total);
        let of = |used, total| format!("{} / {}", bytes(used), bytes(total));
        let swap = (stats.swap_total > 0).then(|| {
            line(t("system.swap"), of(stats.swap_used, stats.swap_total))
                .text_color(cx.theme().muted_foreground)
        });
        v_flex()
            .gap_1()
            .child(line(
                t("system.memory"),
                of(stats.mem_used, stats.mem_total),
            ))
            .child(bar("detail-memoire", used, load_level(used), cx))
            .children(swap)
    }

    fn disk(&self, index: usize, disk: &Disk, cx: &App) -> gpui::Div {
        let used = ratio(disk.used, disk.total);
        let free = t_with("system.diskFree", &[("free", &bytes(disk.free))]);
        v_flex()
            .gap_1()
            .child(line(
                SharedString::from(disk.mount.clone()),
                format!("{} / {}", bytes(disk.used), bytes(disk.total)),
            ))
            .child(bar(format!("disque-{index}"), used, disk_level(used), cx))
            .child(line(free, percent(used)).text_color(cx.theme().muted_foreground))
    }

    /// Nœuds en cours par projet : celui de l'onglet d'abord, puis les autres projets ouverts.
    fn nodes(&self, stats: &SystemStats, cx: &mut Context<Self>) -> Option<gpui::Div> {
        if stats.nodes.is_empty() {
            return None;
        }
        let here = self
            .state
            .read(cx)
            .active()
            .and_then(|workspace| workspace.read(cx).root())
            .map(|root| root.to_path_buf());
        let is_here = |root: &str| here.as_deref() == Some(std::path::Path::new(root));
        let mut nodes: Vec<&NodeUsage> = stats.nodes.iter().collect();
        nodes.sort_by(|a, b| {
            is_here(&b.root)
                .cmp(&is_here(&a.root))
                .then_with(|| a.root.cmp(&b.root))
                .then_with(|| b.cpu.total_cmp(&a.cpu))
        });
        let mut list = v_flex().gap_0p5().child(t("system.nodes"));
        let mut project = None;
        for (index, node) in nodes.into_iter().enumerate() {
            if project != Some(node.root.as_str()) {
                project = Some(node.root.as_str());
                let name = project_name(std::path::Path::new(&node.root));
                list = list.child(div().text_color(cx.theme().muted_foreground).child(name));
            }
            let title = match node.node_title.as_str() {
                "" => node.node_id.as_str(),
                title => title,
            };
            let processes = t_count(
                "system.nodeHint",
                node.procs as i64,
                &[("main", &node.main)],
            );
            let hint = SharedString::from(format!("{}\n{processes}", node.graph_title));
            let hover = cx.theme().list_hover;
            let chosen = node.clone();
            list = list.child(
                process(
                    format!("{} · {title}", node.node_id).into(),
                    percent(node.cpu),
                    bytes(node.mem).into(),
                )
                .id(("noeud", index))
                .cursor_pointer()
                .hover(move |row| row.bg(hover))
                .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open = false;
                    cx.emit(ShowNode(chosen.clone()));
                    cx.notify();
                })),
            );
        }
        Some(list)
    }

    fn menu(&self, room: Pixels, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let stats = self.stats.as_ref()?;
        let muted = cx.theme().muted_foreground;
        let load = |index: usize| format!("{:.2}", stats.load[index]);
        let load = t_with(
            "system.load",
            &[("a", &load(0)), ("b", &load(1)), ("c", &load(2))],
        );
        let disks: Vec<_> = stats
            .disks
            .iter()
            .enumerate()
            .map(|(index, disk)| self.disk(index, disk, cx))
            .collect();
        let space = stats.ideuh.map(|space| {
            let sizes = t_with(
                "system.ideuhSizes",
                &[
                    ("worktrees", &bytes(space.worktrees)),
                    ("state", &bytes(space.state)),
                ],
            );
            let hint = t("system.ideuhHint");
            line(t("system.ideuh"), sizes)
                .text_color(muted)
                .id("place-ideuh")
                .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
        });
        let top = stats.top.iter().enumerate().map(|(index, used)| {
            let hint = SharedString::from(format!("PID {}", used.pid));
            process(
                used.name.clone().into(),
                percent(used.cpu),
                bytes(used.mem).into(),
            )
            .id(("processus", index))
            .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
        });
        let nodes = self.nodes(stats, cx);
        Some(
            v_flex()
                .id("ressources")
                .w(px(380.))
                .max_h(room.min(px(560.)))
                .overflow_y_scroll()
                .gap_3()
                .text_xs()
                .child(line(t("system.title"), div().text_color(muted).child(load)))
                .child(self.processor(stats, cx))
                .child(self.memory(stats, cx))
                .when(!disks.is_empty(), |menu| {
                    menu.child(
                        v_flex()
                            .gap_2()
                            .child(t("system.disks"))
                            .children(disks)
                            .children(space),
                    )
                })
                .children(nodes)
                .child(
                    v_flex()
                        .gap_0p5()
                        .child(
                            process(
                                t("system.processes"),
                                t("system.cpuShort"),
                                t("system.memShort"),
                            )
                            .text_color(muted),
                        )
                        .children(top),
                ),
        )
    }
}

impl Render for SystemView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let summary = self.summary(cx);
        // Au-dessus de la barre d'état, sans dépasser la fenêtre.
        let room = window.viewport_size().height - px(90.);
        let view = cx.weak_entity();
        let menu = self.open.then(|| self.menu(room, cx)).flatten();
        Popover::new("ressources-machine")
            .anchor(Anchor::BottomRight)
            .open(self.open)
            .on_open_change(move |open, _, cx| {
                let _ = view.update(cx, |this, cx| {
                    this.open = *open;
                    cx.notify();
                });
            })
            .trigger(
                Button::new("badge-systeme")
                    .debug_selector(|| "badge-systeme".into())
                    .ghost()
                    .small()
                    .tooltip(t("system.title"))
                    .child(summary),
            )
            .when_some(menu, |popover, menu| popover.child(menu))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_levels() {
        assert_eq!(size(512, Lang::En), "512 o");
        assert_eq!(size(1536, Lang::En), "2 Ko");
        assert_eq!(size(3 << 29, Lang::Fr), "1,5 Go");
        assert_eq!(size(2 << 30, Lang::Fr), "2 Go");
        assert_eq!(ratio(1, 0), 0.);
        assert_eq!(load_level(85.), Level::High);
        assert_eq!(load_level(60.), Level::Mid);
        assert_eq!(disk_level(85.), Level::Low);
        assert_eq!(disk_level(96.), Level::High);
    }
}
