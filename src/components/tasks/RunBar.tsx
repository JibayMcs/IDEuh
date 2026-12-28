import { For, Show } from "solid-js";
import { formatCost } from "../../lib/format";
import { t } from "../../lib/i18n";
import { state } from "../../lib/store";
import { cancelRun, multiRepoLabel, resumeRun } from "../../lib/tasks";
import type { RunInfo } from "../../lib/api";
import { deleteGraph, graphTabId, openGraph, planning } from "../../lib/orchestrator";
import GraphId from "../graph/GraphId";
import { openRunReview } from "../RunReview";
import { showContextMenu } from "../ContextMenu";
import { ChevronDown, ChevronRight, Workflow } from "../Icon";
import { sectionOpen, setSectionOpen } from "../../lib/nodeView";
import { settings } from "../../lib/settings";
import { readOnly } from "../../lib/lease";

/** Graphes de l'orchestrateur : un clic ouvre le graphe dans l'éditeur. La liste se replie
 *  (choix mémorisé) sans toucher au run en cours affiché en dessous. */
export function GraphList() {
  const graphs = () => state.graphs.filter((g) => g.status !== "cancelled");
  const open = () => sectionOpen("tasks:graphs", true);
  const running = () => graphs().filter((g) => g.status === "running").length;
  /** Coût de tous les graphes de la liste (somme des tours de leurs agents). */
  const total = () => graphs().reduce((sum, g) => sum + g.costUsd, 0);
  return (
    <div class="graph-list">
      <Show when={graphs().length}>
        <div class="graph-list-head" onClick={() => setSectionOpen("tasks:graphs", !open())}>
          {open() ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
          <span>{t("orchestrator.list.title", { count: graphs().length })}</span>
          <Show when={!open() && running()}>
            <span class="graph-status status-running">{t("orchestrator.list.running", { count: running() })}</span>
          </Show>
          <Show when={settings.appearance.showCosts && total() > 0}>
            <span class="graph-list-total" title={t("orchestrator.list.totalHint")}>
              {t("orchestrator.list.total", { cost: formatCost(total()) })}
            </span>
          </Show>
        </div>
      </Show>
      <Show when={open() && planning()}>
        <div class="graph-list-row tree-dim">
          <span class="spin" /> {t("orchestrator.planningShort")}
        </div>
      </Show>
      <For each={open() ? graphs() : []}>
        {(g) => (
          <div
            class="graph-list-row"
            classList={{ active: state.activeTab === graphTabId(g.id) }}
            onClick={() => openGraph(g.id)}
            onContextMenu={(e) =>
              showContextMenu(e, [
                { label: t("common.actions.open"), action: () => openGraph(g.id) },
                {
                  label: t("common.actions.delete"),
                  danger: true,
                  disabled: readOnly(),
                  action: () => void deleteGraph(g.id),
                },
                {
                  label: t("orchestrator.deleteCleanup"),
                  danger: true,
                  disabled: g.status === "running" || readOnly(),
                  action: () => void deleteGraph(g.id, true),
                },
              ])
            }
          >
            <span class="tab-graph">
              <Workflow size={12} />
            </span>
            <GraphId id={g.id} />
            <span class="graph-list-title">{g.title}</span>
            <span class={`graph-status status-${g.status}`}>{t(`orchestrator.status.${g.status}`)}</span>
            <span class="tree-dim">
              {g.merged}/{g.nodes}
              <Show when={settings.appearance.showCosts && g.costUsd > 0}> · {formatCost(g.costUsd)}</Show>
            </span>
          </div>
        )}
      </For>
    </div>
  );
}

/** Liste des tâches dépliée ? (choix mémorisé, comme celle des graphes) */
export const tasksOpen = () => sectionOpen("tasks:list", true);

/** En-tête repliable de la liste des tâches : nombre de tâches, et celles qui attendent. */
export function TaskListHead() {
  const waiting = () => state.tasks.filter((x) => x.needsHuman).length;
  return (
    <div class="graph-list-head" onClick={() => setSectionOpen("tasks:list", !tasksOpen())}>
      {tasksOpen() ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
      <span>{t("tasks.list.title", { count: state.tasks.length })}</span>
      <Show when={!tasksOpen() && waiting()}>
        <span class="graph-status status-paused">{t("tasks.list.waiting", { count: waiting() })}</span>
      </Show>
    </div>
  );
}

/** Run d'intégration ouvert d'un dépôt : branche, avancement de la file, relecture et fusion. */
export function RunBar(props: { run: RunInfo }) {
  const run = () => props.run;
  const count = (...s: string[]) => run().items.filter((i) => s.includes(i.status)).length;
  return (
    <div class="run-bar">
      <div class="run-bar-head">
        <Show when={run().processing}>
          <span class="spin" />
        </Show>
        <span class="run-bar-title" title={run().worktree}>
          {multiRepoLabel(run().repo)}
          {t("tasks.run.bar", { branch: run().branch, target: run().target })}
        </span>
        <span class="tree-dim">
          {t("tasks.run.counts", {
            integrated: count("integrated"),
            queued: count("queued", "merging", "verifying"),
            problems: count("failed", "conflict", "blocked"),
          })}
        </span>
      </div>
      <div class="run-bar-actions">
        <Show when={run().processing}>
          <button disabled={readOnly()} onClick={cancelRun}>
            {t("tasks.run.stop")}
          </button>
        </Show>
        <Show when={!run().processing && count("queued")}>
          <button disabled={readOnly()} onClick={resumeRun}>
            {t("tasks.run.resume")}
          </button>
        </Show>
        <button class="primary" disabled={!count("integrated")} onClick={() => openRunReview(run().repo)}>
          {t("tasks.run.review")}
        </button>
      </div>
    </div>
  );
}
