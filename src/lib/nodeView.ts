// Présentation des nœuds dans l'éditeur de graphe : taille et dépliage de chaque carte,
// sections repliées du panneau de détail. Préférences d'affichage gardées localement.
import { createRoot, createSignal } from "solid-js";
import { createStore } from "solid-js/store";
import { NODE_H, NODE_W } from "./graphLayout";
import { state } from "./store";

/** Hauteur d'une carte dépliée (consigne, activité, avancement). */
export const NODE_H_OPEN = 184;
const MIN = { w: 200, h: NODE_H };
const MAX = { w: 640, h: 520 };

interface CardView {
  w?: number;
  h?: number;
  open?: boolean;
}

const KEY = "ideuh.graphView";

interface PanelSize {
  w: number;
  h: number;
}

/** Disposition d'un graphe : sens, forme des liens, espacement. */
export interface GraphLook {
  dir: "lr" | "tb";
  edges: "curve" | "step";
  spacing: "normal" | "wide";
  /** Liens entre nœuds qui partagent des fichiers (verrous) : ils ne tournent pas ensemble. */
  files: boolean;
}
export const DEFAULT_LOOK: GraphLook = { dir: "lr", edges: "curve", spacing: "normal", files: true };

/** État d'affichage d'un graphe, gardé d'un onglet à l'autre (et d'une session à l'autre). */
interface GraphViewState {
  view?: { x: number; y: number; z: number };
  /** Objectif et fusion déplacés à la main (ce ne sont pas des nœuds du plan). */
  endpoints?: Record<string, { x: number; y: number }>;
  output?: boolean;
  look?: GraphLook;
  /** Présentation : graphe de nœuds (par défaut) ou usine animée du mode cinéma. */
  mode?: "nodes" | "cinema";
}

function load(): {
  cards: Record<string, CardView>;
  sections: Record<string, boolean>;
  panels: Record<string, PanelSize>;
  graphs: Record<string, GraphViewState>;
} {
  try {
    const v = JSON.parse(localStorage.getItem(KEY) ?? "{}");
    return { cards: v.cards ?? {}, sections: v.sections ?? {}, panels: v.panels ?? {}, graphs: v.graphs ?? {} };
  } catch {
    return { cards: {}, sections: {}, panels: {}, graphs: {} };
  }
}

const [view, setView] = createRoot(() => createStore(load()));
let saveTimer: number | undefined;
const save = () => {
  clearTimeout(saveTimer);
  saveTimer = window.setTimeout(() => localStorage.setItem(KEY, JSON.stringify(view)), 300);
};

const cardKey = (graph: number, node: string) => `${state.project?.root ?? ""}#${graph}#${node}`;

const graphKey = (graph: number) => `${state.project?.root ?? ""}#${graph}`;

/** Zoom, position, panneau Sortie, disposition et présentation d'un graphe. */
export const graphViewState = (graph: number): GraphViewState => view.graphs[graphKey(graph)] ?? {};

export function setGraphViewState(graph: number, patch: GraphViewState) {
  // Champs modifiés sur place : déplacer la vue (à chaque mouvement de souris) ne doit pas
  // réveiller ce qui lit la disposition (`look`), soit tout le placement du graphe.
  const key = graphKey(graph);
  if (view.graphs[key]) setView("graphs", key, patch);
  else setView("graphs", key, { ...patch });
  save();
}

export const graphLook = (graph: number): GraphLook => ({ ...DEFAULT_LOOK, ...graphViewState(graph).look });

export function setGraphLook(graph: number, patch: Partial<GraphLook>) {
  setGraphViewState(graph, { look: { ...graphLook(graph), ...patch } });
}

/** Carte dépliée ? */
export const nodeOpen = (graph: number, node: string) => !!view.cards[cardKey(graph, node)]?.open;

/** Taille affichée d'une carte : choisie à la main, sinon selon son dépliage. */
/** Largeur au-delà de laquelle un titre long fait grandir la carte en hauteur. */
const AUTO_MAX_W = 380;
const TITLE_LINE = 17;
let measure: CanvasRenderingContext2D | null | undefined;

/** Lignes d'un titre coupé entre les mots dans `width` pixels. */
function wrappedLines(ctx: CanvasRenderingContext2D, title: string, width: number): number {
  let lines = 1;
  let line = "";
  for (const word of title.split(/\s+/).filter(Boolean)) {
    const next = line ? `${line} ${word}` : word;
    if (line && ctx.measureText(next).width > width) {
      lines++;
      line = word;
    } else line = next;
  }
  return lines;
}

/** Taille d'une carte qui montre tout son titre : plus large d'abord (deux lignes au plus),
 *  puis plus haute (quatre lignes au plus). */
export function autoSize(title: string): { w: number; h: number; lines: number } {
  measure ??= document.createElement("canvas").getContext("2d");
  if (!measure) return { w: NODE_W, h: NODE_H, lines: 1 };
  measure.font = "600 13px system-ui, sans-serif";
  // Marges intérieures, bordures, et une réserve pour l'écart de rendu des polices.
  const pad = 30;
  let w = NODE_W;
  while (w < AUTO_MAX_W && wrappedLines(measure, title, w - pad) > 2) w += 8;
  const lines = Math.min(4, wrappedLines(measure, title, w - pad));
  return { w, h: NODE_H + Math.max(0, lines - 1) * TITLE_LINE, lines };
}

/** Taille d'une carte : celle choisie à la main, sinon adaptée à son titre. */
/** Hauteur ajoutée à une carte dont le contenu débordait à l'affichage (la police réelle
 *  peut couper un titre autrement que l'estimation) : mesurée, pas enregistrée. */
const [overflow, setOverflow] = createRoot(() => createStore<Record<string, number>>({}));

export function fixOverflow(graph: number, node: string, extra: number) {
  const key = cardKey(graph, node);
  if ((overflow[key] ?? 0) < extra) setOverflow(key, extra);
}

/** Ligne d'activité d'un nœud en cours (« ~Bash … », « gate : build »), sous le titre. */
const ACTIVITY_H = 18;

/** Taille affichée d'une carte ; `active` : nœud en cours, sa ligne d'activité a sa place. */
export function nodeSize(graph: number, node: string, title = "", active = false): { w: number; h: number } {
  const key = cardKey(graph, node);
  const c = view.cards[key];
  const auto = title ? autoSize(title) : { w: NODE_W, h: NODE_H };
  const h = auto.h + (overflow[key] ?? 0) + (active ? ACTIVITY_H : 0);
  return { w: c?.w ?? auto.w, h: c?.h ?? (c?.open ? Math.max(NODE_H_OPEN, h) : h) };
}

/** Taille choisie à la main (poignée ou « Ajuster les cartes ») ? */
export const hasManualSize = (graph: number, node: string) => view.cards[cardKey(graph, node)]?.h != null;

export function toggleNodeOpen(graph: number, node: string) {
  const key = cardKey(graph, node);
  const open = !view.cards[key]?.open;
  // Replier rend aussi la hauteur par défaut (sinon la carte resterait grande et vide).
  setView("cards", key, (c) => ({ ...c, open, h: undefined }));
  save();
}

/** Nouvelle taille (poignée de la carte), bornée et alignée sur la grille. */
export function resizeNode(graph: number, node: string, w: number, h: number) {
  const snap = (v: number) => Math.round(v / 8) * 8;
  setView("cards", cardKey(graph, node), (c) => ({
    ...c,
    w: snap(Math.min(MAX.w, Math.max(MIN.w, w))),
    h: snap(Math.min(MAX.h, Math.max(MIN.h, h))),
  }));
  save();
}

/** Section du panneau de détail ouverte (`fallback` tant que l'utilisateur n'a rien choisi). */
export const sectionOpen = (id: string, fallback: boolean) => view.sections[id] ?? fallback;

export function setSectionOpen(id: string, open: boolean) {
  setView("sections", id, open);
  save();
}

export type PanelTab = "detail" | "chat" | "checks" | "media";

/** Onglet du panneau d'un nœud (la pastille des médias d'une carte ouvre « Médias »). */
export const [panelTab, setPanelTab] = createRoot(() => createSignal<PanelTab>("detail"));

/** Taille choisie à la main pour le panneau flottant (replié ou déplié), sinon `undefined`. */
export const panelSize = (mode: string): PanelSize | undefined => view.panels[mode];

export function setPanelSize(mode: string, w: number, h: number) {
  setView("panels", mode, {
    w: Math.round(Math.min(1100, Math.max(260, w))),
    h: Math.round(Math.min(1400, Math.max(140, h))),
  });
  save();
}

export const resetPanelSize = (mode: string) => {
  setView("panels", mode, undefined!);
  save();
};

/** Redimensionnement en cours : le panneau garde son côté du nœud au lieu de basculer. */
export const [panelResizing, setPanelResizing] = createRoot(() => createSignal(false));
