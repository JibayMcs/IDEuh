// Disposition d'un graphe de tâches, de gauche à droite : un nœud « Objectif » en tête, les
// tâches en couches selon leurs dépendances (plus long chemin depuis les racines), un nœud
// « Fusion » en bout de chaîne. Dans chaque couche, l'ordre suit la moyenne des positions
// des voisins (balayages aller-retour) pour limiter les croisements. Sans dépendance : ces
// graphes comptent quelques dizaines de nœuds tout au plus.

export const OBJECTIVE = "__objective";
export const MERGE = "__merge";

export const NODE_W = 236;
export const NODE_H = 88;
const GAP_X = 72;
const GAP_Y = 22;

export interface LayoutInput {
  id: string;
  depends: string[];
  /** Position choisie à la main (sinon disposition automatique). */
  x?: number | null;
  y?: number | null;
}

export interface Placed {
  id: string;
  x: number;
  y: number;
  layer: number;
}

export interface Edge {
  from: string;
  to: string;
}

export interface Layout {
  nodes: Map<string, Placed>;
  edges: Edge[];
  /** Coin haut gauche de l'ensemble (positions à la main : il peut être négatif). */
  minX: number;
  minY: number;
  width: number;
  height: number;
}

export function layoutGraph(input: LayoutInput[]): Layout {
  const ids = new Set(input.map((n) => n.id));
  // Dépendances inconnues ignorées (le plan est signalé invalide par ailleurs).
  const deps = new Map(input.map((n) => [n.id, n.depends.filter((d) => ids.has(d) && d !== n.id)]));

  // Couche = plus long chemin depuis une racine ; un cycle éventuel est coupé.
  const layer = new Map<string, number>();
  const visiting = new Set<string>();
  const depth = (id: string): number => {
    const known = layer.get(id);
    if (known !== undefined) return known;
    if (visiting.has(id)) return 1;
    visiting.add(id);
    const d = 1 + Math.max(0, ...deps.get(id)!.map(depth));
    visiting.delete(id);
    layer.set(id, d);
    return d;
  };
  input.forEach((n) => depth(n.id));
  const last = Math.max(0, ...layer.values()) + 1;
  layer.set(OBJECTIVE, 0);
  layer.set(MERGE, last);

  const children = new Map<string, string[]>([...ids].map((id) => [id, []]));
  for (const [id, ds] of deps) for (const d of ds) children.get(d)!.push(id);

  const edges: Edge[] = [];
  for (const n of input) {
    if (!deps.get(n.id)!.length) edges.push({ from: OBJECTIVE, to: n.id });
    for (const d of deps.get(n.id)!) edges.push({ from: d, to: n.id });
    if (!children.get(n.id)!.length) edges.push({ from: n.id, to: MERGE });
  }
  if (!input.length) edges.push({ from: OBJECTIVE, to: MERGE });

  // Couches dans l'ordre du plan, puis balayages par barycentre.
  const layers: string[][] = Array.from({ length: last + 1 }, () => []);
  layers[0].push(OBJECTIVE);
  for (const n of input) layers[layer.get(n.id)!].push(n.id);
  layers[last].push(MERGE);
  const pos = new Map<string, number>();
  const index = () => layers.forEach((l) => l.forEach((id, i) => pos.set(id, i)));
  index();
  const incoming = (id: string) => edges.filter((e) => e.to === id).map((e) => e.from);
  const outgoing = (id: string) => edges.filter((e) => e.from === id).map((e) => e.to);
  const center = (ns: string[], self: string) =>
    ns.length ? ns.reduce((s, n) => s + pos.get(n)!, 0) / ns.length : pos.get(self)!;
  for (let sweep = 0; sweep < 4; sweep++) {
    const down = sweep % 2 === 0;
    const order = down ? layers.slice(1) : layers.slice(0, -1).reverse();
    for (const l of order) {
      const key = new Map(l.map((id) => [id, center(down ? incoming(id) : outgoing(id), id)]));
      l.sort((a, b) => key.get(a)! - key.get(b)! || pos.get(a)! - pos.get(b)!);
      l.forEach((id, i) => pos.set(id, i));
    }
  }

  const tallest = Math.max(...layers.map((l) => l.length));
  const height = tallest * NODE_H + (tallest - 1) * GAP_Y;
  const nodes = new Map<string, Placed>();
  layers.forEach((l, li) => {
    const h = l.length * NODE_H + (l.length - 1) * GAP_Y;
    const top = (height - h) / 2;
    l.forEach((id, i) => nodes.set(id, { id, layer: li, x: li * (NODE_W + GAP_X), y: top + i * (NODE_H + GAP_Y) }));
  });
  const auto = { nodes, edges, minX: 0, minY: 0, width: layers.length * NODE_W + (layers.length - 1) * GAP_X, height };
  return input.some((n) => n.x != null && n.y != null) ? withPositions(auto, input) : auto;
}

/**
 * Positions choisies à la main appliquées par-dessus la disposition automatique ; l'objectif
 * et la fusion se placent avant et après l'ensemble. Les coordonnées restent celles du monde
 * (un nœud déplacé ne bouge plus) : l'affichage décale de `minX`, `minY`.
 */
function withPositions(layout: Layout, input: LayoutInput[]): Layout {
  for (const n of input) {
    const p = layout.nodes.get(n.id);
    if (p && n.x != null && n.y != null) Object.assign(p, { x: n.x, y: n.y });
  }
  const tasks = [...layout.nodes.values()].filter((p) => p.id !== OBJECTIVE && p.id !== MERGE);
  if (tasks.length) {
    const xs = tasks.map((p) => p.x);
    const ys = tasks.map((p) => p.y);
    const middle = (Math.min(...ys) + Math.max(...ys)) / 2;
    Object.assign(layout.nodes.get(OBJECTIVE)!, { x: Math.min(...xs) - NODE_W - GAP_X, y: middle });
    Object.assign(layout.nodes.get(MERGE)!, { x: Math.max(...xs) + NODE_W + GAP_X, y: middle });
  }
  const all = [...layout.nodes.values()];
  const minX = Math.min(...all.map((p) => p.x));
  const minY = Math.min(...all.map((p) => p.y));
  return {
    ...layout,
    minX,
    minY,
    width: Math.max(...all.map((p) => p.x)) + NODE_W - minX,
    height: Math.max(...all.map((p) => p.y)) + NODE_H - minY,
  };
}

/** Courbe d'un lien, du bord droit de `a` (large de `aw`) au bord gauche de `b`. Les liens
 *  partent à mi-hauteur d'une carte repliée, qu'elle soit dépliée ou non. */
export function edgePath(a: { x: number; y: number }, b: { x: number; y: number }, aw = NODE_W): string {
  const x1 = a.x + aw;
  const y1 = a.y + NODE_H / 2;
  const x2 = b.x;
  const y2 = b.y + NODE_H / 2;
  const dx = Math.max(30, (x2 - x1) / 2);
  return `M ${x1} ${y1} C ${x1 + dx} ${y1}, ${x2 - dx} ${y2}, ${x2} ${y2}`;
}
