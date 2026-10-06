import { createMemo, createSignal, For, onMount, Show } from "solid-js";
import { ACTIVE_STATES, type Graph, type GraphConfig, type GraphNode } from "../../lib/api";
import { agentExecutor, agentModel } from "../../lib/graphEdit";
import { edgePath, layoutGraph, MERGE, NODE_H, NODE_W, OBJECTIVE } from "../../lib/graphLayout";
import { t } from "../../lib/i18n";
import { moveNode, nodeEditable, nodeActivity } from "../../lib/orchestrator";
import { KIND_ICON } from "./kinds";

/** Exécuteur et modèle d'un agent, tels qu'ils seront lancés (« Codex · gpt-5-codex »). */
export function agentLabel(node: GraphNode, config: GraphConfig) {
  const executor = agentExecutor(node, config);
  const model = agentModel(node, config) ?? t("orchestrator.executor.defaultModel");
  return executor === "claude" ? model : `${t(`orchestrator.executor.${executor}`)} · ${model}`;
}

/** Carte d'un nœud de tâche. */
function NodeCard(props: {
  graph: number;
  node: GraphNode;
  selected: boolean;
  invalid: boolean;
  locked: boolean;
  editing: boolean;
  config: GraphConfig;
  onPointerDown: (e: PointerEvent) => void;
  onLinkStart: (e: PointerEvent) => void;
}) {
  const n = () => props.node;
  const live = () => (ACTIVE_STATES.includes(n().state) ? nodeActivity(props.graph, n().id) : undefined);
  return (
    <div
      class={`graph-node kind-${n().kind} state-${n().state} risk-${n().risk}`}
      classList={{ selected: props.selected, invalid: props.invalid, locked: props.editing && props.locked }}
      data-node={n().id}
      onPointerDown={(e) => props.onPointerDown(e)}
      title={n().goal}
    >
      <div class="graph-node-head">
        <span class="graph-node-icon">{KIND_ICON[n().kind]}</span>
        <span class="graph-node-id">{n().id}</span>
        <span class={`graph-state state-${n().state}`}>{t(`orchestrator.state.${n().state}`)}</span>
      </div>
      <div class="graph-node-title">{n().title || t(`orchestrator.kind.${n().kind}`)}</div>
      <Show when={live()}>
        <div class="graph-node-activity" title={live()}>
          <span class="spin" /> {live()}
        </div>
      </Show>
      <div class="graph-node-foot">
        <span>{t(`orchestrator.kind.${n().kind}`)}</span>
        <Show when={n().kind === "agent"}>
          <span>{agentLabel(n(), props.config)}</span>
        </Show>
        <Show when={n().kind === "shell"}>
          <code>{n().command}</code>
        </Show>
        <Show when={n().locks.length}>
          <span
            title={n()
              .locks.map((l) => `${l.pattern} (${l.mode})`)
              .join("\n")}
          >
            🔒 {n().locks.length}
          </span>
        </Show>
        <Show when={n().attempts}>
          <span>↻ {n().attempts}</span>
        </Show>
      </div>
      <Show when={props.editing}>
        <span
          class="graph-handle"
          title={t("orchestrator.form.handle")}
          onPointerDown={(e) => {
            e.stopPropagation();
            props.onLinkStart(e);
          }}
        />
      </Show>
    </div>
  );
}

/** Ce que la zone du graphe expose à l'onglet : centre de la vue, positions affichées. */
export interface CanvasApi {
  center: () => { x: number; y: number };
  positions: () => Map<string, { x: number; y: number }>;
}

const SNAP = 8;

const snap = (v: number) => Math.round(v / SNAP) * SNAP;

/** Point d'attache d'un lien : bord droit (sortie) ou gauche (entrée) d'un nœud. */
const port = (p: { x: number; y: number }, side: "out" | "in") => ({
  x: side === "out" ? p.x + NODE_W : p.x,
  y: p.y + NODE_H / 2,
});

/**
 * Zone du graphe : déplacement de la vue au glisser du fond, zoom à la molette, nœuds
 * déplaçables (positions enregistrées). En édition : liens tirés depuis la poignée d'un nœud
 * jusqu'à un autre, liens et nœuds sélectionnables et supprimables (touche Suppr).
 */
export default function Canvas(props: {
  graphId: number;
  nodes: GraphNode[];
  status: Graph["status"];
  editing: boolean;
  invalid: Set<string>;
  selected: string | null;
  onSelect: (id: string | null) => void;
  config: GraphConfig;
  objective: string;
  onLink: (from: string, to: string) => void;
  onUnlink: (from: string, to: string) => void;
  onDeleteNode: (id: string) => void;
  register: (canvas: CanvasApi) => void;
}) {
  let host!: HTMLDivElement;
  const layout = createMemo(() =>
    layoutGraph(props.nodes.map((n) => ({ id: n.id, depends: n.depends, x: n.x, y: n.y }))),
  );
  const [view, setView] = createSignal({ x: 24, y: 24, z: 1 });
  /** Position en cours de déplacement (avant enregistrement). */
  const [drag, setDrag] = createSignal<{ id: string; x: number; y: number } | null>(null);
  /** Lien en train d'être tiré : nœud de départ et point visé (coordonnées du monde). */
  const [pulling, setPulling] = createSignal<{ from: string; x: number; y: number } | null>(null);
  const [edge, setEdge] = createSignal<{ from: string; to: string } | null>(null);
  const byId = createMemo(() => new Map(props.nodes.map((n) => [n.id, n])));
  const pos = (id: string) => {
    const d = drag();
    return d && d.id === id ? d : layout().nodes.get(id)!;
  };

  /** Coordonnées du monde d'un point de l'écran. */
  const world = (clientX: number, clientY: number) => {
    const r = host.getBoundingClientRect();
    const v = view();
    return { x: (clientX - r.left - v.x) / v.z, y: (clientY - r.top - v.y) / v.z };
  };
  props.register({
    center: () => {
      const r = host.getBoundingClientRect();
      return world(r.left + r.width / 2 - NODE_W / 2, r.top + r.height / 2 - NODE_H / 2);
    },
    positions: () => new Map([...layout().nodes].map(([id, p]) => [id, { x: p.x, y: p.y }])),
  });

  /** Tout afficher si possible ; sinon un zoom lisible, calé en haut à gauche. */
  const fit = () => {
    const l = layout();
    const w = host.clientWidth - 48;
    const h = host.clientHeight - 48;
    if (w <= 0 || h <= 0) return;
    const z = Math.max(0.7, Math.min(1, w / l.width, h / l.height));
    const x = (l.width * z <= w ? (host.clientWidth - l.width * z) / 2 : 24) - l.minX * z;
    const y = (l.height * z <= h ? (host.clientHeight - l.height * z) / 2 : 24) - l.minY * z;
    setView({ z, x, y });
  };
  onMount(() => requestAnimationFrame(fit));

  const onBackgroundDown = (e: PointerEvent) => {
    if (e.button !== 0) return;
    host.focus();
    const start = { x: e.clientX, y: e.clientY, v: view() };
    let moved = false;
    const move = (ev: PointerEvent) => {
      moved = true;
      setView({ ...start.v, x: start.v.x + ev.clientX - start.x, y: start.v.y + ev.clientY - start.y });
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      if (!moved) {
        props.onSelect(null);
        setEdge(null);
      }
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };

  /** Clic : sélection ; glisser : déplacement du nœud (position enregistrée). */
  const onNodeDown = (id: string, e: PointerEvent) => {
    if (e.button !== 0) return;
    e.stopPropagation();
    host.focus();
    const p = layout().nodes.get(id)!;
    const start = { x: e.clientX, y: e.clientY };
    const z = view().z;
    let moving = false;
    const move = (ev: PointerEvent) => {
      const dx = (ev.clientX - start.x) / z;
      const dy = (ev.clientY - start.y) / z;
      if (!moving && Math.hypot(dx, dy) < 4) return;
      moving = true;
      setDrag({ id, x: snap(p.x + dx), y: snap(p.y + dy) });
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      const d = drag();
      if (moving && d) moveNode(props.graphId, id, d.x, d.y);
      setDrag(null);
      if (!moving) {
        setEdge(null);
        props.onSelect(id);
      }
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };

  /** Lien tiré depuis la poignée d'un nœud, déposé sur un autre nœud. */
  const onLinkStart = (from: string, e: PointerEvent) => {
    setPulling({ from, ...world(e.clientX, e.clientY) });
    const move = (ev: PointerEvent) => setPulling({ from, ...world(ev.clientX, ev.clientY) });
    const up = (ev: PointerEvent) => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      setPulling(null);
      const to = document.elementFromPoint(ev.clientX, ev.clientY)?.closest<HTMLElement>("[data-node]")?.dataset.node;
      if (to && to !== from) props.onLink(from, to);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };

  const onKeyDown = (e: KeyboardEvent) => {
    if (!props.editing || (e.key !== "Delete" && e.key !== "Backspace")) return;
    const sel = edge();
    if (sel) {
      props.onUnlink(sel.from, sel.to);
      setEdge(null);
    } else if (props.selected) props.onDeleteNode(props.selected);
    else return;
    e.preventDefault();
  };

  /** Liens réels (pas ceux de l'objectif ni de la fusion), modifiables en édition. */
  const real = (e: { from: string; to: string }) => e.from !== OBJECTIVE && e.to !== MERGE;

  return (
    <div
      class="graph-canvas"
      classList={{ editing: props.editing }}
      ref={host}
      tabIndex={0}
      onPointerDown={onBackgroundDown}
      onWheel={(e) => {
        e.preventDefault();
        const r = host.getBoundingClientRect();
        const v = view();
        const z = Math.min(2, Math.max(0.25, v.z * (e.deltaY < 0 ? 1.1 : 1 / 1.1)));
        const px = e.clientX - r.left;
        const py = e.clientY - r.top;
        setView({ z, x: px - ((px - v.x) * z) / v.z, y: py - ((py - v.y) * z) / v.z });
      }}
      onKeyDown={onKeyDown}
    >
      <div class="graph-world" style={{ transform: `translate(${view().x}px, ${view().y}px) scale(${view().z})` }}>
        <svg class="graph-edges" width="1" height="1">
          <For each={layout().edges}>
            {(e) => {
              const d = () => edgePath(pos(e.from), pos(e.to));
              const done = () => byId().get(e.from)?.state === "merged";
              const selected = () => edge()?.from === e.from && edge()?.to === e.to;
              return (
                <g>
                  <path d={d()} classList={{ done: done(), selected: selected() }} />
                  <Show when={props.editing && real(e)}>
                    <path
                      class="edge-hit"
                      d={d()}
                      onPointerDown={(ev) => {
                        ev.stopPropagation();
                        host.focus();
                        props.onSelect(null);
                        setEdge({ from: e.from, to: e.to });
                      }}
                    />
                  </Show>
                </g>
              );
            }}
          </For>
          <Show when={pulling()}>
            {(p) => {
              const from = () => port(pos(p().from), "out");
              return (
                <path
                  class="edge-pulling"
                  d={`M ${from().x} ${from().y} C ${from().x + 60} ${from().y}, ${p().x - 60} ${p().y}, ${p().x} ${p().y}`}
                />
              );
            }}
          </Show>
        </svg>
        <Show when={edge()}>
          {(sel) => {
            const mid = () => {
              const a = port(pos(sel().from), "out");
              const b = port(pos(sel().to), "in");
              return { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 };
            };
            return (
              <button
                class="icon-btn graph-edge-delete"
                style={{ left: `${mid().x - 10}px`, top: `${mid().y - 10}px` }}
                title={t("orchestrator.form.unlink")}
                onPointerDown={(e) => e.stopPropagation()}
                onClick={() => {
                  props.onUnlink(sel().from, sel().to);
                  setEdge(null);
                }}
              >
                ×
              </button>
            );
          }}
        </Show>
        <For each={[...layout().nodes.keys()]}>
          {(id) => (
            <div
              class="graph-slot"
              classList={{ dragging: drag()?.id === id }}
              style={{ left: `${pos(id).x}px`, top: `${pos(id).y}px`, width: `${NODE_W}px`, height: `${NODE_H}px` }}
            >
              <Show
                when={byId().get(id)}
                fallback={
                  <div class="graph-node graph-endpoint" onPointerDown={(e) => e.stopPropagation()}>
                    <div class="graph-node-head">
                      <span class="graph-node-icon">{id === OBJECTIVE ? "◎" : "⤵"}</span>
                      <span class="graph-node-id">
                        {id === MERGE ? t("orchestrator.merge") : t("orchestrator.objective")}
                      </span>
                    </div>
                    <div class="graph-node-title" title={props.objective}>
                      {id === MERGE ? t("orchestrator.mergeHint") : props.objective}
                    </div>
                  </div>
                }
              >
                {(node) => (
                  <NodeCard
                    graph={props.graphId}
                    node={node()}
                    selected={props.selected === node().id}
                    invalid={props.invalid.has(node().id)}
                    locked={!nodeEditable(props.status, node().state)}
                    editing={props.editing}
                    config={props.config}
                    onPointerDown={(e) => onNodeDown(node().id, e)}
                    onLinkStart={(e) => onLinkStart(node().id, e)}
                  />
                )}
              </Show>
            </div>
          )}
        </For>
      </div>
      <div class="graph-zoom">
        <button class="icon-btn" title={t("orchestrator.fit")} onPointerDown={(e) => e.stopPropagation()} onClick={fit}>
          ⤢
        </button>
      </div>
    </div>
  );
}
