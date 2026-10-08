// Médias des agents d'un graphe (captures d'écran…) : liste par graphe, pastilles « nouveau »
// par nœud, visionneuse, suppression. Rechargés quand un agent en ajoute (« graph:media »).
import { createSignal } from "solid-js";
import { createStore, reconcile } from "solid-js/store";
import { listen } from "@tauri-apps/api/event";
import { api, type GraphMedia } from "./api";
import { reportError, state } from "./store";

export const [mediaByGraph, setMediaByGraph] = createStore<Record<number, GraphMedia[]>>({});

export async function loadMedia(graph: number) {
  const root = state.project?.root;
  if (!root) return;
  try {
    setMediaByGraph(graph, reconcile(await api.graphMedia(root, graph), { key: "id" }));
  } catch (e) {
    reportError(e);
  }
}

listen<{ graphId: number }>("graph:media", ({ payload }) => {
  if (mediaByGraph[payload.graphId]) void loadMedia(payload.graphId);
});

export const nodeMedia = (graph: number, node: string) => (mediaByGraph[graph] ?? []).filter((m) => m.nodeId === node);
export const unseenCount = (graph: number, node?: string) =>
  (mediaByGraph[graph] ?? []).filter((m) => !m.seen && (!node || m.nodeId === node)).length;

/** Médias regardés : la pastille « nouveau » s'éteint. */
export function markSeen(graph: number, node: string | null) {
  const root = state.project?.root;
  if (!root || !unseenCount(graph, node ?? undefined)) return;
  setMediaByGraph(graph, (list) => list.map((m) => (!node || m.nodeId === node ? { ...m, seen: true } : m)));
  void api.graphMediaSeen(root, graph, node).catch(reportError);
}

/** Supprime des médias (`ids` vide : tous ceux du nœud, ou du graphe). */
export async function deleteMedia(graph: number, node: string | null, ids: number[]) {
  const root = state.project?.root;
  if (!root) return;
  try {
    await api.graphMediaDelete(root, graph, node, ids);
  } catch (e) {
    reportError(e);
  }
  await loadMedia(graph);
}

/** Relit les journaux des agents (graphes lancés avant le suivi des médias). */
export async function scanMedia(graph: number): Promise<number> {
  const root = state.project?.root;
  if (!root) return 0;
  try {
    const n = await api.graphMediaScan(root, graph);
    await loadMedia(graph);
    return n;
  } catch (e) {
    reportError(e);
    return 0;
  }
}

/** Visionneuse ouverte : la liste parcourue et la position dans cette liste. */
export const [viewer, setViewer] = createSignal<{ graph: number; items: GraphMedia[]; index: number } | null>(null);
