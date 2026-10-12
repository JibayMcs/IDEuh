// Sprites pixel-art procéduraux de l'usine : tout est dessiné à coups de `fillRect`, à partir
// de petites grilles de caractères ou de fonctions, sans image ni ressource externe. Les
// coordonnées sont des pixels d'art entiers ; le rendu (render.ts) fixe l'échelle.

import type { NodeKind } from "../../lib/api";
import type { LightColor, Point, PoseName } from "./scene";

type Ctx = CanvasRenderingContext2D;

/** Palette accordée au thème sombre d'IDEuh. */
export const PALETTE = {
  bg: "#1e1f22",
  floorA: "#26282c",
  floorB: "#292b30",
  seam: "#1c1d20",
  rivet: "#363940",
  stain: "#23252a",
  outline: "#141517",
  metal: "#4a4d55",
  metalLight: "#6b6f78",
  metalDark: "#33353b",
  accent: "#3574f0",
  accentLight: "#6e9bf5",
  claude: "#d97757",
  claudeLight: "#eb9a7c",
  claudeDark: "#a3573d",
  green: "#73bd79",
  yellow: "#e0bb65",
  red: "#f75464",
  grey: "#6f737a",
  wood: "#86603f",
  woodLight: "#a57a52",
  woodDark: "#5b412b",
  paper: "#dfe1e5",
  ink: "#6a6e76",
  screen: "#14223a",
  glass: "#1d3048",
  white: "#f2f2f2",
  smoke: "#9a9ea6",
  steam: "#d6dae0",
  belt: "#2e3035",
  eye: "#2a1a14",
};

/** Couleur de chaque voyant. */
export const LIGHT: Record<LightColor, string> = {
  off: "#2b2d31",
  blue: PALETTE.accent,
  orange: PALETTE.claude,
  yellow: PALETTE.yellow,
  green: PALETTE.green,
  red: PALETTE.red,
  grey: PALETTE.grey,
};

/** Un rectangle de pixels. */
export function px(ctx: Ctx, x: number, y: number, w: number, h: number, color: string) {
  ctx.fillStyle = color;
  ctx.fillRect(Math.round(x), Math.round(y), w, h);
}

/** Dessine une grille de caractères : chaque caractère de `colors` est un pixel coloré,
 *  les autres (« . ») restent transparents. */
export function grid(ctx: Ctx, x: number, y: number, rows: string[], colors: Record<string, string>) {
  rows.forEach((row, j) => {
    for (let i = 0; i < row.length; i++) {
      const c = colors[row[i]];
      if (c) px(ctx, x + i, y + j, 1, 1, c);
    }
  });
}

/** Contour d'un rectangle, épais d'un pixel. */
function frame(ctx: Ctx, x: number, y: number, w: number, h: number, color: string) {
  px(ctx, x, y, w, 1, color);
  px(ctx, x, y + h - 1, w, 1, color);
  px(ctx, x, y, 1, h, color);
  px(ctx, x + w - 1, y, 1, h, color);
}

/** Bruit déterministe 0 à 1 (pour les détails du sol, les étincelles). */
export function noise(n: number): number {
  let h = Math.imul(n ^ 0x9e3779b9, 0x85ebca6b);
  h = Math.imul(h ^ (h >>> 13), 0xc2b2ae35);
  return ((h ^ (h >>> 16)) >>> 0) / 4294967296;
}

// --- Petit Claude ouvrier -------------------------------------------------------------------

/** Tête en astérisque, façon mascotte Claude (9 × 9) ; `K` : les yeux. */
const HEAD = [
  "....O....",
  "O...O...O",
  ".O.OoO.O.",
  "..OKoKO..",
  "OOOOOOOOO",
  "..OOOOO..",
  ".O.OOO.O.",
  "O...O...O",
  "....O....",
];

/** Corps rond (10 × 7) : `H` reflet, `S` ombre. */
const BODY = ["..BBBBBB..", ".BHHBBBBB.", "BHBBBBBBSB", "BBBBBBBBSB", "BBBBBBBBSB", ".BBBBBBSS.", "..SSSSSS.."];

/** Corps affalé, écrasé au sol (12 × 4). */
const BODY_FLAT = ["..BBBBBBBB..", ".BHBBBBBBBS.", "BBBBBBBBBBSS", ".SSSSSSSSSS."];

/** « z » du dormeur (4 × 4). */
const ZED = ["ZZZZ", "..Z.", ".Z..", "ZZZZ"];

/** Bulle « ! » (9 × 10), pointe en bas à gauche. */
const BUBBLE = [
  ".WWWWWWW.",
  "WWWWRWWWW",
  "WWWWRWWWW",
  "WWWWRWWWW",
  "WWWWRWWWW",
  "WWWWWWWWW",
  "WWWWRWWWW",
  ".WWWWWWW.",
  ".WW......",
  "W........",
];

export interface WorkerColors {
  body: string;
  light: string;
  shade: string;
  dark: string;
}

/** Couleurs du corps d'un ouvrier selon sa teinte : de quoi reconnaître chaque nœud. */
export function workerColors(hue: number): WorkerColors {
  const h = Math.round(((hue % 360) + 360) % 360);
  return {
    body: `hsl(${h} 34% 58%)`,
    light: `hsl(${h} 42% 72%)`,
    shade: `hsl(${h} 30% 42%)`,
    dark: `hsl(${h} 24% 28%)`,
  };
}

function head(ctx: Ctx, x: number, y: number, eyes: "open" | "closed") {
  grid(ctx, x, y, HEAD, {
    O: PALETTE.claude,
    o: PALETTE.claudeLight,
    K: eyes === "open" ? PALETTE.eye : PALETTE.claudeDark,
  });
}

function hand(ctx: Ctx, x: number, y: number, c: WorkerColors) {
  px(ctx, x, y, 2, 2, c.shade);
  px(ctx, x, y, 1, 1, c.body);
}

/** Petit marteau : manche en bois, tête en métal. `dir` : 0 levé, 1 à l'horizontale, 2 frappe. */
function hammer(ctx: Ctx, hx: number, hy: number, dir: number) {
  if (dir === 0) {
    px(ctx, hx, hy - 5, 1, 5, PALETTE.woodLight);
    px(ctx, hx - 2, hy - 7, 5, 2, PALETTE.metalLight);
    px(ctx, hx - 2, hy - 6, 5, 1, PALETTE.metal);
  } else if (dir === 1) {
    px(ctx, hx + 1, hy, 5, 1, PALETTE.woodLight);
    px(ctx, hx + 6, hy - 2, 2, 5, PALETTE.metalLight);
    px(ctx, hx + 7, hy - 2, 1, 5, PALETTE.metal);
  } else {
    px(ctx, hx + 1, hy + 1, 1, 4, PALETTE.woodLight);
    px(ctx, hx - 1, hy + 5, 5, 2, PALETTE.metalLight);
    px(ctx, hx - 1, hy + 6, 5, 1, PALETTE.metal);
  }
}

/** Loupe : anneau 5 × 5 et manche. */
function magnifier(ctx: Ctx, x: number, y: number) {
  frame(ctx, x, y, 5, 5, PALETTE.metalLight);
  px(ctx, x + 1, y + 1, 3, 3, PALETTE.glass);
  px(ctx, x + 1, y + 1, 1, 1, PALETTE.accentLight);
  px(ctx, x + 4, y + 5, 1, 1, PALETTE.woodDark);
  px(ctx, x + 5, y + 6, 1, 1, PALETTE.woodDark);
}

/** Feuille de liste tenue devant soi ; `scroll` décale les lignes (lecture). */
function list(ctx: Ctx, x: number, y: number, scroll: number) {
  px(ctx, x, y, 7, 8, PALETTE.paper);
  px(ctx, x, y, 7, 1, PALETTE.white);
  for (let i = 0; i < 3; i++) {
    const w = [4, 3, 5, 2][(i + scroll) % 4];
    px(ctx, x + 1, y + 2 + i * 2, 1, 1, PALETTE.accent);
    px(ctx, x + 2, y + 2 + i * 2, Math.min(4, w), 1, PALETTE.ink);
  }
}

/** Caisse en bois (10 × 9). */
export function drawCrate(ctx: Ctx, x: number, y: number) {
  px(ctx, x, y + 8, 10, 1, "rgba(0,0,0,0.35)");
  px(ctx, x, y, 10, 8, PALETTE.woodDark);
  px(ctx, x + 1, y + 1, 8, 6, PALETTE.wood);
  px(ctx, x + 1, y + 1, 8, 1, PALETTE.woodLight);
  // Planches et diagonale de renfort.
  px(ctx, x + 1, y + 4, 8, 1, PALETTE.woodDark);
  for (let i = 0; i < 6; i++) px(ctx, x + 2 + i, y + 6 - i, 1, 1, PALETTE.woodLight);
}

/** Petit Claude ouvrier dans une boîte de 16 × 20, coin haut gauche en (`x`, `y`). */
export function drawWorker(
  ctx: Ctx,
  x: number,
  y: number,
  pose: PoseName,
  frame: number,
  hue: number,
  opts: { dim?: boolean } = {},
) {
  const c = workerColors(hue);
  const body = { B: c.body, H: c.light, S: c.shade };
  ctx.save();
  if (opts.dim) ctx.globalAlpha = 0.45;
  // Ombre portée au sol.
  px(ctx, x + 4, y + 19, 8, 1, "rgba(0,0,0,0.35)");

  if (pose === "slump") {
    // Affalé : corps écrasé, tête posée, bras à plat ; un souffle de poussière qui va et vient.
    grid(ctx, x + 2, y + 15, BODY_FLAT, body);
    head(ctx, x + 4, y + 7 + frame, "closed");
    px(ctx, x, y + 17, 3, 1, c.shade);
    px(ctx, x + 13, y + 17, 3, 1, c.shade);
    px(ctx, x + 3, y + 19, 2, 1, c.dark);
    px(ctx, x + 11, y + 19, 2, 1, c.dark);
    if (frame === 1) px(ctx, x + 14, y + 10, 1, 1, PALETTE.smoke);
    ctx.restore();
    return;
  }

  const lift = pose === "jump" ? [0, -3, -4, -2][frame] : 0;
  const bob = pose === "idle" || pose === "read" ? frame : pose === "sleep" ? 1 : 0;
  const dy = lift + bob;

  // Jambes : pas de marche (caisse), pied qui tape (attente), repliées en l'air (saut).
  let left = 0;
  let right = 0;
  if (pose === "carry") [left, right] = frame ? [-1, 0] : [0, -1];
  if (pose === "wait" && frame) right = -1;
  if (pose === "jump" && lift) [left, right] = [-1, -1];
  px(ctx, x + 5, y + 17 + lift + left, 2, 2, c.dark);
  px(ctx, x + 9, y + 17 + lift + right, 2, 2, c.dark);

  grid(ctx, x + 3, y + 10 + dy, BODY, body);
  head(ctx, x + 4, y + 1 + dy, pose === "sleep" ? "closed" : "open");

  const hy = y + 12 + dy;
  switch (pose) {
    case "idle":
    case "sleep":
      hand(ctx, x + 1, hy + 1, c);
      hand(ctx, x + 13, hy + 1, c);
      break;
    case "wait":
      // Bras croisés.
      px(ctx, x + 4, hy + 1, 8, 2, c.shade);
      px(ctx, x + 4, hy + 1, 8, 1, c.body);
      break;
    case "type":
      // Mains sur le clavier, qui alternent.
      hand(ctx, x + 2, hy - 2 - (frame === 0 ? 1 : 0), c);
      hand(ctx, x + 12, hy - 2 - (frame === 1 ? 1 : 0), c);
      break;
    case "repair": {
      hand(ctx, x + 1, hy + 1, c);
      const hx = x + 13;
      const at = [hy - 3, hy - 1, hy + 1][frame];
      hand(ctx, hx, at, c);
      hammer(ctx, hx, at, frame);
      break;
    }
    case "inspect": {
      const ox = [0, 1, 2, 1][frame];
      hand(ctx, x + 1, hy + 1, c);
      magnifier(ctx, x + 9 + ox, hy - 4);
      hand(ctx, x + 13 + ox, hy + 2, c);
      break;
    }
    case "read":
      list(ctx, x + 4, hy, frame);
      hand(ctx, x + 2, hy + 3, c);
      hand(ctx, x + 11, hy + 3, c);
      break;
    case "carry":
      drawCrate(ctx, x + 3, hy - 1);
      hand(ctx, x + 1, hy + 2, c);
      hand(ctx, x + 13, hy + 2, c);
      break;
    case "jump":
      // Bras levés de joie.
      hand(ctx, x, hy - 5, c);
      hand(ctx, x + 14, hy - 5, c);
      break;
    case "alert":
      // Main levée, bulle « ! » au-dessus.
      px(ctx, x + 2, hy - 6, 1, 5, c.shade);
      hand(ctx, x + 1, hy - 8, c);
      hand(ctx, x + 13, hy + 1, c);
      grid(ctx, x + 6, y - 11 - frame, BUBBLE, { W: PALETTE.white, R: PALETTE.red });
      break;
  }

  if (pose === "sleep") {
    // Trois « z » qui montent l'un après l'autre.
    for (let i = 0; i < 2; i++) {
      const k = (frame + i) % 3;
      ctx.globalAlpha = (opts.dim ? 0.45 : 1) * (1 - k * 0.3);
      grid(ctx, x + 12 + k * 2, y - 2 - k * 4, ZED, { Z: PALETTE.accentLight });
    }
  }
  ctx.restore();
}

// --- Machines --------------------------------------------------------------------------------

export interface MachineOptions {
  /** En marche (écran allumé, pièces qui bougent). */
  on: boolean;
  light: LightColor;
  lightOn: boolean;
  dim?: boolean;
}

/** Voyant d'état 4 × 4. */
export function drawLight(ctx: Ctx, x: number, y: number, color: LightColor, on: boolean) {
  px(ctx, x, y, 4, 4, PALETTE.outline);
  px(ctx, x + 1, y + 1, 2, 2, on ? LIGHT[color] : LIGHT.off);
  if (on && color !== "off") px(ctx, x + 1, y + 1, 1, 1, "rgba(255,255,255,0.5)");
}

/** Socle commun : plateau, pieds, bouche d'aération (d'où sort la fumée). */
function base(ctx: Ctx, x: number, y: number, top = PALETTE.metal) {
  px(ctx, x + 1, y + 31, 46, 1, "rgba(0,0,0,0.4)");
  px(ctx, x + 2, y - 3, 4, 5, PALETTE.metalDark);
  px(ctx, x + 2, y - 3, 4, 1, PALETTE.metalLight);
  px(ctx, x, y + 18, 48, 12, PALETTE.outline);
  px(ctx, x + 1, y + 19, 46, 10, top);
  px(ctx, x + 1, y + 19, 46, 1, PALETTE.metalLight);
  px(ctx, x + 1, y + 28, 46, 1, PALETTE.metalDark);
  px(ctx, x + 2, y + 30, 3, 1, PALETTE.metalDark);
  px(ctx, x + 43, y + 30, 3, 1, PALETTE.metalDark);
}

/** Établi de code (agent) : écran aux lignes qui défilent, clavier. */
function codeBench(ctx: Ctx, x: number, y: number, step: number, on: boolean) {
  base(ctx, x, y, PALETTE.wood);
  px(ctx, x + 1, y + 19, 46, 1, PALETTE.woodLight);
  px(ctx, x + 1, y + 28, 46, 1, PALETTE.woodDark);
  px(ctx, x + 22, y + 16, 4, 3, PALETTE.metalDark);
  px(ctx, x + 11, y + 1, 26, 16, PALETTE.outline);
  px(ctx, x + 12, y + 2, 24, 14, PALETTE.metalDark);
  px(ctx, x + 13, y + 3, 22, 12, on ? PALETTE.screen : "#101114");
  if (on) {
    const colors = [PALETTE.accent, PALETTE.claude, PALETTE.green, PALETTE.yellow, PALETTE.ink];
    for (let i = 0; i < 5; i++) {
      const k = i + step;
      const indent = (noise(k * 3) * 3) | 0;
      const w = 4 + ((noise(k * 5) * 12) | 0);
      px(ctx, x + 14 + indent * 2, y + 4 + i * 2, w, 1, colors[k % colors.length]);
    }
    if (step % 2) px(ctx, x + 32, y + 12, 1, 2, PALETTE.white);
  }
  // Clavier.
  px(ctx, x + 14, y + 21, 20, 4, PALETTE.metalDark);
  for (let i = 0; i < 9; i++) px(ctx, x + 15 + i * 2, y + 22, 1, 1, PALETTE.metalLight);
  for (let i = 0; i < 8; i++) px(ctx, x + 16 + i * 2, y + 23, 1, 1, PALETTE.metalLight);
}

/** Presse et terminal (shell) : piston qui frappe, invite qui clignote. */
function pressTerminal(ctx: Ctx, x: number, y: number, step: number, on: boolean) {
  base(ctx, x, y);
  // Presse.
  px(ctx, x + 3, y + 2, 2, 18, PALETTE.metalDark);
  px(ctx, x + 19, y + 2, 2, 18, PALETTE.metalDark);
  px(ctx, x + 2, y + 1, 20, 3, PALETTE.metalLight);
  const down = on ? [0, 3, 6, 3][step % 4] : 0;
  px(ctx, x + 11, y + 4, 2, 3 + down, PALETTE.metalLight);
  px(ctx, x + 7, y + 7 + down, 10, 3, PALETTE.metal);
  px(ctx, x + 7, y + 9 + down, 10, 1, PALETTE.metalDark);
  px(ctx, x + 6, y + 17, 12, 3, PALETTE.metalDark);
  px(ctx, x + 6, y + 17, 12, 1, PALETTE.metalLight);
  // Terminal.
  px(ctx, x + 26, y + 4, 19, 16, PALETTE.outline);
  px(ctx, x + 27, y + 5, 17, 14, PALETTE.metalDark);
  px(ctx, x + 28, y + 6, 15, 10, on ? "#0f1a12" : "#101114");
  if (on) {
    // Invite « > » et curseur.
    grid(ctx, x + 29, y + 8, ["G..", ".G.", "G.."], { G: PALETTE.green });
    if (step % 2) px(ctx, x + 33, y + 10, 2, 1, PALETTE.green);
    px(ctx, x + 29, y + 13, 4 + (step % 4) * 2, 1, "rgba(115,189,121,0.5)");
  }
}

/** Poste de contrôle qualité (check, test) : fiole qui bouillonne, cadran ou éprouvettes. */
function qualityPost(ctx: Ctx, x: number, y: number, step: number, on: boolean, test: boolean) {
  base(ctx, x, y);
  const liquid = test ? PALETTE.green : PALETTE.accent;
  // Fiole (erlenmeyer).
  grid(
    ctx,
    x + 6,
    y + 4,
    [
      "...GG...",
      "...GG...",
      "...GG...",
      "..GLLG..",
      ".GLLLLG.",
      ".GLLLLG.",
      "GLLLLLLG",
      "GLLLLLLG",
      "GLLLLLLG",
      ".GGGGGG.",
    ],
    { G: PALETTE.steam, L: on ? liquid : PALETTE.ink },
  );
  px(ctx, x + 7, y + 14, 6, 4, PALETTE.metalDark);
  if (on) {
    // Bulles qui montent.
    for (let i = 0; i < 2; i++) {
      const k = (step + i * 2) % 4;
      px(ctx, x + 9 + i * 2, y + 11 - k, 1, 1, PALETTE.white);
    }
  }
  if (test) {
    // Éprouvettes sur leur support.
    px(ctx, x + 24, y + 14, 20, 2, PALETTE.wood);
    const cols = [PALETTE.green, PALETTE.yellow, PALETTE.red, PALETTE.accent];
    for (let i = 0; i < 4; i++) {
      px(ctx, x + 26 + i * 5, y + 4, 3, 11, PALETTE.steam);
      const lvl = on ? 3 + ((step + i) % 3) : 2;
      px(ctx, x + 27 + i * 5, y + 14 - lvl, 1, lvl, cols[i]);
    }
  } else {
    // Cadran à aiguille.
    px(ctx, x + 26, y + 3, 16, 14, PALETTE.outline);
    px(ctx, x + 27, y + 4, 14, 12, PALETTE.paper);
    px(ctx, x + 28, y + 5, 3, 1, PALETTE.green);
    px(ctx, x + 32, y + 5, 3, 1, PALETTE.yellow);
    px(ctx, x + 36, y + 5, 3, 1, PALETTE.red);
    const needle = on
      ? [
          [-3, -3],
          [-1, -4],
          [1, -4],
          [3, -3],
        ][step % 4]
      : [-4, -1];
    for (let i = 1; i <= 3; i++)
      px(ctx, x + 34 + Math.round((needle[0] * i) / 3), y + 13 + Math.round((needle[1] * i) / 3), 1, 1, PALETTE.eye);
    px(ctx, x + 33, y + 13, 2, 2, PALETTE.metalDark);
  }
}

/** Bureau de lecture (review) : pile de feuilles, livre ouvert, lampe. */
function readingDesk(ctx: Ctx, x: number, y: number, step: number, on: boolean) {
  base(ctx, x, y, PALETTE.wood);
  px(ctx, x + 1, y + 19, 46, 1, PALETTE.woodLight);
  px(ctx, x + 1, y + 28, 46, 1, PALETTE.woodDark);
  // Pile de feuilles.
  for (let i = 0; i < 4; i++) {
    px(ctx, x + 4 + (i % 2), y + 15 - i * 2, 11, 2, i % 2 ? PALETTE.paper : PALETTE.white);
    px(ctx, x + 5 + (i % 2), y + 16 - i * 2, 9, 1, PALETTE.ink);
  }
  // Livre ouvert, la page tourne.
  px(ctx, x + 18, y + 10, 18, 9, PALETTE.woodDark);
  px(ctx, x + 19, y + 10, 8, 8, PALETTE.paper);
  px(ctx, x + 28, y + 10, 7, 8, PALETTE.white);
  for (let i = 0; i < 3; i++) {
    px(ctx, x + 20, y + 12 + i * 2, 6, 1, PALETTE.ink);
    px(ctx, x + 29, y + 12 + i * 2, 5, 1, PALETTE.ink);
  }
  if (on && step % 4 === 0) px(ctx, x + 27, y + 7, 2, 11, PALETTE.white);
  // Lampe.
  px(ctx, x + 40, y + 4, 1, 15, PALETTE.metalDark);
  px(ctx, x + 36, y + 2, 7, 3, PALETTE.green);
  px(ctx, x + 36, y + 2, 7, 1, "#8fd194");
  if (on) px(ctx, x + 35, y + 5, 9, 1, "rgba(224,187,101,0.45)");
}

/** Longue-vue (explore) sur trépied, l'objectif qui brille. */
function spyglass(ctx: Ctx, x: number, y: number, step: number, on: boolean) {
  base(ctx, x, y);
  // Carte dépliée sur le plateau.
  px(ctx, x + 4, y + 20, 12, 7, PALETTE.yellow);
  px(ctx, x + 6, y + 22, 3, 1, PALETTE.woodDark);
  px(ctx, x + 9, y + 23, 4, 1, PALETTE.woodDark);
  px(ctx, x + 11, y + 24, 1, 2, PALETTE.red);
  // Trépied.
  px(ctx, x + 27, y + 12, 1, 7, PALETTE.woodDark);
  px(ctx, x + 23, y + 15, 1, 4, PALETTE.woodDark);
  px(ctx, x + 24, y + 13, 1, 2, PALETTE.woodDark);
  px(ctx, x + 31, y + 15, 1, 4, PALETTE.woodDark);
  px(ctx, x + 30, y + 13, 1, 2, PALETTE.woodDark);
  // Tube en escalier, de l'oculaire à l'objectif ; il balaie l'horizon en marche.
  const sway = on ? [0, 1, 0, -1][step % 4] : 0;
  for (let i = 0; i < 8; i++) {
    const tx = x + 18 + i * 3;
    const ty = y + 12 - i + (i > 3 ? sway : 0);
    px(ctx, tx, ty, 3, 3, i < 2 ? PALETTE.metalDark : PALETTE.claudeDark);
    px(ctx, tx, ty, 3, 1, i < 2 ? PALETTE.metal : PALETTE.claude);
  }
  px(ctx, x + 41, y + 3 + sway, 2, 4, PALETTE.metalLight);
  if (on && step % 2) px(ctx, x + 43, y + 3 + sway, 1, 1, PALETTE.white);
}

/** Cloche (notify) sur son portique, qui se balance quand elle sonne. */
function bell(ctx: Ctx, x: number, y: number, step: number, on: boolean) {
  base(ctx, x, y);
  px(ctx, x + 12, y + 1, 24, 2, PALETTE.woodDark);
  px(ctx, x + 13, y + 3, 2, 16, PALETTE.wood);
  px(ctx, x + 33, y + 3, 2, 16, PALETTE.wood);
  const sway = on ? [-1, 0, 1, 0][step % 4] : 0;
  grid(
    ctx,
    x + 19 + sway,
    y + 3,
    ["...YY...", "..YYYY..", ".YYyYYY.", ".YYyYYY.", ".YYyYYY.", "YYYYYYYY", "dddddddd", "...dd..."],
    { Y: PALETTE.yellow, y: "#f0d38f", d: "#a8883f" },
  );
  if (on && step % 2) {
    // Ondes sonores : deux petits traits de chaque côté.
    px(ctx, x + 16, y + 6, 1, 3, PALETTE.yellow);
    px(ctx, x + 31, y + 6, 1, 3, PALETTE.yellow);
    px(ctx, x + 10, y + 5, 1, 5, "rgba(224,187,101,0.5)");
    px(ctx, x + 37, y + 5, 1, 5, "rgba(224,187,101,0.5)");
  }
}

/** Guichet (human, approval) : vitre, comptoir, tampon ou formulaire. */
function counter(ctx: Ctx, x: number, y: number, step: number, on: boolean, approval: boolean) {
  base(ctx, x, y, PALETTE.wood);
  px(ctx, x + 1, y + 19, 46, 1, PALETTE.woodLight);
  px(ctx, x + 4, y + 2, 40, 17, PALETTE.woodDark);
  px(ctx, x + 5, y + 3, 38, 15, PALETTE.wood);
  // Enseigne.
  px(ctx, x + 16, y - 2, 16, 5, PALETTE.outline);
  px(ctx, x + 17, y - 1, 14, 3, on ? PALETTE.accent : PALETTE.metalDark);
  for (let i = 0; i < 4; i++) px(ctx, x + 19 + i * 3, y, 2, 1, on ? PALETTE.accentLight : PALETTE.metal);
  // Vitre à barreaux.
  px(ctx, x + 10, y + 5, 28, 11, PALETTE.glass);
  px(ctx, x + 11, y + 6, 3, 1, "rgba(255,255,255,0.25)");
  for (let i = 1; i < 4; i++) px(ctx, x + 10 + i * 7, y + 5, 1, 11, PALETTE.metal);
  // Comptoir.
  px(ctx, x + 6, y + 18, 36, 2, PALETTE.woodLight);
  if (approval) {
    // Formulaire et tampon qui s'abat.
    px(ctx, x + 10, y + 21, 10, 6, PALETTE.paper);
    px(ctx, x + 11, y + 22, 6, 1, PALETTE.ink);
    px(ctx, x + 11, y + 24, 4, 1, PALETTE.ink);
    const up = on ? [0, 2, 3, 2][step % 4] : 2;
    px(ctx, x + 29, y + 20 - up, 2, 3, PALETTE.woodDark);
    px(ctx, x + 27, y + 23 - up, 6, 2, PALETTE.red);
    if (on && up === 0) px(ctx, x + 22, y + 24, 3, 2, PALETTE.red);
  } else {
    // Sonnette de comptoir et formulaire.
    px(ctx, x + 12, y + 21, 12, 7, PALETTE.paper);
    for (let i = 0; i < 3; i++) px(ctx, x + 13, y + 22 + i * 2, 8, 1, PALETTE.ink);
    px(ctx, x + 30, y + 23, 6, 3, PALETTE.yellow);
    px(ctx, x + 32, y + 21 - (on && step % 2 ? 1 : 0), 2, 2, PALETTE.yellow);
  }
}

/** Poste d'un nœud selon son kind (48 × 32), voyant en haut à droite. `step` : image
 *  d'animation de la machine. */
export function drawMachine(ctx: Ctx, x: number, y: number, kind: NodeKind, step: number, opts: MachineOptions) {
  ctx.save();
  if (opts.dim) ctx.globalAlpha = 0.45;
  const on = opts.on;
  switch (kind) {
    case "agent":
      codeBench(ctx, x, y, step, on);
      break;
    case "shell":
      pressTerminal(ctx, x, y, step, on);
      break;
    case "check":
    case "test":
      qualityPost(ctx, x, y, step, on, kind === "test");
      break;
    case "review":
      readingDesk(ctx, x, y, step, on);
      break;
    case "explore":
      spyglass(ctx, x, y, step, on);
      break;
    case "notify":
      bell(ctx, x, y, step, on);
      break;
    case "human":
    case "approval":
      counter(ctx, x, y, step, on, kind === "approval");
      break;
  }
  drawLight(ctx, x + 43, y + 20, opts.light, opts.lightOn);
  ctx.restore();
}

// --- Effets -----------------------------------------------------------------------------------

/** Panache de fumée (ou de vapeur) qui monte de (`x`, `y`) ; `intensity` de 0 à 1, au-delà
 *  sous forte charge. */
export function drawSmoke(ctx: Ctx, x: number, y: number, intensity: number, t: number, steam = false) {
  if (intensity <= 0) return;
  const count = Math.max(1, Math.round(intensity * 5));
  const rise = 14 + intensity * 10;
  ctx.save();
  for (let i = 0; i < count; i++) {
    const p = (t * (0.5 + intensity * 0.3) + i / count) % 1;
    const size = 2 + Math.floor(p * (2 + intensity * 2));
    const dx = Math.round(Math.sin(p * 5 + i * 2.1) * 2 + p * 4);
    ctx.globalAlpha = (1 - p) * Math.min(0.8, 0.3 + intensity * 0.4);
    px(ctx, x + dx - (size >> 1), y - p * rise - size, size, size, steam ? PALETTE.steam : PALETTE.smoke);
  }
  ctx.restore();
}

/** Gerbe d'étincelles autour de (`x`, `y`), renouvelée une dizaine de fois par seconde. */
export function drawSparks(ctx: Ctx, x: number, y: number, t: number) {
  const seed = Math.floor(t * 10);
  const colors = [PALETTE.yellow, PALETTE.claudeLight, PALETTE.white];
  for (let i = 0; i < 6; i++) {
    const r = noise(seed * 31 + i);
    if (r < 0.25) continue;
    const dx = Math.round((noise(seed * 17 + i * 3) - 0.5) * 12);
    const dy = Math.round(-noise(seed * 13 + i * 5) * 8 + 2);
    px(ctx, x + dx, y + dy, 1, 1, colors[i % colors.length]);
  }
}

// --- Décor ------------------------------------------------------------------------------------

/** Sol d'usine en tuiles de `tile` pixels : joints, rivets, quelques taches. */
export function drawFloor(ctx: Ctx, x: number, y: number, w: number, h: number, tile = 16) {
  for (let j = 0; j * tile < h; j++) {
    for (let i = 0; i * tile < w; i++) {
      const tx = x + i * tile;
      const ty = y + j * tile;
      const tw = Math.min(tile, w - i * tile);
      const th = Math.min(tile, h - j * tile);
      px(ctx, tx, ty, tw, th, (i + j) % 2 ? PALETTE.floorA : PALETTE.floorB);
      px(ctx, tx, ty, tw, 1, PALETTE.seam);
      px(ctx, tx, ty, 1, th, PALETTE.seam);
      const r = noise(i * 7919 + j * 104729);
      if (r < 0.3 && tw === tile && th === tile) {
        for (const [rx, ry] of [
          [2, 2],
          [tile - 3, 2],
          [2, tile - 3],
          [tile - 3, tile - 3],
        ])
          px(ctx, tx + rx, ty + ry, 1, 1, PALETTE.rivet);
      } else if (r > 0.9 && tw === tile && th === tile) {
        px(ctx, tx + 5, ty + 6, 4, 2, PALETTE.stain);
        px(ctx, tx + 6, ty + 8, 3, 1, PALETTE.stain);
      }
    }
  }
}

/** Bande de sécurité jaune et sombre (bord du tapis). */
export function drawHazard(ctx: Ctx, x: number, y: number, w: number) {
  for (let i = 0; i < w; i++) px(ctx, x + i, y, 1, 2, Math.floor(i / 3) % 2 ? PALETTE.outline : "#8f7a45");
}

/** Tapis roulant horizontal (hauteur 16) dont les tasseaux défilent vers la droite. */
export function drawConveyor(ctx: Ctx, x: number, y: number, w: number, t: number, speed = 12) {
  px(ctx, x, y, w, 16, PALETTE.outline);
  px(ctx, x, y + 1, w, 2, PALETTE.metalLight);
  px(ctx, x, y + 13, w, 2, PALETTE.metalDark);
  px(ctx, x, y + 3, w, 10, PALETTE.belt);
  const shift = Math.floor(t * speed) % 8;
  for (let i = -8 + shift; i < w; i += 8) {
    if (i < 0) continue;
    px(ctx, x + i, y + 4, 1, 8, PALETTE.metalDark);
    px(ctx, x + i + 1, y + 4, 1, 8, "#3a3c42");
  }
  // Rouleaux aux extrémités.
  for (const rx of [x, x + w - 3]) {
    px(ctx, rx, y + 2, 3, 12, PALETTE.metal);
    px(ctx, rx + 1, y + 2 + (Math.floor((t * speed) / 2) % 10), 1, 2, PALETTE.metalLight);
  }
}

/** Petite police 3 × 5 pour l'enseigne du portail. */
const FONT: Record<string, string[]> = {
  F: ["###", "#..", "##.", "#..", "#.."],
  U: ["#.#", "#.#", "#.#", "#.#", "###"],
  S: ["###", "#..", "###", "..#", "###"],
  I: ["###", ".#.", ".#.", ".#.", "###"],
  O: ["###", "#.#", "#.#", "#.#", "###"],
  N: ["#..#", "##.#", "#.##", "#..#", "#..#"],
};

/** Largeur d'un texte en pixels (lettre inconnue : un espace). */
export function textWidth(text: string): number {
  return [...text].reduce((s, ch) => s + (FONT[ch]?.[0].length ?? 3) + 1, 0) - 1;
}

/** Texte en pixels (lettres de `FONT` seulement), une colonne d'espace entre les lettres. */
export function drawPixelText(ctx: Ctx, text: string, x: number, y: number, color: string) {
  let at = x;
  for (const ch of text) {
    const g = FONT[ch];
    if (g) grid(ctx, at, y, g, { "#": color });
    at += (g?.[0].length ?? 3) + 1;
  }
}

/** Portail « Fusion » en bout de chaîne (48 × 64) : arche, enseigne, vortex animé. */
export function drawPortal(ctx: Ctx, x: number, y: number, t: number, active: boolean) {
  px(ctx, x + 2, y + 63, 44, 1, "rgba(0,0,0,0.4)");
  // Vortex : cadres concentriques dont les couleurs tournent.
  const colors = [PALETTE.accent, "#2a4f9c", PALETTE.green, "#3d6b41", PALETTE.claude, "#2a4f9c"];
  const turn = Math.floor(t * (active ? 8 : 3));
  px(ctx, x + 8, y + 12, 32, 50, "#101827");
  for (let k = 0; k < 7; k++) {
    const inset = k * 3;
    const w = 32 - inset * 2;
    const h = 50 - inset * 2;
    if (w <= 0 || h <= 0) break;
    ctx.globalAlpha = active ? 0.9 : 0.5;
    frame(ctx, x + 8 + inset, y + 12 + inset, w, h, colors[(k + turn) % colors.length]);
  }
  ctx.globalAlpha = 1;
  // Piliers et arche.
  for (const ox of [0, 40]) {
    px(ctx, x + ox, y + 10, 8, 54, PALETTE.outline);
    px(ctx, x + ox + 1, y + 11, 6, 52, PALETTE.metal);
    px(ctx, x + ox + 1, y + 11, 1, 52, PALETTE.metalLight);
    for (let r = 0; r < 4; r++) px(ctx, x + ox + 2, y + 20 + r * 12, 4, 1, PALETTE.metalDark);
  }
  px(ctx, x, y + 2, 48, 10, PALETTE.outline);
  px(ctx, x + 2, y, 44, 3, PALETTE.outline);
  px(ctx, x + 1, y + 3, 46, 8, PALETTE.metalDark);
  px(ctx, x + 3, y + 1, 42, 2, PALETTE.metal);
  const w = textWidth("FUSION");
  drawPixelText(ctx, "FUSION", x + Math.floor((48 - w) / 2), y + 4, active ? PALETTE.green : PALETTE.paper);
  // Lampes de part et d'autre de l'enseigne.
  const blink = Math.floor(t * 2) % 2 === 0;
  px(ctx, x + 2, y + 5, 2, 2, active && blink ? PALETTE.green : PALETTE.metal);
  px(ctx, x + 44, y + 5, 2, 2, active && !blink ? PALETTE.green : PALETTE.metal);
}

/** Tuyau le long d'une ligne brisée orthogonale (épais de 4) ; `flow` fait circuler un
 *  bouchon lumineux de l'amont vers l'aval. */
export function drawPipe(ctx: Ctx, points: Point[], t: number, flow = false, color = PALETTE.accent) {
  const segs = points.slice(1).map((b, i) => ({ a: points[i], b }));
  for (const { a, b } of segs) {
    const x = Math.min(a.x, b.x);
    const y = Math.min(a.y, b.y);
    const w = Math.abs(b.x - a.x);
    const h = Math.abs(b.y - a.y);
    if (h === 0) {
      px(ctx, x, y - 2, w, 4, PALETTE.outline);
      px(ctx, x, y - 1, w, 2, PALETTE.metal);
      px(ctx, x, y - 1, w, 1, PALETTE.metalLight);
      for (let i = 8; i < w; i += 16) px(ctx, x + i, y - 2, 2, 4, PALETTE.metalDark);
    } else {
      px(ctx, x - 2, y, 4, h, PALETTE.outline);
      px(ctx, x - 1, y, 2, h, PALETTE.metal);
      px(ctx, x - 1, y, 1, h, PALETTE.metalLight);
      for (let i = 8; i < h; i += 16) px(ctx, x - 2, y + i, 4, 2, PALETTE.metalDark);
    }
  }
  // Coudes.
  for (const p of points.slice(1, -1)) {
    px(ctx, p.x - 3, p.y - 3, 6, 6, PALETTE.outline);
    px(ctx, p.x - 2, p.y - 2, 4, 4, PALETTE.metal);
    px(ctx, p.x - 2, p.y - 2, 2, 1, PALETTE.metalLight);
  }
  if (!flow) return;
  const total = segs.reduce((s, { a, b }) => s + Math.abs(b.x - a.x) + Math.abs(b.y - a.y), 0);
  for (let d = (t * 24) % 24; d < total; d += 24) {
    let rest = d;
    for (const { a, b } of segs) {
      const len = Math.abs(b.x - a.x) + Math.abs(b.y - a.y);
      if (rest <= len) {
        const k = len ? rest / len : 0;
        px(ctx, Math.round(a.x + (b.x - a.x) * k) - 1, Math.round(a.y + (b.y - a.y) * k) - 1, 2, 2, color);
        break;
      }
      rest -= len;
    }
  }
}
