import { createResource, For, Show } from "solid-js";
import { api } from "../../lib/api";
import { formatCost, formatDuration, formatTokens } from "../../lib/format";
import { t } from "../../lib/i18n";
import { nowSecs } from "../../lib/clock";
import { ACTIVE_STATES } from "../../lib/api";
import { graphs } from "../../lib/orchestrator";
import { state } from "../../lib/store";
import { settings } from "../../lib/settings";

/** Statistiques d'un graphe : temps d'exécution, coût, jetons, puis le détail par nœud.
 *  Rechargées à chaque changement d'état et toutes les 10 s pendant l'exécution ; les durées
 *  avancent à la seconde entre deux chargements. */
export default function GraphStats(props: { id: number }) {
  const costs = () => settings.appearance.showCosts;
  const running = () => graphs[props.id]?.graph.status === "running";
  const version = () => {
    const g = graphs[props.id]?.graph;
    const tick = running() ? Math.floor(nowSecs() / 10) : 0;
    return g && `${props.id}:${g.status}:${g.nodes.map((n) => n.state + n.attempts).join(",")}:${tick}`;
  };
  const [stats] = createResource(version, () => {
    const root = state.project?.root;
    return root ? api.graphStats(root, props.id) : undefined;
  });
  /** Secondes écoulées depuis le calcul des statistiques (graphe en cours). */
  const elapsed = () => {
    const at = stats()?.at;
    return running() && at ? Math.max(0, nowSecs() - at) : 0;
  };
  const nodeActive = (id: string) =>
    ACTIVE_STATES.includes(graphs[props.id]?.graph.nodes.find((n) => n.id === id)?.state ?? "pending");
  const title = (id: string) => graphs[props.id]?.graph.nodes.find((n) => n.id === id)?.title ?? id;
  return (
    <details class="graph-stats">
      <summary>
        {t("orchestrator.stats.title")}
        <Show when={stats()}>
          {(s) => (
            <span class="tree-dim">
              {" "}
              · {formatDuration(s().runningSecs + elapsed())}
              <Show when={costs()}> · {formatCost(s().costUsd)}</Show>
            </span>
          )}
        </Show>
      </summary>
      <Show when={stats()}>
        {(s) => (
          <Show when={s().calls > 0} fallback={<div class="tree-dim">{t("orchestrator.stats.none")}</div>}>
            <div class="graph-stats-totals">
              <span>
                {t("orchestrator.stats.running")} <strong>{formatDuration(s().runningSecs + elapsed())}</strong>
              </span>
              <Show when={costs()}>
                <span title={t("orchestrator.stats.costHint")}>
                  {t("orchestrator.stats.cost")} <strong>{formatCost(s().costUsd)}</strong>
                  <Show when={s().plannerCostUsd > 0}>
                    <span class="tree-dim">
                      {" "}
                      ({t("orchestrator.stats.planner", { cost: formatCost(s().plannerCostUsd) })})
                    </span>
                  </Show>
                </span>
              </Show>
              <span>{t("orchestrator.stats.calls", { count: s().calls })}</span>
              <Show when={costs()}>
                <span>
                  {t("orchestrator.stats.tokens")} {formatTokens(s().inputTokens)} / {formatTokens(s().outputTokens)}
                </span>
              </Show>
            </div>
            <table class="graph-stats-table">
              <thead>
                <tr>
                  <th>{t("orchestrator.stats.node")}</th>
                  <th>{t("orchestrator.stats.time")}</th>
                  <th />
                  <Show when={costs()}>
                    <th>{t("orchestrator.stats.cost")}</th>
                    <th>{t("orchestrator.stats.tokens")}</th>
                  </Show>
                </tr>
              </thead>
              <tbody>
                <For each={s().nodes}>
                  {(n) => (
                    <tr>
                      <td>{title(n.nodeId)}</td>
                      <td>{formatDuration(n.activeSecs + (nodeActive(n.nodeId) ? elapsed() : 0))}</td>
                      <td>
                        {t("orchestrator.stats.calls", { count: n.calls })}
                        <Show when={n.interrupted > 0}>
                          <span class="tree-dim">
                            {" "}
                            · {t("orchestrator.stats.interrupted", { count: n.interrupted })}
                          </span>
                        </Show>
                      </td>
                      <Show when={costs()}>
                        <td>{n.costUsd > 0 ? formatCost(n.costUsd) : "-"}</td>
                        <td>
                          {formatTokens(n.inputTokens)} / {formatTokens(n.outputTokens)}
                        </td>
                      </Show>
                    </tr>
                  )}
                </For>
              </tbody>
            </table>
          </Show>
        )}
      </Show>
    </details>
  );
}
