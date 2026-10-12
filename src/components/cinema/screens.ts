// Captures sur les écrans de l'usine : la dernière image de chaque nœud (capture d'écran, image
// lue, écrite ou reçue par l'agent), réduite à la résolution de l'écran de son poste et gardée
// en cache ; et quel écran se trouve sous la souris (clic : galerie des médias du nœud).

import type { GraphMedia } from "../../lib/api";
import { mediaKind, mediaSrc } from "../../lib/media";
import type { Scene } from "./scene";
import { SCREENS } from "./sprites";

/** Dernière image de chaque nœud (la plus récente, puis la dernière enregistrée). */
export function latestImages(media: readonly GraphMedia[]): Map<string, GraphMedia> {
  const out = new Map<string, GraphMedia>();
  for (const m of media) {
    if (mediaKind(m.path) !== "image") continue;
    const best = out.get(m.nodeId);
    if (!best || m.at > best.at || (m.at === best.at && m.id > best.id)) out.set(m.nodeId, m);
  }
  return out;
}

/** Nœud dont l'écran de poste contient le point (coordonnées de la scène), sinon `null`. */
export function screenAt(scene: Scene, x: number, y: number): string | null {
  for (const s of scene.stations) {
    const r = SCREENS[s.kind];
    if (!r) continue;
    const sx = s.machine.x + r.x;
    const sy = s.machine.y + r.y;
    // Le cadre de l'écran compte aussi : la cible reste attrapable de loin.
    if (x >= sx - 1 && x < sx + r.w + 1 && y >= sy - 1 && y < sy + r.h + 1) return s.id;
  }
  return null;
}

/** Miniatures déjà réduites, par média et taille ; `null` : chargement en cours ou en échec. */
const thumbs = new Map<string, HTMLCanvasElement | null>();
const MAX_THUMBS = 64;

/**
 * Miniature d'une image à `w` × `h` pixels d'art, ou `null` tant qu'elle se charge (le
 * chargement part au premier appel, sans bloquer l'image en cours). L'image est cadrée pour
 * remplir l'écran puis réduite en une passe lissée (chaque pixel d'art prend la couleur moyenne
 * de sa zone) ; la scène l'agrandit ensuite sans lissage, d'où l'effet pixelisé.
 */
export function screenThumb(media: GraphMedia, w: number, h: number): HTMLCanvasElement | null {
  const key = `${media.id}:${media.path}:${w}x${h}`;
  if (thumbs.has(key)) return thumbs.get(key)!;
  if (typeof document === "undefined") return null;
  thumbs.set(key, null);
  if (thumbs.size > MAX_THUMBS) thumbs.delete(thumbs.keys().next().value!);
  const img = new Image();
  img.decoding = "async";
  img.onload = () => {
    const canvas = document.createElement("canvas");
    canvas.width = w;
    canvas.height = h;
    const ctx = canvas.getContext("2d");
    if (!ctx || !img.naturalWidth || !img.naturalHeight) return;
    const scale = Math.max(w / img.naturalWidth, h / img.naturalHeight);
    const sw = w / scale;
    const sh = h / scale;
    ctx.imageSmoothingEnabled = true;
    ctx.imageSmoothingQuality = "high";
    ctx.drawImage(img, (img.naturalWidth - sw) / 2, (img.naturalHeight - sh) / 2, sw, sh, 0, 0, w, h);
    if (thumbs.has(key)) thumbs.set(key, canvas);
  };
  img.src = mediaSrc(media.path);
  return null;
}
