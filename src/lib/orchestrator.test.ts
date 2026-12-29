import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Graph, GraphNode, Planned } from "./api";
import { emit, mockBackend } from "../test/backend";
import { answer } from "./dialogs";
import { t } from "./i18n";
import { setState, state } from "./store";
import * as orch from "./orchestrator";

const node = (id: string, extra: Partial<GraphNode> = {}): GraphNode => ({
  id,
  title: `Nœud ${id}`,
  goal: "faire",
  kind: "agent",
  repo: "",
  command: null,
  depends: [],
  paths: [],
  locks: [],
  acceptance: [],
  checks: [],
  risk: "low",
  model: null,
  executor: null,
  state: "pending",
  attempts: 0,
  message: null,
  taskId: null,
  output: null,
  x: null,
  y: null,
  review: null,
  instruction: null,
  ...extra,
});

const planned = (id: number, nodes: GraphNode[], status: Graph["status"] = "draft"): Planned => ({
  graph: {
    id,
    title: `Graphe ${id}`,
    objective: "o",
    summary: "s",
    status,
    config: {
      plannerModel: "opus",
      agentModel: "sonnet",
      parallelism: 2,
      autonomy: "auto",
      pauseAt: 90,
      executor: "claude",
      plannerExecutor: "claude",
      escalate: false,
    },
    createdAt: 0,
    message: null,
    nodes,
    dismissed: [],
    landings: [],
  },
  errors: [],
});

beforeEach(() => {
  vi.clearAllMocks();
  setState({ project: { root: "/p", name: "p" }, tabs: [], activeTab: null, graphs: [] });
});

afterEach(() => vi.useRealTimers());

describe("édition permise", () => {
  it("brouillon en entier, en cours et en pause pour les nœuds pas encore démarrés", () => {
    expect(orch.canEdit("draft")).toBe(true);
    expect(orch.canEdit("paused")).toBe(true);
    expect(orch.canEdit("running")).toBe(true);
    expect(orch.canEdit("done")).toBe(false);
    expect(orch.nodeEditable("draft", node("a", { state: "merged" }))).toBe(true);
    expect(orch.nodeEditable("paused", node("a", { state: "ready" }))).toBe(true);
    expect(orch.nodeEditable("paused", node("a", { state: "blocked" }))).toBe(false);
    expect(orch.nodeEditable("running", node("a", { state: "pending" }))).toBe(true);
    expect(orch.nodeEditable("running", node("a", { state: "running" }))).toBe(false);
    expect(orch.nodeEditable("done", node("a", { state: "pending" }))).toBe(false);
    // Prêt, mais l'ordonnanceur l'a déjà lancé : le cœur refuserait la modification.
    expect(orch.nodeEditable("running", node("a", { state: "ready", launched: true }))).toBe(false);
    expect(orch.nodeEditable("paused", node("a", { state: "ready", launched: true }))).toBe(false);
  });
});

describe("onglets de graphe", () => {
  it("un seul onglet par graphe, chargé à l'ouverture", async () => {
    const backend = mockBackend({ graph_get: ({ id }) => planned(id as number, [node("t1")]) });
    orch.openGraph(7);
    orch.openGraph(7);
    expect(state.tabs.map((x) => x.id)).toEqual(["graph:7"]);
    expect(state.activeTab).toBe("graph:7");
    expect(orch.graphIdOf(orch.graphTabId(7))).toBe(7);
    await vi.waitFor(() => expect(orch.graphs[7]?.graph.nodes[0].id).toBe("t1"));
    expect(backend.argsOf("graph_get")[0]).toEqual({ root: "/p", id: 7 });
  });
});

describe("éditeur", () => {
  it("affiche aussitôt, enregistre peu après et reprend les problèmes du plan", async () => {
    vi.useFakeTimers();
    orch.setGraphs(1, planned(1, [node("t1", { state: "merged", attempts: 2 })], "paused"));
    const backend = mockBackend({
      graph_save: () => ({ ...planned(1, []), errors: ["t2 : dépendance inconnue"] }),
    });
    orch.editNodes(1, (nodes) => [...nodes, { ...nodes[0], id: "t2", title: "Nouveau", depends: ["zz"] }]);
    const nodes = orch.graphs[1].graph.nodes;
    // L'état d'exécution des nœuds existants est conservé ; le nouveau nœud attend.
    expect(nodes.map((n) => [n.id, n.state, n.attempts])).toEqual([
      ["t1", "merged", 2],
      ["t2", "pending", 0],
    ]);
    // Rafale de modifications : un seul enregistrement.
    orch.editNodes(1, (n) => n);
    expect(backend.calls).toEqual([]);
    await vi.advanceTimersByTimeAsync(500);
    expect(backend.argsOf("graph_save")).toHaveLength(1);
    const saved = backend.argsOf("graph_save")[0].nodes as { id: string; state?: string }[];
    expect(saved.map((n) => n.id)).toEqual(["t1", "t2"]);
    expect(saved[0].state).toBeUndefined();
    expect(orch.graphs[1].errors).toEqual(["t2 : dépendance inconnue"]);
  });

  it("refus sans autre modification : retour à l'état du cœur", async () => {
    vi.useFakeTimers();
    vi.spyOn(console, "error").mockImplementation(() => {});
    mockBackend({
      graph_get: () => planned(20, [node("a")]),
      graph_save: () => Promise.reject("modification refusée"),
    });
    await orch.loadGraph(20);
    orch.editNodes(20, (nodes) => [{ ...nodes[0], title: "Refusé" }]);
    await vi.advanceTimersByTimeAsync(500);
    expect(orch.graphs[20].graph.nodes[0].title).toBe("Nœud a");
  });

  it("refus alors qu'une modification est arrivée pendant l'envoi : rien n'est perdu", async () => {
    vi.useFakeTimers();
    vi.spyOn(console, "error").mockImplementation(() => {});
    let refuse: (e: string) => void = () => {};
    let calls = 0;
    const backend = mockBackend({
      graph_get: () => planned(21, [node("a")]),
      graph_save: () =>
        ++calls === 1
          ? new Promise((_, reject) => (refuse = reject))
          : planned(21, [node("a", { title: "Premier", goal: "second" })]),
    });
    await orch.loadGraph(21);
    orch.editNodes(21, (nodes) => [{ ...nodes[0], title: "Premier" }]);
    await vi.advanceTimersByTimeAsync(400);
    orch.editNodes(21, (nodes) => [{ ...nodes[0], goal: "second" }]);
    refuse("modification refusée");
    await vi.advanceTimersByTimeAsync(500);
    expect(orch.graphs[21].graph.nodes[0]).toMatchObject({ title: "Premier", goal: "second" });
    // La seconde minuterie envoie tout, avec la base d'origine.
    const sent = backend.argsOf("graph_save")[1] as { nodes: unknown[]; base: unknown[] };
    expect(sent.nodes[0]).toMatchObject({ title: "Premier", goal: "second" });
    expect(sent.base[0]).toMatchObject({ title: "Nœud a", goal: "faire" });
  });

  it("graphe repris avant l'enregistrement : la modification attend « Appliquer »", async () => {
    vi.useFakeTimers();
    let status: Graph["status"] = "paused";
    const backend = mockBackend({
      graph_get: () => planned(22, [node("a")], status),
      graph_save: () => planned(22, []),
      graph_list: () => [],
      graph_node_pause_after: () => undefined,
    });
    await orch.loadGraph(22);
    orch.editNodes(22, (nodes) => [{ ...nodes[0], title: "Changé" }]);
    status = "running";
    await orch.loadGraph(22);
    await vi.advanceTimersByTimeAsync(500);
    expect(backend.argsOf("graph_save")).toHaveLength(0);
    expect(orch.unapplied[22]).toBe(true);
    expect(orch.graphs[22].graph.nodes[0].title).toBe("Changé");

    // Même chose quand un point de pause force l'enregistrement avant son échéance.
    status = "paused";
    await orch.loadGraph(22);
    orch.editNodes(22, (nodes) => nodes);
    status = "running";
    await orch.loadGraph(22);
    await orch.setPauseAfter(22, "a", true);
    expect(backend.argsOf("graph_save")).toHaveLength(0);

    expect(await orch.applyEdits(22)).toBe(true);
    expect(backend.argsOf("graph_save")).toHaveLength(1);
  });

  it("graphe repris à l'insu de l'interface : le cœur retient, la modification attend « Appliquer »", async () => {
    vi.useFakeTimers();
    const errors = vi.spyOn(console, "error").mockImplementation(() => {});
    let status: Graph["status"] = "paused";
    const backend = mockBackend({
      graph_get: () => planned(23, [node("a")], status),
      graph_save: ({ unlessRunning }) => (unlessRunning ? null : planned(23, [], status)),
    });
    await orch.loadGraph(23);
    orch.editNodes(23, (nodes) => [{ ...nodes[0], title: "Changé" }]);
    status = "running";
    await vi.advanceTimersByTimeAsync(500);
    expect(backend.argsOf("graph_save")[0]).toMatchObject({ unlessRunning: true });
    expect(orch.unapplied[23]).toBe(true);
    expect(orch.graphs[23].graph).toMatchObject({ status: "running", nodes: [{ title: "Changé" }] });
    expect(errors).not.toHaveBeenCalled();

    expect(await orch.applyEdits(23)).toBe(true);
    const sent = backend.argsOf("graph_save")[1];
    expect(sent).toMatchObject({ unlessRunning: false, nodes: [{ title: "Changé" }], base: [{ title: "Nœud a" }] });
    expect(orch.unapplied[23]).toBe(false);
  });

  it("déplacement : position affichée et enregistrée", () => {
    orch.setGraphs(2, planned(2, [node("a"), node("b")]));
    const backend = mockBackend({ graph_positions: () => null });
    orch.moveNode(2, "b", 40, 80);
    expect(orch.graphs[2].graph.nodes[1]).toMatchObject({ x: 40, y: 80 });
    expect(backend.argsOf("graph_positions")[0]).toEqual({ root: "/p", id: 2, positions: [["b", 40, 80]] });
    orch.resetLayout(2);
    expect(orch.graphs[2].graph.nodes.every((n) => n.x === null && n.y === null)).toBe(true);
  });
});

describe("graphe en cours", () => {
  const ids = (id: number) => orch.graphs[id].graph.nodes.map((n) => n.id);

  it("les modifications attendent « Appliquer » et suivent l'avancement du cœur", async () => {
    vi.useFakeTimers();
    let server = planned(11, [node("a", { state: "running" }), node("b", { depends: ["a"] })], "running");
    const backend = mockBackend({ graph_get: () => structuredClone(server), graph_save: () => server });
    await orch.loadGraph(11);
    orch.editNodes(11, (nodes) => [
      ...nodes.map((n) => (n.id === "b" ? { ...n, title: "Changé" } : n)),
      { ...nodes[1], id: "n", title: "Nouveau" },
    ]);
    await vi.advanceTimersByTimeAsync(1000);
    expect(orch.unapplied[11]).toBe(true);
    expect(backend.argsOf("graph_save")).toHaveLength(0);

    // Le cœur avance et greffe un relais : rien de ce qui est modifié ici n'est perdu.
    server = planned(
      11,
      [node("a", { state: "merged" }), node("r", { depends: ["a"] }), node("b", { depends: ["r"], state: "ready" })],
      "running",
    );
    await orch.loadGraph(11);
    expect(ids(11)).toEqual(["a", "r", "b", "n"]);
    expect(orch.graphs[11].graph.nodes[0].state).toBe("merged");
    expect(orch.graphs[11].graph.nodes[2]).toMatchObject({ title: "Changé", state: "ready" });

    expect(await orch.applyEdits(11)).toBe(true);
    const sent = backend.argsOf("graph_save")[0] as { nodes: { id: string }[]; base: { id: string; title: string }[] };
    expect(sent.nodes.map((n) => n.id)).toEqual(["a", "r", "b", "n"]);
    expect(sent.base.map((n) => n.title)).toEqual(["Nœud a", "Nœud r", "Nœud b"]);
    expect(orch.unapplied[11]).toBe(false);
  });

  it("refus du cœur : les modifications restent, « Abandonner » les retire", async () => {
    mockBackend({
      graph_get: () => planned(12, [node("a")], "running"),
      graph_save: () => Promise.reject("modification refusée"),
    });
    await orch.loadGraph(12);
    orch.editNodes(12, (nodes) => [...nodes, { ...nodes[0], id: "n" }]);
    expect(await orch.applyEdits(12)).toBe(false);
    expect(ids(12)).toEqual(["a", "n"]);
    expect(orch.unapplied[12]).toBe(true);
    await orch.discardEdits(12);
    expect(ids(12)).toEqual(["a"]);
    expect(orch.unapplied[12]).toBe(false);
  });

  it("nœud supprimé ici mais démarré entre-temps : il revient", async () => {
    let server = planned(13, [node("a"), node("b")], "running");
    mockBackend({ graph_get: () => structuredClone(server) });
    await orch.loadGraph(13);
    orch.editNodes(13, (nodes) => nodes.filter((n) => n.id === "a"));
    await orch.loadGraph(13);
    expect(ids(13)).toEqual(["a"]);
    server = planned(13, [node("a"), node("b", { state: "running" })], "running");
    await orch.loadGraph(13);
    expect(ids(13)).toEqual(["a", "b"]);
    await orch.discardEdits(13);
  });

  it("nœud ajouté et pas encore appliqué : pas de point de pause possible", async () => {
    mockBackend({
      graph_get: () => planned(15, [node("a")], "running"),
      graph_save: () => planned(15, []),
    });
    await orch.loadGraph(15);
    orch.editNodes(15, (nodes) => [...nodes, { ...nodes[0], id: "n" }]);
    expect(orch.notApplied(15, "n")).toBe(true);
    expect(orch.notApplied(15, "a")).toBe(false);
    await orch.applyEdits(15);
    expect(orch.notApplied(15, "n")).toBe(false);
  });

  it("point de pause : envoyé au cœur, icône mise à jour par son événement", async () => {
    const backend = mockBackend({
      graph_get: () => planned(14, [node("a", { state: "running" })], "running"),
      graph_list: () => [],
      graph_node_pause_after: () => undefined,
    });
    await orch.loadGraph(14);
    expect(orch.canPauseAfter("running", "running")).toBe(true);
    expect(orch.canPauseAfter("running", "merged")).toBe(false);
    expect(orch.canPauseAfter("done", "pending")).toBe(false);
    await orch.setPauseAfter(14, "a", true);
    expect(backend.argsOf("graph_node_pause_after")[0]).toMatchObject({ id: 14, node: "a", enabled: true });
    emit("graph:pauseAfter", { graphId: 14, nodeId: "a", enabled: true });
    expect(orch.graphs[14].graph.nodes[0].pauseAfter).toBe(true);
  });
});

describe("exécution", () => {
  it("activité des agents, par graphe et par nœud", () => {
    emit("graph:activity", { graphId: 3, nodeId: "t1", text: "Edit math.ts" });
    expect(orch.nodeActivity(3, "t1")).toBe("Edit math.ts");
    expect(orch.nodeActivity(4, "t1")).toBeUndefined();
  });

  it("changements du backend : rechargement groupé du graphe ouvert et de la liste", async () => {
    vi.useFakeTimers();
    orch.setGraphs(5, planned(5, [node("t1")], "running"));
    const backend = mockBackend({
      graph_get: () => planned(5, [node("t1", { state: "running" })], "running"),
      graph_list: () => [{ id: 5, title: "G", status: "running", createdAt: 0, nodes: 1, merged: 0 }],
      task_list: () => [],
      run_list: () => [],
      repo_list: () => [],
    });
    emit("graph:changed", { graphId: 5 });
    emit("graph:changed", { graphId: 5 });
    await vi.advanceTimersByTimeAsync(1000);
    expect(backend.argsOf("graph_get")).toHaveLength(1);
    expect(orch.graphs[5].graph.nodes[0].state).toBe("running");
    expect(state.graphs.map((g) => g.id)).toEqual([5]);
  });

  it("prise en main : le cœur rend la session à ouvrir, puis annonce la reprise du nœud", async () => {
    const backend = mockBackend({ graph_node_takeover: () => "s-1" });
    setState({ claudeTabs: [], activeClaude: null, toast: null });
    const taken = orch.takeOverAgent(6, "t1");
    answer(true);
    await taken;
    expect(backend.argsOf("graph_node_takeover")).toEqual([{ root: "/p", id: 6, node: "t1" }]);
    expect(state.activeClaude).toBe("s-1");
    // Fermer la session ne relance rien d'ici : c'est le cœur qui le fait.
    emit("claude:hook", { sessionId: "s-1", event: "SessionEnd" });
    expect(backend.argsOf("graph_node_action")).toEqual([]);
    emit("graph:takenBack", { graphId: 6, nodeId: "t1", error: null });
    expect(state.toast).toBe(t("orchestrator.node.takenBack"));
    vi.spyOn(console, "error").mockImplementation(() => {});
    emit("graph:takenBack", { graphId: 6, nodeId: "t1", error: "ce nœud est en cours d'exécution" });
    expect(state.toast).toContain("en cours d'exécution");
  });

  it("prise en main refusée dans la boîte, ou impossible : aucune session ouverte", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const backend = mockBackend({ graph_node_takeover: () => Promise.reject("pas de session à reprendre") });
    setState({ claudeTabs: [], activeClaude: null, toast: null });
    for (const ok of [false, true]) {
      const taken = orch.takeOverAgent(6, "t1");
      answer(ok);
      await taken;
    }
    expect(backend.argsOf("graph_node_takeover")).toHaveLength(1);
    expect(state.toast).toContain("pas de session à reprendre");
    expect(state.activeClaude).toBeNull();
  });

  it("décision sur un nœud : envoyée puis graphe rechargé", async () => {
    const backend = mockBackend({
      graph_node_action: () => null,
      graph_get: () => planned(6, [node("t1", { state: "skipped" })], "running"),
      graph_list: () => [],
    });
    await orch.nodeAction(6, "t1", "skip");
    expect(backend.argsOf("graph_node_action")[0]).toEqual({ root: "/p", id: 6, node: "t1", action: "skip" });
    expect(orch.graphs[6].graph.nodes[0].state).toBe("skipped");
  });
});

describe("enregistrement des modifications", () => {
  it("sans modification pendant l'envoi : le graphe renvoyé par le cœur remplace l'affichage", async () => {
    vi.useFakeTimers();
    mockBackend({
      graph_get: () => planned(30, [node("a")]),
      graph_save: () => planned(30, [node("a", { title: "Réaiguillé par le cœur" })]),
    });
    await orch.loadGraph(30);
    orch.editNodes(30, (nodes) => [{ ...nodes[0], goal: "local" }]);
    await vi.advanceTimersByTimeAsync(500);
    expect(orch.graphs[30].graph.nodes[0]).toMatchObject({ title: "Réaiguillé par le cœur" });
    expect(orch.graphs[30].errors).toEqual([]);
  });

  it("modification arrivée pendant l'envoi : le cœur ne remplace pas la version locale, la base devient l'envoi", async () => {
    vi.useFakeTimers();
    let finish: (p: Planned) => void = () => {};
    let calls = 0;
    const backend = mockBackend({
      graph_get: () => planned(31, [node("a")]),
      graph_save: () =>
        ++calls === 1
          ? new Promise<Planned>((resolve) => (finish = resolve))
          : planned(31, [node("a", { title: "Premier" })]),
    });
    await orch.loadGraph(31);
    orch.editNodes(31, (nodes) => [{ ...nodes[0], title: "Premier" }]);
    await vi.advanceTimersByTimeAsync(400);
    orch.editNodes(31, (nodes) => [{ ...nodes[0], goal: "second" }]);
    finish(planned(31, [node("a", { title: "Cœur" })]));
    await vi.advanceTimersByTimeAsync(0);
    expect(orch.graphs[31].graph.nodes[0]).toMatchObject({ title: "Premier", goal: "second" });
    await vi.advanceTimersByTimeAsync(500);
    // Le second envoi repart de ce qui a été envoyé d'abord, pas de la version du cœur.
    const sent = backend.argsOf("graph_save")[1] as {
      nodes: { title: string; goal: string }[];
      base: { title: string; goal: string }[];
    };
    expect(sent.nodes[0]).toMatchObject({ title: "Premier", goal: "second" });
    expect(sent.base[0]).toMatchObject({ title: "Premier", goal: "faire" });
  });

  it("refus : le cœur est relu, sa version remplace la modification refusée", async () => {
    vi.useFakeTimers();
    vi.spyOn(console, "error").mockImplementation(() => {});
    let server = planned(32, [node("a")]);
    mockBackend({
      graph_get: () => structuredClone(server),
      graph_save: () => Promise.reject("modification refusée"),
    });
    await orch.loadGraph(32);
    server = planned(32, [node("a", { title: "Version du cœur" })]);
    orch.editNodes(32, (nodes) => [{ ...nodes[0], title: "Refusé" }]);
    await vi.advanceTimersByTimeAsync(500);
    expect(orch.graphs[32].graph.nodes[0].title).toBe("Version du cœur");
  });
});
