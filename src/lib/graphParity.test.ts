// Parité du modèle du graphe avec sa version Rust (crates/ideuh-core/src/graph_model) : pour
// chaque graphe de référence `*.input.json`, ce test produit les sorties du code TypeScript et
// les compare au fichier `*.expected.json`, que le test Rust relit. Après un changement voulu :
// `npx vitest run src/lib/graphParity.test.ts -u`, puis relancer les tests Rust.
import { describe, expect, it } from "vitest";
import type { Executor, Graph, GraphConfig, NodeKind, NodeState } from "./api";
import {
  addLink,
  agentExecutor,
  agentModel,
  blankNode,
  duplicateNode,
  formatLocks,
  invalidNodes,
  linkRefusal,
  newNodeId,
  parseLocks,
  readOnlyRefusal,
  removeLink,
  removeNode,
  type EditNode,
} from "./graphEdit";
import { edgeEnds, edgePath, edgeShape, layoutGraph, NODE_H, NODE_W, type LayoutOptions } from "./graphLayout";
import { movedGroup, nodesInRect, rectBetween, snappedOffset, toggleId, type Rect } from "./graphSelection";
import { graphTabState } from "./graphTabStatus";

interface InputNode {
  id: string;
  title?: string;
  kind?: NodeKind;
  depends?: string[];
  model?: string;
  executor?: Executor;
  x?: number;
  y?: number;
  w?: number;
  h?: number;
}

interface Case {
  nodes: InputNode[];
  options?: LayoutOptions;
  config?: Partial<GraphConfig>;
  ops?: string[][];
  errors?: string[];
  locks?: { text: string; sharedWord: string }[];
  root?: string;
  folders?: string[];
  rects?: Rect[];
  grid?: number;
  drags?: { id: string; dx: number; dy: number }[];
  toggles?: string[];
  tabs?: { status: Graph["status"] | null; states: NodeState[] }[];
}

const inputs = import.meta.glob<Case>("../../crates/ideuh-core/tests/fixtures/graph/*.input.json", {
  eager: true,
  import: "default",
});

const BASE_CONFIG: GraphConfig = {
  plannerModel: "opus",
  agentModel: "sonnet",
  parallelism: 2,
  autonomy: "auto",
  pauseAt: 90,
  executor: "claude",
  plannerExecutor: "claude",
  escalate: false,
};

const editNode = (n: InputNode): EditNode => ({
  ...blankNode(n.kind ?? "agent", n.id, n.title ?? n.id),
  depends: n.depends ?? [],
  model: n.model ?? null,
  executor: n.executor ?? null,
  x: n.x ?? null,
  y: n.y ?? null,
});

function outputs(c: Case) {
  const nodes = c.nodes.map(editNode);
  const config = { ...BASE_CONFIG, ...c.config };
  const dir = c.options?.dir ?? "lr";

  const layout = layoutGraph(
    c.nodes.map((n) => ({ id: n.id, depends: n.depends ?? [], x: n.x, y: n.y, w: n.w, h: n.h })),
    c.options,
  );
  const sizes = new Map(c.nodes.map((n) => [n.id, { w: n.w ?? NODE_W, h: n.h ?? NODE_H }]));
  for (const [id, e] of Object.entries(c.options?.endpoints ?? {})) sizes.set(id, { w: e.w, h: e.h });
  const sizeOf = (id: string) => sizes.get(id) ?? { w: NODE_W, h: NODE_H };

  const paths = layout.edges.map((e, i) => {
    const outs = layout.edges.filter((o) => o.from === e.from);
    const ins = layout.edges.filter((o) => o.to === e.to);
    const a = layout.nodes.get(e.from)!;
    const b = layout.nodes.get(e.to)!;
    const ports = { out: outs.indexOf(e), outs: outs.length, in: ins.indexOf(e), ins: ins.length };
    const ends = edgeEnds(a, sizeOf(e.from), b, sizeOf(e.to), ports, dir);
    const lane = (i % 5) / 4;
    return {
      ends,
      curve: edgeShape(ends, "curve", dir, lane),
      step: edgeShape(ends, "step", dir, lane),
      simple: edgePath(a, b, sizeOf(e.from).w),
    };
  });

  const ids = [...nodes.map((n) => n.id), "absent"];
  const refusals = ids.flatMap((from) =>
    ids.map((to) => ({
      from,
      to,
      refusal: from === "absent" && to === "absent" ? "self" : linkRefusal(nodes, from, to),
    })),
  );

  let current = nodes;
  const edits = (c.ops ?? []).map(([op, a, b]) => {
    if (op === "link") current = addLink(current, a, b);
    else if (op === "unlink") current = removeLink(current, a, b);
    else if (op === "remove") current = removeNode(current, a);
    else current = duplicateNode(current, a, b);
    return { nodes: current, nextId: newNodeId(current) };
  });

  const boxes = [...layout.nodes.values()].map((p) => ({ id: p.id, x: p.x, y: p.y, ...sizeOf(p.id) }));
  const grid = c.grid ?? 8;

  return {
    layout: { ...layout, nodes: Object.fromEntries(layout.nodes) },
    paths,
    refusals,
    edits,
    invalid: [...invalidNodes(c.errors ?? [], ids)].sort(),
    locks: (c.locks ?? []).map(({ text, sharedWord }) => {
      const locks = parseLocks(text, sharedWord);
      return { locks, text: formatLocks(locks, sharedWord) };
    }),
    folders: (c.folders ?? []).map((path) => readOnlyRefusal(path, c.root)),
    agents: nodes.map((n) => ({ executor: agentExecutor(n, config), model: agentModel(n, config) })),
    selection: (c.rects ?? []).map((r) => ({
      rect: rectBetween({ x: r.x1, y: r.y1 }, { x: r.x2, y: r.y2 }),
      ids: nodesInRect(r, boxes),
    })),
    drags: (c.drags ?? []).map(({ id, dx, dy }) => {
      const offset = snappedOffset(layout.nodes.get(id)!, dx, dy, grid);
      return { offset, moved: movedGroup(boxes, offset) };
    }),
    toggled: (c.toggles ?? []).reduce<string[][]>(
      (all, id) => [...all, [...toggleId(new Set(all.at(-1) ?? []), id)]],
      [],
    ),
    tabs: (c.tabs ?? []).map((t) =>
      graphTabState(
        t.status ?? undefined,
        t.states.map((state) => ({ state })),
      ),
    ),
  };
}

describe("parité du modèle du graphe avec Rust", () => {
  it("a des graphes de référence", () => {
    expect(Object.keys(inputs).length).toBeGreaterThan(0);
  });

  it.each(Object.entries(inputs))("%s", async (path, input) => {
    await expect(JSON.stringify(outputs(input), null, 1) + "\n").toMatchFileSnapshot(
      path.replace(".input.json", ".expected.json"),
    );
  });
});
