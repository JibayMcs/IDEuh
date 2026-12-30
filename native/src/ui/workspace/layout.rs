//! Le dock d'un projet suit sa disposition ([`Arrangement`]) : elle y est appliquée, et relue après
//! chaque geste de l'utilisateur (glisser un onglet, une bordure), puis enregistrée.

use std::collections::HashMap;
use std::sync::Arc;

use gpui::{App, Context, Entity, EventEmitter, Window, px};
use gpui_component::dock::{
    BasePanelView, DockArea, DockEvent, DockLayout, DockPlacement, NodeId, PanelInfo, PanelState,
};

use super::arrangement::{Arrangement, Tree, View, ZONES};
use crate::app;
use crate::ui::style::Frame;

pub type Panels = HashMap<View, Arc<dyn BasePanelView>>;

/// L'utilisateur a demandé ce panneau (icône, commande, onglet du dock), déjà à l'écran ou non.
/// Rouvrir la zone où il est rangé n'est pas le demander.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chosen(pub View);

impl EventEmitter<Chosen> for Layout {}

pub struct Layout {
    area: Entity<DockArea>,
    /// Tous les panneaux du projet : un panneau masqué quitte le dock mais garde son état.
    panels: Panels,
    arrangement: Arrangement,
    /// Zone dessinée à la place du centre, quand il est vide.
    fill: Option<DockPlacement>,
    /// Première ouverture : rien n'est enregistré, et l'utilisateur n'a encore rien changé.
    untouched: bool,
    /// Le projet a des conversations.
    has_sessions: bool,
}

impl Layout {
    pub fn new(
        area: Entity<DockArea>,
        panels: Panels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.subscribe_in(&area, window, |this, _, event: &DockEvent, window, cx| {
            if matches!(event, DockEvent::LayoutChanged) {
                this.changed(window, cx);
            }
        })
        .detach();
        let saved = Arrangement::from_file(app::state(cx).read(cx).layout());
        let untouched = saved.is_none();
        let frame = Frame::of(window.viewport_size());
        let mut this = Self {
            area,
            panels,
            arrangement: saved.unwrap_or_else(|| Arrangement::first(frame)),
            fill: None,
            untouched,
            has_sessions: false,
        };
        this.apply(window, cx);
        this
    }

    pub fn arrangement(&self) -> &Arrangement {
        &self.arrangement
    }

    /// Le projet a des conversations. À la première ouverture, leur zone se déplie ; ensuite, ce que
    /// l'utilisateur a choisi prime. Rien n'est enregistré : ce n'est pas un choix.
    pub fn found_sessions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.has_sessions = true;
        if !self.untouched || self.arrangement.is_shown(View::Claude) {
            return;
        }
        let before = self.arrangement.clone();
        self.arrangement.show(View::Claude);
        self.toggle_docks(&before, window, cx);
        cx.notify();
    }

    /// Met un panneau à l'écran, où qu'il soit rangé.
    pub fn show(&mut self, view: View, window: &mut Window, cx: &mut Context<Self>) {
        self.unzoom_for(view, window, cx);
        if !self.arrangement.is_shown(view) {
            self.edit(window, cx, |arrangement| arrangement.show(view));
        }
        cx.emit(Chosen(view));
    }

    /// Masque un panneau jusqu'à ce qu'on le redemande.
    pub fn hide(&mut self, view: View, window: &mut Window, cx: &mut Context<Self>) {
        self.edit(window, cx, |arrangement| arrangement.hide(view));
    }

    /// Masque un panneau, ou le remet à l'écran.
    pub fn toggle_hidden(&mut self, view: View, window: &mut Window, cx: &mut Context<Self>) {
        // Rangé à l'écran mais sous un panneau zoomé : on le demande, pas de le masquer.
        if self.unzoom_for(view, window, cx) && self.arrangement.is_shown(view) {
            return;
        }
        match self.arrangement.is_hidden(view) {
            true => self.show(view, window, cx),
            false => self.hide(view, window, cx),
        }
    }

    /// Affiche un panneau, ou replie sa zone s'il est déjà à l'écran. Le centre ne se replie pas :
    /// l'éditeur se masque.
    pub fn toggle(&mut self, view: View, window: &mut Window, cx: &mut Context<Self>) {
        if self.unzoom_for(view, window, cx) && self.arrangement.is_shown(view) {
            return;
        }
        if !self.arrangement.is_shown(view) {
            return self.show(view, window, cx);
        }
        match self.arrangement.place(view) {
            Some(DockPlacement::Center) | None => self.hide(view, window, cx),
            Some(placement) => self.toggle_zone(placement, window, cx),
        }
    }

    /// Lève le zoom d'un groupe qui masque `view` ; vrai s'il y en avait un.
    fn unzoom_for(&mut self, view: View, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(zoomed) = self.area.read(cx).zoomed_group() else {
            return false;
        };
        if !self.panels.contains_key(&view) || self.group_of(view, cx) == Some(zoomed) {
            return false;
        }
        self.unzoom(window, cx);
        true
    }

    fn unzoom(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.area
            .update(cx, |area, cx| area.set_zoomed_out(window, cx));
    }

    /// Groupe d'onglets du dock où est un panneau ; `None` s'il est masqué.
    fn group_of(&self, view: View, cx: &App) -> Option<NodeId> {
        let panel = self.panels.get(&view)?.panel_id(cx);
        let area = self.area.read(cx);
        let mut placements = ZONES.into_iter().chain([DockPlacement::Center]);
        placements.find_map(|p| area.layout(p)?.find_panel_node(panel))
    }

    /// Agrandit l'éditeur et les graphes à toute la place du projet, ou les remet à la leur.
    pub fn toggle_center_zoom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let zoomed = self.area.read(cx).zoomed_group();
        if zoomed.is_some() && zoomed == self.group_of(View::Editor, cx) {
            return self.unzoom(window, cx);
        }
        self.show(View::Editor, window, cx);
        if let Some(group) = self.group_of(View::Editor, cx) {
            self.area
                .update(cx, |area, cx| area.set_zoomed_in(group, window, cx));
        }
    }

    /// Range un panneau dans une autre zone et l'y montre.
    pub fn send_to(
        &mut self,
        view: View,
        placement: DockPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.unzoom_for(view, window, cx);
        self.edit(window, cx, |arrangement| {
            arrangement.move_to(view, placement);
            arrangement.show(view);
        });
        cx.emit(Chosen(view));
    }

    /// Range un panneau dans une autre zone, comme le ferait un glisser-déposer.
    #[cfg(test)]
    pub fn move_to(
        &mut self,
        view: View,
        placement: DockPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit(window, cx, |arrangement| {
            arrangement.move_to(view, placement)
        });
    }

    /// Ouvre une zone, ou la replie. Un zoom se lève d'abord : la vue agrandie d'une zone repliée ne
    /// montrerait plus rien.
    pub fn toggle_zone(
        &mut self,
        placement: DockPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(zoomed) = self.area.read(cx).zoomed_group() {
            let drawn = match self.fill == Some(placement) {
                true => DockPlacement::Center,
                false => placement,
            };
            let tree = self.area.read(cx).layout(drawn);
            let inside = tree.is_some_and(|tree| tree.find_node(zoomed).is_some());
            self.unzoom(window, cx);
            // Ouverte, mais cachée par la vue agrandie : on la demande, pas de la replier.
            if !inside && self.arrangement.zone(placement).is_some_and(|z| z.open) {
                return;
            }
        }
        self.edit(window, cx, |arrangement| {
            if let Some(zone) = arrangement.zone_mut(placement) {
                zone.open = !zone.open;
            }
        });
    }

    /// Positions, tailles et panneaux masqués de la première ouverture, dans la fenêtre d'aujourd'hui.
    pub fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.unzoom(window, cx);
        let mut first = Arrangement::first(Frame::of(window.viewport_size()));
        if self.has_sessions {
            first.show(View::Claude);
        }
        self.edit(window, cx, |arrangement| *arrangement = first);
    }

    fn edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Arrangement),
    ) {
        // Un geste de l'utilisateur dont l'événement n'est pas encore arrivé n'est pas perdu.
        let before = self.capture(cx);
        self.arrangement = before.clone();
        change(&mut self.arrangement);
        if self.arrangement == before {
            return;
        }
        if self.only_toggles(&before) {
            self.toggle_docks(&before, window, cx);
        } else {
            self.apply(window, cx);
        }
        self.save(cx);
        cx.notify();
    }

    /// Seules des zones s'ouvrent ou se ferment : le dock le fait sans rien reconstruire.
    fn only_toggles(&self, before: &Arrangement) -> bool {
        let mut same = before.clone();
        for placement in ZONES {
            let open = self.arrangement.zone(placement).is_some_and(|z| z.open);
            if let Some(zone) = same.zone_mut(placement) {
                zone.open = open;
            }
        }
        same == self.arrangement && self.arrangement.fill() == self.fill
    }

    fn toggle_docks(&self, before: &Arrangement, window: &mut Window, cx: &mut Context<Self>) {
        let opened = |arrangement: &Arrangement, placement| {
            arrangement.zone(placement).is_some_and(|zone| zone.open)
        };
        self.area.update(cx, |area, cx| {
            for placement in ZONES {
                if opened(before, placement) != opened(&self.arrangement, placement) {
                    area.toggle_dock(placement, window, cx);
                }
            }
        });
    }

    /// Reconstruit le dock d'après la disposition.
    fn apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.fill = self.arrangement.fill();
        let (arrangement, fill) = (&self.arrangement, self.fill);
        let described = |tree: &Tree, cx: &App| describe(tree, &self.panels, cx);
        self.area.update(cx, |area, cx| {
            let center = match fill.and_then(|placement| arrangement.zone(placement)) {
                Some(zone) => zone.tree.as_ref(),
                None => arrangement.center.as_ref(),
            };
            let center = match center {
                Some(tree @ Tree::Split { .. }) => described(tree, cx),
                Some(tree) => DockLayout::h_split().child(described(tree, cx), None),
                None => DockLayout::h_split(),
            };
            area.set_center(center, window, cx);
            for placement in ZONES {
                let zone = arrangement.zone(placement);
                let tree = zone.and_then(|zone| zone.tree.as_ref());
                let (Some(zone), Some(tree), true) = (zone, tree, fill != Some(placement)) else {
                    area.remove_dock(placement, window, cx);
                    continue;
                };
                area.set_dock(placement, described(tree, cx), window, cx);
                area.set_dock_size(placement, px(zone.size), window, cx);
                if area.is_dock_open(placement) != zone.open {
                    area.toggle_dock(placement, window, cx);
                }
            }
        });
        // Les groupes sont neufs : ils ne savent pas quels panneaux étaient affichés avant.
        for (view, panel) in &self.panels {
            if !self.arrangement.is_shown(*view) {
                panel.set_active(false, window, cx);
            }
        }
    }

    /// La disposition telle que le dock la montre. Ce qu'il ne montre pas (panneaux masqués, zone
    /// sans panneau) reste comme on le connaît.
    fn capture(&self, cx: &App) -> Arrangement {
        let area = self.area.read(cx);
        let state = area.dump(cx);
        let mut found = self.arrangement.clone();
        let center = tree_of(&state.center);
        match self.fill.and_then(|placement| found.zone_mut(placement)) {
            Some(zone) => zone.tree = center,
            None => found.center = center,
        }
        for (placement, dock) in [
            (DockPlacement::Left, &state.left_dock),
            (DockPlacement::Right, &state.right_dock),
            (DockPlacement::Bottom, &state.bottom_dock),
        ] {
            if let (Some(zone), Some(dock)) = (found.zone_mut(placement), dock) {
                zone.tree = tree_of(dock.panel());
                zone.size = dock.size().into();
                zone.open = dock.open();
            }
        }
        found.cleaned()
    }

    fn changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let found = self.capture(cx);
        if found == self.arrangement {
            return;
        }
        let before = std::mem::replace(&mut self.arrangement, found);
        // Un onglet du dock, choisi dans une zone qui était déjà ouverte.
        for view in View::ALL {
            if before.tab_chosen(&self.arrangement, view) {
                cx.emit(Chosen(view));
            }
        }
        // Une zone qui a perdu son dernier panneau ne garde pas sa place vide. Une zone ouverte ou
        // fermée alors que le centre est vide : sa place change de main.
        let emptied = ZONES.into_iter().any(|placement| {
            let left = |arrangement: &Arrangement| !arrangement.views(placement).is_empty();
            left(&before) && !left(&self.arrangement)
        });
        if emptied || self.arrangement.fill() != self.fill {
            self.apply(window, cx);
        }
        self.save(cx);
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        self.untouched = false;
        // Échec impossible : des noms, des nombres et des booléens.
        if let Ok(native) = serde_json::to_value(&self.arrangement) {
            app::state(cx).update(cx, |state, cx| state.save_layout(native, cx));
        }
    }
}

fn describe(tree: &Tree, panels: &Panels, cx: &App) -> DockLayout {
    match tree {
        Tree::Tabs { views, active } => views
            .iter()
            .filter_map(|view| panels.get(view))
            .fold(DockLayout::tabs(), |tabs, panel| {
                tabs.panel_view(panel.clone(), cx)
            })
            .active_index(*active),
        Tree::Split {
            vertical,
            sizes,
            children,
        } => {
            let split = match vertical {
                true => DockLayout::v_split(),
                false => DockLayout::h_split(),
            };
            children
                .iter()
                .zip(sizes)
                .fold(split, |split, (child, size)| {
                    split.child(describe(child, panels, cx), Some(px(*size)))
                })
        }
    }
}

/// Contenu d'une zone écrit par le dock ; `None` si elle n'a aucun panneau.
fn tree_of(state: &PanelState) -> Option<Tree> {
    match &state.info {
        PanelInfo::Tabs { active_index } => {
            let views = state.children.iter();
            Some(Tree::Tabs {
                views: views
                    .filter_map(|panel| View::from_panel(&panel.panel_name))
                    .collect(),
                active: *active_index,
            })
        }
        PanelInfo::Stack { sizes, axis } => Some(Tree::Split {
            vertical: *axis == 1,
            sizes: sizes.iter().map(|size| f32::from(*size)).collect(),
            children: state.children.iter().filter_map(tree_of).collect(),
        }),
        PanelInfo::Panel(_) => None,
    }
}
