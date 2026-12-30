//! Barre d'état, en bas de la fenêtre : à gauche le projet à l'écran (branche, problèmes, serveur
//! de langage), à droite les quotas, le coût, les serveurs MCP et la machine. Chaque élément ouvre
//! son détail. Elle ne mesure rien : elle montre ce que les autres vues savent déjà, et se redessine
//! quand elles changent.

mod fit;
mod quotas;
#[cfg(test)]
mod tests;
mod update;
#[cfg(test)]
mod update_tests;

use gpui::prelude::FluentBuilder;
use gpui::{
    Anchor, AnyElement, App, AppContext, Context, Entity, EntityId, EventEmitter,
    InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::popover::Popover;
use gpui_component::{ActiveTheme, Icon, Sizable, h_flex};
use ideuh_core::core::CoreEvent;

use self::fit::{Part, Widths, given_up};
use self::update::UpdateBadge;
use super::commands::{Shortcuts, run};
use super::conversations::usage::Meters;
use super::i18n::{lang, t, t_with};
use super::icons::IconName;
use super::lsp::{self, Health};
use super::status::system::{ShowNode, SystemView};
use super::style::Frame;
use super::tasks::state::cost;
use super::workspace::{View, WorkspaceView};
use crate::app::AppState;
use crate::theme::{color, roles};

/// Le projet suivi, et ce qui redessine la barre pour lui.
struct Followed {
    project: Entity<WorkspaceView>,
    _changes: [Subscription; 5],
}

pub struct StatusBar {
    state: Entity<AppState>,
    /// `None` : accueil ou réglages à l'écran.
    followed: Option<Followed>,
    meters: Entity<Meters>,
    quotas_open: bool,
    /// Ressources de la machine, tant que le réglage le demande ; retirées, elles ne sont plus
    /// mesurées.
    system: Option<(Entity<SystemView>, [Subscription; 2])>,
    /// Version et mises à jour, toujours au bout de la barre.
    update: Entity<UpdateBadge>,
    _subscriptions: [Subscription; 3],
}

/// Un nœud choisi dans les ressources de la machine.
impl EventEmitter<ShowNode> for StatusBar {}

fn button(id: &'static str) -> Button {
    Button::new(id)
        .debug_selector(move || id.into())
        .ghost()
        .small()
}

/// Filet entre deux éléments.
fn rule(cx: &App) -> impl IntoElement + use<> {
    let border = cx.theme().border;
    div().flex_none().w(px(1.)).h(px(12.)).bg(border)
}

/// Branche du dépôt affiché ; absente sans dépôt.
fn branch(project: &WorkspaceView, cx: &App) -> Option<(SharedString, Button)> {
    let git = project.changes().read(cx).git().read(cx);
    git.dir()?;
    let status = git.status();
    let name = status.branch.clone()?;
    let key = match status.detached {
        true => "native.status.detached",
        false => "native.status.branch",
    };
    let hint = Shortcuts::now(cx).hint(t_with(key, &[("name", &name)]), "git.branches");
    let name = SharedString::from(name);
    let content = h_flex()
        .gap_1p5()
        .text_sm()
        .child(Icon::new(IconName::GitBranch).xsmall())
        .child(div().max_w(gpui::rems(16.)).truncate().child(name.clone()));
    let button = button("etat-branche")
        .tooltip(hint)
        .child(content)
        .on_click(|_, window, cx| run("git.branches", window, cx));
    Some((name, button))
}

/// Erreurs et avertissements. Sans serveur prêt, un tiret à la place de zéro : rien n'a été vérifié.
fn problems(project: &WorkspaceView, cx: &App) -> impl IntoElement + use<> {
    let editor = project.editor();
    let lsp = editor.read(cx).lsp();
    let counts = lsp.read(cx).counts();
    let ready = matches!(lsp::project_health(lsp, editor, cx), Health::Ready(_));
    let theme = roles(cx);
    let count = |icon: IconName, tone: &'static str, count: usize| {
        let tone = match count {
            0 => theme.text_dim,
            _ => tone,
        };
        let text = match count {
            0 if !ready => "-".to_string(),
            count => count.to_string(),
        };
        h_flex()
            .gap_1()
            .child(Icon::new(icon).xsmall().text_color(color(tone)))
            .child(text)
    };
    let hint = match counts.errors + counts.warnings {
        0 if !ready => {
            let health = lsp::project_health(lsp, editor, cx);
            super::problems::describe(&health, cx).2
        }
        _ => t_with(
            "native.status.problems",
            &[
                ("errors", &counts.errors.to_string()),
                ("warnings", &counts.warnings.to_string()),
            ],
        ),
    };
    let command = View::Problems.command();
    let content = h_flex()
        .gap_2()
        .text_sm()
        .child(count(IconName::CircleX, theme.failure, counts.errors))
        .child(count(
            IconName::TriangleAlert,
            theme.attention,
            counts.warnings,
        ));
    button("etat-problemes")
        .tooltip(Shortcuts::now(cx).hint(hint, command))
        .child(content)
        .on_click(move |_, window, cx| run(command, window, cx))
}

impl StatusBar {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        let meters = Meters::shared(cx);
        let update = cx.new(|cx| UpdateBadge::new(state.clone(), cx));
        let subscriptions = [
            // Son texte change la place qui reste aux autres.
            cx.observe(&update, |_, _, cx| cx.notify()),
            cx.observe(&meters, |_, _, cx| cx.notify()),
            cx.subscribe(&state, |this, _, event: &CoreEvent, cx| {
                if let CoreEvent::SettingsChanged(_) = event {
                    this.sync_system(cx);
                    cx.notify();
                }
            }),
        ];
        let mut this = Self {
            state,
            followed: None,
            meters,
            quotas_open: false,
            system: None,
            update,
            _subscriptions: subscriptions,
        };
        this.sync_system(cx);
        this
    }

    /// Crée ou retire le badge système (`appearance.showSystem`).
    fn sync_system(&mut self, cx: &mut Context<Self>) {
        let settings = self.state.read(cx).core().settings.get();
        if !settings.appearance.show_system {
            self.system = None;
        } else if self.system.is_none() {
            let state = self.state.clone();
            let system = cx.new(|cx| SystemView::new(state, cx));
            let subscriptions = [
                cx.subscribe(&system, |_, _, node: &ShowNode, cx| {
                    cx.emit(ShowNode(node.0.clone()))
                }),
                cx.observe(&system, |_, _, cx| cx.notify()),
            ];
            self.system = Some((system, subscriptions));
        }
    }

    /// Suit le projet à l'écran. Sans effet tant que c'est le même.
    pub fn follow(&mut self, project: Option<&Entity<WorkspaceView>>, cx: &mut Context<Self>) {
        let id = |project: &Entity<WorkspaceView>| -> EntityId { project.entity_id() };
        if self.followed.as_ref().map(|f| id(&f.project)) == project.map(id) {
            return;
        }
        self.followed = project.map(|project| {
            let view = project.read(cx);
            let git = view.changes().read(cx).git().clone();
            let lsp = view.editor().read(cx).lsp().clone();
            let (editor, tasks) = (view.editor().clone(), view.tasks().clone());
            let mcp = view.mcp().clone();
            Followed {
                project: project.clone(),
                _changes: [
                    cx.observe(&git, |_, _, cx| cx.notify()),
                    cx.observe(&lsp, |_, _, cx| cx.notify()),
                    cx.observe(&editor, |_, _, cx| cx.notify()),
                    cx.observe(&tasks, |_, _, cx| cx.notify()),
                    cx.observe(&mcp, |_, _, cx| cx.notify()),
                ],
            }
        });
    }

    /// Ouvre le détail des mises à jour et en cherche une (commande de la palette).
    pub fn check_update(&mut self, cx: &mut Context<Self>) {
        self.update.update(cx, |update, cx| update.open(cx));
    }

    fn open_quotas(&mut self, open: bool, cx: &mut Context<Self>) {
        self.quotas_open = open;
        if open {
            self.meters.update(cx, |meters, cx| meters.refresh(cx));
        }
        cx.notify();
    }

    fn quotas(&self, gauges: bool, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let room = window.viewport_size().height - px(90.);
        let meters = self.meters.read(cx);
        let (hint, summary) = (quotas::hint(meters), quotas::summary(meters, gauges, cx));
        let details = self
            .quotas_open
            .then(|| quotas::details(&self.meters, room, cx));
        let view = cx.weak_entity();
        Popover::new("quotas-des-assistants")
            .anchor(Anchor::BottomRight)
            .open(self.quotas_open)
            .on_open_change(move |open, _, cx| {
                let _ = view.update(cx, |this, cx| this.open_quotas(*open, cx));
            })
            .trigger(button("etat-quotas").tooltip(hint).child(summary))
            .when_some(details, |popover, details| popover.child(details))
            .into_any_element()
    }

    /// Coût des graphes du projet, s'il y en a un et que le réglage le montre.
    fn cost(&self, cx: &App) -> Option<SharedString> {
        let settings = self.state.read(cx).core().settings.get();
        let project = self.followed.as_ref()?.project.read(cx);
        let total = project.tasks().read(cx).lists().total_cost();
        (settings.appearance.show_costs && total > 0.).then(|| cost(total, lang()).into())
    }

    /// Ce que la barre cède, d'après la largeur de la fenêtre et la taille du texte. Un élément dont
    /// le détail est ouvert reste : c'est lui qui porte le détail.
    fn given_up(
        &self,
        branch: Option<&SharedString>,
        cost: Option<&SharedString>,
        window: &Window,
        cx: &App,
    ) -> Vec<Part> {
        let rem = window.rem_size().as_f32();
        // Largeur moyenne d'un caractère du texte de la barre, et marges d'un élément.
        let text = |chars: usize| chars as f32 * rem * 0.875 * 0.55;
        let edge = rem * 1.5;
        let meters = self.meters.read(cx).list();
        let quotas = meters.iter().map(|meter| {
            text(meter.name.chars().count() + quotas::value(meter).chars().count()) + rem * 1.5
        });
        let version = self.update.read(cx).label(cx).chars().count();
        let mut fixed = quotas.sum::<f32>() + edge + 24. + text(version) + edge;
        let mut parts = Vec::new();
        if let Some((system, _)) = &self.system
            && !system.read(cx).is_open()
        {
            parts.push((Part::System, rem * 21.));
        }
        if let Some(cost) = cost {
            parts.push((Part::Cost, text(cost.chars().count()) + rem + edge));
        }
        if let Some(followed) = &self.followed {
            let project = followed.project.read(cx);
            let branch = branch.map_or(0, |name| name.chars().count().min(32));
            // Branche, compteurs et serveur : ils se tronquent s'il le faut encore.
            fixed += text(branch) + rem * 7. + text(18) + 3. * edge;
            if !project.mcp().read(cx).is_open() {
                parts.push((Part::Mcp, rem * 6. + edge));
            }
        }
        parts.push((
            Part::Gauges,
            meters.len() as f32 * rem * (quotas::GAUGE + 0.5),
        ));
        let widths = Widths {
            room: window.viewport_size().width.as_f32(),
            fixed,
            menu: rem * 2.5,
        };
        given_up(&widths, &parts)
    }

    /// Menu de ce qui ne tient pas : chaque entrée ouvre le même détail que l'élément.
    fn overflow(&self, hidden: &[Part], cost: Option<SharedString>) -> Option<AnyElement> {
        let system = self.system.as_ref().map(|(system, _)| system.clone());
        let system = system.filter(|_| hidden.contains(&Part::System));
        let cost = cost.filter(|_| hidden.contains(&Part::Cost));
        let project = self.followed.as_ref().map(|f| f.project.clone());
        let project = project.filter(|_| hidden.contains(&Part::Mcp));
        if system.is_none() && cost.is_none() && project.is_none() {
            return None;
        }
        let menu = button("etat-autres")
            .icon(IconName::Ellipsis)
            .tooltip(t("native.status.more"))
            .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, _, cx| {
                let cost = cost.clone().map(|cost| {
                    let label = t_with("native.status.costShort", &[("cost", &cost)]);
                    PopupMenuItem::new(label)
                        .icon(IconName::CircleDollarSign)
                        .on_click(|_, window, cx| run(View::Tasks.command(), window, cx))
                });
                // Le menu se ferme d'abord : le détail s'ouvre ensuite, à la place de son élément.
                let mcp = project.as_ref().map(|project| {
                    let mcp = project.read(cx).mcp().clone();
                    PopupMenuItem::new(t("mcp.title"))
                        .icon(IconName::Network)
                        .on_click(move |_, window, cx| {
                            let mcp = mcp.clone();
                            window.defer(cx, move |_, cx| mcp.update(cx, |mcp, cx| mcp.open(cx)));
                        })
                });
                let system = system.clone().map(|system| {
                    PopupMenuItem::new(t("system.title"))
                        .icon(IconName::Cpu)
                        .on_click(move |_, window, cx| {
                            let system = system.clone();
                            window.defer(cx, move |_, cx| {
                                system.update(cx, |system, cx| system.open(cx))
                            });
                        })
                });
                let items = cost.into_iter().chain(mcp).chain(system);
                items.fold(menu, |menu, item| menu.item(item))
            });
        Some(menu.into_any_element())
    }
}

impl Render for StatusBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cost = self.cost(cx);
        let project = self.followed.as_ref().map(|f| f.project.read(cx));
        let (name, branch) = project.and_then(|project| branch(project, cx)).unzip();
        let hidden = self.given_up(name.as_ref(), cost.as_ref(), window, cx);
        let shown = |part: Part| !hidden.contains(&part);

        let mut left: Vec<AnyElement> = branch.into_iter().map(|b| b.into_any_element()).collect();
        let mut right = Vec::new();
        if let Some(project) = project {
            let editor = project.editor();
            left.push(problems(project, cx).into_any_element());
            left.push(lsp::badge(editor.read(cx).lsp(), editor, cx).into_any_element());
            if let Some(cost) = cost.clone().filter(|_| shown(Part::Cost)) {
                let hint = t_with("native.status.cost", &[("cost", &cost)]);
                let command = View::Tasks.command();
                let content = h_flex()
                    .gap_1()
                    .text_sm()
                    .child(Icon::new(IconName::CircleDollarSign).xsmall())
                    .child(cost);
                right.push(
                    button("etat-cout")
                        .tooltip(Shortcuts::now(cx).hint(hint, command))
                        .child(content)
                        .on_click(move |_, window, cx| run(command, window, cx))
                        .into_any_element(),
                );
            }
            if shown(Part::Mcp) {
                right.push(project.mcp().clone().into_any_element());
            }
        }
        if let Some((system, _)) = self.system.as_ref().filter(|_| shown(Part::System)) {
            right.push(system.clone().into_any_element());
        }
        right.extend(self.overflow(&hidden, cost));
        right.push(self.update.clone().into_any_element());
        // Aucun assistant du registre n'a de quota : rien à en dire.
        if !self.meters.read(cx).list().is_empty() {
            right.insert(0, self.quotas(shown(Part::Gauges), window, cx));
        }

        let ruled = |items: Vec<AnyElement>, cx: &App| {
            let mut out = Vec::new();
            for (index, item) in items.into_iter().enumerate() {
                if index > 0 {
                    out.push(rule(cx).into_any_element());
                }
                out.push(item);
            }
            out
        };
        let theme = roles(cx);
        // Un grand texte prend la hauteur qu'il lui faut.
        let height = Frame::of(window.viewport_size()).status;
        let height = height.max(window.rem_size() * 1.75);
        h_flex()
            .id("barre-etat")
            .debug_selector(|| "barre-etat".into())
            .aria_label(t("native.status.bar"))
            .flex_none()
            .w_full()
            .h(height)
            .px_2()
            .gap_2()
            .bg(color(theme.bar))
            .border_t_1()
            .border_color(cx.theme().border)
            .text_color(color(theme.text_soft))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .gap_1()
                    .children(ruled(left, cx)),
            )
            .child(h_flex().flex_none().gap_1().children(ruled(right, cx)))
    }
}
