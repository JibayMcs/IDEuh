//! Tracé des liens entre cartes, et fichiers partagés entre les nœuds : deux nœuds dont les verrous
//! se recouvrent (l'un au moins en exclusif) ne tournent jamais en même temps, même sans
//! dépendance. Avec la règle de recouvrement de l'ordonnanceur.

use ideuh_core::graph_model::layout::{Dir, NODE_H};
use ideuh_core::orchestrator::{GraphNode, Lock, LockMode};
use ideuh_core::scheduler::overlap;

use super::state::At;

/// Morceau d'un tracé, en coordonnées du monde.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Step {
    Move(At),
    Line(At),
    /// Point de contrôle, puis arrivée.
    Quad(At, At),
    Cubic(At, At, At),
    Close,
}

impl Step {
    /// Points du morceau, contrôles compris : le tracé reste dans leur enveloppe.
    pub fn points(&self) -> impl Iterator<Item = At> {
        let points = match *self {
            Self::Move(p) | Self::Line(p) => [Some(p), None, None],
            Self::Quad(c, p) => [Some(c), Some(p), None],
            Self::Cubic(a, b, p) => [Some(a), Some(b), Some(p)],
            Self::Close => [None; 3],
        };
        points.into_iter().flatten()
    }
}

/// Lit un tracé écrit par `edge_shape` du cœur (commandes absolues M, H, V, Q et C).
pub fn parse_path(path: &str) -> Vec<Step> {
    let mut commands: Vec<(char, Vec<f64>)> = Vec::new();
    for word in path.split([' ', ',']).filter(|word| !word.is_empty()) {
        match word.parse::<f64>() {
            Ok(number) => {
                if let Some((_, values)) = commands.last_mut() {
                    values.push(number);
                }
            }
            Err(_) => commands.extend(word.chars().next().map(|c| (c, Vec::new()))),
        }
    }
    let mut at = (0., 0.);
    let mut steps = Vec::new();
    for (command, values) in commands {
        let step = match (command, &values[..]) {
            ('M', &[x, y]) => Step::Move((x, y)),
            ('H', &[x]) => Step::Line((x, at.1)),
            ('V', &[y]) => Step::Line((at.0, y)),
            ('Q', &[a, b, x, y]) => Step::Quad((a, b), (x, y)),
            ('C', &[a, b, c, d, x, y]) => Step::Cubic((a, b), (c, d), (x, y)),
            _ => continue,
        };
        at = step.points().last().unwrap_or(at);
        steps.push(step);
    }
    steps
}

/// Le tracé en segments assez courts pour mesurer une distance.
pub fn flatten(steps: &[Step]) -> Vec<At> {
    const PARTS: u32 = 24;
    let mut points: Vec<At> = Vec::new();
    for step in steps {
        let from = points.last().copied().unwrap_or_default();
        let mut curve = |point: &dyn Fn(f64, f64) -> At| {
            points.extend((1..=PARTS).map(|part| {
                let t = f64::from(part) / f64::from(PARTS);
                point(t, 1. - t)
            }));
        };
        match *step {
            Step::Move(p) | Step::Line(p) => points.push(p),
            Step::Quad(c, p) => curve(&|t, s| {
                let mix = |a: f64, b: f64, d: f64| s * s * a + 2. * s * t * b + t * t * d;
                (mix(from.0, c.0, p.0), mix(from.1, c.1, p.1))
            }),
            Step::Cubic(a, b, p) => curve(&|t, s| {
                let mix = |o: f64, a: f64, b: f64, p: f64| {
                    s * s * s * o + 3. * s * s * t * a + 3. * s * t * t * b + t * t * t * p
                };
                (mix(from.0, a.0, b.0, p.0), mix(from.1, a.1, b.1, p.1))
            }),
            Step::Close => {}
        }
    }
    points
}

/// Traits d'un pointillé qui avance le long du tracé, décalé de `shift`.
pub fn marching(steps: &[Step], on: f64, off: f64, shift: f64) -> Vec<Step> {
    let points = flatten(steps);
    let mut out = Vec::new();
    // Ce qui reste du trait ou du blanc où l'on est.
    let phase = shift.rem_euclid(on + off);
    let (mut drawing, mut left) = if phase < off {
        (false, phase)
    } else {
        (true, phase - off)
    };
    if let Some(start) = points.first().filter(|_| drawing) {
        out.push(Step::Move(*start));
    }
    for pair in points.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        let length = (to.0 - from.0).hypot(to.1 - from.1);
        let mut done = 0.;
        while length - done > left {
            done += left;
            let part = done / length;
            let at = (
                from.0 + (to.0 - from.0) * part,
                from.1 + (to.1 - from.1) * part,
            );
            out.push(if drawing {
                Step::Line(at)
            } else {
                Step::Move(at)
            });
            drawing = !drawing;
            left = if drawing { on } else { off };
        }
        left -= length - done;
        if drawing && length > done {
            out.push(Step::Line(to));
        }
    }
    out
}

/// Pointe de flèche dont le bout est en `tip`, venant de `from`.
pub fn arrow(tip: At, from: At, length: f64) -> [Step; 4] {
    let (dx, dy) = (tip.0 - from.0, tip.1 - from.1);
    let distance = dx.hypot(dy).max(1e-6);
    let (ux, uy) = (dx / distance * length, dy / distance * length);
    let (bx, by) = (tip.0 - ux, tip.1 - uy);
    [
        Step::Move(tip),
        Step::Line((bx - uy * 0.6, by + ux * 0.6)),
        Step::Line((bx + uy * 0.6, by - ux * 0.6)),
        Step::Close,
    ]
}

/// Qui modifie les fichiers partagés.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Writer {
    A,
    B,
    Both,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileLink {
    pub a: String,
    pub b: String,
    /// Zones communes (le motif le plus précis de chaque recouvrement).
    pub patterns: Vec<String>,
    pub writer: Writer,
}

impl FileLink {
    /// Nom court des fichiers partagés, et combien d'autres zones.
    pub fn label(&self) -> String {
        let first = self.patterns.first().map_or("", String::as_str);
        let trimmed = first.trim_end_matches('*').trim_end_matches('/');
        let name = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
        let name = if name.is_empty() { first } else { name };
        match self.patterns.len() {
            0 | 1 => name.to_string(),
            count => format!("{name} +{}", count - 1),
        }
    }
}

/// Longueur de la partie sans joker d'un motif : la plus longue est la plus précise.
fn literal(pattern: &str) -> usize {
    let pattern = pattern.strip_prefix("./").unwrap_or(pattern);
    pattern.find(['*', '?', '[', '{']).unwrap_or(pattern.len())
}

/// Ce dont dépendent les liens de fichiers : ils ne sont refaits que s'il change.
#[derive(Debug, Clone, PartialEq)]
pub struct Zones {
    id: String,
    repo: String,
    depends: Vec<String>,
    locks: Vec<Lock>,
}

impl Zones {
    pub fn of(node: &GraphNode) -> Self {
        Self {
            id: node.id.clone(),
            repo: node.repo.clone(),
            depends: node.depends.clone(),
            locks: node.locks.clone(),
        }
    }
}

/// Paires de nœuds que leurs verrous empêchent de tourner ensemble, hors celles déjà reliées par
/// une dépendance directe : elles se suivent de toute façon.
pub fn file_links(nodes: &[Zones]) -> Vec<FileLink> {
    let mut links = Vec::new();
    for (rank, a) in nodes.iter().enumerate() {
        for b in &nodes[rank + 1..] {
            // Verrous relatifs au dépôt du nœud : deux dépôts ne se gênent jamais.
            if a.repo != b.repo || a.depends.contains(&b.id) || b.depends.contains(&a.id) {
                continue;
            }
            let mut patterns: Vec<String> = Vec::new();
            let (mut a_writes, mut b_writes) = (false, false);
            for la in &a.locks {
                for lb in &b.locks {
                    let writes = [la, lb].map(|lock| lock.mode == LockMode::Exclusive);
                    if writes == [false; 2] || !overlap(&la.pattern, &lb.pattern) {
                        continue;
                    }
                    a_writes |= writes[0];
                    b_writes |= writes[1];
                    let precise = if literal(&la.pattern) >= literal(&lb.pattern) {
                        &la.pattern
                    } else {
                        &lb.pattern
                    };
                    if !patterns.contains(precise) {
                        patterns.push(precise.clone());
                    }
                }
            }
            if !patterns.is_empty() {
                links.push(FileLink {
                    a: a.id.clone(),
                    b: b.id.clone(),
                    patterns,
                    writer: match (a_writes, b_writes) {
                        (true, true) => Writer::Both,
                        (true, false) => Writer::A,
                        _ => Writer::B,
                    },
                });
            }
        }
    }
    links
}

/// Carte vue par un arc : position, taille et couche.
#[derive(Debug, Clone, Copy)]
pub struct Anchor {
    pub at: At,
    pub size: At,
    pub layer: usize,
}

/// Arc entre deux cartes qui partagent des fichiers, et son milieu. Dans une même couche il passe
/// par l'extérieur, pour ne traverser aucune carte.
pub fn arc(a: Anchor, b: Anchor, dir: Dir) -> ([Step; 2], At) {
    let ((ax, ay), (bx, by)) = (a.at, b.at);
    let ((aw, ah), (bw, bh)) = (a.size, b.size);
    let (ha, hb) = (ah.min(NODE_H), bh.min(NODE_H));
    if a.layer == b.layer && dir == Dir::Lr {
        let (p, q) = ((ax + aw, ay + ha * 0.82), (bx + bw, by + hb * 0.82));
        let edge = p.0.max(q.0);
        let cx = edge + 34. + (q.1 - p.1).abs() / 8.;
        let middle = (edge + (cx - edge) * 0.75, (p.1 + q.1) / 2.);
        let curve = Step::Cubic((cx, p.1), (cx, q.1), q);
        return ([Step::Move(p), curve], middle);
    }
    if a.layer == b.layer {
        let (p, q) = ((ax + aw * 0.82, ay + ah), (bx + bw * 0.18, by + bh));
        let cy = p.1.max(q.1) + 30. + (q.0 - p.0).abs() / 8.;
        let middle = ((p.0 + q.0) / 2., (p.1 + q.1) / 8. + cy * 0.75);
        let curve = Step::Cubic((p.0, cy), (q.0, cy), q);
        return ([Step::Move(p), curve], middle);
    }
    let (ca, cb) = ((ax + aw / 2., ay + ha / 2.), (bx + bw / 2., by + hb / 2.));
    let (dx, dy) = (cb.0 - ca.0, cb.1 - ca.1);
    let length = dx.hypot(dy).max(1.);
    let bulge = (40. + length / 4.).min(120.);
    let c = (
        (ca.0 + cb.0) / 2. - dy / length * bulge,
        (ca.1 + cb.1) / 2. + dx / length * bulge,
    );
    // Départ et arrivée au bord des cartes, pour que les flèches se voient.
    let border = |o: At, w: f64, h: f64| {
        let (vx, vy) = (c.0 - o.0, c.1 - o.1);
        let k = (w / 2. / vx.abs()).min(h / 2. / vy.abs()).min(1.);
        (o.0 + vx * k, o.1 + vy * k)
    };
    let (p, q) = (border(ca, aw, ha), border(cb, bw, hb));
    let middle = ((p.0 + 2. * c.0 + q.0) / 4., (p.1 + 2. * c.1 + q.1) / 4.);
    ([Step::Move(p), Step::Quad(c, q)], middle)
}

#[cfg(test)]
mod tests {
    use ideuh_core::graph_model::layout::{EdgeEnds, EdgeStyle, edge_shape};

    use super::*;

    #[test]
    fn dashes_march_along_the_line() {
        let line = [Step::Move((0., 0.)), Step::Line((20., 0.))];
        let x = |step: &Step| match step {
            Step::Move(p) => (true, p.0),
            Step::Line(p) => (false, p.0),
            other => panic!("{other:?}"),
        };
        let dashes = |shift| -> Vec<_> { marching(&line, 6., 4., shift).iter().map(x).collect() };
        // Un blanc, un trait, un blanc, un trait ; puis tout a glissé vers l'arrivée.
        let (up, to) = (true, false);
        assert_eq!(dashes(0.), [(up, 0.), (to, 6.), (up, 10.), (to, 16.)]);
        assert_eq!(dashes(2.), [(up, 2.), (to, 8.), (up, 12.), (to, 18.)]);
        assert_eq!(
            dashes(6.),
            [
                (up, 0.),
                (to, 2.),
                (up, 6.),
                (to, 12.),
                (up, 16.),
                (to, 20.)
            ]
        );
        assert_eq!(dashes(10.), dashes(0.), "le cycle se referme sans saut");
        assert!(marching(&[], 6., 4., 0.).is_empty());
    }

    fn zones(id: &str, depends: &[&str], mode: LockMode, pattern: &str) -> Zones {
        Zones {
            id: id.into(),
            repo: String::new(),
            depends: depends.iter().map(ToString::to_string).collect(),
            locks: vec![Lock {
                pattern: pattern.into(),
                mode,
            }],
        }
    }

    /// Nom d'un groupe de fichiers partagés.
    #[test]
    fn nodes_with_conflicting_locks_are_linked_unless_they_follow_each_other() {
        use LockMode::{Exclusive, Shared};
        let mut nodes = [
            zones("a1", &[], Exclusive, "routes/web.php"),
            zones("a2", &[], Shared, "routes/**"),
            zones("a3", &["a1"], Exclusive, "routes/web.php"),
            zones("a4", &[], Shared, "routes/web.php"),
        ];
        let links = file_links(&nodes);
        let found: Vec<_> = links
            .iter()
            .map(|l| (l.a.as_str(), l.b.as_str(), l.writer))
            .collect();
        assert_eq!(
            found,
            [
                ("a1", "a2", Writer::A),
                ("a1", "a4", Writer::A),
                ("a2", "a3", Writer::B),
                ("a3", "a4", Writer::A),
            ]
        );
        assert!(links.iter().all(|l| l.patterns == ["routes/web.php"]));
        // Un autre dépôt : ses chemins ne sont pas les mêmes.
        nodes[0].repo = "autre".into();
        assert_eq!(file_links(&nodes).len(), 2);
    }

    #[test]
    fn a_link_is_named_after_its_files() {
        let named = |patterns: &[&str]| {
            let patterns = patterns.iter().map(ToString::to_string).collect();
            let (a, b, writer) = ("a".into(), "b".into(), Writer::Both);
            FileLink {
                a,
                b,
                patterns,
                writer,
            }
            .label()
        };
        assert_eq!(named(&["src/lib/**"]), "lib");
        assert_eq!(named(&["src/lib/api.ts", "Cargo.toml"]), "api.ts +1");
        assert_eq!(named(&["**"]), "**");
    }

    #[test]
    fn paths_of_the_core_are_read() {
        let ends = EdgeEnds {
            x1: 0.,
            y1: 10.,
            x2: 100.,
            y2: 90.,
        };
        for style in [EdgeStyle::Curve, EdgeStyle::Step] {
            for dir in [Dir::Lr, Dir::Tb] {
                let steps = parse_path(&edge_shape(&ends, style, dir, 0.5));
                let points = flatten(&steps);
                assert_eq!(points.first(), Some(&(0., 10.)));
                let last = points.last().unwrap();
                assert!((last.0 - 100.).abs() < 1e-9 && (last.1 - 90.).abs() < 1e-9);
                let sharp = steps.iter().any(|s| matches!(s, Step::Line(_)));
                assert_eq!(sharp, style == EdgeStyle::Step);
            }
        }
    }
}
