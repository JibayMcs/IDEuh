// Logique pure du registre des pages web natives (voir browser.ts) : identifiants, onglets
// globaux reçus de Rust, déplacement d'un emplacement à l'autre, pages enregistrées d'un projet.
import { normalizeWebUrl } from "./webUrl";

/**
 * Emplacement d'une page : onglet global de la fenêtre (barre des onglets de projet, quel que
 * soit le projet), onglet de l'éditeur du projet, ou panneau latéral « Page web » (une page).
 */
export type WebPlacement = "window" | "tab" | "panel";

export const PLACEMENTS: readonly WebPlacement[] = ["window", "tab", "panel"];

export const isPlacement = (p: unknown): p is WebPlacement => PLACEMENTS.includes(p as WebPlacement);

export interface WebPage {
  id: string;
  url: string;
  /** Titre du document, une fois chargé. */
  title?: string;
  placement: WebPlacement;
  loading: boolean;
}

/** Onglet global tel que Rust le garde (tabs.rs, `WebTab`). */
export interface WindowTab {
  id: string;
  url: string;
  title?: string | null;
}

/** Page d'un projet enregistrée dans sa session (les onglets globaux sont gardés par Rust). */
export interface SavedWebPage {
  id: string;
  url: string;
  title?: string;
  placement: "tab" | "panel";
}

/** Identifiant sûr (nom de vue côté Rust : lettres, chiffres, `-`, `_`). */
export const isPageId = (id: unknown): id is string => typeof id === "string" && /^[A-Za-z0-9_-]{1,64}$/.test(id);

const randomId = () =>
  globalThis.crypto?.randomUUID?.() ?? `${Date.now().toString(36)}${Math.random().toString(36).slice(2)}`;

/** Nouvel identifiant de page, unique d'un lancement à l'autre (et non un compteur). */
export function newPageId(random: () => string = randomId): string {
  return `p${random().replace(/-/g, "").slice(0, 20)}`;
}

/**
 * Onglets globaux reçus de Rust dans le registre local : ceux qui manquent sont ajoutés (dans
 * l'ordre de la barre), ceux qui ont disparu (fermés ou déplacés depuis un autre onglet de
 * projet) sont rendus dans `removed`. Une page locale déjà déplacée ailleurs est laissée telle
 * quelle, même si Rust la liste encore un instant.
 */
export function mergeWindowPages(pages: WebPage[], tabs: WindowTab[]): { pages: WebPage[]; removed: string[] } {
  const others = pages.filter((p) => p.placement !== "window");
  const windowed = tabs
    .filter((tab) => !others.some((p) => p.id === tab.id))
    .map((tab): WebPage => {
      const known = pages.find((p) => p.id === tab.id);
      return known
        ? { ...known }
        : { id: tab.id, url: tab.url, title: tab.title ?? undefined, placement: "window", loading: false };
    });
  const removed = pages.filter((p) => p.placement === "window" && !tabs.some((t) => t.id === p.id)).map((p) => p.id);
  return { pages: [...others, ...windowed], removed };
}

/**
 * Registre après le déplacement de la page `id` vers `to`. Le panneau ne garde qu'une page :
 * celle qui l'occupait part dans un onglet de l'éditeur (`displaced`).
 */
export function planMove(
  pages: WebPage[],
  id: string,
  to: WebPlacement,
): { pages: WebPage[]; displaced: string | null } {
  const displaced = to === "panel" ? (pages.find((p) => p.placement === "panel" && p.id !== id)?.id ?? null) : null;
  return {
    pages: pages.map((p) =>
      p.id === id ? { ...p, placement: to } : p.id === displaced ? { ...p, placement: "tab" as const } : { ...p },
    ),
    displaced,
  };
}

/** Pages d'un projet à enregistrer dans sa session (sans les onglets globaux). */
export function savedProjectPages(pages: WebPage[]): SavedWebPage[] {
  return pages
    .filter((p): p is WebPage & { placement: "tab" | "panel" } => p.placement !== "window")
    .map((p) => ({ id: p.id, url: p.url, title: p.title, placement: p.placement }));
}

/**
 * Pages d'une session relue : identifiant sûr et unique, adresse http(s), emplacement d'un
 * projet ; une seule dans le panneau (les suivantes en onglet de l'éditeur).
 */
export function restoredProjectPages(saved: unknown): WebPage[] {
  if (!Array.isArray(saved)) return [];
  const out: WebPage[] = [];
  for (const s of saved as Partial<SavedWebPage>[]) {
    const url = typeof s?.url === "string" ? normalizeWebUrl(s.url) : null;
    if (!isPageId(s?.id) || !url || out.some((p) => p.id === s.id)) continue;
    if (s.placement !== "tab" && s.placement !== "panel") continue;
    const placement = s.placement === "panel" && out.some((p) => p.placement === "panel") ? "tab" : s.placement;
    const title = typeof s.title === "string" && s.title.trim() ? s.title : undefined;
    out.push({ id: s.id, url, title, placement, loading: false });
  }
  return out;
}

/** Nouvel ordre des onglets globaux quand `dragged` est déposé à la place de `target`. */
export function reorderIds(ids: string[], dragged: string, target: string): string[] {
  const from = ids.indexOf(dragged);
  const to = ids.indexOf(target);
  if (from < 0 || to < 0 || from === to) return ids;
  const out = ids.filter((id) => id !== dragged);
  out.splice(to, 0, dragged);
  return out;
}
