//! Graphe de démonstration : 200 nœuds en couches, dépendances pseudo-aléatoires à graine fixe.

/// Nombre de nœuds générés.
pub const NODE_COUNT: usize = 200;
const SEED: u64 = 0x1DE0_0200;

/// Dimensions des cartes, en unités du monde (celles de `src/lib/graphLayout.ts`).
pub const NODE_W: f32 = 236.;
pub const NODE_H: f32 = 88.;
/// Hauteur d'une carte qui porte des vignettes.
pub const NODE_H_IMAGES: f32 = 134.;
const GAP_X: f32 = 72.;
const GAP_Y: f32 = 22.;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Pending,
    Running,
    Review,
    Failed,
    Merged,
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            State::Pending => "En attente",
            State::Running => "En cours",
            State::Review => "Relecture",
            State::Failed => "Échec",
            State::Merged => "Fusionné",
        }
    }
}

pub struct Node {
    pub title: String,
    pub detail: String,
    pub state: State,
    pub model: &'static str,
    /// Indices des nœuds dont celui-ci dépend.
    pub deps: Vec<usize>,
    /// Numéros des images de test affichées en vignettes (de 0 à 4).
    pub images: Vec<usize>,
    /// Coin haut gauche, en unités du monde.
    pub x: f32,
    pub y: f32,
}

impl Node {
    pub fn height(&self) -> f32 {
        if self.images.is_empty() {
            NODE_H
        } else {
            NODE_H_IMAGES
        }
    }
}

/// Lien de dépendance, avec la place de ses extrémités sur les bords des cartes.
pub struct Edge {
    pub from: usize,
    pub to: usize,
    /// Fraction de la hauteur repliée où le lien quitte `from`.
    pub out_at: f32,
    /// Fraction de la hauteur repliée où le lien arrive sur `to`.
    pub in_at: f32,
}

pub struct Graph {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub image_count: usize,
}

/// SplitMix64 : reproductible et sans dépendance.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

const VERBS: [&str; 8] = [
    "Porter",
    "Tester",
    "Corriger",
    "Mesurer",
    "Extraire",
    "Brancher",
    "Documenter",
    "Refondre",
];
const SUBJECTS: [&str; 10] = [
    "l'éditeur",
    "le terminal",
    "la recherche",
    "les réglages",
    "le volet Git",
    "le client LSP",
    "la palette",
    "les quotas",
    "l'export PNG",
    "les vignettes",
];

impl Graph {
    pub fn generate() -> Self {
        let mut rng = Rng(SEED);
        let mut nodes: Vec<Node> = Vec::with_capacity(NODE_COUNT);
        let mut layers: Vec<Vec<usize>> = Vec::new();
        let mut image_count = 0;

        while nodes.len() < NODE_COUNT {
            let width = (8 + rng.below(9)).min(NODE_COUNT - nodes.len());
            let mut layer = Vec::with_capacity(width);
            for _ in 0..width {
                let id = nodes.len();
                let mut deps = Vec::new();
                if let Some(previous) = layers.last() {
                    for _ in 0..1 + usize::from(rng.below(3) == 0) {
                        deps.push(previous[rng.below(previous.len())]);
                    }
                    // De temps en temps, un lien qui saute une couche.
                    if layers.len() > 1 && rng.below(8) == 0 {
                        let older = &layers[layers.len() - 2];
                        deps.push(older[rng.below(older.len())]);
                    }
                    deps.sort_unstable();
                    deps.dedup();
                }
                let images = if rng.below(2) == 0 {
                    let count = 1 + rng.below(4);
                    let first = image_count;
                    image_count += count;
                    (first..image_count).collect()
                } else {
                    Vec::new()
                };
                let state = match layers.len() {
                    0..=5 => State::Merged,
                    _ => match rng.below(10) {
                        0..=2 => State::Running,
                        3 => State::Review,
                        4 => State::Failed,
                        _ => State::Pending,
                    },
                };
                nodes.push(Node {
                    title: format!(
                        "{} {}",
                        VERBS[rng.below(VERBS.len())],
                        SUBJECTS[rng.below(SUBJECTS.len())]
                    ),
                    detail: format!("T{:03} · {} fichiers prévus", id + 1, 1 + rng.below(12)),
                    state,
                    model: ["Opus 5.6", "Sonnet 5.6", "Haiku 5.5"][rng.below(3)],
                    deps,
                    images,
                    x: 0.,
                    y: 0.,
                });
                layer.push(id);
            }
            layers.push(layer);
        }

        place(&mut nodes, &mut layers);
        let edges = edges(&nodes);
        Graph {
            nodes,
            edges,
            image_count,
        }
    }
}

/// Une colonne par couche ; l'ordre suit la moyenne des parents pour limiter les croisements.
fn place(nodes: &mut [Node], layers: &mut [Vec<usize>]) {
    let mut centers = vec![0.; nodes.len()];
    for (li, layer) in layers.iter_mut().enumerate() {
        if li > 0 {
            let key = |id: usize| {
                let deps = &nodes[id].deps;
                deps.iter().map(|&d| centers[d]).sum::<f32>() / deps.len().max(1) as f32
            };
            layer.sort_by(|&a, &b| key(a).total_cmp(&key(b)));
        }
        let height: f32 = layer.iter().map(|&id| nodes[id].height() + GAP_Y).sum();
        let mut y = -(height - GAP_Y) / 2.;
        for &id in layer.iter() {
            nodes[id].x = li as f32 * (NODE_W + GAP_X);
            nodes[id].y = y;
            centers[id] = y + nodes[id].height() / 2.;
            y += nodes[id].height() + GAP_Y;
        }
    }
}

/// Les points d'attache s'étalent sur le bord des cartes, dans l'ordre vertical des voisins.
fn edges(nodes: &[Node]) -> Vec<Edge> {
    let mut edges: Vec<Edge> = nodes
        .iter()
        .enumerate()
        .flat_map(|(to, node)| {
            node.deps.iter().map(move |&from| Edge {
                from,
                to,
                out_at: 0.5,
                in_at: 0.5,
            })
        })
        .collect();
    for outgoing in [true, false] {
        // (carte qui porte le bord, hauteur du voisin, lien)
        let mut ends: Vec<(usize, f32, usize)> = edges
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let (own, other) = if outgoing {
                    (e.from, e.to)
                } else {
                    (e.to, e.from)
                };
                (own, nodes[other].y, i)
            })
            .collect();
        ends.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
        for group in ends.chunk_by(|a, b| a.0 == b.0) {
            for (rank, &(_, _, i)) in group.iter().enumerate() {
                let at = (rank + 1) as f32 / (group.len() + 1) as f32;
                if outgoing {
                    edges[i].out_at = at;
                } else {
                    edges[i].in_at = at;
                }
            }
        }
    }
    edges
}
