/* @refresh reload */
// Disposition des panneaux : zones, panneaux masqués ou repliés, tailles, éditeur masquable.
// Enregistrée dans ~/.config/ideuh/layout.json (et le stockage local, en secours).
import { createEffect, createRoot } from "solid-js";
import { produce, reconcile } from "solid-js/store";
import { invoke } from "@tauri-apps/api/core";
import { defaultLayout, LAYOUT_KEY, normalizeLayout, SHOW_KEY, type ViewId, type ZoneId } from "./layoutModel";
import { setState, state } from "./store";

/** Le fichier de disposition a été lu : on peut l'écrire sans écraser son contenu. */
let layoutLoaded = false;

/**
 * Charge `~/.config/ideuh/layout.json` (à appeler avant d'afficher l'espace de travail).
 * Sans fichier, la disposition du stockage local est reprise puis enregistrée dans le fichier.
 */
export async function initLayout() {
  try {
    const saved = await invoke<unknown>("layout_load");
    if (saved) setState("layout", reconcile(normalizeLayout(saved)));
  } catch (e) {
    console.warn("Disposition non chargée", e);
  }
  layoutLoaded = true;
  saveLayoutSoon();
}

let layoutTimer: number | undefined;
function saveLayoutSoon() {
  if (!layoutLoaded) return;
  clearTimeout(layoutTimer);
  const layout = JSON.parse(JSON.stringify(state.layout));
  layoutTimer = window.setTimeout(() => void invoke("layout_save", { layout }).catch((e) => console.warn(e)), 400);
}

createRoot(() => {
  createEffect(() => {
    // Lecture profonde : l'effet suit aussi zones, poids, panneaux masqués…
    const json = JSON.stringify(state.layout);
    localStorage.setItem(LAYOUT_KEY, json);
    saveLayoutSoon();
  });
});

/** Un fichier ouvert par l'utilisateur réaffiche l'éditeur s'il était masqué (il prend alors le focus). */
export function revealEditor() {
  if (!state.layout.showCenter) setState("layout", "showCenter", true);
}

export function toggleEditor() {
  setState("layout", "showCenter", (v) => !v);
}

export function togglePanel(panel: "showLeft" | "showRight" | "showBottom") {
  setState("layout", panel, (v) => !v);
}

export function zoneOf(view: ViewId): ZoneId {
  return (Object.keys(state.layout.zones) as ZoneId[]).find((z) => state.layout.zones[z].includes(view)) ?? "left";
}

/** Panneaux d'une zone qui ne sont pas masqués (ceux qu'on dessine). */
export function visibleViews(zone: ZoneId): ViewId[] {
  return state.layout.zones[zone].filter((v) => !state.layout.hidden[v]);
}

export function zoneShown(zone: ZoneId): boolean {
  return state.layout[SHOW_KEY[zone]] && visibleViews(zone).length > 0;
}

/** Le contenu du panneau est à l'écran (non masqué, zone affichée, panneau déplié). */
export function viewVisible(view: ViewId): boolean {
  return !state.layout.hidden[view] && zoneShown(zoneOf(view)) && !state.layout.collapsed[view];
}

export function showView(view: ViewId) {
  setState("layout", "hidden", view, false);
  setState("layout", SHOW_KEY[zoneOf(view)], true);
  setState("layout", "collapsed", view, false);
}

/** Menu Afficher : masque complètement un panneau, ou le remet à sa place (déplié). */
export function setViewHidden(view: ViewId, hidden: boolean) {
  if (hidden) setState("layout", "hidden", view, true);
  else showView(view);
}

/** Retour à la disposition par défaut (tailles, positions, panneaux masqués). */
export function resetLayout() {
  setState("layout", reconcile(defaultLayout()));
}

/** Alt+1/2/3 : affiche le panneau, ou le replie (et masque la zone s'il était le seul déplié). */
export function toggleView(view: ViewId) {
  if (!viewVisible(view)) return showView(view);
  const zone = zoneOf(view);
  const othersOpen = visibleViews(zone).some((v) => v !== view && !state.layout.collapsed[v]);
  if (othersOpen) setState("layout", "collapsed", view, true);
  else setState("layout", SHOW_KEY[zone], false);
}

export function toggleCollapsed(view: ViewId) {
  setState("layout", "collapsed", view, (c) => !c);
}

/** Déplace un panneau dans une zone, à la position `index` (calculée avant retrait). */
export function moveView(view: ViewId, zone: ZoneId, index: number) {
  const from = zoneOf(view);
  const oldIndex = state.layout.zones[from].indexOf(view);
  if (from === zone && (index === oldIndex || index === oldIndex + 1)) return;
  setState(
    "layout",
    "zones",
    produce((zones) => {
      zones[from] = zones[from].filter((v) => v !== view);
      const at = from === zone && oldIndex < index ? index - 1 : index;
      zones[zone].splice(Math.max(0, Math.min(at, zones[zone].length)), 0, view);
    }),
  );
  showView(view);
}

/** Historique des conversations du panneau Claude : affiché ou masqué (bouton ☰). */
export function toggleConversations() {
  setState("layout", "conversationsOpen", (open) => !open);
  showView("claude");
}

export function resizeConversations(height: number) {
  setState("layout", "conversationsHeight", Math.round(Math.min(800, Math.max(60, height))));
}

export function setViewWeights(weights: Partial<Record<ViewId, number>>) {
  setState("layout", "weights", (w) => ({ ...w, ...weights }));
}

export function resizePanel(panel: "left" | "right" | "bottom", size: number) {
  const limits = { left: [160, 700], right: [280, 1200], bottom: [100, 900] } as const;
  const [min, max] = limits[panel];
  setState("layout", panel, Math.round(Math.min(max, Math.max(min, size))));
}
