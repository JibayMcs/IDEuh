import { createEffect, createMemo, createResource, createSignal, For, on, onCleanup, onMount, Show } from "solid-js";
import { api, type Autonomy, type GraphNode, type NodeKind, type TemplateScope } from "../lib/api";
import { edgePath, layoutGraph, MERGE, NODE_H, NODE_W, OBJECTIVE } from "../lib/graphLayout";
import { locale, t } from "../lib/i18n";
import { ask } from "@tauri-apps/plugin-dialog";
import {
  addLink,
  blankNode,
  duplicateNode,
  editable,
  type EditNode,
  invalidNodes,
  linkRefusal,
  newNodeId,
  removeLink,
  removeNode,
} from "../lib/graphEdit";
import {
  canEdit,
  editingGraph,
  editNodes,
  moveNode,
  nodeEditable,
  renameGraph,
  resetLayout,
  saveAsTemplate,
  setEditingGraph,
  cancelGraph,
  deleteGraph,
  graphs,
  loadGraph,
  nodeAction,
  nodeActivity,
  pauseGraph,
  planning,
  replanGraph,
  runGraph,
  setGraphConfig,
} from "../lib/orchestrator";
import { notify, state } from "../lib/store";
import { focusTask, openTaskSession } from "../lib/tasks";
import { relativeTime } from "../lib/time";
import { openRunReview } from "./RunReview";
import GraphNodeForm, { NODE_KINDS } from "./GraphNodeForm";

export const KIND_ICON: Record<NodeKind, string> = {
  agent: "✳",
  shell: "›_",
  human: "⚑",
  approval: "☑",
  check: "✔",
  review: "◉",
  explore: "⌕",
  notify: "♪",
};
const AUTONOMIES: Autonomy[] = ["auto", "edits", "bypass"];
const MODELS = ["opus", "sonnet", "haiku", "fable"];
/** États où un fil de l'ordonnanceur travaille sur le nœud. */
const ACTIVE = ["running", "verifying", "repairing", "reviewing", "queued", "integrating"];

/** Journal de l'agent du nœud (outils appelés, messages, fins de tour), rechargé quand son
 *  état change. Déplié tant que l'agent travaille. */
function NodeLog(props: { graph: number; node: GraphNode }) {
  const [log] = createResource(
    () => ({
      id: props.node.id,
      key: `${props.node.state}:${props.node.attempts}:${nodeActivity(props.graph, props.node.id) ?? ""}`,
    }),
    ({ id }) => api.graphNodeLog(state.project!.root, props.graph, id).catch(() => []),
  );
  let box!: HTMLDivElement;
  createEffect(
    on(
      () => log.latest?.length,
      () => requestAnimationFrame(() => box && (box.scrollTop = box.scrollHeight)),
    ),
  );
  return (
    <Show when={log.latest?.length}>
      <details class="graph-log" open={ACTIVE.includes(props.node.state)}>
        <summary class="graph-detail-label">{t("orchestrator.detail.log", { count: log.latest!.length })}</summary>
        <div class="graph-log-lines" ref={box}>
          <For each={log.latest}>
            {(e) => (
              <div class={`graph-log-line log-${e.kind}`}>
                {e.kind === "tool" ? "› " : e.kind === "text" ? "" : "■ "}
                {e.text}
              </div>
            )}
          </For>
        </div>
      </details>
    </Show>
  );
}

/** Détail du nœud sélectionné : consigne, critères, chemins, verrous, dépendances. */
function NodeDetails(props: { graph: number; node: GraphNode; onClose: () => void }) {
  const n = () => props.node;
  const task = () => state.tasks.find((x) => x.id === n().taskId);
  const active = () => ACTIVE.includes(n().state);
  const List = (p: { title: string; items: string[]; code?: boolean }) => (
    <Show when={p.items.length}>
      <div class="graph-detail-label">{p.title}</div>
      <ul class="graph-detail-list">
        <For each={p.items}>{(i) => <li>{p.code ? <code>{i}</code> : i}</li>}</For>
      </ul>
    </Show>
  );
  return (
    <aside class="graph-details">
      <div class="graph-details-head">
        <span class="graph-node-icon">{KIND_ICON[n().kind]}</span>
        <strong>{n().title}</strong>
        <span class="spacer" />
        <button class="icon-btn" onClick={props.onClose}>
          ×
        </button>
      </div>
      <div class="graph-details-meta tree-dim">
        {n().id} · {t(`orchestrator.kind.${n().kind}`)} · {t(`orchestrator.risk.${n().risk}`)} ·{" "}
        {t(`orchestrator.state.${n().state}`)}
      </div>
      <Show when={n().message}>
        <div class="banner graph-node-message">{n().message}</div>
      </Show>
      <Show when={active() && nodeActivity(props.graph, n().id)}>
        <div class="graph-node-activity">
          <span class="spin" /> {nodeActivity(props.graph, n().id)}
        </div>
      </Show>
      <div class="verify-actions">
        <Show when={n().state === "blocked" && n().kind === "human"}>
          <button class="primary" onClick={() => void nodeAction(props.graph, n().id, "done")}>
            {t("orchestrator.node.done")}
          </button>
        </Show>
        <Show when={n().state === "blocked" && n().kind === "approval"}>
          <button class="primary" onClick={() => void nodeAction(props.graph, n().id, "done")}>
            {t("orchestrator.node.approve")}
          </button>
          <button class="danger-btn" onClick={() => void nodeAction(props.graph, n().id, "reject")}>
            {t("orchestrator.node.reject")}
          </button>
          <Show when={state.run}>
            <button onClick={openRunReview}>{t("orchestrator.node.seeChanges")}</button>
          </Show>
        </Show>
        <Show when={n().state === "failed"}>
          <button onClick={() => void nodeAction(props.graph, n().id, "retry")}>{t("orchestrator.node.retry")}</button>
        </Show>
        <Show when={n().state === "blocked" && n().kind !== "human" && n().kind !== "approval"}>
          <button class="primary" onClick={() => void nodeAction(props.graph, n().id, "retry")}>
            {t("orchestrator.node.retry")}
          </button>
          <button onClick={() => void nodeAction(props.graph, n().id, "done")} title={t("orchestrator.node.doneHint")}>
            {t("orchestrator.node.markDone")}
          </button>
        </Show>
        <Show when={["blocked", "pending", "ready"].includes(n().state)}>
          <button onClick={() => void nodeAction(props.graph, n().id, "skip")} title={t("orchestrator.node.skipHint")}>
            {t("orchestrator.node.skip")}
          </button>
        </Show>
        <Show when={task()}>
          {(tk) => (
            <>
              <button onClick={() => focusTask(tk(), true)} title={t("orchestrator.node.followHint")}>
                {t("orchestrator.node.follow")}
              </button>
              <button
                disabled={active()}
                title={active() ? t("orchestrator.node.sessionBusy") : t("orchestrator.node.sessionHint")}
                onClick={() => openTaskSession(tk())}
              >
                {t("orchestrator.node.session")}
              </button>
            </>
          )}
        </Show>
      </div>
      <Show when={n().command}>
        <div class="graph-detail-label">{t("orchestrator.detail.command")}</div>
        <pre class="gate-output">{n().command}</pre>
      </Show>
      <div class="graph-detail-label">
        {t("orchestrator.detail.goal")}
        <button
          class="link-btn"
          onClick={() =>
            navigator.clipboard.writeText(n().goal).then(
              () => notify(t("orchestrator.detail.goalCopied"), "info"),
              (e) => notify(String(e)),
            )
          }
        >
          {t("orchestrator.detail.copyGoal")}
        </button>
      </div>
      <div class="graph-detail-goal">{n().goal}</div>
      <Show when={n().output}>
        <details class="graph-log" open={n().kind !== "agent"}>
          <summary class="graph-detail-label">{t("orchestrator.detail.output")}</summary>
          <pre class="gate-output graph-output">{n().output}</pre>
        </details>
      </Show>
      <NodeLog graph={props.graph} node={n()} />
      <List title={t("orchestrator.detail.acceptance")} items={n().acceptance} />
      <List title={t("orchestrator.detail.checks")} items={n().checks} code />
      <List title={t("orchestrator.detail.depends")} items={n().depends} code />
      <List title={t("orchestrator.detail.paths")} items={n().paths} code />
      <List
        title={t("orchestrator.detail.locks")}
        items={n().locks.map((l) => `${l.pattern} (${t(`orchestrator.lock.${l.mode}`)})`)}
        code
      />
    </aside>
  );
}

/** Carte d'un nœud de tâche. */
function NodeCard(props: {
  graph: number;
  node: GraphNode;
  selected: boolean;
  invalid: boolean;
  locked: boolean;
  editing: boolean;
  defaultModel: string;
  onPointerDown: (e: PointerEvent) => void;
  onLinkStart: (e: PointerEvent) => void;
}) {
  const n = () => props.node;
  const live = () => (ACTIVE.includes(n().state) ? nodeActivity(props.graph, n().id) : undefined);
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
          <span>{n().model ?? props.defaultModel}</span>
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
interface CanvasApi {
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
function Canvas(props: {
  graphId: number;
  nodes: GraphNode[];
  status: string;
  editing: boolean;
  invalid: Set<string>;
  selected: string | null;
  onSelect: (id: string | null) => void;
  defaultModel: string;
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
                    defaultModel={props.defaultModel}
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

/** « Enregistrer comme modèle » : nom, description, dans le projet ou pour tous les projets. */
function TemplateForm(props: { graph: number; name: string; onDone: () => void }) {
  const [name, setName] = createSignal(props.name);
  const [description, setDescription] = createSignal("");
  const [scope, setScope] = createSignal<TemplateScope>("project");
  return (
    <div class="banner template-form">
      <input
        value={name()}
        placeholder={t("orchestrator.templates.name")}
        onInput={(e) => setName(e.currentTarget.value)}
      />
      <input
        value={description()}
        placeholder={t("orchestrator.templates.description")}
        onInput={(e) => setDescription(e.currentTarget.value)}
      />
      <select value={scope()} onChange={(e) => setScope(e.currentTarget.value as TemplateScope)}>
        <option value="project">{t("orchestrator.templates.scope.project")}</option>
        <option value="global">{t("orchestrator.templates.scope.global")}</option>
      </select>
      <button
        class="primary"
        disabled={!name().trim()}
        onClick={() =>
          void saveAsTemplate(props.graph, name(), description(), scope()).then((ok) => ok && props.onDone())
        }
      >
        {t("common.actions.save")}
      </button>
      <button onClick={props.onDone}>{t("common.actions.cancel")}</button>
    </div>
  );
}

/** Onglet d'un graphe : en-tête d'approbation (réglages du run), graphe, détail du nœud. */
export default function GraphView(props: { id: number }) {
  const data = () => graphs[props.id];
  const [selected, setSelected] = createSignal<string | null>(null);
  const [feedback, setFeedback] = createSignal<string | null>(null);
  const [saving, setSaving] = createSignal(false);
  onMount(() => !data() && void loadGraph(props.id));
  const [clock, setClock] = createSignal(Date.now());
  const tick = setInterval(() => setClock(Date.now()), 30_000);
  onCleanup(() => clearInterval(tick));
  const g = () => data()!.graph;
  const config = () => g().config;
  const update = (patch: Partial<ReturnType<typeof config>>) => setGraphConfig(props.id, { ...config(), ...patch });
  const draft = () => g().status === "draft";
  const node = () => g().nodes.find((n) => n.id === selected());
  const editing = () => editingGraph() === props.id && canEdit(g().status);
  // Calculé avant même le chargement du graphe : rien à signaler tant qu'il n'est pas là.
  const invalid = createMemo(() => {
    const d = data();
    return d
      ? invalidNodes(
          d.errors,
          d.graph.nodes.map((n) => n.id),
        )
      : new Set<string>();
  });
  let canvas: CanvasApi = { center: () => ({ x: 0, y: 0 }), positions: () => new Map() };
  /**
   * Modification de la structure : les nœuds encore placés automatiquement reçoivent leur
   * position actuelle, sinon ils bougeraient tous au recalcul de la disposition.
   */
  const edit = (change: (nodes: EditNode[]) => EditNode[]) => {
    const placed = canvas.positions();
    editNodes(props.id, (nodes) =>
      change(nodes.map((n) => (n.x == null || n.y == null ? { ...n, ...(placed.get(n.id) ?? {}) } : n))),
    );
  };

  /** Le nœud peut-il encore changer ? Sinon, le dire. */
  const changeable = (id: string) => {
    const n = g().nodes.find((x) => x.id === id);
    if (n && nodeEditable(g().status, n.state)) return true;
    notify(t("orchestrator.form.lockedNode", { id }));
    return false;
  };
  const addNode = (kind: NodeKind) => {
    const id = newNodeId(g().nodes);
    // Au centre de la vue, décalé vers le bas tant qu'il chevaucherait un nœud.
    const taken = [...canvas.positions().values()];
    const at = canvas.center();
    at.x = Math.round(at.x / 8) * 8;
    at.y = Math.round(at.y / 8) * 8;
    while (taken.some((p) => Math.abs(p.x - at.x) < NODE_W && Math.abs(p.y - at.y) < NODE_H)) at.y += NODE_H + 24;
    edit((nodes) => [
      ...nodes,
      blankNode(kind, id, t(`orchestrator.newNode.${kind}`), {
        x: Math.round(at.x / 8) * 8,
        y: Math.round(at.y / 8) * 8,
      }),
    ]);
    setSelected(id);
  };
  const link = (from: string, to: string) => {
    if (!changeable(to)) return;
    const refusal = linkRefusal(editable(g().nodes), from, to);
    if (refusal) return notify(t(`orchestrator.form.refusal.${refusal}`, { from, to }));
    edit((nodes) => addLink(nodes, from, to));
  };
  const unlink = (from: string, to: string) => {
    if (changeable(to)) edit((nodes) => removeLink(nodes, from, to));
  };
  const deleteNode = async (id: string) => {
    if (!changeable(id)) return;
    const n = g().nodes.find((x) => x.id === id)!;
    const ok = await ask(t("orchestrator.form.deleteConfirm", { title: n.title || id }), {
      title: t("orchestrator.title"),
      kind: "warning",
      okLabel: t("common.actions.delete"),
      cancelLabel: t("common.actions.cancel"),
    });
    if (!ok) return;
    edit((nodes) => removeNode(nodes, id));
    setSelected(null);
  };
  const duplicate = (id: string) => {
    const copy = newNodeId(g().nodes);
    edit((nodes) => duplicateNode(nodes, id, t("orchestrator.form.copySuffix")));
    setSelected(copy);
  };

  return (
    <Show when={data()} fallback={<div class="editor-placeholder">{t("editor.loading")}</div>}>
      <div class="graph-view">
        <header class="graph-header">
          <div class="graph-title-row">
            <Show when={editing()} fallback={<strong class="graph-title">{g().title}</strong>}>
              <input
                class="graph-title-input"
                value={g().title}
                onChange={(e) => void renameGraph(props.id, e.currentTarget.value, g().objective)}
              />
            </Show>
            <span class={`graph-status status-${g().status}`}>{t(`orchestrator.status.${g().status}`)}</span>
            <span class="tree-dim" title={new Date(g().createdAt * 1000).toLocaleString(locale())}>
              {t("orchestrator.createdAgo", { ago: relativeTime(g().createdAt, clock()) })}
            </span>
            <span class="spacer" />
            <Show when={canEdit(g().status)}>
              <button
                classList={{ on: editing() }}
                title={t("orchestrator.editHint")}
                onClick={() => setEditingGraph(editing() ? null : props.id)}
              >
                {editing() ? t("orchestrator.editDone") : t("orchestrator.edit")}
              </button>
            </Show>
            <Show when={draft()}>
              <button disabled={!!planning()} onClick={() => setFeedback(feedback() === null ? "" : null)}>
                {t("orchestrator.replan")}
              </button>
            </Show>
            <Show when={g().status === "running"}>
              <button onClick={() => void pauseGraph(props.id)}>{t("orchestrator.pause")}</button>
            </Show>
            <Show when={g().status === "running" || g().status === "paused"}>
              <button class="danger-btn" onClick={() => void cancelGraph(props.id)}>
                {t("orchestrator.cancel")}
              </button>
            </Show>
            <Show when={g().status === "draft" || g().status === "paused"}>
              <button
                class="primary"
                disabled={!!data()!.errors.length || !!planning()}
                title={data()!.errors.length ? t("orchestrator.invalid") : undefined}
                onClick={() => void runGraph(props.id)}
              >
                {draft() ? t("orchestrator.run") : t("orchestrator.resume")}
              </button>
            </Show>
            <Show when={g().status === "done" && state.run}>
              <button class="primary" onClick={openRunReview}>
                {t("tasks.run.review")}
              </button>
            </Show>
            <button title={t("orchestrator.templates.saveHint")} onClick={() => setSaving(!saving())}>
              {t("orchestrator.templates.save")}
            </button>
            <button title={t("orchestrator.relayoutHint")} onClick={() => resetLayout(props.id)}>
              {t("orchestrator.relayout")}
            </button>
            <Show when={g().status !== "running"}>
              <button class="danger-btn" onClick={() => void deleteGraph(props.id)}>
                {t("common.actions.delete")}
              </button>
            </Show>
          </div>
          <Show when={g().message}>
            <div class="banner">{g().message}</div>
          </Show>
          <Show when={saving()}>
            <TemplateForm graph={props.id} name={g().title} onDone={() => setSaving(false)} />
          </Show>
          <div class="graph-progress tree-dim">
            {t("orchestrator.progress", {
              merged: g().nodes.filter((n) => n.state === "merged" || n.state === "skipped").length,
              total: g().nodes.length,
              active: g().nodes.filter((n) => ACTIVE.includes(n.state)).length,
              blocked: g().nodes.filter((n) => n.state === "blocked").length,
            })}
          </div>
          <div class="graph-summary">{g().summary}</div>
          <details class="graph-objective" open={editing() && !g().objective}>
            <summary>{t("orchestrator.objective")}</summary>
            <Show when={editing()} fallback={<div>{g().objective}</div>}>
              <textarea
                class="commit-message graph-objective-input"
                value={g().objective}
                placeholder={t("orchestrator.placeholder")}
                onChange={(e) => void renameGraph(props.id, g().title, e.currentTarget.value)}
              />
            </Show>
          </details>
          <Show when={editing()}>
            <div class="graph-toolbar">
              <span class="tree-dim">{t("orchestrator.add")}</span>
              <For each={NODE_KINDS}>
                {(k) => (
                  <button title={t(`orchestrator.kindHint.${k}`)} onClick={() => addNode(k)}>
                    <span class="graph-node-icon">{KIND_ICON[k]}</span> {t(`orchestrator.kind.${k}`)}
                  </button>
                )}
              </For>
              <span class="spacer" />
              <span class="tree-dim graph-toolbar-hint">{t("orchestrator.editTips")}</span>
            </div>
          </Show>
          <Show when={feedback() !== null}>
            <div class="graph-replan">
              <textarea
                class="commit-message"
                placeholder={t("orchestrator.feedbackPlaceholder")}
                value={feedback() ?? ""}
                onInput={(e) => setFeedback(e.currentTarget.value)}
              />
              <button
                class="primary"
                disabled={!feedback()?.trim() || !!planning()}
                onClick={() => {
                  const f = feedback()!;
                  setFeedback(null);
                  void replanGraph(props.id, f);
                }}
              >
                {t("orchestrator.replanSubmit")}
              </button>
            </div>
          </Show>
          <Show when={planning()}>
            <div class="banner">
              <span class="spin" /> {t("orchestrator.replanning")}
            </div>
          </Show>
          <Show when={data()!.errors.length}>
            <div class="banner graph-errors">
              <strong>{t("orchestrator.invalid")}</strong>
              <ul>
                <For each={data()!.errors}>{(e) => <li>{e}</li>}</For>
              </ul>
            </div>
          </Show>
          <div class="graph-config">
            <label class="task-field" title={t("orchestrator.config.agentModelHint")}>
              <span>{t("orchestrator.config.agentModel")}</span>
              <input
                list="graph-models"
                value={config().agentModel}
                disabled={!draft()}
                onInput={(e) => update({ agentModel: e.currentTarget.value })}
              />
              <datalist id="graph-models">
                <For each={MODELS}>{(m) => <option value={m} />}</For>
              </datalist>
            </label>
            <label class="task-field" title={t("orchestrator.config.parallelismHint")}>
              <span>{t("orchestrator.config.parallelism")}</span>
              <input
                type="number"
                min="1"
                max="8"
                value={config().parallelism}
                onInput={(e) =>
                  update({ parallelism: Math.max(1, Math.min(8, parseInt(e.currentTarget.value, 10) || 1)) })
                }
              />
            </label>
            <label class="task-field" title={t("orchestrator.config.pauseAtHint")}>
              <span>{t("orchestrator.config.pauseAt")}</span>
              <input
                type="number"
                min="0"
                max="100"
                value={config().pauseAt}
                onInput={(e) =>
                  update({ pauseAt: Math.max(0, Math.min(100, parseInt(e.currentTarget.value, 10) || 0)) })
                }
              />
            </label>
            <div class="task-field">
              <span>{t("orchestrator.config.autonomy")}</span>
              <div class="task-autonomy">
                <For each={AUTONOMIES}>
                  {(a) => (
                    <button
                      classList={{ on: config().autonomy === a, danger: a === "bypass" }}
                      disabled={!draft()}
                      title={t(`orchestrator.autonomy.${a}`)}
                      onClick={() => update({ autonomy: a })}
                    >
                      {t(`tasks.autonomy.${a}`)}
                    </button>
                  )}
                </For>
              </div>
            </div>
            <div class="task-field graph-planner-model">
              <span>{t("orchestrator.planner")}</span>
              <span>{config().plannerModel}</span>
            </div>
          </div>
        </header>
        <div class="graph-body">
          <Canvas
            graphId={props.id}
            nodes={g().nodes}
            status={g().status}
            editing={editing()}
            invalid={invalid()}
            selected={selected()}
            onSelect={setSelected}
            defaultModel={config().agentModel}
            objective={g().objective}
            onLink={link}
            onUnlink={unlink}
            onDeleteNode={(id) => void deleteNode(id)}
            register={(c) => (canvas = c)}
          />
          <Show when={node()}>
            {(n) => (
              <Show
                when={editing() && nodeEditable(g().status, n().state)}
                fallback={<NodeDetails graph={props.id} node={n()} onClose={() => setSelected(null)} />}
              >
                <GraphNodeForm
                  graph={props.id}
                  node={n()}
                  defaultModel={config().agentModel}
                  onDuplicate={() => duplicate(n().id)}
                  onDelete={() => void deleteNode(n().id)}
                  onClose={() => setSelected(null)}
                />
              </Show>
            )}
          </Show>
        </div>
      </div>
    </Show>
  );
}
