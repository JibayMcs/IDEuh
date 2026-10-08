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

function load(): { cards: Record<string, CardView>; sections: Record<string, boolean> } {
  try {
    const v = JSON.parse(localStorage.getItem(KEY) ?? "{}");
    return { cards: v.cards ?? {}, sections: v.sections ?? {} };
  } catch {
    return { cards: {}, sections: {} };
  }
}

const [view, setView] = createRoot(() => createStore(load()));
let saveTimer: number | undefined;
const save = () => {
  clearTimeout(saveTimer);
  saveTimer = window.setTimeout(() => localStorage.setItem(KEY, JSON.stringify(view)), 300);
};

const cardKey = (graph: number, node: string) => `${state.project?.root ?? ""}#${graph}#${node}`;

/** Carte dépliée ? */
export const nodeOpen = (graph: number, node: string) => !!view.cards[cardKey(graph, node)]?.open;

/** Taille affichée d'une carte : choisie à la main, sinon selon son dépliage. */
export function nodeSize(graph: number, node: string): { w: number; h: number } {
  const c = view.cards[cardKey(graph, node)];
  return { w: c?.w ?? NODE_W, h: c?.h ?? (c?.open ? NODE_H_OPEN : NODE_H) };
}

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

export type PanelTab = "detail" | "chat" | "media";

/** Onglet du panneau d'un nœud (la pastille des médias d'une carte ouvre « Médias »). */
export const [panelTab, setPanelTab] = createRoot(() => createSignal<PanelTab>("detail"));
