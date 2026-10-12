// Modèle de l'usine du mode cinéma, sans canvas : une station (poste + petit Claude ouvrier)
// par nœud du graphe, rangées en colonnes selon les couches de dépendances (comme
// src/lib/graphLayout.ts, de gauche à droite), un tapis roulant au pied des stations qui mène
// au portail « Fusion », des tuyaux pour les dépendances. Autour : le mur du fond et ses
// fenêtres, une allée de circulation sous le tapis, une réserve tout en bas, et un décor
// (étagères, caisses, plantes, taches...) tiré d'une graine stable. Les unités sont des pixels
// d'art : le rendu (render.ts) les agrandit d'une échelle entière.

import type { NodeKind, NodeState } from "../../lib/api";
import { layoutGraph, MERGE, OBJECTIVE } from "../../lib/graphLayout";

/** Côté d'une tuile du sol. */
export const TILE = 16;
/** Cellule d'une station : le poste en haut, l'ouvrier devant. */
export const STATION_W = 64;
export const STATION_H = 64;
/** Pas entre deux colonnes (couches) et deux rangées d'une même couche. */
const COL_W = 7 * TILE;
const ROW_H = 5 * TILE;
const MARGIN = 2 * TILE;
const BELT_H = TILE;
const PORTAL_W = 48;
const PORTAL_H = 64;
/** Mur du fond, bande au pied du mur (étagères, armoires), allée sous le tapis, réserve. */
const WALL_H = 3 * TILE;
const TOP = WALL_H + 2 * TILE;
const BASE_LINE = WALL_H + 24;
const LANE_H = 2 * TILE;
const STORE_H = 2 * TILE;
/** Marge du décor autour des stations (leurs marquages au sol tiennent dedans). */
const DECOR_PAD = 4;
/** Sprite de l'ouvrier. */
export const WORKER_W = 16;
export const WORKER_H = 20;

export interface Rect {
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface Point {
  x: number;
  y: number;
}

/** Ce que la scène retient d'un nœud du graphe. */
export interface SceneInput {
  id: string;
  title: string;
  kind: NodeKind;
  state: NodeState;
  depends: string[];
}

export interface SceneOptions {
  /** Charge CPU par nœud (0 à 100, plus sur plusieurs cœurs) : intensité de la fumée. */
  cpu?: Record<string, number>;
  /** Instant (même base de temps que `t`, en secondes) du dernier changement d'état. */
  changedAt?: Record<string, number>;
  /** Graine du décor (sinon : les identifiants des nœuds). */
  seed?: string;
}

export interface Station extends Rect {
  id: string;
  title: string;
  kind: NodeKind;
  state: NodeState;
  layer: number;
  row: number;
  /** Poste de travail (machine selon le kind). */
  machine: Rect;
  /** Coin haut gauche du sprite de l'ouvrier. */
  worker: Point;
  /** Teinte de l'ouvrier (0 à 360), tirée de l'identifiant. */
  hue: number;
  cpu: number | null;
  changedAt: number | null;
}

/** Tuyau d'une dépendance : ligne brisée orthogonale, du poste amont au poste aval. */
export interface Pipe {
  from: string;
  to: string;
  points: Point[];
}

/** Éléments du décor. Au mur : fenêtre, lampe suspendue, panneau, ventilateur, écran. Au pied
 *  du mur, dans les allées et dans la réserve : le reste. */
export type DecorKind =
  | "window"
  | "lamp"
  | "sign"
  | "fan"
  | "monitor"
  | "shelf"
  | "cabinet"
  | "extinguisher"
  | "plant"
  | "barrel"
  | "crates"
  | "pallet"
  | "cable"
  | "stain"
  | "hatch";

export interface Decor extends Rect {
  kind: DecorKind;
  /** Variante du sprite (couleur, chargement, forme). */
  variant: number;
}

/** Éléments du décor animés à chaque image (le reste est dessiné une fois pour toutes). */
export const LIVE_DECOR: ReadonlySet<DecorKind> = new Set<DecorKind>(["window", "lamp", "fan", "monitor", "cabinet"]);

/** Taille de chaque élément de décor selon sa variante. */
export function decorSize(kind: DecorKind, variant: number): [number, number] {
  switch (kind) {
    case "window":
      return [28, 22];
    case "lamp":
      return [8, 30];
    case "sign":
      return [14, 12];
    case "fan":
      return [14, 14];
    case "monitor":
      return [22, 16];
    case "shelf":
      return [26, 30];
    case "cabinet":
      return [14, 24];
    case "extinguisher":
      return [6, 13];
    case "plant":
      return [10, 15];
    case "barrel":
      return [9, 12];
    case "crates":
      return (
        [
          [10, 9],
          [21, 9],
          [21, 17],
          [12, 12],
        ] as [number, number][]
      )[variant % 4];
    case "pallet":
      return [20, 14];
    case "cable":
      return [16 + (variant % 3) * 8, 5];
    case "stain":
      return [8 + (variant % 3) * 3, 4 + (variant % 2) * 2];
    case "hatch":
      return [16, 12];
  }
}

export interface Scene {
  width: number;
  height: number;
  stations: Station[];
  pipes: Pipe[];
  /** Tapis roulant horizontal, de l'entrée de l'usine au portail. */
  belt: Rect;
  portal: Rect;
  /** Mur du fond, en haut. */
  wall: Rect;
  /** Allée sous le tapis, où passent le chariot élévateur et les porteurs. */
  lane: Rect;
  /** Décor, trié de haut en bas (ordre de dessin). */
  decor: Decor[];
  /** Graine du décor (entier non signé). */
  seed: number;
  /** Signature de tout ce qui est fixe (sol, mur, décor, marquages) : même clé, même dessin. */
  decorKey: string;
}

/** Hachage FNV-1a d'une chaîne. */
export function hashOf(text: string): number {
  let h = 0x811c9dc5;
  for (let i = 0; i < text.length; i++) h = Math.imul(h ^ text.charCodeAt(i), 0x01000193);
  return h >>> 0;
}

/** Teinte stable d'un identifiant. */
export function hueOf(id: string): number {
  return hashOf(id) % 360;
}

/** Générateur pseudo-aléatoire déterministe (mulberry32), de 0 à 1. */
function random(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) | 0;
    let r = Math.imul(a ^ (a >>> 15), 1 | a);
    r = (r + Math.imul(r ^ (r >>> 7), 61 | r)) ^ r;
    return ((r ^ (r >>> 14)) >>> 0) / 4294967296;
  };
}

/** Deux rectangles se recouvrent-ils, l'un élargi de `pad` ? */
export function overlaps(a: Rect, b: Rect, pad = 0): boolean {
  return a.x < b.x + b.w + pad && b.x - pad < a.x + a.w && a.y < b.y + b.h + pad && b.y - pad < a.y + a.h;
}

/** Choix pondéré dans une liste de `[valeur, poids]`. */
function pick<T>(rand: () => number, items: [T, number][]): T {
  let r = rand() * items.reduce((s, [, w]) => s + w, 0);
  for (const [v, w] of items) if ((r -= w) < 0) return v;
  return items[items.length - 1][0];
}

/** Place le décor : au mur, une fenêtre par travée et entre deux une lampe, un panneau ou un
 *  écran ; au pied du mur, étagères, armoires, extincteurs ; de petits objets bas dans les
 *  allées entre les stations ; palettes et caisses dans la réserve. Tout est tiré de `seed`,
 *  et rien ne recouvre une station, un tuyau, le tapis, l'allée ni le portail. */
function placeDecor(
  seed: number,
  width: number,
  stations: Station[],
  pipes: Pipe[],
  belt: Rect,
  portal: Rect,
  lane: Rect,
  store: Rect,
): Decor[] {
  const rand = random(seed);
  const int = (n: number) => Math.floor(rand() * n);
  const decor: Decor[] = [];
  const add = (kind: DecorKind, variant: number, x: number, y: number) => {
    const [w, h] = decorSize(kind, variant);
    decor.push({ kind, variant, x, y, w, h });
  };

  // Mur.
  for (let x = 10 + int(8); x + 28 <= width - 6;) {
    add("window", 0, x, 8);
    x += 28;
    const gap = 14 + int(18);
    if (x + gap + 28 > width - 6) break;
    const what = pick<DecorKind | null>(rand, [
      ["lamp", 4],
      ["sign", 3],
      ["fan", 2],
      ["monitor", gap >= 26 ? 3 : 0],
      [null, 1],
    ]);
    if (what) {
      const [w] = decorSize(what, 0);
      const y = what === "lamp" ? 0 : what === "monitor" ? 10 : what === "sign" ? 14 : 12;
      add(what, int(4), x + Math.floor((gap - w) / 2), y);
    }
    x += gap;
  }

  // Pied du mur : objets posés sur la ligne de base, avec des vides.
  for (let x = 4 + int(10); ;) {
    const kind = pick<DecorKind | null>(rand, [
      ["shelf", 4],
      ["cabinet", 2],
      ["extinguisher", 2],
      ["plant", 2],
      ["barrel", 2],
      ["crates", 2],
      ["pallet", 1],
      [null, 2],
    ]);
    const variant = int(4);
    const [w, h] = kind ? decorSize(kind, variant) : [8 + int(16), 0];
    if (x + w > width - 4) break;
    if (kind) add(kind, variant, x, BASE_LINE - h - int(3));
    x += w + 3 + int(14);
  }

  // Allées entre les stations, là où il y a de la place.
  const obstacles: Rect[] = [
    ...stations,
    portal,
    lane,
    { x: belt.x, y: belt.y - 4, w: belt.w, h: belt.h + 4 },
    ...pipes.flatMap((p) =>
      p.points.slice(1).map((b, i) => {
        const a = p.points[i];
        return {
          x: Math.min(a.x, b.x) - 3,
          y: Math.min(a.y, b.y) - 3,
          w: Math.abs(b.x - a.x) + 6,
          h: Math.abs(b.y - a.y) + 6,
        };
      }),
    ),
  ];
  const free = (r: Rect) => !obstacles.some((o) => overlaps(r, o, DECOR_PAD)) && !decor.some((d) => overlaps(r, d, 2));
  const floorTop = BASE_LINE + 2;
  const floorBottom = belt.y - 6;
  const target = 2 + Math.round(stations.length * 1.5);
  for (let tries = 0, placed = 0; tries < 30 + stations.length * 25 && placed < target; tries++) {
    const kind = pick<DecorKind>(rand, [
      ["stain", 5],
      ["cable", 4],
      ["plant", 3],
      ["crates", 2],
      ["barrel", 2],
      ["hatch", 2],
    ]);
    const variant = kind === "crates" ? [0, 3][int(2)] : int(6);
    const [w, h] = decorSize(kind, variant);
    const r = {
      x: 2 + int(Math.max(1, width - w - 4)),
      y: floorTop + int(Math.max(1, floorBottom - floorTop - h)),
      w,
      h,
    };
    if (r.y + h > floorBottom || !free(r)) continue;
    add(kind, variant, r.x, r.y);
    placed++;
  }

  // Réserve : palettes, piles de caisses et fûts alignés au fond.
  for (let x = 4 + int(8); ;) {
    const kind = pick<DecorKind | null>(rand, [
      ["pallet", 4],
      ["crates", 3],
      ["barrel", 2],
      ["plant", 1],
      [null, 1],
    ]);
    const variant = kind === "crates" ? 1 + int(2) : int(4);
    const [w, h] = kind ? decorSize(kind, variant) : [10 + int(14), 0];
    if (x + w > width - 4) break;
    if (kind) add(kind, variant, x, store.y + store.h - 3 - h);
    x += w + 2 + int(10);
  }

  return decor.sort((a, b) => a.y + a.h - (b.y + b.h) || a.x - b.x);
}

export function buildScene(nodes: SceneInput[], opts: SceneOptions = {}): Scene {
  // Couches et ordre dans chaque couche : ceux de la vue graphe, pour s'y retrouver.
  const layout = layoutGraph(nodes.map((n) => ({ id: n.id, depends: n.depends })));
  const merge = layout.nodes.get(MERGE)!.layer;
  const columns: string[][] = Array.from({ length: Math.max(0, merge - 1) }, () => []);
  for (const p of layout.nodes.values()) if (p.id !== OBJECTIVE && p.id !== MERGE) columns[p.layer - 1].push(p.id);
  for (const c of columns) c.sort((a, b) => layout.nodes.get(a)!.y - layout.nodes.get(b)!.y);
  const rows = Math.max(1, ...columns.map((c) => c.length));

  const byId = new Map(nodes.map((n) => [n.id, n]));
  const stations: Station[] = [];
  columns.forEach((col, ci) => {
    // Colonne centrée sur la plus haute, calée sur la grille des tuiles.
    const top = TOP + Math.round(((rows - col.length) * ROW_H) / 2 / TILE) * TILE;
    col.forEach((id, row) => {
      const n = byId.get(id)!;
      const x = MARGIN + ci * COL_W;
      const y = top + row * ROW_H;
      stations.push({
        id,
        title: n.title,
        kind: n.kind,
        state: n.state,
        layer: ci + 1,
        row,
        x,
        y,
        w: STATION_W,
        h: STATION_H,
        machine: { x: x + 8, y: y + 4, w: 48, h: 32 },
        worker: { x: x + (STATION_W - WORKER_W) / 2, y: y + 38 },
        hue: hueOf(id),
        cpu: opts.cpu?.[id] ?? null,
        changedAt: opts.changedAt?.[id] ?? null,
      });
    });
  });

  // Tuyaux : du flanc droit du poste amont au flanc gauche du poste aval ; le coude vertical
  // passe dans l'allée qui précède le poste aval, décalé par arrivée pour ne pas se recouvrir.
  const at = new Map(stations.map((s) => [s.id, s]));
  const pipes: Pipe[] = [];
  for (const s of stations) {
    const deps = byId.get(s.id)!.depends.filter((d) => d !== s.id && at.has(d));
    deps.forEach((d, i) => {
      const a = at.get(d)!.machine;
      const b = s.machine;
      const y1 = a.y + 16;
      const y2 = b.y + 12 + (i % 3) * 4;
      const x1 = a.x + a.w;
      const x2 = b.x;
      const mx = x2 - 16 - (i % 3) * 6;
      pipes.push({
        from: d,
        to: s.id,
        points:
          y1 === y2
            ? [
                { x: x1, y: y1 },
                { x: x2, y: y2 },
              ]
            : [
                { x: x1, y: y1 },
                { x: mx, y: y1 },
                { x: mx, y: y2 },
                { x: x2, y: y2 },
              ],
      });
    });
  }

  // Tapis au pied de l'usine et allée dessous ; le portail, au bout, couvre les deux.
  const beltY = TOP + rows * ROW_H;
  const portalX = MARGIN + columns.length * COL_W;
  const width = portalX + PORTAL_W + MARGIN;
  const belt = { x: TILE, y: beltY, w: portalX - TILE, h: BELT_H };
  const lane = { x: 0, y: beltY + BELT_H, w: portalX, h: LANE_H };
  const portal = { x: portalX, y: lane.y + LANE_H - PORTAL_H, w: PORTAL_W, h: PORTAL_H };
  const store = { x: 0, y: lane.y + LANE_H, w: width, h: STORE_H };
  // Même graphe, même décor : la graine ne dépend que des identifiants (pas des états).
  const seed = hashOf(
    opts.seed ??
      nodes
        .map((n) => n.id)
        .sort()
        .join(" "),
  );
  const decor = placeDecor(seed, width, stations, pipes, belt, portal, lane, store);
  const decorKey = [
    seed,
    width,
    store.y + store.h,
    stations.map((s) => `${s.x},${s.y}`).join(";"),
    pipes.map((p) => `${p.from}>${p.to}`).join(";"),
  ].join("|");
  return {
    width,
    height: store.y + store.h,
    stations,
    pipes,
    belt,
    portal,
    wall: { x: 0, y: 0, w: width, h: WALL_H },
    lane,
    decor,
    seed,
    decorKey,
  };
}

/** Poses de l'ouvrier, et leur nombre d'images d'animation. */
export type PoseName =
  "idle" | "wait" | "sleep" | "type" | "repair" | "inspect" | "read" | "carry" | "jump" | "slump" | "alert";

export const POSE_FRAMES: Record<PoseName, number> = {
  idle: 2,
  wait: 2,
  sleep: 3,
  type: 2,
  repair: 3,
  inspect: 4,
  read: 2,
  carry: 2,
  jump: 4,
  slump: 2,
  alert: 2,
};

/** Images par seconde de chaque pose. */
const POSE_FPS: Record<PoseName, number> = {
  idle: 1.5,
  wait: 2,
  sleep: 1.2,
  type: 6,
  repair: 5,
  inspect: 3,
  read: 1.5,
  carry: 4,
  jump: 6,
  slump: 0.8,
  alert: 3,
};

export type LightColor = "off" | "blue" | "orange" | "yellow" | "green" | "red" | "grey";

export interface StationPose {
  pose: PoseName;
  frame: number;
  /** Couleur du voyant du poste, et s'il est allumé à cet instant (clignotement). */
  light: LightColor;
  lightOn: boolean;
  /** Poste en marche (écran allumé, pièces qui bougent). */
  machineOn: boolean;
  /** Fumée ou vapeur, 0 (aucune) à 1 (forte) ; au-delà sous forte charge. */
  smoke: number;
  sparks: boolean;
  /** Étincelles par gerbe : plus le nœud charge le CPU, plus il y en a. */
  sparkCount: number;
  /** Caisse posée sur le tapis, en route vers Fusion. */
  crate: boolean;
  /** Station éteinte : dessin assombri. */
  dim: boolean;
}

export interface PoseOptions {
  /** Secondes écoulées depuis le changement d'état (inconnu : depuis longtemps). */
  since?: number;
  cpu?: number | null;
}

/** Poste « actif » : fume, et sa fumée suit la charge CPU quand elle est connue. */
const SMOKE: Partial<Record<NodeState, number>> = {
  running: 0.5,
  repairing: 0.7,
  verifying: 0.3,
  reviewing: 0.2,
  integrating: 0.2,
};

/** Pose de travail d'un poste en cours, selon sa machine. */
function workPose(kind: NodeKind): PoseName {
  switch (kind) {
    case "check":
    case "test":
    case "explore":
      return "inspect";
    case "review":
      return "read";
    case "human":
    case "approval":
      return "wait";
    default:
      return "type";
  }
}

/** Délai avant qu'un ouvrier en attente s'endorme, et durée du saut de joie. */
const DOZE_AFTER = 8;
const JOY_FOR = 2.5;
const CARRY_FOR = 1.5;
/** Charge CPU (%) à partir de laquelle un poste en marche crache des étincelles. */
const SPARKS_FROM = 60;

/** Pose, animation et voyant d'une station selon l'état de son nœud, à l'instant `t` (s). */
export function stationPose(state: NodeState, kind: NodeKind, t: number, opts: PoseOptions = {}): StationPose {
  const since = opts.since ?? Infinity;
  const slow = Math.floor(t * 2) % 2 === 0;
  const fast = Math.floor(t * 4) % 2 === 0;
  let pose: PoseName = "idle";
  let light: LightColor = "off";
  let lightOn = true;
  let machineOn = true;
  let sparks = false;
  let crate = false;
  let dim = false;
  switch (state) {
    case "pending":
      // Patiente un moment, puis s'endort.
      pose = since < DOZE_AFTER ? "wait" : "sleep";
      machineOn = false;
      break;
    case "ready":
      light = "blue";
      break;
    case "running":
      pose = workPose(kind);
      light = "orange";
      break;
    case "verifying":
      pose = "inspect";
      light = "yellow";
      break;
    case "repairing":
      pose = "repair";
      light = "orange";
      lightOn = fast;
      sparks = true;
      break;
    case "reviewing":
      pose = "read";
      light = "yellow";
      break;
    case "queued":
      // Vient de poser sa caisse sur le tapis.
      pose = since < CARRY_FOR ? "carry" : "idle";
      light = "blue";
      crate = true;
      break;
    case "integrating":
      pose = "wait";
      light = "blue";
      lightOn = slow;
      crate = true;
      break;
    case "merged":
      pose = since < JOY_FOR ? "jump" : "idle";
      light = "green";
      machineOn = false;
      break;
    case "blocked":
      pose = "alert";
      light = "red";
      lightOn = slow;
      break;
    case "failed":
      pose = "slump";
      light = "grey";
      machineOn = false;
      break;
    case "skipped":
      pose = "sleep";
      machineOn = false;
      dim = true;
      break;
  }
  const base = SMOKE[state] ?? 0;
  const cpu = opts.cpu;
  const smoke = base && cpu != null ? Math.min(1.5, 0.1 + (Math.max(0, cpu) / 100) * 0.9) : base;
  if (state === "running" && cpu != null && cpu >= SPARKS_FROM) sparks = true;
  const sparkCount = cpu == null ? 6 : 4 + Math.round((Math.min(200, Math.max(0, cpu)) / 100) * 8);
  const frame = Math.floor(t * POSE_FPS[pose]) % POSE_FRAMES[pose];
  return { pose, frame, light, lightOn, machineOn, smoke, sparks, sparkCount, crate, dim };
}

/** Position de la caisse d'une station sur le tapis à l'instant `t`, ou rien sans caisse.
 *  En file, elle avance doucement au pied de la station ; en intégration, elle file au
 *  portail puis recommence. */
export function cratePosition(scene: Scene, s: Station, t: number): Point | null {
  if (s.state !== "queued" && s.state !== "integrating") return null;
  const start = s.x + (STATION_W - 10) / 2;
  const end = scene.portal.x - 6;
  const phase = (s.hue / 360) * 4;
  const run = s.state === "integrating" ? ((t + phase) / 4) % 1 : (((t + phase) / 6) % 1) * 0.25;
  return { x: Math.round(start + (end - start) * run), y: scene.belt.y + 3 };
}

/** Colis en carton sur le tapis quand des nœuds sont en file ou en intégration : leur nombre
 *  (0 sinon) et la vitesse du tapis, en pixels par seconde. */
export function beltTraffic(scene: Scene): { parcels: number; speed: number } {
  const busy = scene.stations.filter((s) => s.state === "queued" || s.state === "integrating").length;
  return busy ? { parcels: Math.min(10, 2 + busy * 2), speed: 16 } : { parcels: 0, speed: 8 };
}

/** Abscisse du colis `i` sur `n` à l'instant `t` : ils avancent ensemble vers le portail, à
 *  intervalles réguliers, et repartent du début du tapis une fois engloutis. */
export function parcelX(scene: Scene, i: number, n: number, t: number, speed: number): number {
  const len = Math.max(1, scene.portal.x + 8 - scene.belt.x);
  return scene.belt.x + Math.floor((t * speed + (i * len) / n + (scene.seed % len)) % len);
}

/** Chariot élévateur de passage dans l'allée. */
export interface Forklift {
  x: number;
  y: number;
  /** 1 : vers le portail, chargé ; -1 : retour à vide. */
  dir: 1 | -1;
  loaded: boolean;
}

export const FORKLIFT_W = 24;
export const FORKLIFT_H = 18;
const FORKLIFT_SPEED = 18;

/** Le chariot entre par la gauche de l'allée peu après l'ouverture de la vue, livre sa
 *  palette près du portail, repart à vide, et repasse environ une minute plus tard. */
export function forkliftAt(scene: Scene, t: number): Forklift | null {
  const from = -FORKLIFT_W;
  const to = scene.portal.x - FORKLIFT_W - 6;
  if (to <= 0) return null;
  const go = (to - from) / FORKLIFT_SPEED;
  const pause = 2;
  const active = 2 * go + pause;
  const period = Math.max(50, active + 20);
  const p = (((t - 4) % period) + period) % period;
  if (p >= active) return null;
  const y = scene.lane.y + scene.lane.h - FORKLIFT_H - 1;
  if (p < go) return { x: Math.round(from + p * FORKLIFT_SPEED), y, dir: 1, loaded: true };
  if (p < go + pause) return { x: to, y, dir: 1, loaded: false };
  return { x: Math.round(to - (p - go - pause) * FORKLIFT_SPEED), y, dir: -1, loaded: false };
}

const PORTER_SPEED = 20;

/** Porteur qui emmène une caisse au portail juste après la fusion d'un nœud : il part du pied
 *  de la station, longe l'allée et disparaît dans le portail. Coin haut gauche du sprite de
 *  l'ouvrier, ou rien. */
export function porterAt(scene: Scene, s: Station, t: number): Point | null {
  if (s.state !== "merged" || s.changedAt == null) return null;
  const since = t - s.changedAt;
  if (since < 0) return null;
  const start = s.x + (STATION_W - WORKER_W) / 2;
  const end = scene.portal.x + (PORTAL_W - WORKER_W) / 2;
  const x = start + since * PORTER_SPEED;
  if (x > end) return null;
  return { x: Math.round(x), y: scene.lane.y + scene.lane.h - WORKER_H - 2 };
}

const inside = (r: Rect, x: number, y: number) => x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h;

/** Nœud sous un point de la scène (coordonnées d'art, avant l'échelle), ou rien. Le portail
 *  renvoie `MERGE`. */
export function hitTest(scene: Scene, x: number, y: number): string | null {
  for (const s of scene.stations) if (inside(s, x, y)) return s.id;
  return inside(scene.portal, x, y) ? MERGE : null;
}
