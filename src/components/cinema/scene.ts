// Modèle de l'usine du mode cinéma, sans canvas : une station (poste + petit Claude ouvrier)
// par nœud du graphe, rangées en colonnes selon les couches de dépendances (comme
// src/lib/graphLayout.ts, de gauche à droite), un tapis roulant au pied des stations qui mène
// au portail « Fusion », des tuyaux pour les dépendances. Les unités sont des pixels d'art :
// le rendu (render.ts) les agrandit d'une échelle entière.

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

export interface Scene {
  width: number;
  height: number;
  stations: Station[];
  pipes: Pipe[];
  /** Tapis roulant horizontal, de l'entrée de l'usine au portail. */
  belt: Rect;
  portal: Rect;
}

/** Teinte stable d'un identifiant (hachage FNV-1a). */
export function hueOf(id: string): number {
  let h = 0x811c9dc5;
  for (let i = 0; i < id.length; i++) h = Math.imul(h ^ id.charCodeAt(i), 0x01000193);
  return (h >>> 0) % 360;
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
    const top = MARGIN + Math.round(((rows - col.length) * ROW_H) / 2 / TILE) * TILE;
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

  // Tapis au pied de l'usine, portail au bout.
  const beltY = MARGIN + rows * ROW_H;
  const portalX = MARGIN + columns.length * COL_W;
  const belt = { x: TILE, y: beltY, w: portalX - TILE, h: BELT_H };
  const portal = { x: portalX, y: beltY + BELT_H - PORTAL_H, w: PORTAL_W, h: PORTAL_H };
  return {
    width: portal.x + portal.w + MARGIN,
    height: beltY + BELT_H + MARGIN,
    stations,
    pipes,
    belt,
    portal,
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
  if (state === "running" && cpu != null && cpu >= 90) sparks = true;
  const frame = Math.floor(t * POSE_FPS[pose]) % POSE_FRAMES[pose];
  return { pose, frame, light, lightOn, machineOn, smoke, sparks, crate, dim };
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

const inside = (r: Rect, x: number, y: number) => x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h;

/** Nœud sous un point de la scène (coordonnées d'art, avant l'échelle), ou rien. Le portail
 *  renvoie `MERGE`. */
export function hitTest(scene: Scene, x: number, y: number): string | null {
  for (const s of scene.stations) if (inside(s, x, y)) return s.id;
  return inside(scene.portal, x, y) ? MERGE : null;
}
