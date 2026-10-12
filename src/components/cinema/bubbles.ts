// Bulles d'activité au-dessus des ouvriers actifs : la dernière action de l'agent (« Edit
// math.ts », « gate : tests »…), raccourcie, qui apparaît à chaque nouvelle activité puis
// s'estompe. Dessinées en pixels de la vue (pas de la scène) : le texte garde la même taille à
// tous les zooms ; cadre et pointe en gros pixels, police monospace.

/** Longueur maximale du texte d'une bulle, en caractères. */
export const BUBBLE_CHARS = 40;
/** Durée d'affichage pleine, puis du fondu, en secondes. */
const HOLD = 4;
const FADE = 1.2;
const FADE_IN = 0.15;

/** Nom de fichier d'un chemin (`src/lib/a.ts` : `a.ts`) ; les URL restent entières. */
function baseName(word: string): string {
  if (/^[a-z][a-z0-9+.-]*:\/\//i.test(word)) return word;
  return word.replace(/^(["'`(]?)(.*?)(["'`),:;]?)$/, (_, open: string, path: string, close: string) => {
    if (!/[\\/]/.test(path)) return open + path + close;
    const last = path
      .replace(/[\\/]+$/, "")
      .split(/[\\/]/)
      .pop();
    return open + (last || path) + close;
  });
}

/** Texte d'une bulle : espaces resserrés, chemins réduits au nom de fichier, coupé vers `max`
 *  caractères (de préférence entre deux mots) avec « ... ». */
export function shortActivity(text: string, max = BUBBLE_CHARS): string {
  const flat = text.replace(/\s+/g, " ").trim().split(" ").map(baseName).join(" ");
  const chars = Array.from(flat);
  if (chars.length <= max) return flat;
  const cut = chars.slice(0, Math.max(1, max - 3)).join("");
  const space = cut.lastIndexOf(" ");
  const head = space >= cut.length - 10 && space > 0 ? cut.slice(0, space) : cut;
  return `${head.replace(/[\s.,:;-]+$/, "")}...`;
}

/** Opacité d'une bulle `age` secondes après son activité : 0 avant, puis apparition rapide,
 *  pleine pendant quelques secondes, fondu, et 0 ensuite. */
export function bubbleAlpha(age: number): number {
  if (age < 0) return 0;
  if (age < FADE_IN) return age / FADE_IN;
  if (age < HOLD) return 1;
  if (age < HOLD + FADE) return 1 - (age - HOLD) / FADE;
  return 0;
}

export interface BubbleBox {
  id: string;
  /** Pointe de la bulle (au-dessus de la tête de l'ouvrier). */
  anchorX: number;
  anchorY: number;
  w: number;
  h: number;
}

export interface PlacedBubble extends BubbleBox {
  /** Coin haut gauche de la bulle. */
  x: number;
  y: number;
}

const overlaps = (a: { x: number; y: number; w: number; h: number }, b: PlacedBubble, gap: number) =>
  a.x < b.x + b.w + gap && b.x < a.x + a.w + gap && a.y < b.y + b.h + gap && b.y < a.y + a.h + gap;

/** Place les bulles au-dessus de leur pointe (à `tail` pixels), dans la largeur `viewWidth`,
 *  sans qu'aucune n'en chevauche une autre : en cas de collision, la bulle monte au-dessus de
 *  celle qui la gêne. Les plus basses sont placées d'abord. */
export function layoutBubbles(boxes: BubbleBox[], viewWidth: number, tail: number, gap = 2): PlacedBubble[] {
  const placed: PlacedBubble[] = [];
  const order = [...boxes].sort((a, b) => b.anchorY - a.anchorY || a.anchorX - b.anchorX);
  for (const b of order) {
    const x = Math.round(Math.max(gap, Math.min(viewWidth - b.w - gap, b.anchorX - b.w / 2)));
    let y = Math.round(b.anchorY - tail - b.h);
    for (;;) {
      const hit = placed.find((p) => overlaps({ x, y, w: b.w, h: b.h }, p, gap));
      if (!hit) break;
      y = hit.y - b.h - gap;
    }
    placed.push({ ...b, x, y });
  }
  return placed;
}

const INK = "#1b1d29";
const PAPER = "#f4f1e6";
const SHADOW = "rgba(0, 0, 0, 0.35)";

/** Bulle pixel-art : `u` est la taille d'un pixel d'art en pixels de la vue. Coins coupés,
 *  bord d'un pixel, ombre dessous, pointe en escalier vers (anchorX, anchorY) ; si la bulle a
 *  été remontée, une tige la relie à sa pointe. */
export function drawBubble(
  ctx: CanvasRenderingContext2D,
  b: PlacedBubble,
  text: string,
  alpha: number,
  u: number,
  font: string,
  pad: number,
) {
  const { x, y, w, h } = b;
  ctx.save();
  ctx.globalAlpha = alpha;
  const fill = (rx: number, ry: number, rw: number, rh: number, c: string) => {
    ctx.fillStyle = c;
    ctx.fillRect(rx, ry, rw, rh);
  };
  // Ombre, cadre aux coins coupés, fond.
  fill(x + u, y + h, w - 2 * u, u, SHADOW);
  fill(x + u, y, w - 2 * u, h, INK);
  fill(x, y + u, w, h - 2 * u, INK);
  fill(x + u, y + u, w - 2 * u, h - 2 * u, PAPER);
  fill(x + 2 * u, y + u, w - 4 * u, u, "#ffffff");
  // Pointe : trois marches qui se resserrent, ou tige puis pointe si la bulle est montée.
  const cx = Math.round(Math.min(x + w - 4 * u, Math.max(x + 3 * u, b.anchorX)) / u) * u;
  const bottom = y + h;
  const tip = b.anchorY;
  const stem = tip - 3 * u - bottom;
  if (stem > 0) fill(cx - u, bottom, 2 * u, stem, INK);
  const start = stem > 0 ? bottom + stem : bottom;
  for (let i = 0; i < 3; i++) {
    const half = 3 - i;
    fill(cx - half * u, start + i * u - u, half * 2 * u, u, INK);
    if (half > 1 && stem <= 0) fill(cx - (half - 1) * u, start + i * u - u, (half - 1) * 2 * u, u, PAPER);
  }
  ctx.fillStyle = INK;
  ctx.font = font;
  ctx.textBaseline = "middle";
  ctx.fillText(text, Math.round(x + pad), Math.round(y + h / 2));
  ctx.restore();
}
