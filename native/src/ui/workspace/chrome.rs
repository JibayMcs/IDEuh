//! Habillage du dock d'un projet, par-dessus celui de gpui-component : à gauche et à droite, le
//! titre de la vue active, ou des onglets quand quelques vues s'y partagent la place (au-delà, la
//! barre d'activité choisit la vue) ; en bas, des onglets qui restent quand la zone est repliée. Le centre garde l'habillage d'origine.
//!
//! Une vue se déplace en glissant son titre ou son onglet, même seule dans sa zone, ou par le clic
//! droit.

use std::cell::{Cell, OnceCell};
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, AnyView, App, AppContext, Axis, Context, Div, Empty, Entity, InteractiveElement,
    IntoElement, ParentElement, Pixels, Render, SharedString, Stateful, StatefulInteractiveElement,
    Styled, WeakEntity, Window, div, px,
};
use gpui_base::{Tab, Tabs};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::dock::{
    BasePanelView, DockArea, DockAreaRenderer, DockContext, DockPlacement, DockSkin, DragPanel,
    DropIndicator, NodeId, PanelHandle, PanelState, TabGroupContext, TabGroupRenderer,
};
use gpui_component::menu::ContextMenuExt;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, ElementExt, Icon, Sizable, StyledExt, h_flex};

use super::arrangement::View;
use super::layout::Layout;
use crate::theme::{color, roles};
use crate::ui::commands::{Shortcuts, run};
use crate::ui::i18n::t;
use crate::ui::icons::IconName;
use crate::ui::style::{COMFORTABLE, Frame, SPACE_SM, SPACE_XS};
use crate::ui::tabs::focus_ring;
use crate::ui::titlebar::view_menu;

/// Au-delà, le titre de la vue active n'aurait plus de place à côté des onglets.
const SIDE_TABS: usize = 4;

/// Disposition que suit le dock, connue une fois ses panneaux créés.
pub type Owner = Rc<OnceCell<WeakEntity<Layout>>>;

/// Le dock d'un projet, ainsi habillé.
pub fn dock_area(id: String, window: &mut Window, cx: &mut App) -> (Entity<DockArea>, Owner) {
    let mut skin = None;
    let owner = Owner::default();
    let area = cx.new(|cx| {
        let own = DockSkin::new(cx);
        skin = Some(own.clone());
        let chrome = Chrome {
            skin: own,
            area: cx.weak_entity(),
            owner: owner.clone(),
            size: Cell::new(COMFORTABLE),
        };
        DockArea::new(id, Some(1), window, cx).with_renderer(Rc::new(chrome))
    });
    // Les zones se replient par la barre de titre et par leur propre en-tête.
    if let Some(skin) = skin {
        skin.set_toggle_button_visible(false, cx);
    }
    (area, owner)
}

struct Chrome {
    skin: Rc<DockSkin>,
    area: WeakEntity<DockArea>,
    owner: Owner,
    /// Dimensions pour la fenêtre du dessin en cours : une zone repliée n'est pas mesurée avec elle.
    size: Cell<Frame>,
}

impl DockAreaRenderer for Chrome {
    fn frame(&self, window: &mut Window, cx: &mut App) -> Stateful<Div> {
        self.size.set(Frame::of(window.viewport_size()));
        self.skin.frame(window, cx)
    }

    fn split_frame(
        &self,
        node: NodeId,
        axis: Axis,
        window: &mut Window,
        cx: &mut App,
    ) -> Stateful<Div> {
        self.skin.split_frame(node, axis, window, cx)
    }

    fn center_frame(&self, window: &mut Window, cx: &mut App) -> Stateful<Div> {
        self.skin.center_frame(window, cx)
    }

    fn closed_dock_extent(&self, placement: DockPlacement) -> Pixels {
        match placement {
            DockPlacement::Bottom => self.size.get().bottom,
            other => self.skin.closed_dock_extent(other),
        }
    }

    fn render_dock(
        &self,
        dock: &DockContext,
        content: AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        self.skin.render_dock(dock, content, window, cx)
    }

    fn build_placeholder(
        &self,
        state: &PanelState,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Arc<dyn BasePanelView>> {
        self.skin.build_placeholder(state, window, cx)
    }

    fn tab_group_renderer(&self) -> Rc<dyn TabGroupRenderer> {
        Rc::new(Group {
            inner: self.skin.tab_group_renderer(),
            area: self.area.clone(),
            owner: self.owner.clone(),
        })
    }
}

struct Group {
    /// Habillage d'origine, pour le centre et tout ce qui n'est pas un en-tête.
    inner: Rc<dyn TabGroupRenderer>,
    area: WeakEntity<DockArea>,
    owner: Owner,
}

fn view_of(panel: &Arc<dyn BasePanelView>, cx: &App) -> Option<View> {
    View::from_panel(panel.panel_name(cx))
}

fn title_of(panel: &Arc<dyn BasePanelView>, window: &mut Window, cx: &mut App) -> AnyElement {
    match PanelHandle::of(panel) {
        Some(handle) => handle.title(window, cx),
        None => panel.panel_name(cx).into_any_element(),
    }
}

/// Aperçu qui suit la souris pendant qu'on déplace une vue.
struct Dragged {
    panel: Arc<dyn BasePanelView>,
    drag: DragPanel,
}

impl Render for Dragged {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let drag = self.drag.clone();
        let theme = cx.theme();
        let frame = div()
            .py_1()
            .px_3()
            // Hors de `Root`, qui donne sa police au reste de la fenêtre.
            .font_family(theme.font_family.clone())
            .text_sm()
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius)
            .bg(color(roles(cx).raised))
            .text_color(theme.foreground);
        div()
            .on_prepaint(move |bounds, _, _| drag.set_preview_size(bounds.size))
            .child(frame.child(title_of(&self.panel, window, cx)))
    }
}

/// Rend `element` déplaçable, si le groupe le permet.
fn draggable<E: StatefulInteractiveElement>(
    element: E,
    group: &TabGroupContext,
    index: usize,
    cx: &App,
) -> E {
    // Une zone repliée n'a pas de contenu : rien à y ranger.
    // La bibliothèque refuse de déplacer la dernière vue d'une zone ; ici une zone peut se vider, elle
    // disparaît alors jusqu'à ce qu'une vue y revienne. Le dépôt n'est refusé qu'à un groupe
    // verrouillé ou agrandi, qui ne se réarrange pas non plus.
    let movable = group.is_droppable() && !group.is_collapsed();
    let drag = movable.then(|| group.drag_panel(index, cx)).flatten();
    let (Some(drag), Some(panel)) = (drag, group.panels().get(index).cloned()) else {
        return element;
    };
    element.on_drag(drag, move |drag, offset, _, cx| {
        cx.stop_propagation();
        drag.set_drag_offset(offset);
        let (panel, drag) = (panel.clone(), drag.clone());
        cx.new(|_| Dragged { panel, drag })
    })
}

/// Une vue déposée sur `element` rejoint le groupe, avant l'onglet `index` s'il est donné.
fn droppable<E: InteractiveElement>(
    element: E,
    group: &TabGroupContext,
    index: Option<usize>,
) -> E {
    if group.is_collapsed() || !group.is_droppable() {
        return element;
    }
    let group = group.clone();
    element
        .drag_over::<DragPanel>(|style, _, _, cx| style.bg(cx.theme().drop_target))
        .on_drop(move |drag: &DragPanel, window, cx| {
            // Sans cela, l'en-tête qui contient l'onglet la rangerait à son tour, à la fin.
            cx.stop_propagation();
            group.drop_panel(drag.clone(), index, true, window, cx);
        })
}

/// Agrandit la vue à toute la place du projet, ou la remet à la sienne.
fn zoom_button(group: &TabGroupContext, cx: &App) -> Option<Button> {
    let zoomable = group.active_panel().is_some_and(|panel| panel.zoomable(cx));
    if group.is_collapsed() || !(zoomable || group.is_zoomed()) {
        return None;
    }
    let (icon, hint) = match group.is_zoomed() {
        true => (IconName::Minimize, "native.frame.zoomOut"),
        false => (IconName::Maximize, "native.frame.zoomIn"),
    };
    let group = group.clone();
    Some(
        Button::new("agrandir")
            .ghost()
            .small()
            .icon(icon)
            .tooltip(t(hint))
            .on_click(move |_, window, cx| group.toggle_zoom(window, cx)),
    )
}

/// Bouton qui replie ou déplie une zone, par la commande du registre. Pas dans une vue agrandie :
/// elle se remet d'abord à sa place.
fn fold_button(
    group: &TabGroupContext,
    icon: IconName,
    label: &str,
    command: &'static str,
    cx: &App,
) -> Option<Button> {
    if group.is_zoomed() {
        return None;
    }
    let hint: SharedString = Shortcuts::now(cx).hint(t(label), command);
    Some(
        Button::new("replier")
            .debug_selector(move || format!("replier-{command}"))
            .ghost()
            .small()
            .icon(icon)
            .tooltip(hint)
            .on_click(move |_, window, cx| run(command, window, cx)),
    )
}

impl Group {
    /// Zone dont ce groupe prend l'habillage propre. Ailleurs, et partout où l'éditeur est rangé,
    /// des onglets : la barre d'activité ne choisit que les vues de côté.
    fn zone(&self, group: &TabGroupContext, cx: &App) -> Option<DockPlacement> {
        let panels = group.panels();
        if panels.iter().any(|p| view_of(p, cx) == Some(View::Editor)) {
            return None;
        }
        let area = self.area.upgrade()?;
        let area = area.read(cx);
        let mut zones = super::arrangement::ZONES.into_iter();
        zones.find(|placement| {
            let tree = area.layout(*placement);
            tree.is_some_and(|tree| tree.find_node(group.node()).is_some())
        })
    }

    /// Titre de la vue active, ses actions, et de quoi replier la zone.
    fn header(
        &self,
        group: &TabGroupContext,
        placement: DockPlacement,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let Some(panel) = group.active_panel().cloned() else {
            return Empty.into_any_element();
        };
        let id = panel.panel_id(cx);
        let mut panels = group.panels().iter();
        let index = panels.position(|other| other.panel_id(cx) == id);
        let index = index.unwrap_or_else(|| group.active_ix());
        let title = title_of(&panel, window, cx);
        let handle = PanelHandle::of(&panel);
        let buttons = handle.and_then(|handle| handle.toolbar_buttons(window, cx));
        let suffix = handle.and_then(|handle| handle.title_suffix(window, cx));
        let (icon, label, command) = match placement {
            DockPlacement::Right => (
                IconName::PanelRightClose,
                "native.frame.foldRight",
                "layout.right",
            ),
            _ => (
                IconName::PanelLeftClose,
                "native.frame.foldLeft",
                "layout.left",
            ),
        };
        let views = group.panels().iter().filter(|panel| panel.visible(cx));
        let title = match views.count() {
            2..=SIDE_TABS => self.side_tabs(group, index, title, cx),
            _ => {
                let title = div()
                    .id("titre-de-vue")
                    .debug_selector(|| "titre-de-vue".into())
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    // Pas sur l'élément lui-même : son menu en hériterait.
                    .child(div().font_semibold().child(title));
                self.with_menu(draggable(title, group, index, cx), view_of(&panel, cx))
            }
        };
        let row = h_flex()
            .id("en-tete-de-vue")
            .flex_none()
            .h(Frame::of(window.viewport_size()).tabs)
            .pl_3()
            .pr(SPACE_SM)
            .gap(SPACE_XS)
            .bg(color(roles(cx).bar))
            .border_b_1()
            .border_color(cx.theme().border)
            .child(title)
            .children(suffix)
            .children(buttons.into_iter().flatten().map(|b| b.ghost().small()))
            .children(zoom_button(group, cx))
            .children(fold_button(group, icon, label, command, cx));
        droppable(row, group, None).into_any_element()
    }

    /// `element`, dont le clic droit ouvre le menu de la vue : la replier, la masquer, la déplacer.
    fn with_menu<E>(&self, element: E, view: Option<View>) -> AnyElement
    where
        E: InteractiveElement + ParentElement + Styled + IntoElement + 'static,
    {
        let Some(view) = view else {
            return element.into_any_element();
        };
        let owner = self.owner.clone();
        element
            .context_menu(
                move |menu, _, cx| match owner.get().and_then(WeakEntity::upgrade) {
                    Some(layout) => view_menu(menu, &layout, view, cx),
                    None => menu,
                },
            )
            .into_any_element()
    }

    /// Vues d'une colonne de côté : chacune son icône, et le titre de celle qui est affichée.
    fn side_tabs(
        &self,
        group: &TabGroupContext,
        shown: usize,
        title: AnyElement,
        cx: &mut App,
    ) -> AnyElement {
        let panels = group.panels().iter().cloned().enumerate();
        let panels: Vec<_> = panels.filter(|(_, panel)| panel.visible(cx)).collect();
        let mut title = Some(title);
        let tabs: Vec<_> = panels
            .into_iter()
            .map(|(index, panel)| {
                let view = view_of(&panel, cx);
                let active = index == shown;
                let theme = roles(cx);
                let (text, hover) = (color(theme.text), color(theme.hover));
                let (base, mark) = (color(theme.base), color(theme.focus));
                let label = view.map(View::label);
                let tab = Tab::new(("onglet-de-cote", index))
                    .debug_selector(move || format!("onglet-de-cote-{index}"))
                    .selected(active)
                    .relative()
                    .h_full()
                    .px(SPACE_SM)
                    .gap(SPACE_SM)
                    .cursor_pointer()
                    .text_color(color(theme.text_soft))
                    .hover(move |style| style.bg(hover))
                    .focus_visible(move |style| focus_ring(style, mark))
                    .when_some(label.clone(), |tab, label| tab.accessibility_label(label))
                    .children(view.map(|view| Icon::new(view.icon()).small().flex_none()))
                    .map(|tab| match (active, label) {
                        (true, _) => {
                            let line = div().absolute().top_0().left(SPACE_XS).right(SPACE_XS);
                            tab.min_w_0()
                                .text_color(text)
                                .bg(base)
                                .children(title.take().map(|title| {
                                    div().min_w_0().truncate().font_semibold().child(title)
                                }))
                                .child(line.h(px(2.)).bg(mark))
                        }
                        (false, Some(label)) => tab.flex_none().tooltip(move |window, cx| {
                            Tooltip::new(label.clone()).build(window, cx)
                        }),
                        (false, None) => tab.flex_none(),
                    })
                    .on_click({
                        let (group, panel) = (group.clone(), panel.clone());
                        move |_, window, cx| {
                            group.select_tab(index, window, cx);
                            panel.focus_handle(cx).focus(window, cx);
                        }
                    });
                let tab = droppable(draggable(tab, group, index, cx), group, Some(index));
                self.with_menu(tab, view)
            })
            .collect();
        Tabs::new("liste-de-cote")
            .flex()
            .flex_1()
            .h_full()
            .min_w_0()
            // Le premier onglet s'aligne sur le bord, pas sur le texte d'un titre.
            .ml(px(-8.))
            .children(tabs)
            .into_any_element()
    }

    /// Onglets de la zone du bas, présents aussi quand elle est repliée : un clic l'ouvre.
    fn tabs(&self, group: &TabGroupContext, window: &mut Window, cx: &mut App) -> AnyElement {
        let folded = group.is_collapsed();
        let shown = group.active_panel().map(|panel| panel.panel_id(cx));
        let panels = group.panels().iter().cloned().enumerate();
        let panels: Vec<_> = panels.filter(|(_, panel)| panel.visible(cx)).collect();
        let tabs: Vec<_> = panels
            .into_iter()
            .map(|(index, panel)| {
                let view = view_of(&panel, cx);
                let active = !folded && Some(panel.panel_id(cx)) == shown;
                let theme = roles(cx);
                let (text, hover) = (color(theme.text), color(theme.hover));
                let (base, mark) = (color(theme.base), color(theme.focus));
                let tab = Tab::new(("onglet-du-bas", index))
                    .debug_selector(move || format!("onglet-du-bas-{index}"))
                    .selected(active)
                    .relative()
                    .h_full()
                    .min_w_0()
                    .px_3()
                    .gap(SPACE_SM)
                    .cursor_pointer()
                    .text_color(color(theme.text_soft))
                    .hover(move |style| style.bg(hover))
                    .focus_visible(move |style| focus_ring(style, mark))
                    .when_some(view, |tab, view| tab.accessibility_label(view.label()))
                    .when(active, |tab| {
                        let line = div().absolute().top_0().left(SPACE_SM).right(SPACE_SM);
                        tab.text_color(text).bg(base).child(line.h(px(2.)).bg(mark))
                    })
                    .children(view.map(|view| Icon::new(view.icon()).small()))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(title_of(&panel, window, cx)),
                    )
                    .on_click({
                        let (group, panel) = (group.clone(), panel.clone());
                        move |_, window, cx| {
                            match view.filter(|_| folded) {
                                Some(view) => run(view.command(), window, cx),
                                None => group.select_tab(index, window, cx),
                            }
                            // L'onglet a pris le focus à l'appui, et un onglet déjà actif ne le
                            // rend pas : ce qu'on tape ensuite va à la vue affichée.
                            panel.focus_handle(cx).focus(window, cx);
                        }
                    });
                let tab = droppable(draggable(tab, group, index, cx), group, Some(index));
                self.with_menu(tab, view)
            })
            .collect();
        let (icon, label) = match folded {
            true => (IconName::PanelBottomOpen, "native.frame.unfoldBottom"),
            false => (IconName::PanelBottomClose, "native.frame.foldBottom"),
        };
        let row = h_flex()
            .id("onglets-du-bas")
            .debug_selector(|| "onglets-du-bas".into())
            .flex_none()
            .h(Frame::of(window.viewport_size()).bottom)
            .pr(SPACE_SM)
            .gap(SPACE_XS)
            .text_sm()
            .bg(color(roles(cx).bar))
            .border_t_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                Tabs::new("liste-du-bas")
                    .flex()
                    .h_full()
                    .min_w_0()
                    .children(tabs),
            )
            .child(div().flex_1())
            .children(zoom_button(group, cx))
            .children(fold_button(group, icon, label, "layout.bottom", cx));
        droppable(row, group, None).into_any_element()
    }
}

impl TabGroupRenderer for Group {
    fn frame(&self, group: &TabGroupContext, window: &mut Window, cx: &mut App) -> Stateful<Div> {
        self.inner.frame(group, window, cx)
    }

    fn content_frame(
        &self,
        group: &TabGroupContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Stateful<Div> {
        match self.zone(group, cx) {
            // La marge de l'habillage d'origine sépare le contenu de ses onglets.
            Some(_) => div().id("contenu-de-vue"),
            None => self.inner.content_frame(group, window, cx),
        }
    }

    fn render_tab_bar(
        &self,
        group: &TabGroupContext,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        match self.zone(group, cx) {
            Some(DockPlacement::Bottom) => self.tabs(group, window, cx),
            Some(placement) => self.header(group, placement, window, cx),
            None => self.inner.render_tab_bar(group, window, cx),
        }
    }

    fn render_active_panel(
        &self,
        panel: AnyView,
        group: &TabGroupContext,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        self.inner.render_active_panel(panel, group, window, cx)
    }

    fn render_drop_indicator(
        &self,
        indicator: DropIndicator,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.inner.render_drop_indicator(indicator, window, cx)
    }

    fn render_empty(
        &self,
        group: &TabGroupContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.inner.render_empty(group, window, cx)
    }
}
