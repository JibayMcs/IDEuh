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
  /** Taille de la carte (sinon `NODE_W` × `NODE_H`). */
  w?: number;
  h?: number;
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

/** Sens de la disposition (gauche à droite ou haut en bas) et espacement. */
export interface LayoutOptions {
  dir?: "lr" | "tb";
  spacing?: "normal" | "wide";
  /** Objectif et fusion : taille (d'après leur texte) et position choisie à la main. */
  endpoints?: Partial<
    Record<typeof OBJECTIVE | typeof MERGE, { w: number; h: number; x?: number | null; y?: number | null }>
  >;
}

export function layoutGraph(input: LayoutInput[], opts: LayoutOptions = {}): Layout {
  const tb = opts.dir === "tb";
  const wide = opts.spacing === "wide" ? 1.8 : 1;
  // Écart entre couches (axe principal) et entre cartes d'une couche (axe transverse).
  const gapMain = (tb ? 56 : GAP_X) * wide;
  const gapCross = (tb ? 28 : GAP_Y) * wide;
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

  // Cartes de tailles différentes (titres longs, tailles choisies) : chaque colonne prend la
  // largeur de sa carte la plus large, chaque pile la hauteur de ses cartes.
  const sizes = new Map(input.map((n) => [n.id, { w: n.w ?? NODE_W, h: n.h ?? NODE_H }]));
  const ends = opts.endpoints ?? {};
  for (const [id, e] of Object.entries(ends)) if (e) sizes.set(id, { w: e.w, h: e.h });
  const sizeOf = (id: string) => sizes.get(id) ?? { w: NODE_W, h: NODE_H };
  // Axe principal : le long des couches ; transverse : les cartes d'une même couche.
  const main = (id: string) => (tb ? sizeOf(id).h : sizeOf(id).w);
  const cross = (id: string) => (tb ? sizeOf(id).w : sizeOf(id).h);
  const stack = (l: string[]) => l.reduce((s, id) => s + cross(id), 0) + (l.length - 1) * gapCross;
  const breadth = Math.max(...layers.map(stack));
  const nodes = new Map<string, Placed>();
  let along = 0;
  layers.forEach((l, li) => {
    let at = (breadth - stack(l)) / 2;
    for (const id of l) {
      nodes.set(id, tb ? { id, layer: li, x: at, y: along } : { id, layer: li, x: along, y: at });
      at += cross(id) + gapCross;
    }
    along += Math.max(...l.map(main)) + gapMain;
  });
  const length = along - gapMain;
  const auto = {
    nodes,
    edges,
    minX: 0,
    minY: 0,
    width: tb ? breadth : length,
    height: tb ? length : breadth,
  };
  const placed = (n: { x?: number | null; y?: number | null } | undefined) => n?.x != null && n?.y != null;
  if (!input.some(placed) && !Object.values(ends).some(placed)) return auto;
  const out = input.some(placed) ? withPositions(auto, input, sizeOf, tb, gapMain) : auto;
  // Objectif et fusion déplacés à la main : à leur place, et l'ensemble recadré.
  for (const [id, e] of Object.entries(ends)) {
    if (e && placed(e)) Object.assign(out.nodes.get(id)!, { x: e.x, y: e.y });
  }
  return bounds(out, sizeOf);
}

/**
 * Positions choisies à la main appliquées par-dessus la disposition automatique ; l'objectif
 * et la fusion se placent avant et après l'ensemble. Les coordonnées restent celles du monde
 * (un nœud déplacé ne bouge plus) : l'affichage décale de `minX`, `minY`.
 */
function withPositions(
  layout: Layout,
  input: LayoutInput[],
  sizeOf: (id: string) => { w: number; h: number },
  tb = false,
  gap = GAP_X,
): Layout {
  for (const n of input) {
    const p = layout.nodes.get(n.id);
    if (p && n.x != null && n.y != null) Object.assign(p, { x: n.x, y: n.y });
  }
  const tasks = [...layout.nodes.values()].filter((p) => p.id !== OBJECTIVE && p.id !== MERGE);
  if (tasks.length) {
    if (tb) {
      const xs = tasks.map((p) => p.x);
      const center = (Math.min(...xs) + Math.max(...xs)) / 2;
      const top = Math.min(...tasks.map((p) => p.y));
      Object.assign(layout.nodes.get(OBJECTIVE)!, { x: center, y: top - sizeOf(OBJECTIVE).h - gap });
      const bottom = Math.max(...tasks.map((p) => p.y + sizeOf(p.id).h));
      Object.assign(layout.nodes.get(MERGE)!, { x: center, y: bottom + gap });
    } else {
      const xs = tasks.map((p) => p.x);
      const ys = tasks.map((p) => p.y);
      const middle = (Math.min(...ys) + Math.max(...ys)) / 2;
      Object.assign(layout.nodes.get(OBJECTIVE)!, { x: Math.min(...xs) - sizeOf(OBJECTIVE).w - gap, y: middle });
      const right = Math.max(...tasks.map((p) => p.x + sizeOf(p.id).w));
      Object.assign(layout.nodes.get(MERGE)!, { x: right + gap, y: middle });
    }
  }
  return bounds(layout, sizeOf);
}

/** Cadre de l'ensemble des cartes (positions à la main : il peut commencer en négatif). */
function bounds(layout: Layout, sizeOf: (id: string) => { w: number; h: number }): Layout {
  const all = [...layout.nodes.values()];
  const minX = Math.min(...all.map((p) => p.x));
  const minY = Math.min(...all.map((p) => p.y));
  return {
    ...layout,
    minX,
    minY,
    width: Math.max(...all.map((p) => p.x + sizeOf(p.id).w)) - minX,
    height: Math.max(...all.map((p) => p.y + sizeOf(p.id).h)) - minY,
  };
}

/** Courbe d'un lien, du bord droit de `a` (large de `aw`) au bord gauche de `b`. Les liens
 *  partent à mi-hauteur d'une carte repliée, qu'elle soit dépliée ou non. */
export function edgePath(a: { x: number; y: number }, b: { x: number; y: number }, aw = NODE_W): string {
  return edgeShape(edgeEnds(a, { w: aw, h: NODE_H }, b, { w: NODE_W, h: NODE_H }), "curve", "lr");
}

/** Place d'un lien parmi ceux qui sortent de sa source et ceux qui entrent dans sa cible :
 *  les points d'attache s'étalent sur le bord au lieu de se superposer. */
export interface EdgePorts {
  out: number;
  outs: number;
  in: number;
  ins: number;
}

export interface EdgeEnds {
  x1: number;
  y1: number;
  x2: number;
  y2: number;
}

/** Extrémités d'un lien : bord droit / gauche (haut / bas en vertical), réparties selon `ports`
 *  sur la partie repliée de la carte. */
export function edgeEnds(
  a: { x: number; y: number },
  as: { w: number; h: number },
  b: { x: number; y: number },
  bs: { w: number; h: number },
  ports: EdgePorts = { out: 0, outs: 1, in: 0, ins: 1 },
  dir: "lr" | "tb" = "lr",
): EdgeEnds {
  const spread = (i: number, n: number, len: number) => (len * (i + 1)) / (n + 1);
  if (dir === "tb") {
    return {
      x1: a.x + spread(ports.out, ports.outs, as.w),
      y1: a.y + as.h,
      x2: b.x + spread(ports.in, ports.ins, bs.w),
      y2: b.y,
    };
  }
  const band = Math.min(NODE_H, as.h);
  return {
    x1: a.x + as.w,
    y1: a.y + spread(ports.out, ports.outs, band),
    x2: b.x,
    y2: b.y + spread(ports.in, ports.ins, Math.min(NODE_H, bs.h)),
  };
}

/** Tracé d'un lien : courbe, ou orthogonal aux coins arrondis. `lane` (0 à 1) place le
 *  segment du milieu d'un lien orthogonal : des liens voisins ne se recouvrent plus. */
export function edgeShape(e: EdgeEnds, style: "curve" | "step", dir: "lr" | "tb", lane = 0.5): string {
  const at = (a: number, b: number) => a + (b - a) * (0.3 + 0.4 * lane);
  const { x1, y1, x2, y2 } = e;
  if (style === "curve") {
    if (dir === "tb") {
      const dy = Math.max(30, (y2 - y1) / 2);
      return `M ${x1} ${y1} C ${x1} ${y1 + dy}, ${x2} ${y2 - dy}, ${x2} ${y2}`;
    }
    const dx = Math.max(30, (x2 - x1) / 2);
    return `M ${x1} ${y1} C ${x1 + dx} ${y1}, ${x2 - dx} ${y2}, ${x2} ${y2}`;
  }
  const r = 8;
  if (dir === "tb") {
    const my = at(y1, y2);
    const sx = Math.sign(x2 - x1);
    const rr = Math.min(r, Math.abs(x2 - x1) / 2, Math.abs(my - y1));
    if (!sx || !rr) return `M ${x1} ${y1} V ${my} H ${x2} V ${y2}`;
    return `M ${x1} ${y1} V ${my - rr} Q ${x1} ${my}, ${x1 + sx * rr} ${my} H ${x2 - sx * rr} Q ${x2} ${my}, ${x2} ${my + rr} V ${y2}`;
  }
  const mx = at(x1, x2);
  const sy = Math.sign(y2 - y1);
  const rr = Math.min(r, Math.abs(y2 - y1) / 2, Math.abs(mx - x1));
  if (!sy || !rr) return `M ${x1} ${y1} H ${mx} V ${y2} H ${x2}`;
  return `M ${x1} ${y1} H ${mx - rr} Q ${mx} ${y1}, ${mx} ${y1 + sy * rr} V ${y2 - sy * rr} Q ${mx} ${y2}, ${mx + rr} ${y2} H ${x2}`;
}
