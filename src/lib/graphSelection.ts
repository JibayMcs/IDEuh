/** Logique pure de la sélection multiple de l'éditeur de graphe (coordonnées du monde). */

export interface Box {
  id: string;
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface Rect {
  x1: number;
  y1: number;
  x2: number;
  y2: number;
}

/** Rectangle normalisé (coins dans n'importe quel ordre) entre deux points. */
export function rectBetween(a: { x: number; y: number }, b: { x: number; y: number }): Rect {
  return { x1: Math.min(a.x, b.x), y1: Math.min(a.y, b.y), x2: Math.max(a.x, b.x), y2: Math.max(a.y, b.y) };
}

/** Identifiants des cartes que le rectangle touche (simple recouvrement, bords compris). */
export function nodesInRect(rect: Rect, boxes: Box[]): string[] {
  const r = rectBetween({ x: rect.x1, y: rect.y1 }, { x: rect.x2, y: rect.y2 });
  return boxes.filter((b) => b.x <= r.x2 && b.x + b.w >= r.x1 && b.y <= r.y2 && b.y + b.h >= r.y1).map((b) => b.id);
}

/** Ajoute l'identifiant s'il manque, le retire sinon (Ctrl/Maj-clic). */
export function toggleId(ids: ReadonlySet<string>, id: string): Set<string> {
  const next = new Set(ids);
  if (!next.delete(id)) next.add(id);
  return next;
}

/** Valeur alignée sur la grille. */
export const snapTo = (v: number, grid: number) => Math.round(v / grid) * grid;

/**
 * Décalage d'un groupe : celui qui aimante le nœud saisi sur la grille. Les autres nœuds
 * reçoivent le même décalage et gardent donc leurs positions relatives.
 */
export function snappedOffset(anchor: { x: number; y: number }, dx: number, dy: number, grid: number) {
  return { dx: snapTo(anchor.x + dx, grid) - anchor.x, dy: snapTo(anchor.y + dy, grid) - anchor.y };
}

/** Nouvelles positions de tous les nœuds du groupe, au même décalage. */
export function movedGroup(
  starts: { id: string; x: number; y: number }[],
  offset: { dx: number; dy: number },
): [string, number, number][] {
  return starts.map((s) => [s.id, s.x + offset.dx, s.y + offset.dy]);
}
