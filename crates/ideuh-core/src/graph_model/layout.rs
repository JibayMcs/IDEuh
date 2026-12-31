//! Disposition d'un graphe de tâches, de gauche à droite : un nœud « Objectif » en tête, les
//! tâches en couches selon leurs dépendances (plus long chemin depuis les racines), un nœud
//! « Fusion » en bout de chaîne. Dans chaque couche, l'ordre suit la moyenne des positions des
//! voisins (balayages aller-retour) pour limiter les croisements.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

pub const OBJECTIVE: &str = "__objective";
pub const MERGE: &str = "__merge";

pub const NODE_W: f64 = 236.0;
pub const NODE_H: f64 = 88.0;
const GAP_X: f64 = 72.0;
const GAP_Y: f64 = 22.0;

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct LayoutInput {
    pub id: String,
    pub depends: Vec<String>,
    /// Extinction de la machine : hors du chemin vers la fusion ; vrai si elle vient après elle.
    #[serde(default)]
    pub shutdown: Option<bool>,
    /// Position choisie à la main (sinon disposition automatique).
    #[serde(default)]
    pub x: Option<f64>,
    #[serde(default)]
    pub y: Option<f64>,
    /// Taille de la carte (sinon [`NODE_W`] × [`NODE_H`]).
    #[serde(default)]
    pub w: Option<f64>,
    #[serde(default)]
    pub h: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Placed {
    pub id: String,
    pub x: f64,
    pub y: f64,
    pub layer: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edge {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Layout {
    pub nodes: BTreeMap<String, Placed>,
    pub edges: Vec<Edge>,
    /// Coin haut gauche de l'ensemble (positions à la main : il peut être négatif).
    pub min_x: f64,
    pub min_y: f64,
    pub width: f64,
    pub height: f64,
}

/// Sens de la disposition : gauche à droite ou haut en bas.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Dir {
    #[default]
    Lr,
    Tb,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Spacing {
    #[default]
    Normal,
    Wide,
}

/// Objectif ou fusion : taille (d'après leur texte) et position choisie à la main.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct Endpoint {
    pub w: f64,
    pub h: f64,
    #[serde(default)]
    pub x: Option<f64>,
    #[serde(default)]
    pub y: Option<f64>,
}

/// Objectif et fusion, propres à l'affichage.
#[derive(Debug, Clone, Copy, Default, Deserialize)]
pub struct Endpoints {
    #[serde(default, rename = "__objective")]
    pub objective: Option<Endpoint>,
    #[serde(default, rename = "__merge")]
    pub merge: Option<Endpoint>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
pub struct LayoutOptions {
    #[serde(default)]
    pub dir: Dir,
    #[serde(default)]
    pub spacing: Spacing,
    #[serde(default)]
    pub endpoints: Endpoints,
}

impl Endpoints {
    fn entries(&self) -> [(&'static str, Option<Endpoint>); 2] {
        [(OBJECTIVE, self.objective), (MERGE, self.merge)]
    }
}

/// Tailles des cartes ; celle par défaut pour les absentes.
struct Sizes<'a>(HashMap<&'a str, (f64, f64)>);

impl Sizes<'_> {
    fn of(&self, id: &str) -> (f64, f64) {
        self.0.get(id).copied().unwrap_or((NODE_W, NODE_H))
    }
}

/// Couche = plus long chemin depuis une racine ; un cycle éventuel est coupé.
fn depth<'a>(
    id: &'a str,
    deps: &HashMap<&'a str, Vec<&'a str>>,
    layer: &mut HashMap<&'a str, usize>,
    visiting: &mut HashSet<&'a str>,
) -> usize {
    if let Some(&known) = layer.get(id) {
        return known;
    }
    if !visiting.insert(id) {
        return 1;
    }
    let mut deepest = 0;
    for d in &deps[id] {
        deepest = deepest.max(depth(d, deps, layer, visiting));
    }
    visiting.remove(id);
    layer.insert(id, deepest + 1);
    deepest + 1
}

pub fn layout_graph(input: &[LayoutInput], opts: &LayoutOptions) -> Layout {
    let tb = opts.dir == Dir::Tb;
    let wide = if opts.spacing == Spacing::Wide { 1.8 } else { 1.0 };
    // Écart entre couches (axe principal) et entre cartes d'une couche (axe transverse).
    let gap_main = (if tb { 56.0 } else { GAP_X }) * wide;
    let gap_cross = (if tb { 28.0 } else { GAP_Y }) * wide;
    let ids: HashSet<&str> = input.iter().map(|n| n.id.as_str()).collect();
    // Dépendances inconnues ignorées (le plan est signalé invalide par ailleurs).
    let deps: HashMap<&str, Vec<&str>> = input
        .iter()
        .map(|n| {
            let known = n.depends.iter().map(String::as_str);
            let known = known.filter(|d| ids.contains(d) && *d != n.id);
            (n.id.as_str(), known.collect())
        })
        .collect();

    let mut layer = HashMap::new();
    let mut visiting = HashSet::new();
    for n in input {
        depth(&n.id, &deps, &mut layer, &mut visiting);
    }
    let steps = || input.iter().filter(|n| n.shutdown.is_none());
    let last = steps().map(|n| layer[n.id.as_str()]).max().unwrap_or(0) + 1;
    for n in input.iter().filter(|n| n.shutdown == Some(true)) {
        layer.insert(&n.id, last + 1);
    }
    let top = layer.values().copied().max().unwrap_or(0).max(last);
    // Un nœud que seule une extinction attend mène quand même à la fusion.
    let with_children: HashSet<&str> = steps().flat_map(|n| deps[n.id.as_str()].iter().copied()).collect();

    let mut edges: Vec<(&str, &str)> = Vec::new();
    for n in input {
        let id = n.id.as_str();
        if deps[id].is_empty() && n.shutdown.is_none() {
            edges.push((OBJECTIVE, id));
        }
        edges.extend(deps[id].iter().map(|&d| (d, id)));
        if n.shutdown.is_none() && !with_children.contains(id) {
            edges.push((id, MERGE));
        }
        if n.shutdown == Some(true) {
            edges.push((MERGE, id));
        }
    }
    if steps().next().is_none() {
        edges.push((OBJECTIVE, MERGE));
    }

    // Couches dans l'ordre du plan, puis balayages par barycentre.
    let mut layers: Vec<Vec<&str>> = vec![Vec::new(); top + 1];
    layers[0].push(OBJECTIVE);
    for n in input {
        layers[layer[n.id.as_str()]].push(&n.id);
    }
    layers[last].push(MERGE);
    let mut pos: HashMap<&str, usize> = HashMap::new();
    for l in &layers {
        pos.extend(l.iter().enumerate().map(|(i, &id)| (id, i)));
    }
    let mut incoming: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut outgoing: HashMap<&str, Vec<&str>> = HashMap::new();
    for &(from, to) in &edges {
        incoming.entry(to).or_default().push(from);
        outgoing.entry(from).or_default().push(to);
    }
    for sweep in 0..4 {
        let down = sweep % 2 == 0;
        let order: Vec<usize> = if down {
            (1..=top).collect()
        } else {
            (0..top).rev().collect()
        };
        let neighbours = if down { &incoming } else { &outgoing };
        for li in order {
            let key: HashMap<&str, f64> = layers[li]
                .iter()
                .map(|&id| {
                    let center = match neighbours.get(id) {
                        Some(ns) => ns.iter().map(|n| pos[n] as f64).sum::<f64>() / ns.len() as f64,
                        None => pos[id] as f64,
                    };
                    (id, center)
                })
                .collect();
            layers[li].sort_by(|a, b| key[a].total_cmp(&key[b]).then(pos[a].cmp(&pos[b])));
            pos.extend(layers[li].iter().enumerate().map(|(i, &id)| (id, i)));
        }
    }

    // Cartes de tailles différentes (titres longs, tailles choisies) : chaque colonne prend la
    // largeur de sa carte la plus large, chaque pile la hauteur de ses cartes.
    let mut sizes = Sizes(
        input
            .iter()
            .map(|n| (n.id.as_str(), (n.w.unwrap_or(NODE_W), n.h.unwrap_or(NODE_H))))
            .collect(),
    );
    for (id, e) in opts.endpoints.entries() {
        if let Some(e) = e {
            sizes.0.insert(id, (e.w, e.h));
        }
    }
    // Axe principal : le long des couches ; transverse : les cartes d'une même couche.
    let main = |id: &str| if tb { sizes.of(id).1 } else { sizes.of(id).0 };
    let cross = |id: &str| if tb { sizes.of(id).0 } else { sizes.of(id).1 };
    let stack = |l: &[&str]| l.iter().fold(0.0, |s, id| s + cross(id)) + (l.len() as f64 - 1.0) * gap_cross;
    let breadth = layers.iter().map(|l| stack(l)).fold(f64::NEG_INFINITY, f64::max);
    let mut nodes = BTreeMap::new();
    let mut along = 0.0;
    for (li, l) in layers.iter().enumerate() {
        // Couche vide : possible seulement avec un cycle. Elle ne prend pas de place (le
        // TypeScript y perdait les positions, à -Infinity).
        if l.is_empty() {
            continue;
        }
        let mut at = (breadth - stack(l)) / 2.0;
        for &id in l {
            let (x, y) = if tb { (at, along) } else { (along, at) };
            let placed = Placed {
                id: id.into(),
                x,
                y,
                layer: li,
            };
            nodes.insert(id.to_string(), placed);
            at += cross(id) + gap_cross;
        }
        along += l.iter().map(|id| main(id)).fold(f64::NEG_INFINITY, f64::max) + gap_main;
    }
    let length = along - gap_main;
    let mut out = Layout {
        nodes,
        edges: edges
            .iter()
            .map(|&(from, to)| Edge {
                from: from.into(),
                to: to.into(),
            })
            .collect(),
        min_x: 0.0,
        min_y: 0.0,
        width: if tb { breadth } else { length },
        height: if tb { length } else { breadth },
    };
    let any_task = input.iter().any(|n| n.x.is_some() && n.y.is_some());
    let moved_ends: Vec<(&str, f64, f64)> = opts
        .endpoints
        .entries()
        .into_iter()
        .filter_map(|(id, e)| Some((id, e?.x?, e?.y?)))
        .collect();
    if !any_task && moved_ends.is_empty() {
        return out;
    }
    if any_task {
        with_positions(&mut out, input, &sizes, tb, gap_main);
    }
    // Objectif et fusion déplacés à la main : à leur place, et l'ensemble recadré.
    for (id, x, y) in moved_ends {
        move_to(&mut out, id, x, y);
    }
    bounds(&mut out, &sizes);
    out
}

fn move_to(layout: &mut Layout, id: &str, x: f64, y: f64) {
    if let Some(p) = layout.nodes.get_mut(id) {
        (p.x, p.y) = (x, y);
    }
}

/// Positions choisies à la main appliquées par-dessus la disposition automatique ; l'objectif
/// et la fusion se placent avant et après l'ensemble. Les coordonnées restent celles du monde
/// (un nœud déplacé ne bouge plus) : l'affichage décale de `min_x`, `min_y`.
fn with_positions(layout: &mut Layout, input: &[LayoutInput], sizes: &Sizes, tb: bool, gap: f64) {
    for n in input {
        if let (Some(x), Some(y)) = (n.x, n.y) {
            move_to(layout, &n.id, x, y);
        }
    }
    let off = |id: &str| input.iter().any(|n| n.id == id && n.shutdown.is_some());
    let tasks: Vec<&Placed> = layout
        .nodes
        .values()
        .filter(|p| p.id != OBJECTIVE && p.id != MERGE && !off(&p.id))
        .collect();
    if tasks.is_empty() {
        return;
    }
    let min = |f: &dyn Fn(&Placed) -> f64| tasks.iter().map(|p| f(p)).fold(f64::INFINITY, f64::min);
    let max = |f: &dyn Fn(&Placed) -> f64| tasks.iter().map(|p| f(p)).fold(f64::NEG_INFINITY, f64::max);
    let (start, end) = if tb {
        let center = (min(&|p| p.x) + max(&|p| p.x)) / 2.0;
        let top = min(&|p| p.y);
        let bottom = max(&|p| p.y + sizes.of(&p.id).1);
        ((center, top - sizes.of(OBJECTIVE).1 - gap), (center, bottom + gap))
    } else {
        let middle = (min(&|p| p.y) + max(&|p| p.y)) / 2.0;
        let left = min(&|p| p.x);
        let right = max(&|p| p.x + sizes.of(&p.id).0);
        ((left - sizes.of(OBJECTIVE).0 - gap, middle), (right + gap, middle))
    };
    move_to(layout, OBJECTIVE, start.0, start.1);
    move_to(layout, MERGE, end.0, end.1);
    // Les extinctions qui la suivent restent derrière elle, sauf placées à la main.
    let (w, h) = sizes.of(MERGE);
    let mut next = if tb {
        (end.0, end.1 + h + gap)
    } else {
        (end.0 + w + gap, end.1)
    };
    let free = |n: &&LayoutInput| n.shutdown == Some(true) && (n.x.is_none() || n.y.is_none());
    for n in input.iter().filter(free) {
        move_to(layout, &n.id, next.0, next.1);
        let (w, h) = sizes.of(&n.id);
        if tb {
            next.0 += w + GAP_Y;
        } else {
            next.1 += h + GAP_Y;
        }
    }
}

/// Cadre de l'ensemble des cartes (positions à la main : il peut commencer en négatif).
fn bounds(layout: &mut Layout, sizes: &Sizes) {
    let mut min = (f64::INFINITY, f64::INFINITY);
    let mut max = (f64::NEG_INFINITY, f64::NEG_INFINITY);
    for p in layout.nodes.values() {
        let (w, h) = sizes.of(&p.id);
        min = (min.0.min(p.x), min.1.min(p.y));
        max = (max.0.max(p.x + w), max.1.max(p.y + h));
    }
    (layout.min_x, layout.min_y) = min;
    (layout.width, layout.height) = (max.0 - min.0, max.1 - min.1);
}

/// Courbe d'un lien, du bord droit de `a` (large de `aw`) au bord gauche de `b`. Les liens
/// partent à mi-hauteur d'une carte repliée, qu'elle soit dépliée ou non.
pub fn edge_path(a: (f64, f64), b: (f64, f64), aw: f64) -> String {
    let ends = edge_ends(a, (aw, NODE_H), b, (NODE_W, NODE_H), EdgePorts::default(), Dir::Lr);
    edge_shape(&ends, EdgeStyle::Curve, Dir::Lr, 0.5)
}

/// Place d'un lien parmi ceux qui sortent de sa source et ceux qui entrent dans sa cible : les
/// points d'attache s'étalent sur le bord au lieu de se superposer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct EdgePorts {
    pub out: u32,
    pub outs: u32,
    #[serde(rename = "in")]
    pub input: u32,
    pub ins: u32,
}

impl Default for EdgePorts {
    fn default() -> Self {
        Self {
            out: 0,
            outs: 1,
            input: 0,
            ins: 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EdgeEnds {
    pub x1: f64,
    pub y1: f64,
    pub x2: f64,
    pub y2: f64,
}

/// Extrémités d'un lien entre deux cartes (position et taille) : bord droit / gauche (haut / bas
/// en vertical), réparties selon `ports` sur la partie repliée de la carte.
pub fn edge_ends(
    a: (f64, f64),
    a_size: (f64, f64),
    b: (f64, f64),
    b_size: (f64, f64),
    ports: EdgePorts,
    dir: Dir,
) -> EdgeEnds {
    let spread = |i: u32, n: u32, len: f64| (len * (f64::from(i) + 1.0)) / (f64::from(n) + 1.0);
    if dir == Dir::Tb {
        return EdgeEnds {
            x1: a.0 + spread(ports.out, ports.outs, a_size.0),
            y1: a.1 + a_size.1,
            x2: b.0 + spread(ports.input, ports.ins, b_size.0),
            y2: b.1,
        };
    }
    EdgeEnds {
        x1: a.0 + a_size.0,
        y1: a.1 + spread(ports.out, ports.outs, NODE_H.min(a_size.1)),
        x2: b.0,
        y2: b.1 + spread(ports.input, ports.ins, NODE_H.min(b_size.1)),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EdgeStyle {
    Curve,
    Step,
}

/// Signe au sens de JavaScript : nul pour zéro.
fn sign(v: f64) -> f64 {
    if v == 0.0 { 0.0 } else { v.signum() }
}

/// Tracé SVG d'un lien : courbe, ou orthogonal aux coins arrondis. `lane` (0 à 1) place le
/// segment du milieu d'un lien orthogonal : des liens voisins ne se recouvrent plus.
pub fn edge_shape(e: &EdgeEnds, style: EdgeStyle, dir: Dir, lane: f64) -> String {
    // Les nombres s'écrivent comme en JavaScript : « -0 » s'y écrit « 0 ».
    let n = |v: f64| if v == 0.0 { 0.0 } else { v };
    let at = |a: f64, b: f64| a + (b - a) * (0.3 + 0.4 * lane);
    let EdgeEnds { x1, y1, x2, y2 } = *e;
    let (sx1, sy1, sx2, sy2) = (n(x1), n(y1), n(x2), n(y2));
    if style == EdgeStyle::Curve {
        if dir == Dir::Tb {
            let dy = 30f64.max((y2 - y1) / 2.0);
            let (c1, c2) = (n(y1 + dy), n(y2 - dy));
            return format!("M {sx1} {sy1} C {sx1} {c1}, {sx2} {c2}, {sx2} {sy2}");
        }
        let dx = 30f64.max((x2 - x1) / 2.0);
        let (c1, c2) = (n(x1 + dx), n(x2 - dx));
        return format!("M {sx1} {sy1} C {c1} {sy1}, {c2} {sy2}, {sx2} {sy2}");
    }
    let r = 8.0f64;
    if dir == Dir::Tb {
        let my = at(y1, y2);
        let sx = sign(x2 - x1);
        let rr = r.min((x2 - x1).abs() / 2.0).min((my - y1).abs());
        let m = n(my);
        if sx == 0.0 || rr == 0.0 {
            return format!("M {sx1} {sy1} V {m} H {sx2} V {sy2}");
        }
        let (a, b) = (n(my - rr), n(my + rr));
        let (c, d) = (n(x1 + sx * rr), n(x2 - sx * rr));
        return format!("M {sx1} {sy1} V {a} Q {sx1} {m}, {c} {m} H {d} Q {sx2} {m}, {sx2} {b} V {sy2}");
    }
    let mx = at(x1, x2);
    let sy = sign(y2 - y1);
    let rr = r.min((y2 - y1).abs() / 2.0).min((mx - x1).abs());
    let m = n(mx);
    if sy == 0.0 || rr == 0.0 {
        return format!("M {sx1} {sy1} H {m} V {sy2} H {sx2}");
    }
    let (a, b) = (n(mx - rr), n(mx + rr));
    let (c, d) = (n(y1 + sy * rr), n(y2 - sy * rr));
    format!("M {sx1} {sy1} H {a} Q {m} {sy1}, {m} {c} V {d} Q {m} {sy2}, {b} {sy2} H {sx2}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shutdown_is_out_of_the_way_to_the_merge() {
        let off = |id: &str, depends: &[&str], after| LayoutInput {
            shutdown: Some(after),
            ..task(id, depends)
        };
        let nodes = [
            task("a", &[]),
            off("lie", &["a"], false),
            off("heure", &[], false),
            off("fin", &[], true),
        ];
        let layout = layout_graph(&nodes, &LayoutOptions::default());
        let edges: Vec<(&str, &str)> = layout.edges.iter().map(|e| (&*e.from, &*e.to)).collect();
        assert_eq!(edges, [(OBJECTIVE, "a"), ("a", MERGE), ("a", "lie"), (MERGE, "fin")]);
        assert!(layout.nodes["fin"].x > layout.nodes[MERGE].x);
        // Rangé à la main, le reste laisse l'extinction derrière la fusion.
        let mut nodes = nodes;
        (nodes[0].x, nodes[0].y) = (Some(3000.0), Some(0.0));
        let layout = layout_graph(&nodes, &LayoutOptions::default());
        assert!(layout.nodes[MERGE].x > 3000.0);
        assert!(layout.nodes["fin"].x > layout.nodes[MERGE].x);
    }

    fn task(id: &str, depends: &[&str]) -> LayoutInput {
        LayoutInput {
            id: id.into(),
            depends: depends.iter().map(|d| d.to_string()).collect(),
            ..Default::default()
        }
    }

    fn layout(input: &[LayoutInput]) -> Layout {
        layout_graph(input, &LayoutOptions::default())
    }

    fn has_edge(l: &Layout, from: &str, to: &str) -> bool {
        l.edges.iter().any(|e| e.from == from && e.to == to)
    }

    #[test]
    fn places_tasks_in_layers_following_their_dependencies() {
        let l = layout(&[
            task("t1", &[]),
            task("t2", &["t1"]),
            task("t3", &["t1"]),
            task("t4", &["t2", "t3"]),
        ]);
        let layers = [OBJECTIVE, "t1", "t2", "t3", "t4", MERGE].map(|id| l.nodes[id].layer);
        assert_eq!(layers, [0, 1, 2, 2, 3, 4]);
        // Objectif vers les racines, feuilles vers la fusion.
        assert!(has_edge(&l, OBJECTIVE, "t1"));
        assert!(has_edge(&l, "t4", MERGE));
        assert_eq!(l.edges.iter().filter(|e| e.to == MERGE).count(), 1);
        // Deux nœuds d'une même couche ne se chevauchent pas.
        assert_ne!(l.nodes["t2"].y, l.nodes["t3"].y);
    }

    #[test]
    fn resists_unknown_dependencies_and_cycles() {
        let l = layout(&[task("a", &["b", "fantome"]), task("b", &["a"])]);
        assert_eq!(l.nodes.len(), 4);
        assert!(!l.edges.iter().any(|e| e.from == "fantome"));
        assert!(l.nodes.values().all(|p| p.x.is_finite() && p.y.is_finite()));
        assert!(l.width.is_finite() && l.height.is_finite());
    }

    #[test]
    fn reduces_crossings() {
        // x1 → y2 et x2 → y1 : les enfants doivent suivre l'ordre de leurs parents.
        let l = layout(&[
            task("x1", &[]),
            task("x2", &[]),
            task("y1", &["x2"]),
            task("y2", &["x1"]),
        ]);
        let y = |id: &str| l.nodes[id].y;
        assert_eq!(sign(y("x1") - y("x2")), sign(y("y2") - y("y1")));
    }

    #[test]
    fn keeps_the_positions_chosen_by_hand() {
        let mut a = task("a", &[]);
        (a.x, a.y) = (Some(500.0), Some(300.0));
        let l = layout(&[a, task("b", &["a"])]);
        let a = &l.nodes["a"];
        // Le nœud placé reste où il est ; l'objectif à gauche de l'ensemble, la fusion à droite.
        assert_eq!((a.x, a.y), (500.0, 300.0));
        assert_eq!(l.min_x, l.nodes.values().map(|p| p.x).fold(f64::INFINITY, f64::min));
        assert!(l.nodes[OBJECTIVE].x < a.x);
        assert!(l.nodes[MERGE].x > a.x.max(l.nodes["b"].x));
        assert!(l.min_x + l.width > a.x);
    }
}
