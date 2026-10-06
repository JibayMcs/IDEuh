import { createEffect, createMemo, createResource, createSignal, For, on, onCleanup, onMount, Show } from "solid-js";
import { api, type Autonomy, type GraphNode, type NodeKind } from "../lib/api";
import { edgePath, layoutGraph, MERGE, NODE_H, NODE_W, OBJECTIVE } from "../lib/graphLayout";
import { locale, t } from "../lib/i18n";
import {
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

/** Carte d'un nœud de tâche. */
function NodeCard(props: {
  graph: number;
  node: GraphNode;
  selected: boolean;
  onSelect: () => void;
  defaultModel: string;
}) {
  const n = () => props.node;
  const live = () => (ACTIVE.includes(n().state) ? nodeActivity(props.graph, n().id) : undefined);
  return (
    <div
      class={`graph-node kind-${n().kind} state-${n().state} risk-${n().risk}`}
      classList={{ selected: props.selected }}
      onPointerDown={(e) => e.stopPropagation()}
      onClick={props.onSelect}
      title={n().goal}
    >
      <div class="graph-node-head">
        <span class="graph-node-icon">{KIND_ICON[n().kind]}</span>
        <span class="graph-node-id">{n().id}</span>
        <span class={`graph-state state-${n().state}`}>{t(`orchestrator.state.${n().state}`)}</span>
      </div>
      <div class="graph-node-title">{n().title}</div>
      <Show when={live()}>
        <div class="graph-node-activity" title={live()}>
          <span class="spin" /> {live()}
        </div>
      </Show>
      <div class="graph-node-foot">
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
    </div>
  );
}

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

/** Zone du graphe : déplacement au glisser, zoom à la molette, « Ajuster » pour tout voir. */
function Canvas(props: {
  graphId: number;
  nodes: GraphNode[];
  selected: string | null;
  onSelect: (id: string | null) => void;
  defaultModel: string;
  objective: string;
}) {
  let host!: HTMLDivElement;
  const layout = createMemo(() => layoutGraph(props.nodes.map((n) => ({ id: n.id, depends: n.depends }))));
  const [view, setView] = createSignal({ x: 24, y: 24, z: 1 });
  const byId = createMemo(() => new Map(props.nodes.map((n) => [n.id, n])));

  /** Tout afficher si possible ; sinon un zoom lisible, calé à gauche (le reste au glisser). */
  const fit = () => {
    const l = layout();
    const w = host.clientWidth - 48;
    const h = host.clientHeight - 48;
    if (w <= 0 || h <= 0) return;
    const z = Math.max(0.7, Math.min(1, w / l.width, h / l.height));
    const x = l.width * z <= w ? (host.clientWidth - l.width * z) / 2 : 24;
    const y = l.height * z <= h ? (host.clientHeight - l.height * z) / 2 : 24;
    setView({ z, x, y });
  };
  onMount(() => requestAnimationFrame(fit));
  createEffect(
    on(
      () => props.nodes.length,
      () => requestAnimationFrame(fit),
      { defer: true },
    ),
  );

  const onPointerDown = (e: PointerEvent) => {
    if (e.button !== 0) return;
    const start = { x: e.clientX, y: e.clientY, v: view() };
    let moved = false;
    const move = (ev: PointerEvent) => {
      moved = true;
      setView({ ...start.v, x: start.v.x + ev.clientX - start.x, y: start.v.y + ev.clientY - start.y });
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      if (!moved) props.onSelect(null);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };
  const onWheel = (e: WheelEvent) => {
    e.preventDefault();
    const r = host.getBoundingClientRect();
    const v = view();
    const z = Math.min(2, Math.max(0.25, v.z * (e.deltaY < 0 ? 1.1 : 1 / 1.1)));
    const px = e.clientX - r.left;
    const py = e.clientY - r.top;
    setView({ z, x: px - ((px - v.x) * z) / v.z, y: py - ((py - v.y) * z) / v.z });
  };

  return (
    <div class="graph-canvas" ref={host} onPointerDown={onPointerDown} onWheel={onWheel}>
      <div class="graph-world" style={{ transform: `translate(${view().x}px, ${view().y}px) scale(${view().z})` }}>
        <svg class="graph-edges" width={layout().width} height={layout().height}>
          <For each={layout().edges}>
            {(e) => {
              const a = () => layout().nodes.get(e.from)!;
              const b = () => layout().nodes.get(e.to)!;
              const done = () => byId().get(e.from)?.state === "merged";
              return <path d={edgePath(a(), b())} classList={{ done: done() }} />;
            }}
          </For>
        </svg>
        <For each={[...layout().nodes.values()]}>
          {(p) => (
            <div
              class="graph-slot"
              style={{ left: `${p.x}px`, top: `${p.y}px`, width: `${NODE_W}px`, height: `${NODE_H}px` }}
            >
              <Show
                when={byId().get(p.id)}
                fallback={
                  <div class="graph-node graph-endpoint" onPointerDown={(e) => e.stopPropagation()}>
                    <div class="graph-node-head">
                      <span class="graph-node-icon">{p.id === OBJECTIVE ? "◎" : "⤵"}</span>
                      <span class="graph-node-id">
                        {p.id === MERGE ? t("orchestrator.merge") : t("orchestrator.objective")}
                      </span>
                    </div>
                    <div class="graph-node-title" title={props.objective}>
                      {p.id === MERGE ? t("orchestrator.mergeHint") : props.objective}
                    </div>
                  </div>
                }
              >
                {(node) => (
                  <NodeCard
                    graph={props.graphId}
                    node={node()}
                    selected={props.selected === node().id}
                    onSelect={() => props.onSelect(node().id)}
                    defaultModel={props.defaultModel}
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

/** Onglet d'un graphe : en-tête d'approbation (réglages du run), graphe, détail du nœud. */
export default function GraphView(props: { id: number }) {
  const data = () => graphs[props.id];
  const [selected, setSelected] = createSignal<string | null>(null);
  const [feedback, setFeedback] = createSignal<string | null>(null);
  onMount(() => !data() && void loadGraph(props.id));
  const [clock, setClock] = createSignal(Date.now());
  const tick = setInterval(() => setClock(Date.now()), 30_000);
  onCleanup(() => clearInterval(tick));
  const g = () => data()!.graph;
  const config = () => g().config;
  const update = (patch: Partial<ReturnType<typeof config>>) => setGraphConfig(props.id, { ...config(), ...patch });
  const draft = () => g().status === "draft";
  const node = () => g().nodes.find((n) => n.id === selected());

  return (
    <Show when={data()} fallback={<div class="editor-placeholder">{t("editor.loading")}</div>}>
      <div class="graph-view">
        <header class="graph-header">
          <div class="graph-title-row">
            <strong class="graph-title">{g().title}</strong>
            <span class={`graph-status status-${g().status}`}>{t(`orchestrator.status.${g().status}`)}</span>
            <span class="tree-dim" title={new Date(g().createdAt * 1000).toLocaleString(locale())}>
              {t("orchestrator.createdAgo", { ago: relativeTime(g().createdAt, clock()) })}
            </span>
            <span class="spacer" />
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
            <Show when={g().status !== "running"}>
              <button class="danger-btn" onClick={() => void deleteGraph(props.id)}>
                {t("common.actions.delete")}
              </button>
            </Show>
          </div>
          <Show when={g().message}>
            <div class="banner">{g().message}</div>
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
          <details class="graph-objective">
            <summary>{t("orchestrator.objective")}</summary>
            <div>{g().objective}</div>
          </details>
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
            selected={selected()}
            onSelect={setSelected}
            defaultModel={config().agentModel}
            objective={g().objective}
          />
          <Show when={node()}>
            {(n) => <NodeDetails graph={props.id} node={n()} onClose={() => setSelected(null)} />}
          </Show>
        </div>
      </div>
    </Show>
  );
}
