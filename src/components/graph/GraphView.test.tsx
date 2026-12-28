import { render } from "solid-js/web";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Planned } from "../../lib/api";
import { t } from "../../lib/i18n";
import { setGraphs } from "../../lib/orchestrator";
import { setState } from "../../lib/store";
import { emit, mockBackend } from "../../test/backend";
import GraphView from "../GraphView";

const planned = (status: "draft" | "running") =>
  ({
    graph: {
      id: 1,
      title: "Graphe",
      objective: "",
      summary: "",
      status,
      config: {},
      createdAt: 0,
      message: null,
      nodes: [],
      dismissed: [],
    },
    errors: [],
  }) as unknown as Planned;

let root: HTMLDivElement;
let dispose: () => void;
const button = (title: string) => root.querySelector<HTMLButtonElement>(`button[title="${t(title)}"]`);

/** Réponses vides aux chargements du graphe ; `graph_get` renvoie le même graphe que la vue. */
const backendOf = (status: "draft" | "running") =>
  mockBackend({
    graph_get: () => planned(status),
    graph_list: () => [],
    graph_media: () => [],
    graph_stats_get: () => null,
  });

beforeEach(() => {
  vi.clearAllMocks();
  emit("lease:changed", null);
  setState({ project: { root: "/p", name: "p" } });
  root = document.createElement("div");
  document.body.append(root);
});

afterEach(() => {
  dispose?.();
  root.remove();
});

describe("actions du graphe en lecture seule", () => {
  it("le bouton « Pause » est désactivé quand une autre instance pilote le projet", () => {
    backendOf("running");
    setGraphs(1, planned("running"));
    dispose = render(() => <GraphView id={1} />, root);
    expect(button("orchestrator.pause")?.disabled).toBe(false);

    emit("lease:changed", { pid: 77, app: "IDEuh" });
    expect(button("orchestrator.pause")?.disabled).toBe(true);
  });

  it("le bouton « Lancer » est désactivé quand une autre instance pilote le projet", () => {
    backendOf("draft");
    setGraphs(1, planned("draft"));
    dispose = render(() => <GraphView id={1} />, root);
    const run = () => root.querySelector<HTMLButtonElement>(".graph-run-btn");
    expect(run()?.disabled).toBe(false);

    emit("lease:changed", { pid: 77, app: "IDEuh" });
    expect(run()?.disabled).toBe(true);
  });
});
