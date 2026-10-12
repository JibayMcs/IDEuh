// Rendu de l'usine sur un canvas 2D. Tout ce qui ne bouge pas (sol, mur, décor, marquages) est
// dessiné une fois dans un canvas hors écran, recopié à chaque image ; par-dessus : fenêtres et
// machines de décor animées, tapis et colis, tuyaux, stations (poste, dernière capture du nœud
// sur son écran, ouvrier), caisses, chariot et porteurs, portail Fusion, fumées, poussière,
// puis un cycle jour/nuit discret (les lampes s'allument la nuit). Pixels nets : pas de lissage et une échelle entière, les sprites
// ne dessinent qu'à des coordonnées entières.

import {
  beltTraffic,
  cratePosition,
  forkliftAt,
  LIVE_DECOR,
  parcelX,
  porterAt,
  type Scene,
  type Station,
  stationPose,
  type StationPose,
} from "./scene";
import {
  drawBeam,
  drawConveyor,
  drawCornerMarks,
  drawCrate,
  drawDecor,
  drawDecorLive,
  drawDust,
  drawFloor,
  drawForklift,
  drawGlow,
  drawHazard,
  drawLaneMarks,
  drawMachine,
  drawParcel,
  drawPipe,
  drawPortal,
  drawScreenCapture,
  drawSmoke,
  drawSparks,
  drawWall,
  drawWorker,
  LIGHT,
  PALETTE,
} from "./sprites";

export interface RenderOptions {
  /** Agrandissement des pixels d'art (arrondi à l'entier, au moins 1). */
  scale?: number;
  /** Décalage de la scène dans le canvas, en pixels écran. */
  offsetX?: number;
  offsetY?: number;
  /** Secondes écoulées qui pilotent le jour et la nuit (sinon `t`). */
  elapsed?: number;
  /** Durée d'un cycle jour/nuit complet, en secondes. */
  dayLength?: number;
  /** Dernière capture de chaque nœud (déjà réduite à son écran), et si elle est nouvelle. */
  screens?: ReadonlyMap<string, ScreenImage>;
}

export interface ScreenImage {
  image: CanvasImageSource;
  fresh: boolean;
}

/** Part de nuit, 0 (plein jour) à 1 (pleine nuit) ; la journée commence au jour. */
export function nightAmount(elapsed: number, dayLength = 600): number {
  return (1 - Math.cos((2 * Math.PI * elapsed) / Math.max(1, dayLength))) / 2;
}

/** Plus grande échelle entière qui fait tenir la scène dans `width` × `height`. */
export function fitScale(scene: Scene, width: number, height: number): number {
  return Math.max(1, Math.floor(Math.min(width / scene.width, height / scene.height)));
}

/** Point du canvas (pixels écran) vers les coordonnées de la scène, pour `hitTest`. */
export function screenToScene(x: number, y: number, opts: RenderOptions = {}): { x: number; y: number } {
  const scale = Math.max(1, Math.floor(opts.scale ?? 1));
  return { x: (x - Math.round(opts.offsetX ?? 0)) / scale, y: (y - Math.round(opts.offsetY ?? 0)) / scale };
}

function poseOf(s: Station, t: number): StationPose {
  return stationPose(s.state, s.kind, t, {
    since: s.changedAt != null ? t - s.changedAt : undefined,
    cpu: s.cpu,
  });
}

/** Grains de poussière : assez pour animer l'air, trop peu pour coûter. */
const DUST = 28;

/** Couche fixe de la dernière scène dessinée, et l'ordre de dessin de ses stations. La scène
 *  est reconstruite à chaque changement d'état ou de charge, mais tant que sa `decorKey` ne
 *  change pas, la couche reste valable. */
let cache: { key: string; layer: HTMLCanvasElement | null; scene: Scene; ordered: Station[] } | null = null;

/** Sol, mur, décor fixe, marquages et bande de danger du tapis, en pixels d'art. */
function drawStatic(ctx: CanvasRenderingContext2D, scene: Scene) {
  drawFloor(ctx, 0, 0, scene.width, scene.height);
  const { wall, lane, belt } = scene;
  drawWall(ctx, wall.x, wall.y, wall.w, wall.h);
  drawLaneMarks(ctx, lane.x, lane.y, lane.w, lane.h);
  for (const s of scene.stations) drawCornerMarks(ctx, s.x, s.y, s.w, s.h);
  for (const d of scene.decor) drawDecor(ctx, d);
  drawHazard(ctx, belt.x, belt.y - 3, belt.w);
}

function staticLayer(scene: Scene): { layer: HTMLCanvasElement | null; ordered: Station[] } {
  if (cache?.scene === scene) return cache;
  // Stations de haut en bas : l'ouvrier d'une rangée passe devant le poste de la précédente.
  const ordered = [...scene.stations].sort((a, b) => a.y - b.y || a.x - b.x);
  if (cache?.key === scene.decorKey) {
    cache = { ...cache, scene, ordered };
    return cache;
  }
  let layer: HTMLCanvasElement | null = null;
  if (typeof document !== "undefined") {
    layer = document.createElement("canvas");
    layer.width = scene.width;
    layer.height = scene.height;
    const lctx = layer.getContext("2d");
    if (lctx) drawStatic(lctx, scene);
    else layer = null;
  }
  cache = { key: scene.decorKey, layer, scene, ordered };
  return cache;
}

export function render(ctx: CanvasRenderingContext2D, scene: Scene, t: number, opts: RenderOptions = {}) {
  const scale = Math.max(1, Math.floor(opts.scale ?? 1));
  ctx.save();
  ctx.setTransform(1, 0, 0, 1, 0, 0);
  ctx.imageSmoothingEnabled = false;
  ctx.fillStyle = PALETTE.bg;
  ctx.fillRect(0, 0, ctx.canvas.width, ctx.canvas.height);
  ctx.setTransform(scale, 0, 0, scale, Math.round(opts.offsetX ?? 0), Math.round(opts.offsetY ?? 0));

  const { layer, ordered } = staticLayer(scene);
  if (layer) ctx.drawImage(layer, 0, 0);
  else drawStatic(ctx, scene);

  // Ce qui vit dans le décor : ciel aux fenêtres, ampoules, ventilateurs, écrans, voyants ;
  // de jour, la lumière des fenêtres tombe au pied du mur.
  const night = nightAmount(opts.elapsed ?? t, opts.dayLength);
  const { belt, portal, wall, lane } = scene;
  for (const d of scene.decor) if (LIVE_DECOR.has(d.kind)) drawDecorLive(ctx, d, t, night);
  if (night < 0.95) {
    ctx.globalAlpha = 0.07 * (1 - night);
    ctx.fillStyle = "#cfe0ff";
    for (const d of scene.decor) if (d.kind === "window") drawBeam(ctx, d.x, wall.y + wall.h, 24);
    ctx.globalAlpha = 1;
  }

  const traffic = beltTraffic(scene);
  drawConveyor(ctx, belt.x, belt.y, belt.w, t, traffic.speed);
  for (let i = 0; i < traffic.parcels; i++)
    drawParcel(ctx, parcelX(scene, i, traffic.parcels, t, traffic.speed), belt.y + 5);

  const poses = new Map(scene.stations.map((s) => [s.id, poseOf(s, t)]));
  const byId = new Map(scene.stations.map((s) => [s.id, s]));
  // Tuyaux sous les postes ; le produit circule dès que l'amont est fusionné.
  for (const p of scene.pipes) drawPipe(ctx, p.points, t, byId.get(p.from)?.state === "merged", PALETTE.green);

  const step = Math.floor(t * 4);
  for (const s of ordered) {
    const p = poses.get(s.id)!;
    drawMachine(ctx, s.machine.x, s.machine.y, s.kind, step, {
      on: p.machineOn,
      light: p.light,
      lightOn: p.lightOn,
      dim: p.dim,
    });
    const shot = opts.screens?.get(s.id);
    if (shot) drawScreenCapture(ctx, s.machine.x, s.machine.y, s.kind, shot.image, shot.fresh, step, p.dim);
    drawWorker(ctx, s.worker.x, s.worker.y, p.pose, p.frame, s.hue, { dim: p.dim });
  }

  // Caisses sur le tapis ; dans l'allée, le chariot de passage et les porteurs des nœuds tout
  // juste fusionnés ; puis le portail par-dessus (tout y disparaît).
  for (const s of scene.stations) {
    const at = cratePosition(scene, s, t);
    if (at) drawCrate(ctx, at.x, at.y);
  }
  const fork = forkliftAt(scene, t);
  if (fork) {
    // Il entre par le bord gauche : rien ne déborde de l'usine.
    ctx.save();
    ctx.beginPath();
    ctx.rect(0, lane.y - 8, scene.width, lane.h + 8);
    ctx.clip();
    drawForklift(ctx, fork.x, fork.y, fork.dir, fork.loaded, t);
    ctx.restore();
  }
  for (const s of scene.stations) {
    const at = porterAt(scene, s, t);
    if (at) drawWorker(ctx, at.x, at.y, "carry", Math.floor(t * 4) % 2, s.hue);
  }
  drawPortal(
    ctx,
    portal.x,
    portal.y,
    t,
    scene.stations.some((s) => s.state === "integrating"),
  );

  // Fumées et étincelles au-dessus de tout, puis la poussière dans l'air.
  for (const s of scene.stations) {
    const p = poses.get(s.id)!;
    const steam = s.kind === "check" || s.kind === "test";
    drawSmoke(ctx, s.machine.x + 4, s.machine.y - 3, p.smoke, t + s.hue / 90, steam);
    if (p.sparks) drawSparks(ctx, s.worker.x + 16, s.worker.y + 6, t + s.hue, p.sparkCount);
  }
  drawDust(ctx, 0, wall.h, scene.width, lane.y - wall.h, t, scene.seed % 10007, DUST);

  // Nuit : voile bleuté, puis ce qui éclaire : voyants allumés, portail, lampes suspendues.
  if (night > 0.02) {
    ctx.globalAlpha = 0.35 * night;
    ctx.fillStyle = "#0b1022";
    ctx.fillRect(0, 0, scene.width, scene.height);
    ctx.globalAlpha = 0.3 * night;
    for (const s of scene.stations) {
      const p = poses.get(s.id)!;
      if (!p.lightOn || p.light === "off") continue;
      ctx.fillStyle = LIGHT[p.light];
      ctx.fillRect(s.machine.x + 41, s.machine.y + 18, 8, 8);
      ctx.fillRect(s.machine.x + 40, s.machine.y + 19, 10, 6);
    }
    ctx.fillStyle = PALETTE.accent;
    ctx.fillRect(portal.x + 6, portal.y + 10, 36, 54);
    if (night > 0.35) {
      ctx.globalAlpha = 0.12 * Math.min(1, (night - 0.35) * 3);
      ctx.fillStyle = PALETTE.bulb;
      for (const d of scene.decor) if (d.kind === "lamp") drawGlow(ctx, d.x + 4, d.y + 28, 40);
    }
    ctx.globalAlpha = 1;
  }
  ctx.restore();
}
