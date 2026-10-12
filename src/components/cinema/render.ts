// Rendu de l'usine sur un canvas 2D : sol, tapis, tuyaux, stations (poste + ouvrier), caisses,
// portail Fusion, fumées, puis un cycle jour/nuit discret. Pixels nets : pas de lissage et une
// échelle entière, les sprites ne dessinent qu'à des coordonnées entières.

import { cratePosition, type Scene, type Station, stationPose, type StationPose } from "./scene";
import {
  drawConveyor,
  drawCrate,
  drawFloor,
  drawHazard,
  drawMachine,
  drawPipe,
  drawPortal,
  drawSmoke,
  drawSparks,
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

export function render(ctx: CanvasRenderingContext2D, scene: Scene, t: number, opts: RenderOptions = {}) {
  const scale = Math.max(1, Math.floor(opts.scale ?? 1));
  ctx.save();
  ctx.setTransform(1, 0, 0, 1, 0, 0);
  ctx.imageSmoothingEnabled = false;
  ctx.fillStyle = PALETTE.bg;
  ctx.fillRect(0, 0, ctx.canvas.width, ctx.canvas.height);
  ctx.setTransform(scale, 0, 0, scale, Math.round(opts.offsetX ?? 0), Math.round(opts.offsetY ?? 0));

  drawFloor(ctx, 0, 0, scene.width, scene.height);
  const { belt, portal } = scene;
  drawHazard(ctx, belt.x, belt.y - 3, belt.w);
  drawConveyor(ctx, belt.x, belt.y, belt.w, t);

  const poses = new Map(scene.stations.map((s) => [s.id, poseOf(s, t)]));
  const byId = new Map(scene.stations.map((s) => [s.id, s]));
  // Tuyaux sous les postes ; le produit circule dès que l'amont est fusionné.
  for (const p of scene.pipes) drawPipe(ctx, p.points, t, byId.get(p.from)?.state === "merged", PALETTE.green);

  // Stations de haut en bas : l'ouvrier d'une rangée passe devant le poste de la précédente.
  const step = Math.floor(t * 4);
  const ordered = [...scene.stations].sort((a, b) => a.y - b.y || a.x - b.x);
  for (const s of ordered) {
    const p = poses.get(s.id)!;
    drawMachine(ctx, s.machine.x, s.machine.y, s.kind, step, {
      on: p.machineOn,
      light: p.light,
      lightOn: p.lightOn,
      dim: p.dim,
    });
    drawWorker(ctx, s.worker.x, s.worker.y, p.pose, p.frame, s.hue, { dim: p.dim });
  }

  // Caisses sur le tapis, puis le portail par-dessus (elles y disparaissent).
  for (const s of scene.stations) {
    const at = cratePosition(scene, s, t);
    if (at) drawCrate(ctx, at.x, at.y);
  }
  drawPortal(
    ctx,
    portal.x,
    portal.y,
    t,
    scene.stations.some((s) => s.state === "integrating"),
  );

  // Fumées et étincelles au-dessus de tout.
  for (const s of scene.stations) {
    const p = poses.get(s.id)!;
    const steam = s.kind === "check" || s.kind === "test";
    drawSmoke(ctx, s.machine.x + 4, s.machine.y - 3, p.smoke, t + s.hue / 90, steam);
    if (p.sparks) drawSparks(ctx, s.worker.x + 16, s.worker.y + 6, t + s.hue);
  }

  // Nuit : voile bleuté, et les voyants allumés qui rayonnent un peu.
  const night = nightAmount(opts.elapsed ?? t, opts.dayLength);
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
    ctx.globalAlpha = 1;
  }
  ctx.restore();
}
