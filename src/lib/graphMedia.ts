// Médias des agents d'un graphe (captures d'écran…) : liste par graphe, pastilles « nouveau »
// par nœud, visionneuse, suppression. Rechargés quand un agent en ajoute (« graph:media »).
import { batch, createSignal, untrack } from "solid-js";
import { createStore, produce, reconcile } from "solid-js/store";
import { listen } from "./events";
import { api, type GraphMedia } from "./api";
import { reportError, state } from "./store";

export const [mediaByGraph, setMediaByGraph] = createStore<Record<number, GraphMedia[]>>({});

/** Compteurs d'un graphe : lus finement (par nœud), ils ne bougent que si un compte change. */
export interface MediaCounts {
  total: number;
  unseen: number;
  nodes: Record<string, { count: number; unseen: number }>;
}

/** Index d'une liste de médias : médias par nœud (ordre conservé) et compteurs, en un seul passage. */
export function buildMediaIndex(list: readonly GraphMedia[]): {
  byNode: Map<string, GraphMedia[]>;
  counts: MediaCounts;
} {
  const byNode = new Map<string, GraphMedia[]>();
  const counts: MediaCounts = { total: list.length, unseen: 0, nodes: {} };
  for (const m of list) {
    let group = byNode.get(m.nodeId);
    if (!group) byNode.set(m.nodeId, (group = []));
    group.push(m);
    const c = (counts.nodes[m.nodeId] ??= { count: 0, unseen: 0 });
    c.count++;
    if (!m.seen) {
      c.unseen++;
      counts.unseen++;
    }
  }
  return { byNode, counts };
}

const EMPTY: GraphMedia[] = [];
const byNodeOf = new Map<number, Map<string, GraphMedia[]>>();
const [counts, setCounts] = createStore<Record<number, MediaCounts>>({});
// Change à chaque réindexation : `nodeMedia` s'y abonne pour renvoyer la liste à jour.
const [revisions, setRevisions] = createStore<Record<number, number>>({});

/** Réindexe un graphe (une fois par changement de la liste, jamais à la lecture). */
function reindex(graph: number) {
  // Les proxys du store, pas les objets bruts : lire `seen` ou `thumb` dans une vue s'y abonne,
  // donc la pastille « nouveau » et la miniature suivent markSeen et les rechargements.
  const list = untrack(() => mediaByGraph[graph]) ?? EMPTY;
  const idx = untrack(() => buildMediaIndex(list));
  byNodeOf.set(graph, idx.byNode);
  batch(() => {
    setCounts(graph, reconcile(idx.counts));
    setRevisions(graph, (r) => (r ?? 0) + 1);
  });
}

const seq = new Map<number, number>();

export async function loadMedia(graph: number) {
  const root = state.project?.root;
  if (!root) return;
  const mine = (seq.get(graph) ?? 0) + 1;
  seq.set(graph, mine);
  try {
    const list = await api.graphMedia(root, graph);
    if (seq.get(graph) !== mine) return; // une réponse plus récente est déjà passée
    batch(() => {
      setMediaByGraph(graph, reconcile(list, { key: "id" }));
      reindex(graph);
    });
  } catch (e) {
    reportError(e);
  }
}

// Un run qui ajoute des dizaines de médias envoie autant d'événements : un seul rechargement.
export const MEDIA_RELOAD_DELAY = 300;
const timers = new Map<number, ReturnType<typeof setTimeout>>();
export function scheduleMediaReload(graph: number) {
  clearTimeout(timers.get(graph));
  timers.set(
    graph,
    setTimeout(() => {
      timers.delete(graph);
      void loadMedia(graph);
    }, MEDIA_RELOAD_DELAY),
  );
}

listen<{ graphId: number }>("graph:media", ({ payload }) => {
  if (mediaByGraph[payload.graphId]) scheduleMediaReload(payload.graphId);
});

/** Médias d'un nœud (liste d'index, O(1)). */
export const nodeMedia = (graph: number, node: string): GraphMedia[] => {
  void revisions[graph];
  return byNodeOf.get(graph)?.get(node) ?? EMPTY;
};
/** Nombre de médias d'un nœud, ou du graphe sans nœud. */
export const mediaCount = (graph: number, node?: string) =>
  node ? (counts[graph]?.nodes[node]?.count ?? 0) : (counts[graph]?.total ?? 0);
export const unseenCount = (graph: number, node?: string) =>
  node ? (counts[graph]?.nodes[node]?.unseen ?? 0) : (counts[graph]?.unseen ?? 0);

/** Médias regardés : la pastille « nouveau » s'éteint. */
export function markSeen(graph: number, node: string | null) {
  const root = state.project?.root;
  if (!root || !unseenCount(graph, node ?? undefined)) return;
  batch(() => {
    // Seuls les éléments non vus changent : les autres lignes (et leurs images) restent en place.
    setMediaByGraph(
      graph,
      produce((list) => {
        for (const m of list) if (!m.seen && (!node || m.nodeId === node)) m.seen = true;
      }),
    );
    reindex(graph);
  });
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
