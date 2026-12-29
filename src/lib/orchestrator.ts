/* @refresh reload */
// Orchestrateur (palier 3) : objectifs → plan du Planner → graphe de tâches, ouvert dans un
// onglet de l'éditeur, approuvé puis exécuté par l'ordonnanceur du backend.
import { createSignal } from "solid-js";
import { createStore, reconcile, unwrap } from "solid-js/store";
import { listen } from "./events";
import { ask } from "./dialogs";
import {
  api,
  type FixRequest,
  type Executor,
  type Graph,
  type GraphConfig,
  type GraphNode,
  type NodeAction,
  type NodeState,
  type Planned,
  type TemplateInfo,
  type TemplateScope,
} from "./api";
import { editable, readOnlyRefusal, type EditNode } from "./graphEdit";
import { t } from "./i18n";
import { readOnly } from "./lease";
import { revealEditor } from "./layout";
import { notify, reportError, setState, state } from "./store";
import { focusTask, openTaskSession, scheduleTasksRefresh } from "./tasks";
import { isMainWindow } from "./windowRole";
import { autoNotice, questionDialog, type CoreAsk, type McpRequest } from "./mcpAsk";
import { setGraphViewState, setPanelTab, setSectionOpen } from "./nodeView";
import { openClaude } from "./conversations";
import { onWindowRequest } from "./nodeWindow";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { translateWait } from "./waiting";

/** Graphes chargés, par identifiant (graphe et problèmes de son plan). */
export const [graphs, setGraphs] = createStore<Record<number, Planned>>({});

/** Planification en cours (le Planner explore le dépôt : de quelques secondes à quelques minutes). */
export const [planning, setPlanning] = createSignal<{ objective: string; since: number } | null>(null);

export const graphTabId = (id: number) => `graph:${id}`;
export const graphIdOf = (path: string) => Number(path.slice("graph:".length));

export async function refreshGraphs() {
  const root = state.project?.root;
  if (!root) return;
  try {
    const list = await api.graphList(root);
    if (state.project?.root === root) setState("graphs", reconcile(list, { key: "id" }));
  } catch (e) {
    reportError(e);
  }
}

export async function loadGraph(id: number) {
  const root = state.project?.root;
  if (!root) return;
  try {
    const planned = await api.graphGet(root, id);
    setGraphs(id, reconcile(bases[id] ? withLocalEdits(id, planned) : planned));
  } catch (e) {
    reportError(e);
    // Graphe introuvable (supprimé, ou onglet restauré d'un autre projet) : son onglet
    // resterait sur « Chargement… ».
    if (!graphs[id]) closeGraphTab(id);
  }
}

function closeGraphTab(id: number) {
  const tab = graphTabId(id);
  const remaining = state.tabs.filter((x) => x.id !== tab);
  setState({ tabs: remaining, activeTab: state.activeTab === tab ? (remaining[0]?.id ?? null) : state.activeTab });
}

/** Dernier nœud cliqué, tous graphes confondus : le panneau « Nœud » ancré le suit. */
export const [focusedNode, setFocusedNode] = createSignal<{ graph: number; node: string } | null>(null);

/** Nœud sélectionné dans chaque graphe (partagé avec la fenêtre détachée du panneau). */
export const [selection, setSelection] = createStore<Record<number, string | null>>({});

/** Ouvre le graphe dans un onglet de l'éditeur. */
export function openGraph(id: number) {
  revealEditor();
  const tab = graphTabId(id);
  if (!state.tabs.some((x) => x.id === tab))
    setState("tabs", (tabs) => [...tabs, { id: tab, kind: "graph", path: tab }]);
  setState("activeTab", tab);
  void loadGraph(id);
}

export async function planGraph(
  objective: string,
  plannerModel: string,
  maxTasks: number,
  engines: { plannerExecutor: Executor; executor: Executor },
) {
  const root = state.project?.root;
  if (!root || planning()) return false;
  setPlanning({ objective, since: Date.now() });
  try {
    const planned = await api.graphPlan(root, { objective, plannerModel, maxTasks, ...engines });
    setGraphs(planned.graph.id, planned);
    await refreshGraphs();
    openGraph(planned.graph.id);
    return true;
  } catch (e) {
    if (String(e) !== "annulé") reportError(e);
    return false;
  } finally {
    setPlanning(null);
  }
}

export const cancelPlanning = () => state.project && void api.graphPlanCancel(state.project.root);

export async function replanGraph(id: number, feedback: string) {
  const root = state.project?.root;
  if (!root || planning()) return;
  setPlanning({ objective: graphs[id]?.graph.objective ?? "", since: Date.now() });
  // Dernières modifications enregistrées d'abord : le Planner part du graphe affiché.
  if (bases[id]) await saveGraph(id);
  try {
    setGraphs(id, reconcile(await api.graphReplan(root, id, feedback)));
    await refreshGraphs();
  } catch (e) {
    if (String(e) !== "annulé") reportError(e);
  } finally {
    setPlanning(null);
  }
}

let configTimer: number | undefined;
/** Réglages de l'écran d'approbation, enregistrés peu après chaque changement. */
export function setGraphConfig(id: number, config: GraphConfig) {
  setGraphs(id, "graph", "config", config);
  const root = state.project?.root;
  clearTimeout(configTimer);
  // Dossier en lecture seule refusé : l'erreur est déjà sous le champ, rien n'est enregistré.
  if ((config.readOnlyPaths ?? []).some((p) => readOnlyRefusal(p, root))) return;
  if (readOnly()) return;
  configTimer = window.setTimeout(() => root && void api.graphSetConfig(root, id, config).catch(reportError), 400);
}

export async function deleteGraph(id: number, cleanup = false) {
  const root = state.project?.root;
  const g = graphs[id]?.graph ?? state.graphs.find((x) => x.id === id);
  if (!root || !g) return;
  const ok = await ask(
    t(cleanup ? "orchestrator.deleteCleanupConfirm" : "orchestrator.deleteConfirm", { title: g.title }),
    {
      title: t("orchestrator.title"),
      kind: "warning",
      okLabel: t("common.actions.delete"),
      cancelLabel: t("common.actions.cancel"),
    },
  );
  if (!ok) return;
  try {
    await api.graphDelete(root, id, cleanup);
    closeGraphTab(id);
    notify(t("orchestrator.deleted", { title: g.title }), "info");
  } catch (e) {
    reportError(e);
  }
  await refreshGraphs();
}

const [dialogOpen, setDialogOpen] = createSignal(false);
export { dialogOpen as orchestrateOpen };
/** Ouvre la saisie des objectifs (Ctrl+Maj+O). */
export const openOrchestrate = () => setDialogOpen(true);
export const closeOrchestrate = () => setDialogOpen(false);

// ---------------------------------------------------------------------------
// Exécution (ordonnanceur du backend)
// ---------------------------------------------------------------------------

/** Dernière activité de chaque agent en cours (« Edit math.ts », « gate : tests »…). */
export const [activity, setActivity] = createStore<Record<string, string | undefined>>({});
const activityKey = (graph: number, node: string) => `${graph}:${node}`;
export const nodeActivity = (graph: number, node: string) => {
  const text = activity[activityKey(graph, node)];
  return text === undefined ? undefined : translateWait(text);
};

listen<{ graphId: number; nodeId: string; text: string }>("graph:activity", ({ payload }) =>
  setActivity(activityKey(payload.graphId, payload.nodeId), payload.text),
);

// Graphe créé par Claude depuis une conversation (MCP) : ouvert pour suivre sa construction.
listen<{ graphId: number }>("graph:open", ({ payload }) => isMainWindow && openGraph(payload.graphId));

/** Questions du cœur affichées ou en attente d'affichage, pour les refermer si elles expirent. */
const asked = new Map<number, AbortController>();

/** Question du cœur (demande de Claude par le MCP, modifications locales) : il attend la réponse. */
listen<CoreAsk>("mcp:ask", async ({ payload: q }) => {
  if (!isMainWindow) return;
  if (q.kind === "run") openGraph(q.graphId);
  const expiry = new AbortController();
  asked.set(q.id, expiry);
  const { message, options } = questionDialog(q);
  const ok = await ask(message, { ...options, signal: expiry.signal });
  if (asked.delete(q.id)) await api.mcpReply(q.id, ok).catch(reportError);
});

listen<{ id: number }>("mcp:expired", ({ payload }) => {
  const expiry = asked.get(payload.id);
  asked.delete(payload.id);
  expiry?.abort();
});

/** Demande de Claude acceptée sans confirmation : le bypass des permissions est actif. */
listen<McpRequest>("mcp:auto", ({ payload: q }) => {
  if (!isMainWindow) return;
  if (q.kind === "run") openGraph(q.graphId);
  notify(autoNotice(q), "info");
});

// Demandes de la fenêtre détachée d'un nœud : agir dans l'espace de travail principal.
onWindowRequest((r) => {
  void getCurrentWindow().setFocus();
  if (r.kind === "attach") {
    openGraph(r.graph);
    setSelection(r.graph, r.node);
    return;
  }
  const task = state.tasks.find((x) => x.id === r.taskId);
  if (!task) return;
  if (r.kind === "follow") focusTask(task, true);
  else openTaskSession(task);
});

const reloadTimers = new Map<number, number>();
listen<{ graphId: number }>("graph:changed", ({ payload }) => {
  const id = payload.graphId;
  clearTimeout(reloadTimers.get(id));
  reloadTimers.set(
    id,
    window.setTimeout(() => {
      if (graphs[id]) void loadGraph(id);
      void refreshGraphs();
      scheduleTasksRefresh(200);
    }, 150),
  );
});

// Bail repris ou perdu : graphes et run relus (la reprise a pu en mettre en pause).
listen("lease:changed", () => {
  for (const id of Object.keys(graphs)) void loadGraph(Number(id));
  void refreshGraphs();
  scheduleTasksRefresh(200);
});

/** Appel au backend puis rechargement du graphe ; false si l'appel a échoué (erreur affichée). */
async function graphCall(run: (root: string) => Promise<unknown>, id: number): Promise<boolean> {
  const root = state.project?.root;
  if (!root) return false;
  let ok = true;
  try {
    await run(root);
  } catch (e) {
    ok = false;
    reportError(e);
  }
  await loadGraph(id);
  await refreshGraphs();
  return ok;
}

export async function runGraph(id: number) {
  // Dernières modifications enregistrées avant le lancement, sinon le graphe partirait sans.
  if (bases[id] && !(await saveGraph(id))) return false;
  return graphCall((root) => api.graphRun(root, id), id);
}
export const pauseGraph = (id: number) => graphCall((root) => api.graphPause(root, id), id);

export async function cancelGraph(id: number) {
  const ok = await ask(t("orchestrator.cancelConfirm"), {
    title: t("orchestrator.title"),
    kind: "warning",
    okLabel: t("orchestrator.cancel"),
    cancelLabel: t("common.actions.close"),
  });
  if (ok) await graphCall((root) => api.graphCancel(root, id), id);
}

export const nodeAction = (id: number, node: string, action: NodeAction) =>
  graphCall((root) => api.graphNodeAction(root, id, node, action), id);

/** Arrête tout de suite l'agent d'un nœud (le nœud attend ensuite une décision). */
export async function stopAgent(graph: number, node: string) {
  const ok = await ask(t("orchestrator.node.stopConfirm"), {
    title: t("orchestrator.title"),
    kind: "warning",
    okLabel: t("orchestrator.node.stop"),
    cancelLabel: t("common.actions.cancel"),
  });
  if (ok) await graphCall((root) => api.graphNodeStop(root, graph, node), graph);
}

/** Repartir de zéro : worktree du nœud supprimé puis recréé depuis l'état intégré. */
export async function resetNode(graph: number, node: string) {
  const ok = await ask(t("orchestrator.node.resetConfirm"), {
    title: t("orchestrator.title"),
    kind: "warning",
    okLabel: t("orchestrator.node.reset"),
    cancelLabel: t("common.actions.cancel"),
  });
  if (ok) await nodeAction(graph, node, "reset");
}

/** Regarder l'agent d'une tâche au travail : graphe ouvert, nœud choisi, sa conversation. */
export function watchAgent(graph: number, node: string) {
  openGraph(graph);
  setSelection(graph, node);
  setFocusedNode({ graph, node });
  setPanelTab("chat");
  setSectionOpen("panel:expanded", true);
}

/**
 * Prendre la main sur l'agent d'un nœud : le cœur arrête son tour et rend sa vraie session
 * Claude, ouverte dans un terminal pour lui répondre. À la fermeture de la session, le cœur
 * relance le nœud (vérifications puis intégration de ce qui a été fait).
 */
export async function takeOverAgent(graph: number, node: string) {
  const root = state.project?.root;
  if (!root) return;
  const ok = await ask(t("orchestrator.node.takeOverConfirm"), {
    title: t("orchestrator.title"),
    kind: "warning",
    okLabel: t("orchestrator.node.takeOver"),
    cancelLabel: t("common.actions.cancel"),
  });
  if (!ok) return;
  try {
    openClaude(await api.graphNodeTakeover(root, graph, node));
  } catch (e) {
    reportError(e);
  }
}

listen<{ graphId: number; nodeId: string; error: string | null }>("graph:takenBack", ({ payload }) => {
  if (!isMainWindow) return;
  if (payload.error) reportError(payload.error);
  else notify(t("orchestrator.node.takenBack"), "info");
});

/** Corrige un nœud arrêté : un nœud « Correction » part, le nœud se relancera après. */
export const fixNode = (id: number, node: string, request: FixRequest) =>
  graphCall((root) => api.graphNodeFix(root, id, node, request), id);

/** Consigne pour l'agent d'un nœud arrêté (il reprend sa session avec). */
export const instructNode = (id: number, node: string, text: string) =>
  graphCall((root) => api.graphNodeInstruct(root, id, node, text), id);

// ---------------------------------------------------------------------------
// Éditeur de graphe
// ---------------------------------------------------------------------------

/** Graphe en cours d'édition (un seul à la fois). */
export const [editingGraph, setEditingGraph] = createSignal<number | null>(null);

/** Un graphe se modifie en brouillon, ou en cours et en pause pour ses nœuds pas encore démarrés. */
export const canEdit = (status: Graph["status"]) => status === "draft" || status === "running" || status === "paused";
/** Nœud encore modifiable : pas démarré, ni lancé par l'ordonnanceur (même règle que le cœur). */
export const nodeEditable = (graphStatus: Graph["status"], node: Pick<GraphNode, "state" | "launched">) =>
  graphStatus === "draft" ||
  (canEdit(graphStatus) && (node.state === "pending" || node.state === "ready") && !node.launched);

/** Un point de pause se pose sur un nœud qui a encore une fin devant lui. Même règle que le cœur (`pause_point::allowed`). */
export const canPauseAfter = (graphStatus: Graph["status"], nodeState: NodeState) =>
  canEdit(graphStatus) && !["merged", "skipped", "escalated"].includes(nodeState);

/** Pose ou retire le point de pause « à la fin de ce nœud ». */
export async function setPauseAfter(id: number, node: string, enabled: boolean) {
  // Nœud tout juste ajouté au brouillon : enregistré d'abord, sinon le cœur ne le connaît pas.
  if (saveTimers.has(id) && !(await saveGraph(id, true))) return false;
  return graphCall((root) => api.graphNodePauseAfter(root, id, node, enabled), id);
}

listen<{ graphId: number; nodeId: string; enabled: boolean }>("graph:pauseAfter", ({ payload }) => {
  const index = graphs[payload.graphId]?.graph.nodes.findIndex((n) => n.id === payload.nodeId) ?? -1;
  if (index >= 0) setGraphs(payload.graphId, "graph", "nodes", index, "pauseAfter", payload.enabled);
});

const saveTimers = new Map<number, number>();
/**
 * Nœuds tels que le cœur les a donnés avant les modifications pas encore enregistrées.
 * Réactif : l'interface en déduit les nœuds que le cœur ne connaît pas encore.
 */
const [bases, setBases] = createStore<Record<number, EditNode[] | undefined>>({});
/** Compte les modifications : dit si d'autres sont arrivées pendant un enregistrement. */
const revisions = new Map<number, number>();

/** Graphes en cours dont les modifications attendent « Appliquer ». */
export const [unapplied, setUnapplied] = createStore<Record<number, boolean>>({});

/** Nœud ajouté ici à un graphe en cours et pas encore appliqué : le cœur ne le connaît pas. */
export const notApplied = (id: number, node: string) =>
  graphs[id]?.graph.status === "running" && !!bases[id] && !bases[id].some((n) => n.id === node);

const plainEdits = (nodes: GraphNode[]) => JSON.parse(JSON.stringify(editable(nodes))) as EditNode[];
/** Contenu d'un nœud sans sa position (enregistrée à part, à tout moment). */
const contentOf = (n: EditNode) => JSON.stringify({ ...n, x: null, y: null });

/** Champs d'exécution d'un nœud, tenus par le cœur. */
const runFields = (old?: GraphNode) => ({
  state: old?.state ?? ("pending" as const),
  attempts: old?.attempts ?? 0,
  message: old?.message ?? null,
  taskId: old?.taskId ?? null,
  review: old?.review ?? null,
  instruction: old?.instruction ?? null,
  output: old?.output ?? null,
  pauseAfter: old?.pauseAfter ?? false,
  launched: old?.launched ?? false,
  since: old?.since ?? null,
});

/**
 * Graphe relu du cœur alors que des modifications ne sont pas enregistrées : elles restent
 * affichées, le reste (avancement, nœuds ajoutés ou supprimés ailleurs) suit le cœur.
 */
function withLocalEdits(id: number, planned: Planned): Planned {
  const local = graphs[id]?.graph.nodes;
  if (!local) return planned;
  const mine = new Map(plainEdits(local).map((n) => [n.id, n]));
  const base = new Map((bases[id] ?? []).map((n) => [n.id, n]));
  const nodes: GraphNode[] = [];
  const fresh: EditNode[] = [];
  for (const server of planned.graph.nodes) {
    const [read] = plainEdits([server]);
    const before = base.get(server.id);
    const now = mine.get(server.id);
    if (before && !now && nodeEditable(planned.graph.status, server)) {
      // Supprimé ici, pas encore enregistré.
      fresh.push(before);
    } else if (now && (!before || contentOf(now) !== contentOf(before))) {
      nodes.push({ ...server, ...now, ...runFields(server) });
      if (before) fresh.push(before);
    } else {
      // Pas modifié ici (ou supprimé ici mais démarré depuis) : version du cœur.
      nodes.push(now ? { ...server, x: now.x, y: now.y } : server);
      fresh.push(read);
    }
  }
  const known = new Set(planned.graph.nodes.map((n) => n.id));
  // Ajoutés ici ; un nœud supprimé dans le cœur disparaît.
  for (const n of mine.values()) if (!known.has(n.id) && !base.has(n.id)) nodes.push({ ...n, ...runFields() });
  setBases(id, fresh);
  return { ...planned, graph: { ...planned.graph, nodes } };
}

/**
 * Modifie les nœuds du graphe : affichage immédiat, enregistrement peu après (le backend
 * valide le plan et renvoie ses problèmes, affichés en direct). Graphe en cours : les
 * modifications attendent « Appliquer », sinon un nœud ajouté partirait avant sa consigne.
 */
export function editNodes(id: number, change: (nodes: EditNode[]) => EditNode[]) {
  const data = graphs[id];
  if (!data || readOnly()) return;
  if (!bases[id]) setBases(id, plainEdits(data.graph.nodes));
  revisions.set(id, (revisions.get(id) ?? 0) + 1);
  const next = change(editable(data.graph.nodes));
  const byId = new Map(data.graph.nodes.map((n) => [n.id, n]));
  setGraphs(
    id,
    "graph",
    "nodes",
    reconcile(
      next.map((n) => ({ ...n, ...runFields(byId.get(n.id)) })),
      { key: "id" },
    ),
  );
  clearTimeout(saveTimers.get(id));
  saveTimers.delete(id);
  if (data.graph.status === "running") {
    setUnapplied(id, true);
    return;
  }
  saveTimers.set(
    id,
    window.setTimeout(() => void saveGraph(id, true), 400),
  );
}

const saves = new Map<number, Promise<boolean>>();
/**
 * Enregistre les modifications du graphe, un enregistrement à la fois ; false s'il est refusé.
 * `auto` : enregistrement non demandé par l'utilisateur, retenu si le graphe est en cours.
 */
function saveGraph(id: number, auto = false): Promise<boolean> {
  clearTimeout(saveTimers.get(id));
  saveTimers.delete(id);
  const save = (saves.get(id) ?? Promise.resolve(true)).then(() => sendEdits(id, auto));
  saves.set(id, save);
  return save;
}

async function sendEdits(id: number, auto: boolean): Promise<boolean> {
  const root = state.project?.root;
  const data = graphs[id];
  const base = bases[id];
  if (!root || !data || !base) return true;
  // Graphe repris depuis la modification : elle attend désormais « Appliquer ».
  if (auto && data.graph.status === "running") {
    setUnapplied(id, true);
    return true;
  }
  const nodes = plainEdits(data.graph.nodes);
  const revision = revisions.get(id);
  try {
    const out = await api.graphSave(root, id, nodes, unwrap(base), auto);
    if (!out) {
      // Repris sans que l'interface le sache encore : rien n'est écrit, même attente.
      setUnapplied(id, !!bases[id]);
      await loadGraph(id);
      return true;
    }
    setGraphs(id, "errors", out.errors);
    // Modifications ignorées (nœud déjà démarré) : affichées dans l'éditeur jusqu'à la suivante.
    setGraphs(id, "warnings", out.warnings ?? []);
    if (revisions.get(id) !== revision) {
      // D'autres modifications sont arrivées pendant l'enregistrement : elles restent à faire.
      setBases(id, nodes);
      return true;
    }
    // Rien d'autre modifié pendant l'envoi : le graphe renvoyé par le cœur fait foi (il peut
    // avoir réaiguillé une dépendance ou ignoré un nœud).
    setGraphs(id, "graph", reconcile(out.graph, { key: "id" }));
    setBases(id, undefined);
    const applied = unapplied[id];
    setUnapplied(id, false);
    if (applied) {
      const warnings = out.warnings ?? [];
      await loadGraph(id);
      setGraphs(id, "warnings", warnings);
    }
    return true;
  } catch (e) {
    reportError(e);
    // Graphe en cours : rien n'est enregistré, les modifications restent à corriger. De même si
    // d'autres sont arrivées pendant l'envoi : revenir à l'état du cœur les effacerait.
    if (!unapplied[id] && revisions.get(id) === revision) {
      setBases(id, undefined);
      await loadGraph(id);
    }
    return false;
  }
}

/** « Appliquer » : enregistre d'un coup les modifications d'un graphe en cours. */
export const applyEdits = (id: number) => saveGraph(id);

/** « Abandonner » : revient au graphe du cœur. */
export async function discardEdits(id: number) {
  clearTimeout(saveTimers.get(id));
  saveTimers.delete(id);
  setBases(id, undefined);
  setUnapplied(id, false);
  await loadGraph(id);
}

/** Nouvelle position d'un nœud (déplacement au glisser), permise à tout moment. */
export function moveNode(id: number, node: string, x: number, y: number) {
  const data = graphs[id];
  if (!data) return;
  const index = data.graph.nodes.findIndex((n) => n.id === node);
  if (index < 0) return;
  setGraphs(id, "graph", "nodes", index, { x, y });
  const root = state.project?.root;
  if (root && !readOnly()) void api.graphPositions(root, id, [[node, x, y]]).catch(reportError);
}

/** Nouvelles positions de plusieurs nœuds (déplacement groupé), enregistrées en un seul appel. */
export function moveNodes(id: number, moves: [string, number, number][]) {
  const data = graphs[id];
  if (!data || !moves.length) return;
  for (const [node, x, y] of moves) {
    const index = data.graph.nodes.findIndex((n) => n.id === node);
    if (index >= 0) setGraphs(id, "graph", "nodes", index, { x, y });
  }
  const root = state.project?.root;
  if (root && !readOnly()) void api.graphPositions(root, id, moves).catch(reportError);
}

/** « Réorganiser » : toutes les positions reviennent à la disposition automatique. */
export function resetLayout(id: number) {
  const data = graphs[id];
  const root = state.project?.root;
  if (!data || !root) return;
  setGraphs(id, "graph", "nodes", {}, { x: null, y: null });
  setGraphViewState(id, { endpoints: undefined });
  if (readOnly()) return;
  void api
    .graphPositions(
      root,
      id,
      data.graph.nodes.map((n) => [n.id, null, null] as [string, null, null]),
    )
    .catch(reportError);
}

export async function renameGraph(id: number, title: string, objective: string) {
  const root = state.project?.root;
  if (!root || !title.trim()) return;
  try {
    await api.graphRename(root, id, title, objective);
    // Graphe issu d'un modèle : l'objectif a pu remplir {objectif} dans les nœuds.
    await Promise.all([loadGraph(id), refreshGraphs()]);
  } catch (e) {
    reportError(e);
  }
}

/** Graphe vide, ouvert en édition. */
export async function createEmptyGraph(title: string, objective: string) {
  const root = state.project?.root;
  if (!root) return;
  try {
    const planned = await api.graphCreate(root, title, objective);
    setGraphs(planned.graph.id, planned);
    await refreshGraphs();
    openGraph(planned.graph.id);
    setEditingGraph(planned.graph.id);
  } catch (e) {
    reportError(e);
  }
}

// ---------------------------------------------------------------------------
// Modèles de workflows
// ---------------------------------------------------------------------------

export const [templates, setTemplates] = createSignal<TemplateInfo[]>([]);

export async function refreshTemplates() {
  const root = state.project?.root;
  if (!root) return;
  try {
    setTemplates(await api.templateList(root));
  } catch (e) {
    reportError(e);
  }
}

/** Graphe en brouillon depuis un modèle, `{objectif}` remplacé ; ouvert en édition. */
export async function graphFromTemplate(id: string, scope: TemplateScope, objective: string) {
  const root = state.project?.root;
  if (!root) return false;
  try {
    const planned = await api.graphFromTemplate(root, id, scope, objective);
    setGraphs(planned.graph.id, planned);
    await refreshGraphs();
    openGraph(planned.graph.id);
    setEditingGraph(planned.graph.id);
    return true;
  } catch (e) {
    reportError(e);
    return false;
  }
}

export async function saveAsTemplate(graph: number, name: string, description: string, scope: TemplateScope) {
  const root = state.project?.root;
  if (!root) return false;
  try {
    await api.templateSave(root, graph, name, description, scope);
    notify(t(`orchestrator.templates.saved.${scope}`, { name }), "info");
    await refreshTemplates();
    return true;
  } catch (e) {
    reportError(e);
    return false;
  }
}

export async function deleteTemplate(tpl: TemplateInfo) {
  const root = state.project?.root;
  if (!root) return;
  const ok = await ask(t("orchestrator.templates.deleteConfirm", { name: tpl.name }), {
    title: t("orchestrator.title"),
    kind: "warning",
    okLabel: t("common.actions.delete"),
    cancelLabel: t("common.actions.cancel"),
  });
  if (!ok) return;
  try {
    await api.templateDelete(root, tpl.id, tpl.scope);
  } catch (e) {
    reportError(e);
  }
  await refreshTemplates();
}
