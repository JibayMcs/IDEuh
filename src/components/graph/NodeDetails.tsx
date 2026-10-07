import { createEffect, createResource, For, on, Show } from "solid-js";
import { ACTIVE_STATES, api, type GraphNode } from "../../lib/api";
import { t } from "../../lib/i18n";
import { nodeAction, nodeActivity } from "../../lib/orchestrator";
import { notify, state } from "../../lib/store";
import { focusTask, openTaskSession } from "../../lib/tasks";
import { openRunReview } from "../RunReview";
import { KIND_ICON } from "./kinds";
import { copyText } from "../../lib/clipboard";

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
      <details class="graph-log" open={ACTIVE_STATES.includes(props.node.state)}>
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
export default function NodeDetails(props: { graph: number; node: GraphNode; onClose: () => void }) {
  const n = () => props.node;
  const task = () => state.tasks.find((x) => x.id === n().taskId);
  const active = () => ACTIVE_STATES.includes(n().state);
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
            copyText(n().goal).then(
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
