//! Modèle de la disposition des panneaux d'un projet, sans interface : quel panneau est dans quelle
//! zone, comment les zones se divisent, leurs tailles, et ce qui est masqué. Enregistré sous la clé
//! `native` de `layout.json` ; à défaut, déduit de la disposition de la version Tauri.

use gpui_component::dock::DockPlacement;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::ui::style::{COMFORTABLE, Frame};

const VERSION: u32 = 1;
/// Bornes d'une zone enregistrée : au-delà, le fichier est abîmé.
const SIZES: (f32, f32) = (100., 1600.);
/// Part donnée à un emplacement dont la taille est inconnue.
const SLOT: f32 = 400.;
/// Hauteur de la zone du bas, une fois ouverte.
const BOTTOM: f32 = 220.;

/// Panneau d'un projet. Les noms sont ceux du fichier, et ceux de la version Tauri.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum View {
    /// L'éditeur, les graphes et les pages.
    Editor,
    Files,
    Search,
    Changes,
    History,
    Tasks,
    Claude,
    Terminal,
    Problems,
    Debug,
}

impl View {
    pub const ALL: [View; 10] = [
        View::Editor,
        View::Files,
        View::Search,
        View::Changes,
        View::History,
        View::Tasks,
        View::Claude,
        View::Terminal,
        View::Problems,
        View::Debug,
    ];

    /// Clé de traduction du nom.
    pub fn title(self) -> &'static str {
        match self {
            Self::Editor => "titlebar.viewMenu.editor",
            Self::Files => "common.views.files",
            Self::Search => "common.views.search",
            Self::Changes => "common.views.changes",
            Self::History => "common.views.history",
            Self::Tasks => "common.views.tasks",
            // Ce que la vue contient, et non l'assistant qui la remplit.
            Self::Claude => "claude.conversations.title",
            Self::Terminal => "common.views.terminal",
            Self::Problems => "common.views.problems",
            Self::Debug => "common.views.debug",
        }
    }

    /// Nom du panneau dans le dock.
    fn panel(self) -> &'static str {
        match self {
            Self::Editor => "ideuh.editor",
            Self::Files => "ideuh.files",
            Self::Search => "ideuh.search",
            Self::Changes => "ideuh.changes",
            Self::History => "ideuh.history",
            Self::Tasks => "ideuh.tasks",
            Self::Claude => "ideuh.claude",
            Self::Terminal => "ideuh.terminal",
            Self::Problems => "ideuh.problems",
            Self::Debug => "ideuh.debug",
        }
    }

    pub fn from_panel(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|view| view.panel() == name)
    }

    /// Zone par défaut.
    fn home(self) -> DockPlacement {
        match self {
            Self::Editor => DockPlacement::Center,
            Self::Files | Self::Search | Self::Changes | Self::History | Self::Tasks => {
                DockPlacement::Left
            }
            Self::Claude => DockPlacement::Right,
            Self::Terminal | Self::Problems | Self::Debug => DockPlacement::Bottom,
        }
    }
}

/// Zones autour du centre, dans l'ordre du menu Affichage.
pub const ZONES: [DockPlacement; 3] = [
    DockPlacement::Left,
    DockPlacement::Bottom,
    DockPlacement::Right,
];

/// Contenu d'une zone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tree {
    /// Panneaux empilés, un onglet chacun.
    Tabs {
        #[serde(deserialize_with = "readable")]
        views: Vec<View>,
        #[serde(default)]
        active: usize,
    },
    Split {
        #[serde(default)]
        vertical: bool,
        #[serde(default)]
        sizes: Vec<f32>,
        #[serde(deserialize_with = "readable")]
        children: Vec<Tree>,
    },
}

impl Tree {
    pub fn tabs(views: impl IntoIterator<Item = View>) -> Self {
        Self::Tabs {
            views: views.into_iter().collect(),
            active: 0,
        }
    }

    pub fn views(&self) -> Vec<View> {
        match self {
            Self::Tabs { views, .. } => views.clone(),
            Self::Split { children, .. } => children.iter().flat_map(Self::views).collect(),
        }
    }

    /// Panneaux affichés : l'onglet actif de chaque groupe.
    fn displayed(&self) -> Vec<View> {
        match self {
            Self::Tabs { views, active } => views.get(*active).copied().into_iter().collect(),
            Self::Split { children, .. } => children.iter().flat_map(Self::displayed).collect(),
        }
    }

    /// Le groupe d'onglets qui contient `view`.
    fn group_of(&mut self, view: View) -> Option<(&mut Vec<View>, &mut usize)> {
        match self {
            Self::Tabs { views, active } => views.contains(&view).then_some((views, active)),
            Self::Split { children, .. } => children.iter_mut().find_map(|c| c.group_of(view)),
        }
    }

    fn tabs_of(&self, view: View) -> Option<&[View]> {
        match self {
            Self::Tabs { views, .. } => views.contains(&view).then_some(views.as_slice()),
            Self::Split { children, .. } => children.iter().find_map(|c| c.tabs_of(view)),
        }
    }

    fn first_group(&mut self) -> Option<(&mut Vec<View>, &mut usize)> {
        match self {
            Self::Tabs { views, active } => Some((views, active)),
            Self::Split { children, .. } => children.iter_mut().find_map(Self::first_group),
        }
    }

    /// Le même contenu sans panneau en double ni groupe vide ; `None` s'il ne reste rien.
    fn clean(self, seen: &mut Vec<View>) -> Option<Self> {
        match self {
            Self::Tabs { views, active } => {
                let shown = views.get(active).copied();
                let mut kept = Vec::new();
                for view in views {
                    if !seen.contains(&view) {
                        seen.push(view);
                        kept.push(view);
                    }
                }
                let active = kept.iter().position(|v| Some(*v) == shown).unwrap_or(0);
                (!kept.is_empty()).then_some(Self::Tabs {
                    views: kept,
                    active,
                })
            }
            Self::Split {
                vertical,
                sizes,
                children,
            } => {
                let sizes = sizes.into_iter().map(Some).chain(std::iter::repeat(None));
                let mut kept: Vec<(Self, f32)> = children
                    .into_iter()
                    .zip(sizes)
                    .filter_map(|(child, size)| {
                        let size = size.filter(|size| size.is_finite() && *size >= 1.);
                        Some((child.clean(seen)?, size.unwrap_or(SLOT)))
                    })
                    .collect();
                if kept.len() < 2 {
                    return kept.pop().map(|(only, _)| only);
                }
                let (children, sizes) = kept.into_iter().unzip();
                Some(Self::Split {
                    vertical,
                    sizes,
                    children,
                })
            }
        }
    }
}

/// Éléments lisibles d'une liste : un panneau inconnu (version plus récente) est ignoré.
fn readable<'de, D: Deserializer<'de>, T: DeserializeOwned>(from: D) -> Result<Vec<T>, D::Error> {
    let all = Vec::<Value>::deserialize(from)?;
    let read = |value| serde_json::from_value(value).ok();
    Ok(all.into_iter().filter_map(read).collect())
}

/// Zone à gauche, à droite ou en bas.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Zone {
    #[serde(default)]
    pub tree: Option<Tree>,
    /// Largeur, ou hauteur pour celle du bas.
    pub size: f32,
    pub open: bool,
}

/// Panneau masqué, et la place où il revient.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hidden {
    pub view: View,
    pub zone: DockPlacement,
    #[serde(default)]
    pub index: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Arrangement {
    version: u32,
    #[serde(default)]
    pub center: Option<Tree>,
    pub left: Zone,
    pub right: Zone,
    pub bottom: Zone,
    #[serde(default, deserialize_with = "readable")]
    hidden: Vec<Hidden>,
}

impl Default for Arrangement {
    fn default() -> Self {
        let zone = |placement, size| Zone {
            tree: Some(Tree::tabs(
                View::ALL.into_iter().filter(|v| v.home() == placement),
            )),
            size,
            open: true,
        };
        Self {
            version: VERSION,
            center: Some(Tree::tabs([View::Editor])),
            left: zone(DockPlacement::Left, COMFORTABLE.left.into()),
            right: zone(DockPlacement::Right, COMFORTABLE.right.into()),
            bottom: zone(DockPlacement::Bottom, BOTTOM),
            hidden: Vec::new(),
        }
    }
}

impl Arrangement {
    /// Disposition enregistrée : celle de la version native, sinon celle de la version Tauri ;
    /// `None` à la première ouverture.
    pub fn from_file(file: Option<&Value>) -> Option<Self> {
        let file = file?;
        let native = file.get(ideuh_core::layout::NATIVE);
        native
            .and_then(|native| serde_json::from_value::<Self>(native.clone()).ok())
            .filter(|native| native.version == VERSION)
            .or_else(|| Self::from_tauri(file))
            .map(Self::cleaned)
    }

    /// Première ouverture : les zones sans rien à montrer sont repliées. Celle du bas garde ses
    /// onglets ; celle de droite attend une conversation ([`super::layout::Layout::found_sessions`]).
    pub fn first(frame: Frame) -> Self {
        let mut first = Self::default();
        first.left.size = frame.left.into();
        first.right.size = frame.right.into();
        first.right.open = false;
        first.bottom.open = false;
        first
    }

    /// Zones, tailles et panneaux masqués de la version Tauri. Ses panneaux se partageaient la
    /// hauteur d'une zone : ici ils deviennent des onglets, le premier déplié affiché.
    fn from_tauri(file: &Value) -> Option<Self> {
        let zones = file.get("zones")?.as_object()?;
        let flag = |map: &str, key: &str| file[map][key].as_bool().unwrap_or(false);
        let mut found = Self::default();
        let mut hidden = Vec::new();
        for (placement, name, show) in [
            (DockPlacement::Left, "left", "showLeft"),
            (DockPlacement::Right, "right", "showRight"),
            (DockPlacement::Bottom, "bottom", "showBottom"),
        ] {
            let names = zones.get(name).and_then(Value::as_array);
            let (mut views, mut active) = (Vec::new(), None);
            for value in names.into_iter().flatten() {
                let Ok(view) = serde_json::from_value::<View>(value.clone()) else {
                    continue;
                };
                let name = value.as_str().unwrap_or_default();
                if flag("hidden", name) {
                    hidden.push(Hidden {
                        view,
                        zone: placement,
                        index: views.len(),
                    });
                    continue;
                }
                if active.is_none() && !flag("collapsed", name) {
                    active = Some(views.len());
                }
                views.push(view);
            }
            let zone = found.zone_mut(placement)?;
            zone.tree = Some(Tree::Tabs {
                views,
                active: active.unwrap_or(0),
            });
            if let Some(size) = file[name].as_f64() {
                zone.size = size as f32;
            }
            zone.open = file[show].as_bool().unwrap_or(true);
        }
        found.hidden = hidden;
        if file["showCenter"].as_bool() == Some(false) {
            found.hide(View::Editor);
        }
        Some(found)
    }

    /// Chaque panneau à une seule place, tailles plausibles ; un panneau absent (ajouté depuis)
    /// rejoint sa zone par défaut, repliée si l'utilisateur l'avait vidée.
    pub fn cleaned(mut self) -> Self {
        let mut seen = Vec::new();
        self.center = self.center.and_then(|tree| tree.clean(&mut seen));
        for placement in ZONES {
            if let Some(zone) = self.zone_mut(placement) {
                zone.tree = zone.tree.take().and_then(|tree| tree.clean(&mut seen));
                zone.size = if zone.size.is_finite() {
                    zone.size.clamp(SIZES.0, SIZES.1)
                } else {
                    SLOT
                };
            }
        }
        self.hidden.retain(|hidden| {
            let kept = !seen.contains(&hidden.view);
            seen.push(hidden.view);
            kept
        });
        for view in View::ALL {
            if !seen.contains(&view) {
                let home = view.home();
                let emptied = self.tree(home).is_none();
                self.insert(view, home, usize::MAX);
                if let Some(zone) = self.zone_mut(home).filter(|_| emptied) {
                    zone.open = false;
                }
            }
        }
        self
    }

    pub fn zone(&self, placement: DockPlacement) -> Option<&Zone> {
        match placement {
            DockPlacement::Center => None,
            DockPlacement::Left => Some(&self.left),
            DockPlacement::Right => Some(&self.right),
            DockPlacement::Bottom => Some(&self.bottom),
        }
    }

    pub fn zone_mut(&mut self, placement: DockPlacement) -> Option<&mut Zone> {
        match placement {
            DockPlacement::Center => None,
            DockPlacement::Left => Some(&mut self.left),
            DockPlacement::Right => Some(&mut self.right),
            DockPlacement::Bottom => Some(&mut self.bottom),
        }
    }

    fn tree(&self, placement: DockPlacement) -> Option<&Tree> {
        match self.zone(placement) {
            Some(zone) => zone.tree.as_ref(),
            None => self.center.as_ref(),
        }
    }

    fn tree_mut(&mut self, placement: DockPlacement) -> &mut Option<Tree> {
        match placement {
            DockPlacement::Center => &mut self.center,
            DockPlacement::Left => &mut self.left.tree,
            DockPlacement::Right => &mut self.right.tree,
            DockPlacement::Bottom => &mut self.bottom.tree,
        }
    }

    /// Panneaux d'une zone, sans ceux qui sont masqués.
    pub fn views(&self, placement: DockPlacement) -> Vec<View> {
        self.tree(placement).map(Tree::views).unwrap_or_default()
    }

    /// Où est un panneau ; `None` s'il est masqué.
    pub fn place(&self, view: View) -> Option<DockPlacement> {
        [DockPlacement::Center]
            .into_iter()
            .chain(ZONES)
            .find(|placement| self.views(*placement).contains(&view))
    }

    /// Panneaux du groupe d'onglets où est `view`, elle comprise ; aucun si elle est masquée.
    fn group(&self, view: View) -> Vec<View> {
        let tree = self.place(view).and_then(|at| self.tree(at));
        tree.and_then(|tree| tree.tabs_of(view))
            .map(<[View]>::to_vec)
            .unwrap_or_default()
    }

    /// `view` est à l'écran dans `after` et ne l'était pas ici, sans qu'aucun panneau n'ait changé de
    /// groupe : son onglet a été choisi. Un voisin parti ailleurs la découvre sans qu'on la demande.
    pub fn tab_chosen(&self, after: &Self, view: View) -> bool {
        let (old, new) = (self.group(view), after.group(view));
        let kept = old.len() == new.len() && old.iter().all(|view| new.contains(view));
        let place = self.place(view);
        let opened = place.is_some_and(|at| self.is_zone_shown(at));
        kept && opened && after.is_shown(view) && !self.is_shown(view)
    }

    pub fn is_hidden(&self, view: View) -> bool {
        self.place(view).is_none()
    }

    /// Zone où un panneau masqué reviendra, ou celle où il est.
    pub fn zone_of(&self, view: View) -> DockPlacement {
        let hidden = self.hidden.iter().find(|hidden| hidden.view == view);
        self.place(view)
            .or(hidden.map(|hidden| hidden.zone))
            .unwrap_or(view.home())
    }

    /// Une zone est à l'écran si elle est ouverte et qu'il lui reste un panneau.
    pub fn is_zone_shown(&self, placement: DockPlacement) -> bool {
        let open = self.zone(placement).is_none_or(|zone| zone.open);
        open && self.tree(placement).is_some()
    }

    /// Le contenu du panneau est à l'écran.
    pub fn is_shown(&self, view: View) -> bool {
        self.place(view).is_some_and(|placement| {
            let tree = self.tree(placement);
            self.is_zone_shown(placement)
                && tree.is_some_and(|tree| tree.displayed().contains(&view))
        })
    }

    /// Zone qui prend la place du centre quand il est vide (éditeur masqué) : celle de droite,
    /// sinon celle de gauche, sinon celle du bas, comme dans la version Tauri.
    pub fn fill(&self) -> Option<DockPlacement> {
        if self.center.is_some() {
            return None;
        }
        [
            DockPlacement::Right,
            DockPlacement::Left,
            DockPlacement::Bottom,
        ]
        .into_iter()
        .find(|placement| self.is_zone_shown(*placement))
    }

    /// Masque un panneau ; sa zone garde les autres.
    pub fn hide(&mut self, view: View) {
        let Some(placement) = self.place(view) else {
            return;
        };
        let tree = self.tree_mut(placement);
        let Some((views, active)) = tree.as_mut().and_then(|tree| tree.group_of(view)) else {
            return;
        };
        let index = views.iter().position(|v| *v == view).unwrap_or(0);
        views.remove(index);
        if *active > index || *active == views.len() {
            *active = active.saturating_sub(1);
        }
        *tree = tree.take().and_then(|tree| tree.clean(&mut Vec::new()));
        self.hidden.push(Hidden {
            view,
            zone: placement,
            index,
        });
    }

    /// Met un panneau à l'écran : démasqué, sa zone ouverte, son onglet actif.
    pub fn show(&mut self, view: View) {
        if let Some(at) = self.hidden.iter().position(|hidden| hidden.view == view) {
            let hidden = self.hidden.remove(at);
            self.insert(view, hidden.zone, hidden.index);
        }
        let Some(placement) = self.place(view) else {
            return;
        };
        if let Some(zone) = self.zone_mut(placement) {
            zone.open = true;
        }
        let tree = self.tree_mut(placement).as_mut();
        if let Some((views, active)) = tree.and_then(|tree| tree.group_of(view)) {
            *active = views.iter().position(|v| *v == view).unwrap_or(0);
        }
    }

    /// Range un panneau dans une zone, après les autres.
    pub fn move_to(&mut self, view: View, placement: DockPlacement) {
        self.hide(view);
        self.hidden.retain(|hidden| hidden.view != view);
        self.insert(view, placement, usize::MAX);
    }

    fn insert(&mut self, view: View, placement: DockPlacement, index: usize) {
        let tree = self.tree_mut(placement);
        match tree.take() {
            None => *tree = Some(Tree::tabs([view])),
            // Le centre occupé par un autre panneau : l'éditeur revient à côté de lui.
            Some(rest) if view == View::Editor => {
                *tree = Some(Tree::Split {
                    vertical: false,
                    sizes: vec![SLOT * 2., SLOT],
                    children: vec![Tree::tabs([view]), rest],
                });
            }
            Some(mut rest) => {
                if let Some((views, active)) = rest.first_group() {
                    let index = index.min(views.len());
                    views.insert(index, view);
                    if *active >= index {
                        *active += 1;
                    }
                }
                *tree = Some(rest);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const LEFT: DockPlacement = DockPlacement::Left;
    const RIGHT: DockPlacement = DockPlacement::Right;
    const BOTTOM: DockPlacement = DockPlacement::Bottom;

    fn saved(arrangement: &Arrangement) -> Value {
        json!({ "native": serde_json::to_value(arrangement).unwrap() })
    }

    #[test]
    fn saved_arrangement_comes_back() {
        let mut arrangement = Arrangement::default();
        arrangement.show(View::Tasks);
        arrangement.hide(View::Problems);
        arrangement.left.size = 333.;
        arrangement.bottom.open = false;
        let back = Arrangement::from_file(Some(&saved(&arrangement))).unwrap();
        assert_eq!(back, arrangement);
        assert!(back.is_shown(View::Tasks) && !back.is_shown(View::Files));
        assert!(!back.is_shown(View::Terminal) && !back.is_hidden(View::Terminal));
    }

    #[test]
    fn first_opening_folds_the_zones_with_nothing_to_show() {
        for file in [None, Some(json!({})), Some(json!([1]))] {
            assert_eq!(Arrangement::from_file(file.as_ref()), None);
        }
        let first = Arrangement::first(COMFORTABLE);
        assert!(first.is_shown(View::Editor) && first.is_shown(View::Files));
        assert!(!first.is_zone_shown(RIGHT) && !first.is_zone_shown(BOTTOM));
        for view in View::ALL {
            assert!(!first.is_hidden(view), "{view:?}");
        }
        // Repliées, pas retirées : une fois enregistrée, elle revient telle quelle.
        assert_eq!(Arrangement::from_file(Some(&saved(&first))), Some(first));
    }

    #[test]
    fn hidden_views_return_to_their_place() {
        let mut arrangement = Arrangement::default();
        arrangement.hide(View::Changes);
        assert_eq!(
            arrangement.views(LEFT),
            [View::Files, View::Search, View::History, View::Tasks]
        );
        assert!(arrangement.is_shown(View::Files));
        arrangement.left.open = false;
        arrangement.show(View::Changes);
        assert!(arrangement.is_shown(View::Changes));
        assert_eq!(arrangement.views(LEFT)[2], View::Changes);

        // Le dernier panneau d'une zone la vide, sans la refermer.
        arrangement.hide(View::Claude);
        assert!(!arrangement.is_zone_shown(RIGHT));
        arrangement.show(View::Claude);
        assert!(arrangement.is_shown(View::Claude));
    }

    #[test]
    fn hidden_editor_gives_its_place_to_a_shown_zone() {
        let mut arrangement = Arrangement::default();
        assert_eq!(arrangement.fill(), None);
        arrangement.hide(View::Editor);
        assert_eq!(arrangement.fill(), Some(RIGHT));
        arrangement.right.open = false;
        assert_eq!(arrangement.fill(), Some(LEFT));
        arrangement.left.open = false;
        assert_eq!(arrangement.fill(), Some(BOTTOM));
        arrangement.bottom.open = false;
        assert_eq!(arrangement.fill(), None);
        arrangement.show(View::Editor);
        assert_eq!(arrangement.center, Arrangement::default().center);
    }

    #[test]
    fn damaged_or_older_files_give_a_complete_arrangement() {
        let mut file = saved(&Arrangement::default());
        file["native"]["left"]["tree"] =
            json!({ "tabs": { "views": ["files", "files", "claude", "futur"], "active": 9 } });
        file["native"]["left"]["size"] = json!(-4);
        file["native"]["hidden"] = json!([{ "view": "futur", "zone": "left" }]);
        let found = Arrangement::from_file(Some(&file)).unwrap();
        for view in View::ALL {
            assert!(!found.is_hidden(view), "{view:?}");
        }
        assert_eq!(found.left.size, 100.);
        // Dans deux zones : la première lue la garde.
        assert_eq!(found.place(View::Claude), Some(LEFT));
        assert!(found.is_shown(View::Files));

        file["native"]["version"] = json!(99);
        assert_eq!(
            Arrangement::from_file(Some(&file)),
            None,
            "version inconnue"
        );
    }

    /// Fichier enregistré avant que la recherche ne soit une vue.
    #[test]
    fn a_layout_without_the_search_view_is_still_read() {
        let mut file = saved(&Arrangement::default());
        let left = json!({ "tabs": { "views": ["files", "changes", "tasks"], "active": 2 } });
        file["native"]["left"]["tree"] = left;
        file["native"]["hidden"] = json!([{ "view": "history", "zone": "left", "index": 2 }]);
        let found = Arrangement::from_file(Some(&file)).unwrap();
        let views = [View::Files, View::Changes, View::Tasks, View::Search];
        assert_eq!(found.views(LEFT), views);
        assert!(found.is_shown(View::Tasks) && !found.is_shown(View::Search));
        assert!(found.is_hidden(View::History));

        // Volet de gauche vidé : la nouvelle vue ne le rouvre pas.
        file["native"]["left"]["tree"] = Value::Null;
        file["native"]["hidden"] = json!(
            ["files", "changes", "history", "tasks"].map(|v| json!({ "view": v, "zone": "left" }))
        );
        let mut found = Arrangement::from_file(Some(&file)).unwrap();
        assert!(!found.is_zone_shown(LEFT) && !found.is_hidden(View::Search));
        found.show(View::Search);
        assert!(found.is_shown(View::Search));
    }

    #[test]
    fn a_view_uncovered_by_a_neighbour_was_not_chosen() {
        let mut before = Arrangement::default();
        before.show(View::Changes);
        let mut chosen = before.clone();
        chosen.show(View::History);
        assert!(before.tab_chosen(&chosen, View::History));
        let mut moved = before.clone();
        moved.move_to(View::Changes, RIGHT);
        let shown = |view: &View| moved.is_shown(*view) && !before.is_shown(*view);
        assert!(View::ALL.iter().any(shown), "un voisin prend la place");
        for view in View::ALL {
            assert!(!before.tab_chosen(&moved, view), "{view:?}");
        }
    }

    #[test]
    fn tauri_layout_is_taken_over() {
        let file = json!({
            "left": 300, "right": 500, "bottom": 200,
            "showLeft": true, "showRight": false, "showBottom": true, "showCenter": false,
            "zones": {
                "left": ["search", "files", "terminal"],
                "right": ["tasks", "claude"],
                "bottom": ["debug", "problems", "history"],
            },
            "hidden": { "files": true, "node": true },
            "collapsed": { "tasks": true },
        });
        let found = Arrangement::from_file(Some(&file)).unwrap();
        // `changes`, absent du fichier, va dans sa zone par défaut.
        assert_eq!(
            found.views(LEFT),
            [View::Search, View::Terminal, View::Changes]
        );
        assert_eq!((found.left.size, found.right.size), (300., 500.));
        assert!(found.is_hidden(View::Files) && found.is_hidden(View::Editor));
        assert_eq!(found.zone_of(View::Files), LEFT);
        assert!(!found.right.open);
        let mut opened = found.clone();
        opened.right.open = true;
        assert!(opened.is_shown(View::Claude) && !opened.is_shown(View::Tasks));
        assert_eq!(found.fill(), Some(LEFT));
    }

    #[test]
    fn splits_survive_and_lone_children_collapse() {
        let split = |children: Value| {
            let mut file = saved(&Arrangement::default());
            file["native"]["left"]["tree"] =
                json!({ "split": { "vertical": true, "sizes": [10.0], "children": children } });
            Arrangement::from_file(Some(&file))
                .unwrap()
                .left
                .tree
                .unwrap()
        };
        let tabs = |views: &[&str]| json!({ "tabs": { "views": views } });
        let both = split(json!([
            tabs(&["files", "tasks"]),
            tabs(&["changes", "history"])
        ]));
        assert_eq!(
            both,
            Tree::Split {
                vertical: true,
                sizes: vec![10., SLOT],
                children: vec![
                    // Ajoutée depuis : à la suite du premier groupe.
                    Tree::tabs([View::Files, View::Tasks, View::Search]),
                    Tree::tabs([View::Changes, View::History]),
                ],
            }
        );
        assert!(matches!(
            split(json!([tabs(&["files"]), tabs(&["futur"])])),
            Tree::Tabs { .. }
        ));
    }
}
