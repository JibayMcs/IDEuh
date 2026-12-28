/* @refresh reload */
// Orchestrateur (palier 3) : objectifs → plan du Planner → graphe de tâches, ouvert dans un
// onglet de l'éditeur, approuvé puis exécuté par l'ordonnanceur du backend.
import { createSignal } from "solid-js";
import { createStore, reconcile } from "solid-js/store";
import { listen } from "./events";
import { ask } from "./dialogs";
import {
  api,
  type FixRequest,
  type Executor,
  type Graph,
  type GraphConfig,
  type NodeAction,
  type NodeState,
  type Planned,
  type TemplateInfo,
  type TemplateScope,
  ACTIVE_STATES,
} from "./api";
import { editable, readOnlyRefusal, type EditNode } from "./graphEdit";
import { t } from "./i18n";
import { readOnly } from "./lease";
import { revealEditor } from "./layout";
import { notify, reportError, setState, state } from "./store";
import { focusTask, mergeRunResult, openTaskSession, scheduleTasksRefresh } from "./tasks";
import { isMainWindow } from "./windowRole";
import { mcpAskDecision } from "./mcpAsk";
import { settings } from "./settings";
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
    setGraphs(id, reconcile(planned));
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

type McpAsk = { id: number } & (
  | {
      kind: "run";
      graphId: number;
      title: string;
      nodes: number;
      parallelism: number;
      agentModel: string;
      autonomy: string;
      executor: string;
    }
  | { kind: "merge"; cleanup: boolean; repo: string; branch: string; target: string }
  | { kind: "cleanup"; project: string; count: number; size: string; items: string[] }
);

/**
 * Demandes de Claude par le MCP : lancer un graphe, fusionner le run, nettoyer le disque. Confirmées dans une boîte,
 * sauf avec le bypass des permissions : validées tout de suite, avec une notification.
 */
listen<McpAsk>("mcp:ask", async ({ payload: p }) => {
  if (!isMainWindow) return;
  const reply = (ok: boolean, message = "") => void api.mcpReply(p.id, ok, message).catch(reportError);
  const auto = mcpAskDecision(settings.security.bypassPermissions, p.kind) === "auto";
  try {
    if (p.kind === "run") {
      openGraph(p.graphId);
      const ok =
        auto ||
        (await ask(
          t("orchestrator.mcp.runConfirm", {
            title: p.title,
            count: p.nodes,
            parallelism: p.parallelism,
            model: p.executor === "claude" ? p.agentModel : `${p.executor} ${p.agentModel}`,
            autonomy: p.autonomy,
          }),
          {
            title: t("orchestrator.mcp.title"),
            okLabel: t("orchestrator.mcp.run"),
            cancelLabel: t("orchestrator.mcp.refuse"),
            dismissible: false,
          },
        ));
      if (ok && auto) notify(t("orchestrator.mcp.autoRun", { id: p.graphId }), "info");
      reply(ok);
    } else if (p.kind === "cleanup") {
      const ok =
        auto ||
        (await ask(
          t("orchestrator.mcp.cleanupConfirm", {
            project: p.project,
            count: p.count,
            size: p.size,
            items: p.items.slice(0, 10).join("\n") + (p.items.length > 10 ? "\n…" : ""),
          }),
          {
            title: t("orchestrator.mcp.title"),
            okLabel: t("orchestrator.mcp.cleanup"),
            cancelLabel: t("orchestrator.mcp.refuse"),
            dismissible: false,
          },
        ));
      if (ok && auto) notify(t("orchestrator.mcp.autoCleanup", { project: p.project }), "info");
      reply(ok);
    } else {
      if (!auto) {
        const ok = await ask(t("orchestrator.mcp.mergeConfirm", { branch: p.branch, target: p.target }), {
          title: t("orchestrator.mcp.title"),
          okLabel: t("orchestrator.mcp.merge"),
          cancelLabel: t("orchestrator.mcp.refuse"),
          dismissible: false,
        });
        if (!ok) return reply(false);
      }
      // Même chemin qu'une fusion acceptée : ses propres refus (graphe encore actif…) restent des refus.
      const result = await mergeRunResult(p.repo ?? "", p.cleanup);
      if (auto && result.ok) notify(t("orchestrator.mcp.autoMerge"), "info");
      reply(result.ok, result.message);
    }
  } catch (e) {
    reply(false, String(e));
  }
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

export const runGraph = (id: number) => graphCall((root) => api.graphRun(root, id), id);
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

/** Sessions reprises en main par l'utilisateur : à leur fermeture, le nœud reprend. */
const takeovers = new Map<string, { graph: number; node: string }>();

/** Regarder l'agent d'une tâche au travail : graphe ouvert, nœud choisi, sa conversation. */
export function watchAgent(graph: number, node: string) {
  openGraph(graph);
  setSelection(graph, node);
  setFocusedNode({ graph, node });
  setPanelTab("chat");
  setSectionOpen("panel:expanded", true);
}

/**
 * Prendre la main sur l'agent d'un nœud : son tour est arrêté, puis sa vraie session Claude
 * s'ouvre dans un terminal pour lui répondre. À la fermeture de la session, le nœud reprend
 * (vérifications puis intégration de ce qui a été fait).
 */
export async function takeOverAgent(graph: number, node: string, sessionId: string) {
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
    await api.graphNodeTakeover(root, graph, node);
    // Le tour s'arrête en quelques instants : la session ne s'ouvre qu'une fois libre.
    for (let i = 0; i < 30; i++) {
      await loadGraph(graph);
      const n = graphs[graph]?.graph.nodes.find((x) => x.id === node);
      if (!n || !ACTIVE_STATES.includes(n.state)) break;
      await new Promise((r) => setTimeout(r, 500));
    }
    takeovers.set(sessionId, { graph, node });
    openClaude(sessionId);
  } catch (e) {
    reportError(e);
  }
}

listen<{ sessionId: string; event: string }>("claude:hook", ({ payload }) => {
  if (!isMainWindow || payload.event !== "SessionEnd") return;
  const t0 = takeovers.get(payload.sessionId);
  if (!t0) return;
  takeovers.delete(payload.sessionId);
  notify(t("orchestrator.node.takenBack"), "info");
  void nodeAction(t0.graph, t0.node, "retry");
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

/** Un graphe se modifie en brouillon, ou en pause pour ses nœuds pas encore démarrés. */
export const canEdit = (status: Graph["status"]) => status === "draft" || status === "paused";
/** États d'un nœud encore modifiable. */
export const nodeEditable = (graphStatus: Graph["status"], nodeState: NodeState) =>
  graphStatus === "draft" || (graphStatus === "paused" && (nodeState === "pending" || nodeState === "ready"));

const saveTimers = new Map<number, number>();

/**
 * Modifie les nœuds du graphe : affichage immédiat, enregistrement peu après (le backend
 * valide le plan et renvoie ses problèmes, affichés en direct).
 */
export function editNodes(id: number, change: (nodes: EditNode[]) => EditNode[]) {
  const data = graphs[id];
  if (!data || readOnly()) return;
  const next = change(editable(data.graph.nodes));
  const byId = new Map(data.graph.nodes.map((n) => [n.id, n]));
  setGraphs(
    id,
    "graph",
    "nodes",
    reconcile(
      next.map((n) => {
        const old = byId.get(n.id);
        return {
          ...n,
          state: old?.state ?? "pending",
          attempts: old?.attempts ?? 0,
          message: old?.message ?? null,
          taskId: old?.taskId ?? null,
          review: old?.review ?? null,
          instruction: old?.instruction ?? null,
          output: old?.output ?? null,
        };
      }),
      { key: "id" },
    ),
  );
  clearTimeout(saveTimers.get(id));
  saveTimers.set(
    id,
    window.setTimeout(() => void saveGraph(id), 400),
  );
}

async function saveGraph(id: number) {
  const root = state.project?.root;
  const data = graphs[id];
  if (!root || !data) return;
  try {
    const out = await api.graphSave(root, id, editable(data.graph.nodes));
    setGraphs(id, "errors", out.errors);
    // Modifications ignorées (nœud déjà démarré) : affichées dans l'éditeur jusqu'à la suivante.
    setGraphs(id, "warnings", out.warnings ?? []);
  } catch (e) {
    reportError(e);
    await loadGraph(id);
  }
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
