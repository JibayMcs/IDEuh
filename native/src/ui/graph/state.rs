//! État d'un graphe ouvert, sans affichage : disposition, caméra, sélection, gestes et édition.
//! Les règles (qui se modifie, quel lien est permis, où se placent les cartes) sont celles du
//! cœur, `ideuh_core::graph_model` ; ici, elles sont appliquées aux gestes de l'utilisateur.
//!
//! Trois repères : l'écran (relatif au coin haut gauche du canevas, en pixels), le monde
//! (coordonnées enregistrées des cartes) et la carte.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use ideuh_core::graph_model::edit::{self, EditNode, LinkRefusal, Positions};
use ideuh_core::graph_model::layout::{
    Dir, EdgeEnds, EdgePorts, Endpoint, Endpoints, Layout, LayoutInput, LayoutOptions, MERGE,
    NODE_H, NODE_W, OBJECTIVE, Placed, Spacing, edge_ends, edge_shape, layout_graph,
};
use ideuh_core::graph_model::selection::{
    CardBox, Rect, moved_group, nodes_in_rect, rect_between, snap_to, snapped_offset, toggle_id,
};
use ideuh_core::graph_model::tab_status::{GraphTabState, graph_tab_state};
use ideuh_core::integration::RunStatus;
use ideuh_core::media::MediaItem;
use ideuh_core::orchestrator::{
    Graph, GraphNode, GraphStatus, Landing, NodeKind, NodeState, NodeWarning, Planned,
};

use ideuh_core::scheduler::{added_by_ideuh, corrected_node};

pub use super::camera::{At, Camera};
use super::camera::{FIT_MIN, TITLE_SIZE, ZOOM_MAX, read_zoom, readable_zoom, touches};
use super::links::{self, Anchor, FileLink, Step, Zones};
use super::view::{CardView, Look, SavedView};

/// Pas de la grille sur laquelle une carte déplacée s'aligne.
const GRID: f64 = 8.;
/// Déplacement, en pixels, au-delà duquel un appui sur une carte la déplace.
const DRAG_THRESHOLD: f64 = 3.;
/// Distance, en pixels, à laquelle un clic attrape un lien.
const LINK_REACH: f64 = 7.;
/// Taille d'une carte dépliée, sans ses vignettes.
pub const NODE_H_OPEN: f64 = 184.;
/// Largeur de l'objectif et de la fusion : des repères, plus étroits qu'une tâche.
const END_W: f64 = 132.;
/// Tailles permises d'une carte, sans ses vignettes.
const MIN_SIZE: At = (200., NODE_H);
const MAX_SIZE: At = (640., 520.);
/// Coin d'une carte qui la redimensionne.
pub const GRIP: f64 = 12.;
/// Chevron qui déplie une carte : distance au bord droit, au bas du corps, et côté.
const FOLD: (f64, f64) = (24., 28.);
pub const FOLD_SIDE: f64 = 13.;
/// Hauteur de l'étiquette d'un lien de fichiers.
pub const LABEL_H: f64 = 16.;

/// Hauteur que la bande de vignettes ajoute à une carte.
pub const THUMBS_H: f64 = 48.;
pub const THUMB_W: f64 = 50.;
pub const THUMB_H: f64 = 38.;
/// Sous ce zoom, un titre ferait moins de 9 pixels : la carte n'est plus qu'une silhouette, avec
/// l'icône de son état et son identifiant. Ses vignettes et ses outils ne se cliquent plus.
pub const OVERVIEW_ZOOM: f64 = 0.7;
/// Vignettes montrées sur une carte ; les suivantes sont comptées.
pub const THUMBS: usize = 4;
/// Rayon de la poignée d'où se tire un lien.
pub const HANDLE_R: f64 = 6.;

/// Lien entre deux cartes, prêt à dessiner (coordonnées du monde).
#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub from: String,
    pub to: String,
    pub ends: EdgeEnds,
    pub steps: Vec<Step>,
}

impl Link {
    fn distance(&self, at: At) -> f64 {
        let points = links::flatten(&self.steps);
        let pairs = points.windows(2);
        pairs.fold(f64::MAX, |best, pair| {
            best.min(segment_distance(at, pair[0], pair[1]))
        })
    }
}

/// Lien entre deux nœuds qui partagent des fichiers, prêt à dessiner.
#[derive(Debug, Clone, PartialEq)]
pub struct FileArc {
    pub link: FileLink,
    pub steps: [Step; 2],
    pub label: String,
    /// Étiquette : coin haut gauche et largeur ; sa hauteur est [`LABEL_H`].
    pub at: At,
    pub w: f64,
}

fn segment_distance(p: At, a: At, b: At) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length = dx * dx + dy * dy;
    let t = if length == 0. {
        0.
    } else {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / length).clamp(0., 1.)
    };
    (p.0 - a.0 - t * dx).hypot(p.1 - a.1 - t * dy)
}

/// Ce qui se trouve sous le pointeur.
#[derive(Debug, Clone, PartialEq)]
pub enum Hit {
    /// Poignée d'où se tire un lien.
    Handle(String),
    /// Poignée d'entrée : le lien se tire à l'envers, jusqu'au nœud à attendre.
    Entry(String),
    /// Vignette d'une carte, par son rang.
    Thumb(String, usize),
    /// Chevron qui déplie ou replie une carte.
    Fold(String),
    /// Coin qui redimensionne une carte.
    Grip(String),
    /// Carte d'un nœud, de l'objectif ou de la fusion.
    Card(String),
    Link(String, String),
    Nothing,
}

impl Hit {
    /// La carte touchée, quelle qu'en soit la partie.
    fn card(self) -> Option<String> {
        match self {
            Self::Handle(id)
            | Self::Entry(id)
            | Self::Thumb(id, _)
            | Self::Fold(id)
            | Self::Grip(id)
            | Self::Card(id) => Some(id),
            Self::Link(..) | Self::Nothing => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Gesture {
    /// Défilement : position du pointeur au dernier mouvement.
    Pan { last: At, moved: bool },
    Cards {
        grabbed: String,
        /// Position du pointeur à l'appui, à l'écran.
        from: At,
        /// Positions de départ, la carte saisie en premier.
        starts: Vec<(String, f64, f64)>,
        moved: bool,
    },
    /// Rectangle de sélection, dans le monde.
    Band { from: At, to: At, base: Vec<String> },
    /// Lien tiré depuis une poignée jusqu'au pointeur, dans le monde.
    Link { from: String, to: At },
    /// Lien tiré à l'envers, depuis la poignée d'entrée de `node` jusqu'au pointeur.
    Entry { node: String, to: At },
    /// Carte redimensionnée par son coin.
    Size {
        id: String,
        /// Position du pointeur à l'appui, à l'écran.
        from: At,
        /// Taille à l'appui, sans les vignettes.
        start: At,
        before: CardView,
        moved: bool,
    },
}

/// Ce que l'utilisateur a changé et qu'il faut enregistrer.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Positions(Positions),
    /// Nœuds ou liens : le graphe entier est enregistré.
    Structure,
}

/// Pourquoi une modification est refusée.
#[derive(Debug, Clone, PartialEq)]
pub enum Refusal {
    Link {
        reason: LinkRefusal,
        from: String,
        to: String,
    },
    /// Nœud déjà démarré.
    Locked(String),
}

/// Avancement d'un graphe.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Progress {
    pub merged: usize,
    pub total: usize,
    pub active: usize,
    /// Nœuds qui attendent l'utilisateur.
    pub blocked: usize,
}

/// La dernière intercalation, que Ctrl+Z reprend tant que rien d'autre n'a changé.
struct Undo {
    before: Vec<EditNode>,
    after: Vec<EditNode>,
    /// Place choisie pour la fusion, avant.
    merge: (Option<f64>, Option<f64>),
}

/// Même nœud, à l'arrondi et à l'ordre des dépendances près : un enregistrement peut les changer.
fn same(a: &EditNode, b: &EditNode) -> bool {
    let near = |a: Option<f64>, b: Option<f64>| match (a, b) {
        (Some(a), Some(b)) => (a - b).abs() < 0.01,
        (a, b) => a == b,
    };
    let content = |n: &EditNode| {
        let mut n = n.clone();
        (n.x, n.y) = (None, None);
        n.task.depends.sort();
        n
    };
    near(a.x, b.x) && near(a.y, b.y) && content(a) == content(b)
}

fn overlaps(a: &CardBox, b: &CardBox) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

/// Descend un nœud posé jusqu'à ce qu'il ne recouvre plus aucune carte, puis l'y compte.
fn clear_of(node: &mut EditNode, taken: &mut Vec<CardBox>) {
    let (Some(x), Some(mut y)) = (node.x, node.y) else {
        return;
    };
    let over = |c: &&CardBox, y: f64| {
        x < c.x + c.w && c.x < x + NODE_W && y < c.y + c.h && c.y < y + NODE_H
    };
    while let Some(card) = taken.iter().find(|c| over(c, y)) {
        y = ((card.y + card.h + 2. * GRID) / GRID).ceil() * GRID;
    }
    node.y = Some(y);
    taken.push(CardBox {
        id: node.task.id.clone(),
        x,
        y,
        w: NODE_W,
        h: NODE_H,
    });
}

pub fn is_end(id: &str) -> bool {
    id == OBJECTIVE || id == MERGE
}

/// Taille permise d'une carte, sans ses vignettes.
fn allowed(id: &str, (w, h): At) -> At {
    let least = if is_end(id) { END_W } else { MIN_SIZE.0 };
    (w.clamp(least, MAX_SIZE.0), h.clamp(MIN_SIZE.1, MAX_SIZE.1))
}

fn rect(card: &CardBox) -> Rect {
    Rect {
        x1: card.x,
        y1: card.y,
        x2: card.x + card.w,
        y2: card.y + card.h,
    }
}

/// Le nœud attend une décision de l'utilisateur.
fn waits(state: NodeState) -> bool {
    matches!(state, NodeState::Blocked | NodeState::Failed)
}

pub struct Board {
    graph: Graph,
    /// Rang de chaque nœud dans `graph.nodes`, reconstruit à chaque changement du graphe.
    index: HashMap<String, usize>,
    /// Nœuds tels que le cœur les a enregistrés : lui seul sait ce qui a changé ailleurs depuis.
    saved: Vec<EditNode>,
    /// Nœuds à la dernière lecture : ce à quoi « Abandonner » revient.
    server: Vec<GraphNode>,
    /// Modifications d'un graphe en cours qui attendent « Appliquer ».
    unapplied: bool,
    /// Compte les modifications des nœuds : dit s'il y en a eu pendant un enregistrement.
    revision: u64,
    /// Change avec les nœuds ou les réglages, d'où que vienne le changement : ce qui en découle
    /// n'est refait qu'alors.
    version: u64,
    /// Cartes à dessiner, refaites quand la disposition ou la sélection change.
    cards: Vec<CardBox>,
    errors: Vec<String>,
    warnings: Vec<NodeWarning>,
    invalid: BTreeSet<String>,
    media: HashMap<String, Vec<MediaItem>>,
    look: Look,
    /// Tailles et dépliage choisis, et places de l'objectif et de la fusion : propres à cet
    /// affichage.
    views: BTreeMap<String, CardView>,
    /// Compte les changements de la vue à enregistrer.
    view_revision: u64,
    /// Caméra reprise d'une session précédente, pas encore vérifiée.
    restored: bool,
    /// Nœuds qui partagent des fichiers, et ce dont ils ont été déduits.
    shared: Vec<FileLink>,
    zones: Vec<Zones>,
    arcs: Vec<FileArc>,
    layout: Layout,
    links: Vec<Link>,
    camera: Option<Camera>,
    /// Taille du canevas, en pixels : la dernière qui n'était pas nulle.
    size: At,
    /// Taille du texte de l'interface : elle donne le zoom de lecture.
    text: f64,
    /// Vue posée par « Lecture », et celle d'avant, où la redemander ramène.
    back: Option<(Camera, Camera)>,
    selected: Vec<String>,
    selected_link: Option<(String, String)>,
    gesture: Option<Gesture>,
    /// Lien où la carte tenue s'intercale si elle est lâchée là.
    target: Option<(String, String)>,
    undo: Option<Undo>,
    editing: bool,
    /// Projet piloté par une autre instance : on regarde, sans rien changer.
    read_only: bool,
}

impl Board {
    pub fn new(planned: Planned) -> Self {
        let mut board = Self {
            saved: edit::editable(&planned.graph.nodes),
            server: planned.graph.nodes.clone(),
            unapplied: false,
            revision: 0,
            version: 0,
            cards: Vec::new(),
            errors: planned.errors,
            warnings: planned.warnings,
            graph: planned.graph,
            index: HashMap::new(),
            invalid: BTreeSet::new(),
            media: HashMap::new(),
            look: Look::default(),
            views: BTreeMap::new(),
            view_revision: 0,
            restored: false,
            shared: Vec::new(),
            zones: Vec::new(),
            arcs: Vec::new(),
            layout: layout_graph(&[], &LayoutOptions::default()),
            links: Vec::new(),
            camera: None,
            size: (0., 0.),
            text: TITLE_SIZE,
            back: None,
            selected: Vec::new(),
            selected_link: None,
            gesture: None,
            target: None,
            undo: None,
            editing: false,
            read_only: false,
        };
        board.refresh();
        board
    }

    /// Reprend le graphe tel que le cœur l'a enregistré. Vue, sélection et modifications pas encore
    /// appliquées sont gardées.
    pub fn apply(&mut self, mut planned: Planned) {
        self.server = planned.graph.nodes.clone();
        if self.unapplied {
            let graph = &mut planned.graph;
            (graph.nodes, self.saved) =
                edit::with_local_edits(graph.status, &graph.nodes, &self.graph.nodes, &self.saved);
        } else {
            self.saved = edit::editable(&planned.graph.nodes);
        }
        self.graph = planned.graph;
        self.errors = planned.errors;
        // Une simple relecture ne connaît pas les champs refusés au dernier enregistrement.
        if !planned.warnings.is_empty() {
            self.warnings = planned.warnings;
        }
        self.refresh();
    }

    /// Nœuds d'où partent les modifications pas encore enregistrées.
    pub fn saved(&self) -> &[EditNode] {
        &self.saved
    }

    /// Ces nœuds sont enregistrés, alors que d'autres modifications ont suivi.
    pub fn rebase(&mut self, saved: Vec<EditNode>) {
        self.saved = saved;
    }

    pub fn unapplied(&self) -> bool {
        self.unapplied
    }

    /// Le cœur a retenu un enregistrement automatique, le graphe étant en cours : ces modifications
    /// attendent « Appliquer ».
    pub fn hold(&mut self) {
        self.unapplied = true;
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    /// Tout ce qui était en attente est enregistré.
    pub fn applied(&mut self) {
        if std::mem::take(&mut self.unapplied) {
            self.warnings.clear();
        }
    }

    /// « Abandonner » : revient au graphe du cœur.
    pub fn discard(&mut self) {
        if std::mem::take(&mut self.unapplied) {
            self.graph.nodes = self.server.clone();
            self.saved = edit::editable(&self.server);
            self.warnings.clear();
            self.refresh();
        }
    }

    /// À appeler après tout changement des nœuds.
    fn refresh(&mut self) {
        self.version += 1;
        self.index = self
            .graph
            .nodes
            .iter()
            .enumerate()
            .map(|(rank, node)| (node.id.clone(), rank))
            .collect();
        let ids: Vec<String> = self.graph.nodes.iter().map(|n| n.id.clone()).collect();
        self.invalid = edit::invalid_nodes(&self.errors, &ids);
        self.selected.retain(|id| is_end(id) || ids.contains(id));
        let linked = |(from, to): &(String, String)| {
            let target = self.graph.nodes.iter().find(|n| n.id == *to);
            is_end(from) || is_end(to) || target.is_some_and(|n| n.depends.contains(from))
        };
        self.selected_link = self.selected_link.take().filter(linked);
        self.editing &= self.can_edit();
        let zones: Vec<Zones> = self.graph.nodes.iter().map(Zones::of).collect();
        if zones != self.zones {
            self.shared = links::file_links(&zones);
            self.zones = zones;
        }
        self.relayout();
        // Un lien de l'objectif ou de la fusion n'existe que dans la disposition.
        let drawn = |(from, to): &(String, String)| {
            self.links
                .iter()
                .any(|link| link.from == *from && link.to == *to)
        };
        self.selected_link = self.selected_link.take().filter(drawn);
    }

    fn relayout(&mut self) {
        let input: Vec<LayoutInput> = self
            .graph
            .nodes
            .iter()
            .map(|n| LayoutInput {
                id: n.id.clone(),
                depends: n.depends.clone(),
                shutdown: (n.kind == NodeKind::Shutdown).then_some(n.power_off.after_merge),
                x: n.x,
                y: n.y,
                w: Some(self.body(&n.id).0),
                h: Some(self.height(&n.id)),
            })
            .collect();
        let end = |id: &str| {
            let view = self.views.get(id).copied().unwrap_or_default();
            let (w, h) = self.body(id);
            let at = view.x.zip(view.y);
            Some(Endpoint {
                w,
                h,
                x: at.map(|at| at.0),
                y: at.map(|at| at.1),
            })
        };
        let options = LayoutOptions {
            endpoints: Endpoints {
                objective: end(OBJECTIVE),
                merge: end(MERGE),
            },
            dir: self.look.dir(),
            spacing: self.look.spacing(),
        };
        self.layout = layout_graph(&input, &options);
        if let Some(placed) = self.place_added(&input) {
            self.layout = layout_graph(&placed, &options);
        }
        self.relink();
        self.recard();
    }

    /// Écart entre deux couches, puis entre deux cartes d'une couche : ceux de la disposition
    /// automatique.
    fn gaps(&self) -> At {
        let wide = if self.look.spacing() == Spacing::Wide {
            1.8
        } else {
            1.
        };
        let (gap, side) = if self.look.dir() == Dir::Tb {
            (56., 28.)
        } else {
            (72., 22.)
        };
        (gap * wide, side * wide)
    }

    /// Les nœuds qu'IDEuh ajoute n'ont pas de place enregistrée. Parmi des cartes placées, chacun
    /// se pose après ce qu'il attend, centré en travers, sans recouvrir aucune carte ; une
    /// correction se pose avant le nœud qu'elle corrige. `None` : la disposition automatique suffit.
    fn place_added(&self, input: &[LayoutInput]) -> Option<Vec<LayoutInput>> {
        let chosen = |n: &GraphNode| n.x.is_some() && n.y.is_some();
        let nodes = &self.graph.nodes;
        let mut pending: Vec<&GraphNode> = nodes
            .iter()
            .filter(|n| !chosen(n) && added_by_ideuh(&n.task))
            .collect();
        let among_chosen = nodes.iter().any(|n| chosen(n) && !added_by_ideuh(&n.task));
        if pending.is_empty() || !among_chosen {
            return None;
        }

        let down = self.look.dir() == Dir::Tb;
        let (gap, side) = self.gaps();
        // Le long des liens, et en travers.
        let main = |c: &CardBox| if down { c.y } else { c.x };
        let cross = |c: &CardBox| if down { c.x } else { c.y };
        let len = |c: &CardBox| if down { c.h } else { c.w };
        let breadth = |c: &CardBox| if down { c.w } else { c.h };
        let boxed = |p: &Placed| CardBox {
            id: p.id.clone(),
            x: p.x,
            y: p.y,
            w: self.body(&p.id).0,
            h: self.height(&p.id),
        };

        // Les cartes déjà en place. L'objectif et la fusion suivent les autres, sauf placés à la
        // main ; une extinction d'après la fusion la suit.
        let waiting: HashSet<&str> = pending.iter().map(|n| n.id.as_str()).collect();
        let follows = |id: &str| {
            if is_end(id) {
                return self.views.get(id).is_none_or(|v| v.x.is_none());
            }
            self.node(id).is_some_and(|n| {
                n.kind == NodeKind::Shutdown && n.power_off.after_merge && !chosen(n)
            })
        };
        let mut taken: BTreeMap<String, CardBox> = self
            .layout
            .nodes
            .values()
            .filter(|p| !waiting.contains(p.id.as_str()) && !follows(&p.id))
            .map(|p| (p.id.clone(), boxed(p)))
            .collect();

        // Le nœud corrigé, et ce qu'il attendait avant ses corrections.
        let target = |node: &GraphNode| {
            let target = self.node(corrected_node(&node.id)?)?;
            let before: Vec<&str> = target
                .depends
                .iter()
                .filter(|d| corrected_node(d) != Some(target.id.as_str()))
                .map(String::as_str)
                .collect();
            Some((target.id.as_str(), before))
        };

        let mut spots: HashMap<&str, At> = HashMap::new();
        while !pending.is_empty() {
            let todo: HashSet<&str> = pending.iter().map(|n| n.id.as_str()).collect();
            let ready = |node: &&GraphNode| match target(node) {
                Some((id, before)) => {
                    !todo.contains(id) || before.iter().all(|d| !todo.contains(d))
                }
                None => node.depends.iter().all(|d| !todo.contains(d.as_str())),
            };
            let rank = pending.iter().position(ready).unwrap_or(0);
            let node = pending.remove(rank);
            let mut card = boxed(&self.layout.nodes[&node.id]);
            let target = target(node);
            let corrected = target.as_ref().and_then(|(id, _)| taken.get(*id));
            let spot = if let Some(next) = corrected {
                Some((main(next) - gap - len(&card), cross(next)))
            } else {
                let awaited: Vec<&str> = match target {
                    Some((_, before)) => before,
                    None => node.depends.iter().map(String::as_str).collect(),
                };
                let awaited: Vec<&CardBox> = awaited.iter().filter_map(|d| taken.get(*d)).collect();
                let end = awaited.iter().map(|c| main(c) + len(c));
                let end = end.fold(f64::NEG_INFINITY, f64::max);
                #[allow(clippy::cast_precision_loss)]
                let count = awaited.len() as f64;
                let centers = awaited.iter().map(|c| cross(c) + breadth(c) / 2.);
                let middle = centers.sum::<f64>() / count;
                (!awaited.is_empty()).then(|| (end + gap, middle - breadth(&card) / 2.))
            };
            if let Some((along, across)) = spot {
                (card.x, card.y) = if down {
                    (across, along)
                } else {
                    (along, across)
                };
            }
            // La place est prise : la carte glisse en travers jusqu'à la première libre.
            while let Some(over) = taken.values().find(|c| overlaps(c, &card)) {
                let past = cross(over) + breadth(over) + side;
                *(if down { &mut card.x } else { &mut card.y }) = past;
            }
            spots.insert(&node.id, (card.x, card.y));
            taken.insert(node.id.clone(), card);
        }

        let mut placed = input.to_vec();
        for node in &mut placed {
            if let Some(&(x, y)) = spots.get(node.id.as_str()) {
                (node.x, node.y) = (Some(x), Some(y));
            }
        }
        Some(placed)
    }

    /// Attaches des liens : elles s'étalent sur le bord des cartes, dans l'ordre de l'autre bout,
    /// pour que les liens se croisent le moins possible.
    fn relink(&mut self) {
        let edges = &self.layout.edges;
        let mut outs: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut ins: HashMap<&str, Vec<&str>> = HashMap::new();
        for edge in edges {
            outs.entry(&edge.from).or_default().push(&edge.to);
            ins.entry(&edge.to).or_default().push(&edge.from);
        }
        let (dir, style) = (self.look.dir(), self.look.style());
        let across = |p: &Placed| if dir == Dir::Tb { p.x } else { p.y };
        let rank_of = |id: &str| self.layout.nodes.get(id).map_or(0., across);
        for list in outs.values_mut().chain(ins.values_mut()) {
            list.sort_by(|a, b| rank_of(a).total_cmp(&rank_of(b)));
        }
        // Chaque source d'une couche a sa voie entre deux couches : les liens à angles droits ne se
        // recouvrent pas.
        let mut lanes: HashMap<usize, Vec<&str>> = HashMap::new();
        for edge in edges {
            let layer = self.layout.nodes.get(&edge.from).map_or(0, |p| p.layer);
            let sources = lanes.entry(layer).or_default();
            if !sources.contains(&edge.from.as_str()) {
                sources.push(&edge.from);
            }
        }
        let rank = |list: &[&str], id: &str| {
            let at = list.iter().position(|other| *other == id).unwrap_or(0);
            u32::try_from(at).unwrap_or(0)
        };
        let count = |list: &[&str]| u32::try_from(list.len()).unwrap_or(1);
        self.links = edges
            .iter()
            .filter_map(|edge| {
                let a = self.layout.nodes.get(&edge.from)?;
                let b = self.layout.nodes.get(&edge.to)?;
                let (o, i) = (&outs[edge.from.as_str()], &ins[edge.to.as_str()]);
                let ports = EdgePorts {
                    out: rank(o, &edge.to),
                    outs: count(o),
                    input: rank(i, &edge.from),
                    ins: count(i),
                };
                let size = |id: &str| (self.body(id).0, self.height(id));
                let ends = edge_ends(
                    (a.x, a.y),
                    size(&edge.from),
                    (b.x, b.y),
                    size(&edge.to),
                    ports,
                    dir,
                );
                let sources = &lanes[&a.layer];
                let within = f64::from(ports.out + 1) / f64::from(ports.outs + 1);
                let lane = (f64::from(rank(sources, &edge.from)) + within)
                    / f64::from(count(sources).max(1));
                Some(Link {
                    from: edge.from.clone(),
                    to: edge.to.clone(),
                    ends,
                    steps: links::parse_path(&edge_shape(&ends, style, dir, lane)),
                })
            })
            .collect();
        self.arcs = if self.look.files {
            self.shared.iter().filter_map(|l| self.arc(l)).collect()
        } else {
            Vec::new()
        };
    }

    fn arc(&self, link: &FileLink) -> Option<FileArc> {
        let anchor = |id: &str| {
            let placed = self.layout.nodes.get(id)?;
            Some(Anchor {
                at: (placed.x, placed.y),
                size: (self.body(id).0, self.height(id)),
                layer: placed.layer,
            })
        };
        let (steps, middle) = links::arc(anchor(&link.a)?, anchor(&link.b)?, self.look.dir());
        let label = link.label();
        let letters = u32::try_from(label.chars().count()).unwrap_or(u32::MAX);
        // Largeur estimée : l'étiquette se touche du pointeur sans rien savoir de la police.
        let w = (24. + f64::from(letters) * 6.4).min(130.);
        Some(FileArc {
            link: link.clone(),
            steps,
            label,
            at: (middle.0 - w / 2., middle.1 - LABEL_H / 2.),
            w,
        })
    }

    // -----------------------------------------------------------------------
    // Lecture
    // -----------------------------------------------------------------------

    pub fn graph(&self) -> &Graph {
        &self.graph
    }

    pub fn node(&self, id: &str) -> Option<&GraphNode> {
        let rank = *self.index.get(id)?;
        self.graph.nodes.get(rank).filter(|n| n.id == id)
    }

    pub fn errors(&self) -> &[String] {
        &self.errors
    }

    pub fn warnings(&self) -> &[NodeWarning] {
        &self.warnings
    }

    pub fn forget_warnings(&mut self) {
        self.warnings.clear();
    }

    pub fn is_invalid(&self, id: &str) -> bool {
        self.invalid.contains(id)
    }

    pub fn links(&self) -> &[Link] {
        &self.links
    }

    pub fn camera(&self) -> Option<Camera> {
        self.camera
    }

    pub fn gesture(&self) -> Option<&Gesture> {
        self.gesture.as_ref()
    }

    /// Nœuds sélectionnés, dans l'ordre où ils l'ont été.
    pub fn selected(&self) -> &[String] {
        &self.selected
    }

    pub fn selected_link(&self) -> Option<&(String, String)> {
        self.selected_link.as_ref()
    }

    /// Lien sélectionné qui peut se retirer : ceux de l'objectif et de la fusion suivent des autres.
    /// Celui de la fusion vers une extinction, lui, se retire.
    pub fn removable_link(&self) -> Option<&(String, String)> {
        let link = self.selected_link.as_ref();
        link.filter(|(from, to)| !is_end(to) && (from == MERGE || !is_end(from)))
    }

    fn is_shutdown(&self, id: &str) -> bool {
        self.node(id).is_some_and(|n| n.kind == NodeKind::Shutdown)
    }

    /// Des liens peuvent partir de cette carte : rien ne suit une extinction, et seules les
    /// extinctions suivent la fusion.
    pub fn has_exit(&self, id: &str) -> bool {
        match id {
            OBJECTIVE => false,
            MERGE => self
                .graph
                .nodes
                .iter()
                .any(|n| n.kind == NodeKind::Shutdown),
            _ => !self.is_shutdown(id),
        }
    }

    /// Lien où la carte tenue va s'intercaler.
    pub fn insertion(&self) -> Option<&(String, String)> {
        self.target.as_ref()
    }

    pub fn editing(&self) -> bool {
        self.editing
    }

    pub fn read_only(&self) -> bool {
        self.read_only
    }

    /// Le cœur accepte de modifier ce graphe, et cette instance le pilote. Sur un graphe en cours,
    /// les modifications attendent « Appliquer » (voir [`Board::unapplied`]).
    pub fn can_edit(&self) -> bool {
        !self.read_only && edit::can_edit(self.graph.status)
    }

    /// Ce nœud peut encore changer : ni démarré, ni lancé par l'ordonnanceur (règle du cœur).
    pub fn node_editable(&self, id: &str) -> bool {
        let editable = |n: &GraphNode| edit::node_editable(self.graph.status, n.state, n.launched);
        self.can_edit() && self.node(id).is_some_and(editable)
    }

    pub fn media(&self, node: &str) -> &[MediaItem] {
        self.media.get(node).map_or(&[], Vec::as_slice)
    }

    pub fn tab_state(&self) -> GraphTabState {
        let states: Vec<NodeState> = self.graph.nodes.iter().map(|n| n.state).collect();
        graph_tab_state(Some(self.graph.status), &states)
    }

    /// Ce nœud est connu du cœur : un nœud ajouté ici et pas encore enregistré ne l'est pas.
    pub fn known(&self, id: &str) -> bool {
        self.server.iter().any(|n| n.id == id)
    }

    /// Avancement d'après les nœuds du cœur : ceux ajoutés ou supprimés ici sans être enregistrés
    /// n'y changent rien.
    pub fn progress(&self) -> Progress {
        let count = |check: fn(NodeState) -> bool| {
            let nodes = self.steps();
            nodes.filter(|n| check(n.state)).count()
        };
        Progress {
            // La règle du cœur, comme dans la liste des graphes.
            merged: count(NodeState::counts_as_merged),
            total: self.steps().count(),
            active: count(NodeState::is_active),
            blocked: count(waits),
        }
    }

    /// Nœuds du cœur qui comptent dans l'avancement : les extinctions n'en sont pas.
    fn steps(&self) -> impl Iterator<Item = &GraphNode> {
        self.server.iter().filter(|n| n.kind != NodeKind::Shutdown)
    }

    /// Runs du graphe encore à relire et à fusionner.
    pub fn open_landings(&self) -> impl Iterator<Item = &Landing> {
        let landings = self.graph.landings.iter();
        landings.filter(|landing| landing.status == RunStatus::Open)
    }

    /// Taille d'une carte sans ses vignettes : celle choisie à la main, sinon selon son dépliage.
    pub fn body(&self, id: &str) -> At {
        let view = self.views.get(id).copied().unwrap_or_default();
        let h = if view.open { NODE_H_OPEN } else { NODE_H };
        let w = if is_end(id) { END_W } else { NODE_W };
        (view.w.unwrap_or(w), view.h.unwrap_or(h))
    }

    /// Hauteur d'une carte, vignettes comprises.
    pub fn height(&self, id: &str) -> f64 {
        let thumbs = if self.media(id).is_empty() {
            0.
        } else {
            THUMBS_H
        };
        self.body(id).1 + thumbs
    }

    pub fn is_open(&self, id: &str) -> bool {
        self.views.get(id).is_some_and(|view| view.open)
    }

    pub fn look(&self) -> Look {
        self.look
    }

    /// Des nœuds partagent des fichiers, que leurs liens soient affichés ou non.
    pub fn shares_files(&self) -> bool {
        !self.shared.is_empty()
    }

    /// Liens de fichiers affichés.
    pub fn arcs(&self) -> &[FileArc] {
        &self.arcs
    }

    /// Lien de fichiers dont l'étiquette est sous le pointeur.
    pub fn arc_at(&self, at: At) -> Option<&FileArc> {
        let (x, y) = self.camera?.to_world(at);
        if self.hit(at) != Hit::Nothing {
            return None;
        }
        self.arcs.iter().rev().find(|arc| {
            x >= arc.at.0 && x <= arc.at.0 + arc.w && y >= arc.at.1 && y <= arc.at.1 + LABEL_H
        })
    }

    /// Cartes à dessiner, dans le monde ; les sélectionnées à la fin, donc au-dessus.
    pub fn cards(&self) -> &[CardBox] {
        &self.cards
    }

    /// Pas de tri : un partage en deux suffit, avec la sélection en ensemble.
    fn recard(&mut self) {
        let picked: HashSet<&str> = self.selected.iter().map(String::as_str).collect();
        let (others, picked): (Vec<CardBox>, Vec<CardBox>) = self
            .cards_unordered()
            .into_iter()
            .partition(|card| !picked.contains(card.id.as_str()));
        self.cards = others.into_iter().chain(picked).collect();
    }

    /// Partie du monde visible dans le canevas.
    pub fn view(&self) -> Option<Rect> {
        Some(self.camera?.view(self.size))
    }

    /// Coin haut gauche du chevron d'une carte.
    pub fn fold_at(&self, card: &CardBox) -> At {
        let (right, bottom) = FOLD;
        let body = self.body(&card.id).1;
        (card.x + card.w - right, card.y + body - bottom)
    }

    /// Carte sous le pointeur, quelle qu'en soit la partie.
    pub fn card_at(&self, at: At) -> Option<String> {
        self.hit(at).card()
    }

    /// Place d'une vignette dans une carte haute de `body` sans elles.
    pub fn thumb_at(body: f64, rank: usize) -> At {
        #[allow(clippy::cast_precision_loss)]
        let rank = rank as f64;
        (12. + rank * (THUMB_W + 4.), body)
    }

    /// Vignettes montrées sur une carte large de `w`.
    pub fn thumbs_shown(&self, id: &str, w: f64) -> usize {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let room = ((w - 16.) / (THUMB_W + 4.)).max(1.) as usize;
        self.media(id).len().min(THUMBS).min(room)
    }

    /// Centre de la poignée d'une carte, du côté d'où partent ses liens.
    pub fn handle_at(&self, card: &CardBox) -> At {
        match self.look.dir() {
            Dir::Lr => (card.x + card.w, card.y + NODE_H / 2.),
            Dir::Tb => (card.x + card.w / 2., card.y + card.h),
        }
    }

    /// Centre de la poignée d'entrée d'une carte, du côté où arrivent ses liens.
    pub fn entry_at(&self, card: &CardBox) -> At {
        match self.look.dir() {
            Dir::Lr => (card.x, card.y + NODE_H / 2.),
            Dir::Tb => (card.x + card.w / 2., card.y),
        }
    }

    pub fn hit(&self, at: At) -> Hit {
        let Some(camera) = self.camera else {
            return Hit::Nothing;
        };
        let (x, y) = camera.to_world(at);
        let cards = self.cards();
        if self.editing {
            // Une poignée reste facile à saisir quand le graphe est petit à l'écran.
            let reach = (HANDLE_R + 3.).max(8. / camera.zoom);
            let near = |(hx, hy): At| (x - hx).hypot(y - hy) <= reach;
            let nodes = || cards.iter().rev().filter(|c| !is_end(&c.id));
            let mut exits = cards.iter().rev().filter(|c| self.has_exit(&c.id));
            if let Some(card) = exits.find(|c| near(self.handle_at(c))) {
                return Hit::Handle(card.id.clone());
            }
            // Un nœud démarré n'attend plus rien : il n'a pas d'entrée à changer.
            let entry = nodes().find(|c| near(self.entry_at(c)) && self.node_editable(&c.id));
            if let Some(card) = entry {
                return Hit::Entry(card.id.clone());
            }
        }
        let inside = |c: &&CardBox| x >= c.x && x <= c.x + c.w && y >= c.y && y <= c.y + c.h;
        if let Some(card) = cards.iter().rev().find(inside) {
            // Les vignettes pas dessinées ne se cliquent pas.
            let small = camera.zoom < OVERVIEW_ZOOM;
            let shown = if small {
                0
            } else {
                self.thumbs_shown(&card.id, card.w)
            };
            let id = card.id.clone();
            let fold = self.fold_at(card);
            let on_fold = x >= fold.0 - 3. && (fold.1 - 5.0..=fold.1 + FOLD_SIDE + 3.).contains(&y);
            let (x, y) = (x - card.x, y - card.y);
            if small {
                return Hit::Card(id);
            }
            if x >= card.w - GRIP && y >= card.h - GRIP {
                return Hit::Grip(id);
            }
            if !is_end(&id) && on_fold {
                return Hit::Fold(id);
            }
            let body = self.body(&id).1;
            let thumb = (0..shown).find(|&rank| {
                let (left, top) = Self::thumb_at(body, rank);
                x >= left && x <= left + THUMB_W && y >= top && y <= top + THUMB_H
            });
            return match thumb {
                Some(rank) => Hit::Thumb(id, rank),
                None => Hit::Card(id),
            };
        }
        let reach = LINK_REACH / camera.zoom;
        let near = |link: &&Link| self.editing && link.distance((x, y)) <= reach;
        match self.links.iter().find(near) {
            Some(link) => Hit::Link(link.from.clone(), link.to.clone()),
            None => Hit::Nothing,
        }
    }

    // -----------------------------------------------------------------------
    // Vue
    // -----------------------------------------------------------------------

    /// Taille du texte de l'interface, avant la première vue.
    pub fn set_text_size(&mut self, text: f64) {
        self.text = text;
    }

    /// Taille du canevas. La première donne la vue d'ouverture ; ensuite, le milieu du monde reste au
    /// milieu, et une carte sélectionnée qu'on voyait ne sort pas de l'écran.
    pub fn resize(&mut self, size: At) {
        if size.0 <= 0. || size.1 <= 0. || (size == self.size && !self.restored) {
            return;
        }
        let selected = self.selected.last().and_then(|id| self.rect_of(id));
        let seen = selected.filter(|card| self.view().is_some_and(|view| touches(*card, view)));
        let before = std::mem::replace(&mut self.size, size);
        let restored = std::mem::take(&mut self.restored);
        let Some(camera) = self.camera else {
            self.open();
            return;
        };
        // Sous un geste, rien ne bouge que ce qu'il déplace.
        if self.gesture.is_some() {
            return;
        }
        // Une vue enregistrée sans la taille de son canevas est reprise telle quelle.
        if before.0 > 0. && before.1 > 0. {
            self.camera = Some(camera.resized(before, size));
            let both =
                |(a, b): (Camera, Camera)| (a.resized(before, size), b.resized(before, size));
            self.back = self.back.map(both);
        }
        if let Some(card) = seen {
            self.camera = self.camera.map(|camera| camera.showing(card, size));
        }
        // Une vue reprise d'un autre écran peut ne plus rien montrer.
        if restored && !self.shows_a_card() {
            self.open();
        }
    }

    fn shows_a_card(&self) -> bool {
        let shown = |view: Rect| self.cards.iter().any(|card| touches(rect(card), view));
        self.view().is_some_and(shown)
    }

    fn rect_of(&self, id: &str) -> Option<Rect> {
        self.cards.iter().find(|card| card.id == id).map(rect)
    }

    /// Cadre de tout le graphe.
    fn world(&self) -> Rect {
        let layout = &self.layout;
        Rect {
            x1: layout.min_x,
            y1: layout.min_y,
            x2: layout.min_x + layout.width,
            y2: layout.min_y + layout.height,
        }
    }

    /// Ce qu'il faut lire d'abord : la sélection, sinon la première décision, sinon le premier nœud
    /// au travail, sinon le début du graphe. « Premier » dans le sens des dépendances.
    fn important(&self) -> &str {
        if let Some(id) = self.selected.last() {
            return id;
        }
        let first = |check: fn(NodeState) -> bool| {
            let nodes = self.graph.nodes.iter().filter(|n| check(n.state));
            nodes.min_by_key(|n| self.layout.nodes.get(&n.id).map_or(usize::MAX, |p| p.layer))
        };
        let found = first(waits).or_else(|| first(NodeState::is_active));
        found.map_or(OBJECTIVE, |node| &node.id)
    }

    /// Première vue : elle n'est pas un choix de l'utilisateur, et ne s'enregistre pas.
    fn open(&mut self) {
        let world = self.world();
        let target = self.rect_of(self.important()).unwrap_or(world);
        self.camera = Some(Camera::opening(target, world, self.size, self.text));
    }

    /// « Tout afficher ».
    pub fn fit(&mut self) {
        self.camera = Some(Camera::overall(self.world(), self.size, 1.));
        self.view_revision += 1;
    }

    /// Les cartes sont à la taille de lecture.
    pub fn is_reading(&self) -> bool {
        let read = read_zoom(self.text);
        self.camera.is_some_and(|c| (c.zoom - read).abs() < 0.005)
    }

    /// « Lecture » : la taille de lecture, autour de ce qu'il faut lire d'abord. Redemandée sans
    /// avoir bougé depuis, elle ramène à la vue d'avant.
    pub fn read(&mut self) {
        let Some(camera) = self.camera else { return };
        self.view_revision += 1;
        if let Some((reading, before)) = self.back.take()
            && reading == camera
        {
            self.camera = Some(before);
            return;
        }
        let world = self.world();
        let target = self.rect_of(self.important()).unwrap_or(world);
        let reading = Camera::around(target, world, self.size, read_zoom(self.text));
        if reading != camera {
            self.back = Some((reading, camera));
            self.camera = Some(reading);
        }
    }

    /// Sélectionne un nœud et le met au milieu, à une taille où il se lit.
    pub fn read_node(&mut self, id: &str) {
        self.select(vec![id.to_string()]);
        if let (Some(camera), Some(card)) = (self.camera, self.rect_of(id)) {
            let zoom = if camera.zoom < readable_zoom(self.text) {
                read_zoom(self.text)
            } else {
                camera.zoom
            };
            self.camera = Some(Camera::around(card, self.world(), self.size, zoom));
            self.view_revision += 1;
        }
    }

    /// Sélectionne un nœud et ne bouge que ce qu'il faut pour le montrer, au même zoom.
    pub fn walk_to(&mut self, id: &str) {
        self.select(vec![id.to_string()]);
        if let (Some(camera), Some(card)) = (self.camera, self.rect_of(id)) {
            let shown = camera.showing(card, self.size);
            if shown != camera {
                self.camera = Some(shown);
                self.view_revision += 1;
            }
        }
    }

    /// Un cran de zoom, autour du milieu du canevas.
    pub fn zoom_step(&mut self, more: bool) {
        self.camera = self.camera.map(|camera| camera.stepped(more, self.size));
        self.view_revision += 1;
    }

    pub fn center_on(&mut self, id: &str) {
        let zoom = self.camera.map_or(1., |c| c.zoom);
        let (Some(at), h) = (self.layout.nodes.get(id), self.height(id)) else {
            return;
        };
        self.camera = Some(Camera {
            x: self.size.0 / 2. - (at.x + self.body(id).0 / 2.) * zoom,
            y: self.size.1 / 2. - (at.y + h / 2.) * zoom,
            zoom,
        });
        self.view_revision += 1;
    }

    pub fn zoom(&mut self, factor: f64, at: At) {
        self.camera = self.camera.map(|camera| camera.zoomed(factor, at));
        self.view_revision += 1;
    }

    // -----------------------------------------------------------------------
    // Présentation enregistrée
    // -----------------------------------------------------------------------

    /// Change à chaque modification de ce que rend [`Board::saved_view`].
    pub fn view_revision(&self) -> u64 {
        self.view_revision
    }

    pub fn saved_view(&self) -> SavedView {
        let known = |id: &str| is_end(id) || self.index.contains_key(id);
        let cards = self.views.iter();
        let cards = cards.filter(|(id, view)| known(id) && **view != CardView::default());
        SavedView {
            created_at: self.graph.created_at,
            camera: self.camera,
            size: self.camera.map(|_| self.size),
            look: self.look,
            cards: cards.map(|(id, view)| (id.clone(), *view)).collect(),
        }
    }

    /// Reprend une vue enregistrée, si elle est bien celle de ce graphe.
    pub fn restore(&mut self, saved: SavedView) {
        if saved.created_at != self.graph.created_at {
            return;
        }
        self.look = saved.look;
        self.views = saved.cards;
        for (id, view) in &mut self.views {
            view.w = view.w.map(|w| allowed(id, (w, 0.)).0);
            view.h = view.h.map(|h| allowed(id, (0., h)).1);
        }
        self.camera = saved.camera.map(|camera| Camera {
            zoom: camera.zoom.clamp(FIT_MIN, ZOOM_MAX),
            ..camera
        });
        self.size = saved.size.unwrap_or_default();
        self.restored = self.camera.is_some();
        self.relayout();
    }

    /// Change la disposition. Un changement de sens oublie les positions choisies, qui n'y ont plus
    /// de sens : elles sont alors à enregistrer.
    pub fn set_look(&mut self, look: Look) -> Option<Change> {
        let turned = look.vertical != self.look.vertical;
        if look == self.look || (turned && self.read_only) {
            return None;
        }
        self.look = look;
        self.view_revision += 1;
        if turned {
            return self.reset_layout();
        }
        self.relayout();
        None
    }

    /// Déplie ou replie une carte, à sa hauteur par défaut.
    pub fn toggle_fold(&mut self, id: &str) {
        let view = self.views.entry(id.to_string()).or_default();
        view.open = !view.open;
        view.h = None;
        self.view_revision += 1;
        self.relayout();
    }

    /// Donne leur taille à des cartes (sans les vignettes), bornée et alignée sur la grille.
    pub fn resize_cards(&mut self, sizes: impl IntoIterator<Item = (String, At)>) {
        for (id, (w, h)) in sizes {
            let (w, h) = allowed(&id, (w, h));
            let view = self.views.entry(id).or_default();
            // Vers le haut : un contenu ajusté tient toujours.
            let snap = |v: f64| (v / GRID).ceil() * GRID;
            (view.w, view.h) = (Some(snap(w)), Some(snap(h)));
        }
        self.view_revision += 1;
        self.relayout();
    }

    pub fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
        self.editing &= self.can_edit();
    }

    pub fn set_editing(&mut self, editing: bool) {
        self.editing = editing && self.can_edit();
        self.selected_link = None;
        self.warnings.clear();
    }

    /// Referme l'édition en gardant les avertissements de l'enregistrement qui vient de finir.
    pub fn finish_editing(&mut self) {
        self.editing = false;
        self.selected_link = None;
    }

    /// Médias du graphe, les plus récents d'abord.
    pub fn set_media(&mut self, items: Vec<MediaItem>) {
        self.media.clear();
        for item in items {
            let list = self.media.entry(item.node_id.clone()).or_default();
            list.push(item);
        }
        // Les vignettes agrandissent des cartes et en décalent d'autres : ce qu'on regarde reste sous
        // les yeux.
        let watched = self.watched();
        self.relayout();
        let Some((id, before)) = watched.filter(|_| self.gesture.is_none()) else {
            return;
        };
        if let (Some(camera), Some(after)) = (&mut self.camera, self.layout.nodes.get(&id)) {
            camera.x += (before.0 - after.x) * camera.zoom;
            camera.y += (before.1 - after.y) * camera.zoom;
        }
    }

    /// Carte que l'on regarde (la sélection, sinon la plus proche du milieu) et sa place.
    fn watched(&self) -> Option<(String, At)> {
        let view = self.view()?;
        let middle = ((view.x1 + view.x2) / 2., (view.y1 + view.y2) / 2.);
        let away = |c: &CardBox| (c.x + c.w / 2. - middle.0).hypot(c.y + c.h / 2. - middle.1);
        let shown = || self.cards.iter().filter(|c| touches(rect(c), view));
        let selected = shown().find(|c| self.selected.last() == Some(&c.id));
        let card = selected.or_else(|| shown().min_by(|a, b| away(a).total_cmp(&away(b))))?;
        Some((card.id.clone(), (card.x, card.y)))
    }

    // -----------------------------------------------------------------------
    // Sélection et gestes
    // -----------------------------------------------------------------------

    pub fn select(&mut self, ids: Vec<String>) {
        self.selected = ids;
        self.selected_link = None;
        self.recard();
    }

    pub fn select_all(&mut self) {
        self.select(self.graph.nodes.iter().map(|n| n.id.clone()).collect());
    }

    /// Appui du bouton gauche. `toggle` : Ctrl ou Maj sur une carte ; `band` : Maj sur le fond.
    pub fn press(&mut self, at: At, toggle: bool, band: bool) {
        let Some(camera) = self.camera else { return };
        let world = camera.to_world(at);
        let pan = Gesture::Pan {
            last: at,
            moved: false,
        };
        self.gesture = match self.hit(at) {
            Hit::Handle(from) => Some(Gesture::Link { from, to: world }),
            Hit::Entry(node) => Some(Gesture::Entry { node, to: world }),
            Hit::Fold(id) => {
                self.toggle_fold(&id);
                None
            }
            Hit::Grip(id) => Some(Gesture::Size {
                from: at,
                start: self.body(&id),
                before: self.views.get(&id).copied().unwrap_or_default(),
                id,
                moved: false,
            }),
            Hit::Card(id) | Hit::Thumb(id, _) => {
                self.selected_link = None;
                if toggle && !is_end(&id) {
                    self.selected = toggle_id(&self.selected, &id);
                    None
                } else {
                    if !self.selected.contains(&id) {
                        self.selected = vec![id.clone()];
                    }
                    self.grab(id, at)
                }
            }
            Hit::Link(from, to) => {
                self.selected.clear();
                self.selected_link = Some((from, to));
                Some(pan)
            }
            Hit::Nothing if band => Some(Gesture::Band {
                from: world,
                to: world,
                base: if toggle {
                    self.selected.clone()
                } else {
                    Vec::new()
                },
            }),
            Hit::Nothing => Some(pan),
        };
        self.recard();
    }

    /// Prend une carte, avec le reste de la sélection dont elle fait partie.
    fn grab(&self, id: String, from: At) -> Option<Gesture> {
        if self.read_only {
            return None;
        }
        let others = self.selected.iter().filter(|other| **other != id);
        let starts = std::iter::once(&id)
            .chain(others)
            .filter_map(|id| self.layout.nodes.get(id))
            .map(|p| (p.id.clone(), p.x, p.y))
            .collect();
        Some(Gesture::Cards {
            grabbed: id,
            from,
            starts,
            moved: false,
        })
    }

    /// Mouvement du pointeur, bouton enfoncé. Vrai s'il y a quelque chose à redessiner.
    pub fn drag(&mut self, at: At) -> bool {
        let Some(camera) = self.camera else {
            return false;
        };
        let mut placed = Vec::new();
        match &mut self.gesture {
            None => return false,
            Some(Gesture::Pan { last, moved }) => {
                if at == *last {
                    return false;
                }
                *moved = true;
                self.camera = Some(Camera {
                    x: camera.x + at.0 - last.0,
                    y: camera.y + at.1 - last.1,
                    ..camera
                });
                self.view_revision += 1;
                *last = at;
            }
            Some(Gesture::Size {
                id,
                from,
                start,
                moved,
                ..
            }) => {
                let (dx, dy) = (at.0 - from.0, at.1 - from.1);
                *moved |= dx.hypot(dy) > DRAG_THRESHOLD;
                if !*moved {
                    return false;
                }
                let (w, h) = (start.0 + dx / camera.zoom, start.1 + dy / camera.zoom);
                let (w, h) = allowed(id, (w, h));
                let view = self.views.entry(id.clone()).or_default();
                (view.w, view.h) = (Some(w), Some(h));
                // Les autres cartes ne se rangent qu'au relâchement.
                self.relink();
                self.recard();
            }
            Some(Gesture::Cards {
                from,
                starts,
                moved,
                ..
            }) => {
                let (dx, dy) = (at.0 - from.0, at.1 - from.1);
                *moved |= dx.hypot(dy) > DRAG_THRESHOLD;
                let Some((_, x, y)) = starts.first().filter(|_| *moved) else {
                    return false;
                };
                let offset = snapped_offset((*x, *y), dx / camera.zoom, dy / camera.zoom, GRID);
                placed = moved_group(starts, offset);
            }
            Some(Gesture::Band { from, to, base }) => {
                *to = camera.to_world(at);
                let rect = rect_between(*from, *to);
                let mut selected = base.clone();
                for id in nodes_in_rect(rect, &self.cards_unordered()) {
                    if !is_end(&id) && !selected.contains(&id) {
                        selected.push(id);
                    }
                }
                self.select(selected);
            }
            Some(Gesture::Link { to, .. } | Gesture::Entry { to, .. }) => {
                *to = camera.to_world(at);
            }
        }
        // La disposition entière n'est refaite qu'au relâchement : seules bougent les cartes
        // tenues et leurs liens.
        if !placed.is_empty() {
            for (id, x, y) in placed {
                if let Some(card) = self.layout.nodes.get_mut(&id) {
                    (card.x, card.y) = (x, y);
                }
            }
            self.relink();
            self.recard();
            self.target = self.aimed_link();
        }
        true
    }

    /// Lien sous le milieu de la carte tenue, si elle peut s'y intercaler : des nœuds sans lien,
    /// pour que ranger des cartes liées ne change jamais le plan. Seule la carte tenue s'intercale,
    /// les autres la suivent.
    fn aimed_link(&self) -> Option<(String, String)> {
        let Some(Gesture::Cards { starts, .. }) = &self.gesture else {
            return None;
        };
        let (id, ..) = starts.first()?;
        let nodes = edit::editable(&self.graph.nodes);
        // Une extinction ne s'intercale pas, même « sans lien » pour le cœur.
        let loose = |(id, ..): &(String, f64, f64)| {
            self.node_editable(id) && !self.is_shutdown(id) && edit::is_unlinked(&nodes, id)
        };
        if !self.editing || !starts.iter().all(loose) {
            return None;
        }
        let held = |other: &String| starts.iter().any(|(id, ..)| id == other);
        let card = self.cards.iter().find(|card| card.id == *id)?;
        let middle = (card.x + card.w / 2., card.y + card.h / 2.);
        let free = |link: &&Link| {
            !held(&link.from)
                && !held(&link.to)
                && link.from != MERGE
                && (link.to == MERGE || self.node_editable(&link.to))
        };
        let links = self.links.iter().filter(free);
        let near = links.map(|link| (link.distance(middle), link));
        let (distance, link) = near.min_by(|a, b| a.0.total_cmp(&b.0))?;
        (distance <= NODE_H / 2.).then(|| (link.from.clone(), link.to.clone()))
    }

    fn cards_unordered(&self) -> Vec<CardBox> {
        let boxed = |p: &Placed| CardBox {
            id: p.id.clone(),
            x: p.x,
            y: p.y,
            w: self.body(&p.id).0,
            h: self.height(&p.id),
        };
        self.layout.nodes.values().map(boxed).collect()
    }

    /// Bouton relâché : ce qu'il faut enregistrer, ou le refus à expliquer.
    pub fn release(&mut self, at: At) -> Result<Option<Change>, Refusal> {
        let target = self.target.take();
        match self.gesture.take() {
            None | Some(Gesture::Band { .. }) => Ok(None),
            Some(Gesture::Pan { moved, .. }) => {
                // Un clic sur le fond, sans glisser, désélectionne.
                if !moved && self.hit(at) == Hit::Nothing {
                    self.select(Vec::new());
                }
                Ok(None)
            }
            Some(Gesture::Cards {
                grabbed,
                moved: false,
                ..
            }) => {
                // Un clic sur une carte d'un groupe ne garde qu'elle.
                self.select(vec![grabbed]);
                Ok(None)
            }
            Some(Gesture::Cards {
                grabbed, starts, ..
            }) => {
                let before = self.before();
                let moved = self.drop_cards(&starts);
                Ok(match target {
                    // Le graphe entier s'enregistre, places comprises.
                    Some((from, to)) => {
                        let change =
                            self.edit(|nodes| edit::insert_between(&nodes, &grabbed, &from, &to));
                        let group: Vec<String> = starts.into_iter().map(|(id, ..)| id).collect();
                        self.make_room(&group, &grabbed, &from, &to);
                        self.remember(before);
                        Some(change)
                    }
                    None => moved,
                })
            }
            Some(Gesture::Size {
                id, moved: false, ..
            }) => {
                self.select(vec![id]);
                Ok(None)
            }
            Some(Gesture::Size { id, .. }) => {
                let size = self.body(&id);
                self.resize_cards([(id, (snap_to(size.0, GRID), snap_to(size.1, GRID)))]);
                Ok(None)
            }
            Some(Gesture::Link { from, .. }) => match self.hit(at).card() {
                Some(to) if !is_end(&to) => {
                    // Relâché sur la poignée d'où il part : ce n'était qu'un clic.
                    if to == from {
                        return Ok(None);
                    }
                    self.link(&from, &to).map(Some)
                }
                _ => Ok(None),
            },
            Some(Gesture::Entry { node, .. }) => match self.hit(at).card() {
                // Jusqu'à l'objectif : le nœud n'attend plus rien.
                // Pas une extinction : sans rien à attendre, elle éteindrait dès le lancement.
                Some(from) if from == OBJECTIVE && !self.is_shutdown(&node) => {
                    self.update_node(&node, |n| n.task.depends.clear())
                }
                // Jusqu'à la fusion : l'extinction la suit, et elle seule.
                Some(from) if from == MERGE && self.is_shutdown(&node) => {
                    self.update_node(&node, |n| {
                        n.task.depends.clear();
                        n.task.power_off.after_merge = true;
                    })
                }
                Some(from) if !is_end(&from) && from != node => self.link(&from, &node).map(Some),
                _ => Ok(None),
            },
        }
    }

    fn drop_cards(&mut self, starts: &[(String, f64, f64)]) -> Option<Change> {
        let mut moves = Vec::new();
        for (id, _, _) in starts {
            let Some(at) = self.layout.nodes.get(id).map(|p| (p.x, p.y)) else {
                continue;
            };
            if is_end(id) {
                let view = self.views.entry(id.clone()).or_default();
                (view.x, view.y) = (Some(at.0), Some(at.1));
                self.view_revision += 1;
            } else {
                moves.push((id.clone(), at.0, at.1));
            }
        }
        // Enregistrées aussitôt, même en cours : « Abandonner » ne les reprend pas.
        edit::move_nodes(&mut self.server, &moves);
        let positions = edit::move_nodes(&mut self.graph.nodes, &moves);
        self.relayout();
        positions.map(Change::Positions)
    }

    /// Abandonne le geste en cours : les cartes reviennent à leur place.
    pub fn abort(&mut self) -> bool {
        let gesture = self.gesture.take();
        self.target = None;
        if let Some(Gesture::Size { id, before, .. }) = &gesture {
            self.views.insert(id.clone(), *before);
        }
        if matches!(gesture, Some(Gesture::Cards { .. } | Gesture::Size { .. })) {
            self.relayout();
        }
        gesture.is_some()
    }

    // -----------------------------------------------------------------------
    // Édition
    // -----------------------------------------------------------------------

    /// Change les nœuds par une fonction du cœur. Les cartes sont d'abord fixées où elles sont :
    /// la disposition automatique ne les fait pas sauter à chaque modification.
    fn edit(&mut self, change: impl FnOnce(Vec<EditNode>) -> Vec<EditNode>) -> Change {
        let placed = &self.layout.nodes;
        self.graph.nodes = edit::edit_nodes(&self.graph.nodes, |mut nodes| {
            for node in &mut nodes {
                if let Some(at) = placed.get(&node.task.id) {
                    (node.x, node.y) = (Some(at.x), Some(at.y));
                }
            }
            change(nodes)
        });
        self.unapplied |= self.graph.status == GraphStatus::Running;
        self.revision += 1;
        self.refresh();
        Change::Structure
    }

    /// Nouveau nœud au milieu de la vue, ou intercalé dans le lien sélectionné ; une extinction va
    /// après la fusion. Il devient la sélection. `None` hors de l'édition.
    pub fn add(&mut self, kind: NodeKind, title: &str, repo: &str) -> Option<Change> {
        if !self.editing {
            return None;
        }
        let camera = self.camera?;
        let shutdown = kind == NodeKind::Shutdown;
        let editable = |(from, to): &(String, String)| {
            !shutdown && from != MERGE && (to == MERGE || self.node_editable(to))
        };
        let between = self.selected_link.clone().filter(editable);
        let middle = between.as_ref().and_then(|(from, to)| {
            let mut links = self.links.iter();
            let link = links.find(|link| link.from == *from && link.to == *to)?;
            let ends = link.ends;
            Some(((ends.x1 + ends.x2) / 2., (ends.y1 + ends.y2) / 2.))
        });
        let (x, y) =
            middle.unwrap_or_else(|| camera.to_world((self.size.0 / 2., self.size.1 / 2.)));
        let mut at = (
            snap_to(x - NODE_W / 2., GRID),
            snap_to(y - NODE_H / 2., GRID),
        );
        // Pas exactement sur une carte déjà là.
        let placed = &self.layout.nodes;
        while placed
            .values()
            .any(|p| (p.x - at.0).abs() < 2. * GRID && (p.y - at.1).abs() < 2. * GRID)
        {
            at = (at.0 + 3. * GRID, at.1 + 3. * GRID);
        }
        let id = edit::new_node_id(self.graph.nodes.iter().map(|n| n.id.as_str()));
        let node = edit::blank_node(kind, &id, title, Some(at), repo);
        let before = self.before();
        let change = self.edit(|mut nodes| {
            nodes.push(node);
            match &between {
                Some((from, to)) => edit::insert_between(&nodes, &id, from, to),
                None => nodes,
            }
        });
        if let Some((from, to)) = &between {
            self.make_room(std::slice::from_ref(&id), &id, from, to);
            self.remember(before);
        }
        if shutdown {
            self.place_after_merge(&id);
            self.walk_to(&id);
        } else {
            self.select(vec![id]);
        }
        Some(change)
    }

    /// Les nœuds tels qu'ils sont, pour y revenir.
    fn before(&self) -> (Vec<EditNode>, (Option<f64>, Option<f64>)) {
        let nodes = self.graph.nodes.iter().map(EditNode::of).collect();
        let merge = self.views.get(MERGE).map_or((None, None), |v| (v.x, v.y));
        (nodes, merge)
    }

    fn remember(&mut self, (before, merge): (Vec<EditNode>, (Option<f64>, Option<f64>))) {
        let after = self.graph.nodes.iter().map(EditNode::of).collect();
        self.undo = Some(Undo {
            before,
            after,
            merge,
        });
    }

    /// Ctrl+Z : reprend la dernière intercalation, liens et places, en une étape. Sans effet si
    /// autre chose a changé depuis.
    pub fn undo(&mut self) -> Result<Option<Change>, Refusal> {
        if !self.editing {
            return Ok(None);
        }
        let Some(undo) = self.undo.take() else {
            return Ok(None);
        };
        let now: Vec<EditNode> = self.graph.nodes.iter().map(EditNode::of).collect();
        let untouched =
            now.len() == undo.after.len() && now.iter().zip(&undo.after).all(|(a, b)| same(a, b));
        if !untouched {
            return Ok(None);
        }
        // Un nœud démarré depuis ne peut plus reculer.
        let changed: Vec<String> = now
            .iter()
            .filter(|n| !undo.before.iter().any(|old| same(old, n)))
            .map(|n| n.task.id.clone())
            .collect();
        self.editable(&changed)?;
        if let Some(view) = self.views.get_mut(MERGE)
            && (view.x, view.y) != undo.merge
        {
            (view.x, view.y) = undo.merge;
            self.view_revision += 1;
        }
        Ok(Some(self.edit(|_| undo.before)))
    }

    /// Fait sa place à la carte `id`, intercalée entre `from` et `to` : elle se pose après `from`,
    /// avec l'écart du graphe et à sa hauteur, puis `to` et sa suite reculent de ce qui manque.
    /// `group` : les cartes tenues avec elle, qui gardent leur disposition autour.
    fn make_room(&mut self, group: &[String], id: &str, from: &str, to: &str) {
        let linked = |node: &str, on: &str| {
            self.node(node)
                .is_some_and(|n| n.depends.iter().any(|d| d == on))
        };
        if !linked(id, from) && !linked(to, id) {
            return;
        }
        let down = self.look.dir() == Dir::Tb;
        let (gap, side) = self.gaps();
        // Le long des liens, et en travers.
        let main = |c: &CardBox| if down { c.y } else { c.x };
        let cross = |c: &CardBox| if down { c.x } else { c.y };
        let len = |c: &CardBox| if down { c.h } else { c.w };
        let breadth = |c: &CardBox| if down { c.w } else { c.h };
        let shift_main = |c: &mut CardBox, by: f64| {
            *(if down { &mut c.y } else { &mut c.x }) += by;
        };
        let shift_cross = |c: &mut CardBox, by: f64| {
            *(if down { &mut c.x } else { &mut c.y }) += by;
        };

        let mut cards = self.cards_unordered();
        // Toujours dans le même ordre.
        cards.sort_by(|a, b| a.id.cmp(&b.id));
        let (ends, cards): (Vec<CardBox>, Vec<CardBox>) =
            cards.into_iter().partition(|c| is_end(&c.id));
        let (mut placed, mut others): (Vec<CardBox>, Vec<CardBox>) =
            cards.into_iter().partition(|c| group.contains(&c.id));
        let Some(grabbed) = placed.iter().find(|c| c.id == id) else {
            return;
        };
        let first = placed.iter().map(main).fold(f64::INFINITY, f64::min);
        let last = placed.iter().map(|c| main(c) + len(c));
        let span = last.fold(f64::NEG_INFINITY, f64::max) - first;
        // Placé à la main, l'objectif ne suit pas les cartes : il faut le contourner.
        let chosen = self.views.get(OBJECTIVE).is_some_and(|v| v.x.is_some());
        let objective = ends.iter().find(|c| c.id == OBJECTIVE && chosen);
        let tasks = |c: &&CardBox| !self.is_shutdown(&c.id);
        let end_of = |list: &[CardBox]| {
            let ends = list.iter().filter(tasks).map(|c| main(c) + len(c));
            ends.fold(f64::NEG_INFINITY, f64::max)
        };
        let end = end_of(&others);
        let next = others.iter().find(|c| c.id == to);

        let (at, level) = match (others.iter().find(|c| c.id == from), next) {
            (Some(from), _) => (main(from) + len(from) + gap, cross(from)),
            // Depuis l'objectif : juste avant `to`, sans passer devant le début du graphe.
            (None, Some(next)) => {
                let start = match objective {
                    Some(goal) => main(goal) + len(goal) + gap,
                    None => {
                        let starts = others.iter().filter(tasks).map(main);
                        starts.fold(main(next), f64::min)
                    }
                };
                (start.max(main(next) - gap - span), cross(next))
            }
            (None, None) => return,
        };
        let missing = next.map_or(0., |next| (at + span + gap - main(next)).max(0.));
        let (along, across) = (at - first, level - cross(grabbed));
        for card in &mut placed {
            shift_main(card, along);
            shift_cross(card, across);
        }

        // `to` et tout ce qui en dépend.
        let mut after: HashSet<&str> = next.iter().map(|_| to).collect();
        loop {
            let found = self.graph.nodes.iter().filter(|n| {
                !after.contains(n.id.as_str())
                    && n.depends.iter().any(|d| after.contains(d.as_str()))
            });
            let found: Vec<&str> = found.map(|n| n.id.as_str()).collect();
            if found.is_empty() {
                break;
            }
            after.extend(found);
        }
        let mut moved: HashSet<String> = HashSet::new();
        if missing > 0. {
            for card in &mut others {
                if after.contains(card.id.as_str()) {
                    shift_main(card, missing);
                    moved.insert(card.id.clone());
                }
            }
        }
        // Les extinctions d'après la fusion reculent avec elle.
        let grown = (end_of(&others).max(end_of(&placed)) - end).max(0.);
        let trails = |id: &str| {
            self.node(id)
                .is_some_and(|n| n.kind == NodeKind::Shutdown && n.power_off.after_merge)
        };
        for card in &mut others {
            if grown > 0. && trails(&card.id) && !moved.contains(&card.id) {
                shift_main(card, grown);
                moved.insert(card.id.clone());
            }
        }

        // Ce qu'une carte posée recouvre s'écarte en travers : d'abord la suite, puis le reste
        // (branches parallèles) à mesure qu'il gêne.
        let mut settled = placed;
        settled.extend(objective.cloned());
        others.sort_by(|a, b| {
            let still = |c: &CardBox| !moved.contains(&c.id);
            still(a)
                .cmp(&still(b))
                .then(cross(a).total_cmp(&cross(b)))
                .then(main(a).total_cmp(&main(b)))
        });
        loop {
            let found = others
                .iter()
                .position(|c| moved.contains(&c.id) || settled.iter().any(|s| overlaps(s, c)));
            let Some(rank) = found else { break };
            let mut card = others.remove(rank);
            while let Some(over) = settled.iter().find(|s| overlaps(s, &card)) {
                let by = cross(over) + breadth(over) + side - cross(&card);
                shift_cross(&mut card, by);
            }
            settled.push(card);
        }

        let spots: HashMap<&str, At> = settled
            .iter()
            .chain(&others)
            .map(|c| (c.id.as_str(), (c.x, c.y)))
            .collect();
        for node in &mut self.graph.nodes {
            if let Some(&(x, y)) = spots.get(node.id.as_str()) {
                (node.x, node.y) = (Some(x), Some(y));
            }
        }
        self.relayout();
        self.free_merge(group, to);
    }

    /// Une fusion placée à la main revient suivre les cartes si l'une la recouvre ou la dépasse.
    fn free_merge(&mut self, group: &[String], to: &str) {
        if self.views.get(MERGE).is_none_or(|v| v.x.is_none()) {
            return;
        }
        let cards = self.cards_unordered();
        let Some(merge) = cards.iter().find(|c| c.id == MERGE) else {
            return;
        };
        let down = self.look.dir() == Dir::Tb;
        let passed = |c: &CardBox| {
            let beyond = if down {
                c.y + c.h > merge.y
            } else {
                c.x + c.w > merge.x
            };
            to == MERGE && group.contains(&c.id) && beyond
        };
        let mut nodes = cards.iter().filter(|c| !is_end(&c.id));
        if nodes.any(|c| overlaps(c, merge) || passed(c))
            && let Some(view) = self.views.get_mut(MERGE)
        {
            (view.x, view.y) = (None, None);
            self.view_revision += 1;
            self.relayout();
        }
    }

    /// Pose une carte juste après la fusion, à côté de celles qui y sont déjà. La fusion n'a sa
    /// place qu'une fois les autres cartes fixées : à appeler après la modification.
    fn place_after_merge(&mut self, id: &str) {
        const GAP: f64 = 6. * GRID;
        let Some(merge) = self.layout.nodes.get(MERGE) else {
            return;
        };
        let down = self.look.dir() == Dir::Tb;
        let snap = |v: f64| (v / GRID).ceil() * GRID;
        let (w, h) = (self.body(id).0, self.height(id));
        let (mut x, mut y) = if down {
            (merge.x, snap(merge.y + self.height(MERGE) + GAP))
        } else {
            (snap(merge.x + self.body(MERGE).0 + GAP), merge.y)
        };
        let over = |c: &&CardBox, x: f64, y: f64| {
            c.id != id && x < c.x + c.w && c.x < x + w && y < c.y + c.h && c.y < y + h
        };
        while let Some(card) = self.cards.iter().find(|c| over(c, x, y)) {
            if down {
                x = snap(card.x + card.w + 2. * GRID);
            } else {
                y = snap(card.y + card.h + 2. * GRID);
            }
        }
        if let Some(node) = self.graph.nodes.iter_mut().find(|n| n.id == id) {
            (node.x, node.y) = (Some(x), Some(y));
        }
        self.relayout();
    }

    /// Copie les nœuds sélectionnés ; les copies deviennent la sélection.
    pub fn duplicate(&mut self, suffix: &str) -> Option<Change> {
        let ids: Vec<String> = self.selected_nodes();
        if !self.editing || ids.is_empty() {
            return None;
        }
        let before = self.graph.nodes.len();
        let mut taken: Vec<CardBox> = self.cards.clone();
        let change = self.edit(|mut nodes| {
            for id in &ids {
                nodes = edit::duplicate_node(&nodes, id, suffix);
                if let Some(copy) = nodes.last_mut() {
                    clear_of(copy, &mut taken);
                }
            }
            nodes
        });
        let copies = self.graph.nodes.iter().skip(before);
        self.select(copies.map(|n| n.id.clone()).collect());
        Some(change)
    }

    /// Nœuds sélectionnés, sans l'objectif ni la fusion.
    pub fn selected_nodes(&self) -> Vec<String> {
        let ids = self.selected.iter().filter(|id| !is_end(id));
        ids.cloned().collect()
    }

    /// Supprime ces nœuds et leurs liens. Un seul déjà démarré, et rien n'est supprimé.
    pub fn remove(&mut self, ids: &[String]) -> Result<Option<Change>, Refusal> {
        if !self.editing || ids.is_empty() {
            return Ok(None);
        }
        self.editable(ids)?;
        let remove = |nodes: Vec<EditNode>, id: &String| edit::remove_node(&nodes, id);
        Ok(Some(self.edit(|nodes| ids.iter().fold(nodes, remove))))
    }

    /// Le premier de ces nœuds à ne plus pouvoir changer est refusé.
    pub fn editable(&self, ids: &[String]) -> Result<(), Refusal> {
        match ids.iter().find(|id| !self.node_editable(id)) {
            Some(id) => Err(Refusal::Locked(id.clone())),
            None => Ok(()),
        }
    }

    /// Change le contenu d'un nœud (formulaire). Rien à faire si la valeur est déjà là.
    pub fn update_node(
        &mut self,
        id: &str,
        change: impl FnOnce(&mut EditNode),
    ) -> Result<Option<Change>, Refusal> {
        if !self.editing {
            return Ok(None);
        }
        let Some(before) = self.node(id).map(EditNode::of) else {
            return Ok(None);
        };
        self.editable(&[id.to_string()])?;
        let mut after = before.clone();
        change(&mut after);
        if after == before {
            return Ok(None);
        }
        Ok(Some(self.edit(|mut nodes| {
            for node in nodes.iter_mut().filter(|n| n.task.id == id) {
                // La place vient de la disposition, pas du formulaire.
                (after.x, after.y) = (node.x, node.y);
                node.clone_from(&after);
            }
            nodes
        })))
    }

    /// Fait dépendre `to` de `from`.
    fn link(&mut self, from: &str, to: &str) -> Result<Change, Refusal> {
        // Depuis la fusion vers un autre nœud qu'une extinction, c'est ce refus qui s'explique.
        if from != MERGE || self.is_shutdown(to) {
            self.editable(&[to.to_string()])?;
        }
        if let Some(reason) = edit::link_refusal(&edit::editable(&self.graph.nodes), from, to) {
            return Err(Refusal::Link {
                reason,
                from: from.into(),
                to: to.into(),
            });
        }
        Ok(self.edit(|nodes| edit::add_link(&nodes, from, to)))
    }

    /// Retire le lien sélectionné.
    pub fn unlink(&mut self) -> Result<Option<Change>, Refusal> {
        let Some((from, to)) = self.removable_link().cloned().filter(|_| self.editing) else {
            return Ok(None);
        };
        self.editable(std::slice::from_ref(&to))?;
        Ok(Some(
            self.edit(|nodes| edit::remove_link(&nodes, &from, &to)),
        ))
    }

    /// Toutes les cartes reviennent à la disposition automatique.
    pub fn reset_layout(&mut self) -> Option<Change> {
        if self.read_only {
            return None;
        }
        for view in self.views.values_mut() {
            (view.x, view.y) = (None, None);
        }
        edit::reset_layout(&mut self.server);
        let positions = edit::reset_layout(&mut self.graph.nodes);
        self.relayout();
        self.fit();
        Some(Change::Positions(positions))
    }

    /// Change les réglages ; vrai s'ils ont changé.
    pub fn configure(
        &mut self,
        change: impl FnOnce(&mut ideuh_core::orchestrator::GraphConfig),
    ) -> bool {
        let before = self.graph.config.clone();
        change(&mut self.graph.config);
        let changed = before != self.graph.config;
        self.version += u64::from(changed);
        changed
    }

    /// Change le titre et l'objectif ; vrai s'ils ont changé. Un titre vide est ignoré.
    pub fn rename(&mut self, title: &str, objective: &str) -> bool {
        let title = match title.trim() {
            "" => self.graph.title.clone(),
            title => title.to_string(),
        };
        let objective = objective.trim();
        if title == self.graph.title && objective == self.graph.objective {
            return false;
        }
        self.graph.title = title;
        self.graph.objective = objective.into();
        true
    }
}
