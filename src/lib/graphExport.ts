// Export du graphe en PNG : le contenu de `.graph-world` (cartes DOM, liens SVG) est redessiné
// dans un canvas hors écran, à une échelle d'export, à partir de la géométrie et des styles
// calculés des éléments. Le texte est tracé en vectoriel par le canvas (net à toute échelle) et
// les coordonnées sont celles du monde : zoom et position de la vue n'y changent rien.
import { api } from "./api";
import { t } from "./i18n";
import { notify } from "./store";

const PAD = 40;
const MAX_SIDE = 16000;
const MAX_PIXELS = 90_000_000;

interface Frame {
  ctx: CanvasRenderingContext2D;
  /** Origine (coin haut gauche du monde exporté) et zoom actuel de la vue, pour passer de l'écran au monde. */
  worldLeft: number;
  worldTop: number;
  zoom: number;
  scale: number;
  pending: Promise<void>[];
}

const transparent = (c: string) => !c || c === "transparent" || /^rgba?\(.*[,/ ]\s*0\)$/.test(c);

/** Couleur CSS calculée, acceptée par le canvas (sinon `fallback`). */
function paint(ctx: CanvasRenderingContext2D, color: string, fallback = "#888"): string {
  ctx.fillStyle = "#010203";
  ctx.fillStyle = color;
  if (ctx.fillStyle !== "#010203") return ctx.fillStyle as string;
  // Valeur non reconnue (ex. color-mix non sérialisé) : on laisse le navigateur la résoudre.
  const probe = document.createElement("span");
  probe.style.color = color;
  document.body.appendChild(probe);
  const resolved = getComputedStyle(probe).color;
  probe.remove();
  ctx.fillStyle = "#010203";
  ctx.fillStyle = resolved;
  return ctx.fillStyle !== "#010203" ? (ctx.fillStyle as string) : fallback;
}

const wx = (f: Frame, clientX: number) => (clientX - f.worldLeft) / f.zoom;
const wy = (f: Frame, clientY: number) => (clientY - f.worldTop) / f.zoom;

function roundedRect(ctx: CanvasRenderingContext2D, x: number, y: number, w: number, h: number, r: number[]) {
  ctx.beginPath();
  ctx.roundRect(x, y, w, h, r);
}

function box(f: Frame, el: Element, cs: CSSStyleDeclaration) {
  const { ctx } = f;
  const r = el.getBoundingClientRect();
  const x = wx(f, r.left);
  const y = wy(f, r.top);
  const w = r.width / f.zoom;
  const h = r.height / f.zoom;
  if (w <= 0 || h <= 0) return;
  const radius = [
    cs.borderTopLeftRadius,
    cs.borderTopRightRadius,
    cs.borderBottomRightRadius,
    cs.borderBottomLeftRadius,
  ].map((v) => Math.min(parseFloat(v) || 0, w / 2, h / 2));
  const bg = cs.backgroundColor;
  const sides = (["Top", "Right", "Bottom", "Left"] as const).map((s) => ({
    s,
    w: parseFloat(cs.getPropertyValue(`border-${s.toLowerCase()}-width`)) || 0,
    style: cs.getPropertyValue(`border-${s.toLowerCase()}-style`),
    color: cs.getPropertyValue(`border-${s.toLowerCase()}-color`),
  }));
  ctx.save();
  if (!transparent(bg)) {
    roundedRect(ctx, x, y, w, h, radius);
    ctx.fillStyle = paint(ctx, bg);
    ctx.fill();
  }
  const drawn = sides.filter((s) => s.w > 0 && s.style !== "none" && s.style !== "hidden" && !transparent(s.color));
  if (drawn.length) {
    roundedRect(ctx, x, y, w, h, radius);
    ctx.clip();
    const dashed = drawn.every((s) => s.style === "dashed" || s.style === "dotted");
    if (dashed) {
      const bw = drawn[0].w;
      roundedRect(
        ctx,
        x + bw / 2,
        y + bw / 2,
        w - bw,
        h - bw,
        radius.map((v) => Math.max(0, v - bw / 2)),
      );
      ctx.setLineDash([bw * 3, bw * 2]);
      ctx.lineWidth = bw;
      ctx.strokeStyle = paint(ctx, drawn[0].color);
      ctx.stroke();
    } else {
      for (const s of drawn) {
        ctx.fillStyle = paint(ctx, s.color);
        if (s.s === "Top") ctx.fillRect(x, y, w, s.w);
        else if (s.s === "Bottom") ctx.fillRect(x, y + h - s.w, w, s.w);
        else if (s.s === "Left") ctx.fillRect(x, y, s.w, h);
        else ctx.fillRect(x + w - s.w, y, s.w, h);
      }
    }
  }
  ctx.restore();
}

/** Texte d'un nœud, ligne par ligne comme la mise en page l'a coupé. */
function text(f: Frame, node: Text, cs: CSSStyleDeclaration) {
  const { ctx } = f;
  const raw = node.data;
  if (!raw.trim()) return;
  const range = document.createRange();
  type Line = { top: number; bottom: number; left: number; s: string };
  const lines: Line[] = [];
  let cur: Line | undefined;
  const upper = cs.textTransform === "uppercase";
  for (let i = 0; i < raw.length; i++) {
    range.setStart(node, i);
    range.setEnd(node, i + 1);
    const r = range.getClientRects()[0];
    if (!r || (r.width === 0 && /\s/.test(raw[i]))) continue;
    const ch = upper ? raw[i].toUpperCase() : raw[i];
    if (!cur || Math.abs(r.top - cur.top) > r.height / 2) {
      cur = { top: r.top, bottom: r.bottom, left: r.left, s: "" };
      lines.push(cur);
    }
    cur.s += ch;
  }
  range.detach();
  if (!lines.length) return;
  ctx.save();
  ctx.font = `${cs.fontStyle} ${cs.fontWeight} ${cs.fontSize} ${cs.fontFamily}`;
  if ("letterSpacing" in ctx && cs.letterSpacing !== "normal") ctx.letterSpacing = cs.letterSpacing;
  ctx.fillStyle = paint(ctx, cs.color, "#ccc");
  ctx.textBaseline = "middle";
  ctx.textAlign = "left";
  for (const l of lines) ctx.fillText(l.s, wx(f, l.left), wy(f, (l.top + l.bottom) / 2));
  ctx.restore();
}

/** Icône SVG (lucide) : colorée par la couleur du texte, rastérisée à la taille d'export. */
function icon(f: Frame, svg: SVGSVGElement, cs: CSSStyleDeclaration) {
  const r = svg.getBoundingClientRect();
  if (r.width <= 0 || r.height <= 0) return;
  const w = r.width / f.zoom;
  const h = r.height / f.zoom;
  const clone = svg.cloneNode(true) as SVGSVGElement;
  const color = paint(f.ctx, cs.color, "#ccc");
  clone.setAttribute("xmlns", "http://www.w3.org/2000/svg");
  clone.setAttribute("width", String(Math.ceil(w * f.scale)));
  clone.setAttribute("height", String(Math.ceil(h * f.scale)));
  clone.style.color = color;
  const src = new XMLSerializer().serializeToString(clone).replace(/currentColor/g, color);
  const x = wx(f, r.left);
  const y = wy(f, r.top);
  f.pending.push(
    new Promise<void>((resolve) => {
      const img = new Image();
      img.onload = () => {
        f.ctx.drawImage(img, x, y, w, h);
        resolve();
      };
      img.onerror = () => resolve();
      img.src = `data:image/svg+xml;charset=utf-8,${encodeURIComponent(src)}`;
    }),
  );
}

function walk(f: Frame, el: Element) {
  const cs = getComputedStyle(el);
  if (cs.display === "none" || cs.visibility === "hidden") return;
  // Éléments d'édition ou d'interaction : absents de l'image.
  if (el.matches(".graph-handle, .graph-resize, .graph-edge-delete, .graph-node-fold, .spin")) return;
  if (el instanceof SVGSVGElement) return icon(f, el, cs);
  if (el instanceof SVGElement) return;
  box(f, el, cs);
  const clips = cs.overflowX !== "visible" || cs.overflowY !== "visible";
  if (clips) {
    const r = el.getBoundingClientRect();
    f.ctx.save();
    f.ctx.beginPath();
    f.ctx.rect(wx(f, r.left), wy(f, r.top), r.width / f.zoom, r.height / f.zoom);
    f.ctx.clip();
  }
  for (const child of el.childNodes) {
    if (child instanceof Text) text(f, child, cs);
    else if (child instanceof Element) walk(f, child);
  }
  if (clips) f.ctx.restore();
}

/** Liens SVG de `.graph-edges`, relus dans leurs styles calculés. */
function edges(f: Frame, svg: SVGSVGElement) {
  const { ctx } = f;
  for (const p of svg.querySelectorAll<SVGPathElement>("path")) {
    if (p.classList.contains("edge-hit") || p.classList.contains("edge-pulling") || p.closest("marker")) continue;
    const d = p.getAttribute("d");
    if (!d) continue;
    const cs = getComputedStyle(p);
    if (cs.display === "none" || cs.stroke === "none" || cs.visibility === "hidden") continue;
    ctx.save();
    ctx.strokeStyle = paint(ctx, cs.stroke);
    ctx.lineWidth = parseFloat(cs.strokeWidth) || 1;
    ctx.lineCap = "round";
    const dash = cs.strokeDasharray;
    if (dash && dash !== "none") ctx.setLineDash(dash.split(/[ ,]+/).map((v) => parseFloat(v) || 0));
    ctx.stroke(new Path2D(d));
    ctx.restore();
    // Pointe de flèche des liens de fichiers : les marqueurs SVG ne sont pas rendus par le canvas.
    if (p.hasAttribute("marker-end") || p.hasAttribute("marker-start")) {
      const len = p.getTotalLength();
      const tip = (at: number, back: number) => {
        const a = p.getPointAtLength(at);
        const b = p.getPointAtLength(Math.min(len, Math.max(0, at + back)));
        const ang = Math.atan2(a.y - b.y, a.x - b.x);
        ctx.save();
        ctx.fillStyle = ctx.strokeStyle;
        ctx.translate(a.x, a.y);
        ctx.rotate(ang);
        ctx.beginPath();
        ctx.moveTo(0, 0);
        ctx.lineTo(-8, -4);
        ctx.lineTo(-8, 4);
        ctx.closePath();
        ctx.fill();
        ctx.restore();
      };
      ctx.save();
      ctx.strokeStyle = paint(ctx, cs.stroke);
      if (p.hasAttribute("marker-end")) tip(len, -4);
      if (p.hasAttribute("marker-start")) tip(0, 4);
      ctx.restore();
    }
  }
}

/** Fond du graphe : le premier fond opaque en remontant depuis la zone. */
function backdrop(host: HTMLElement): string {
  for (let el: HTMLElement | null = host; el; el = el.parentElement) {
    const c = getComputedStyle(el).backgroundColor;
    if (!transparent(c)) return c;
  }
  return "#1e1e1e";
}

/** Le graphe entier en canvas (`host` : la zone `.graph-canvas`). */
export async function renderGraph(host: HTMLElement): Promise<HTMLCanvasElement> {
  const world = host.querySelector<HTMLElement>(".graph-world");
  if (!world) throw new Error(t("orchestrator.look.exportUnavailable"));
  // Zoom et décalage actuels de la vue : retirés des coordonnées mesurées.
  const m = new DOMMatrixReadOnly(getComputedStyle(world).transform);
  const zoom = m.a || 1;
  const wr = world.getBoundingClientRect();
  // Étendue : tout ce qui est dessiné dans le monde (cartes, extrémités, étiquettes de liens).
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  for (const el of world.querySelectorAll(".graph-slot, .file-link-label")) {
    const r = el.getBoundingClientRect();
    if (r.width <= 0 || r.height <= 0) continue;
    minX = Math.min(minX, (r.left - wr.left) / zoom);
    minY = Math.min(minY, (r.top - wr.top) / zoom);
    maxX = Math.max(maxX, (r.right - wr.left) / zoom);
    maxY = Math.max(maxY, (r.bottom - wr.top) / zoom);
  }
  if (!isFinite(minX)) throw new Error(t("orchestrator.look.exportEmpty"));
  minX -= PAD;
  minY -= PAD;
  const width = maxX - minX + PAD;
  const height = maxY - minY + PAD;
  // 3x au moins (écrans haute densité : 2x leur densité), borné pour les très grands graphes.
  const wanted = Math.max(3, (window.devicePixelRatio || 1) * 2);
  const scale = Math.min(wanted, MAX_SIDE / Math.max(width, height), Math.sqrt(MAX_PIXELS / (width * height)));
  const canvas = document.createElement("canvas");
  canvas.width = Math.max(1, Math.ceil(width * scale));
  canvas.height = Math.max(1, Math.ceil(height * scale));
  const ctx = canvas.getContext("2d");
  if (!ctx) throw new Error(t("orchestrator.look.exportUnavailable"));
  ctx.fillStyle = paint(ctx, backdrop(host), "#1e1e1e");
  ctx.fillRect(0, 0, canvas.width, canvas.height);
  ctx.scale(scale, scale);
  ctx.translate(-minX, -minY);
  // `wx`/`wy` donnent des coordonnées relatives au monde ; la translation ci-dessus les cadre.
  const f: Frame = { ctx, worldLeft: wr.left, worldTop: wr.top, zoom, scale, pending: [] };
  const svg = world.querySelector<SVGSVGElement>("svg.graph-edges");
  if (svg) edges(f, svg);
  for (const child of world.children) if (child !== svg) walk(f, child);
  await Promise.all(f.pending);
  return canvas;
}

const safeName = (s: string) =>
  s
    .replace(/[\\/:*?"<>|\0]+/g, " ")
    .replace(/\s+/g, " ")
    .trim()
    .slice(0, 60);

/**
 * Exporte le graphe en PNG : le rendu, puis le backend ouvre le dialogue d'enregistrement et
 * n'écrit que le fichier choisi (annulé : rien).
 */
export async function exportGraphPng(host: HTMLElement, id: number, title: string) {
  try {
    const canvas = await renderGraph(host);
    const base64 = canvas.toDataURL("image/png").split(",")[1] ?? "";
    const path = await api.exportPng(
      t("orchestrator.look.exportPng"),
      `graphe-${id}-${safeName(title) || "sans-titre"}.png`,
      base64,
    );
    if (path) notify(t("orchestrator.look.exportDone", { path }), "info");
  } catch (e) {
    console.error(e);
    notify(t("orchestrator.look.exportFailed", { reason: e instanceof Error ? e.message : String(e) }));
  }
}
