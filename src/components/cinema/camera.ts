// Caméra de la vue cinéma, bornée à la scène : le sol de l'usine remplit toujours la vue. Zoom
// arrière arrêté quand les bords de la scène touchent ceux de la vue, zoom avant jusqu'à
// `MAX_ZOOM` fois ce minimum, déplacement qui ne laisse jamais voir le vide autour du sol.
// Fonctions pures, en pixels physiques du canvas.

/** Placement de la scène : un point (sx, sy) de la scène s'affiche en (x + sx × scale, y + sy × scale). */
export interface View {
  scale: number;
  x: number;
  y: number;
}

export interface Size {
  width: number;
  height: number;
}

/** Zoom avant maximal, en multiple du zoom minimal (scène qui remplit juste la vue). */
export const MAX_ZOOM = 6;
/** Au cadrage, une échelle entière (pixels nets) est préférée tant qu'elle ne coupe pas plus
 *  que cette part de la scène en trop. */
const SNAP_TOLERANCE = 1.25;

/** Plus petite échelle à laquelle la scène couvre toute la vue. */
export function minScale(scene: Size, view: Size): number {
  if (scene.width <= 0 || scene.height <= 0) return 1;
  const s = Math.max(view.width / scene.width, view.height / scene.height);
  return s > 0 ? s : 1;
}

export function maxScale(scene: Size, view: Size): number {
  return minScale(scene, view) * MAX_ZOOM;
}

export function clampScale(scale: number, scene: Size, view: Size): number {
  return Math.min(maxScale(scene, view), Math.max(minScale(scene, view), scale));
}

/** Décalage entier le plus proche qui garde la scène sur toute la longueur `view` de la vue. */
function clampAxis(offset: number, scene: number, scale: number, view: number): number {
  const lo = Math.ceil(view - scene * scale);
  return Math.min(0, Math.max(lo, Math.round(offset)));
}

/** Échelle et décalage ramenés dans les bornes (après un redimensionnement, par exemple). */
export function clampView(v: View, scene: Size, view: Size): View {
  const scale = clampScale(v.scale, scene, view);
  return {
    scale,
    x: clampAxis(v.x, scene.width, scale, view.width),
    y: clampAxis(v.y, scene.height, scale, view.height),
  };
}

/** Cadrage d'ensemble : la scène remplit la vue, centrée ; échelle entière si possible. */
export function fitView(scene: Size, view: Size): View {
  const min = minScale(scene, view);
  const snapped = Math.ceil(min - 1e-9);
  const scale = min >= 1 && snapped / min <= SNAP_TOLERANCE ? snapped : min;
  return clampView(
    {
      scale,
      x: (view.width - scene.width * scale) / 2,
      y: (view.height - scene.height * scale) / 2,
    },
    scene,
    view,
  );
}

/** Échelle suivante d'un cran de molette : entiers successifs (pixels nets), dans les bornes. */
export function zoomStep(scale: number, dir: 1 | -1, scene: Size, view: Size): number {
  const next = dir > 0 ? Math.floor(scale + 1e-9) + 1 : Math.ceil(scale - 1e-9) - 1;
  // Sous 1, les crans deviennent des fractions.
  const target = next >= 1 ? next : dir > 0 ? scale * 1.25 : scale / 1.25;
  return clampScale(target, scene, view);
}

/** Zoom vers `scale` en gardant le point (px, py) de la vue sous le curseur, puis borné. */
export function zoomAt(v: View, px: number, py: number, scale: number, scene: Size, view: Size): View {
  const s = clampScale(scale, scene, view);
  const sx = (px - v.x) / v.scale;
  const sy = (py - v.y) / v.scale;
  return clampView({ scale: s, x: px - sx * s, y: py - sy * s }, scene, view);
}

/** Déplacement de (dx, dy) pixels depuis `v`, sans sortir du sol. */
export function panBy(v: View, dx: number, dy: number, scene: Size, view: Size): View {
  return clampView({ ...v, x: v.x + dx, y: v.y + dy }, scene, view);
}

/** Point de la vue vers les coordonnées de la scène. */
export function toScene(v: View, px: number, py: number): { x: number; y: number } {
  return { x: (px - v.x) / v.scale, y: (py - v.y) / v.scale };
}
