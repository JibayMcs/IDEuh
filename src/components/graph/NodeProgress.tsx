import { For, Show } from "solid-js";
import { ACTIVE_STATES, type GraphNode, type NodeState } from "../../lib/api";
import { nowSecs } from "../../lib/clock";
import { formatClock, formatDuration } from "../../lib/format";
import { t } from "../../lib/i18n";

/** Étapes d'un nœud agent, dans l'ordre : agent, vérifications, relecture, intégration. */
const AGENT_STEPS: { id: string; states: NodeState[] }[] = [
  { id: "agent", states: ["running", "repairing"] },
  { id: "verify", states: ["verifying"] },
  { id: "review", states: ["reviewing"] },
  { id: "integrate", states: ["queued", "integrating"] },
];

/** Étape en cours (indice), ou -1 avant le départ, ou le nombre d'étapes une fois intégré. */
export function stepOf(node: Pick<GraphNode, "kind" | "state">): number {
  if (node.state === "merged" || node.state === "skipped" || node.state === "escalated") return AGENT_STEPS.length;
  return AGENT_STEPS.findIndex((s) => s.states.includes(node.state));
}

/**
 * Avancement d'un nœud : barre par étapes pour un agent (l'étape en cours s'anime), barre
 * simple pour les autres. Pas de pourcentage : un agent ne sait pas où il en est.
 */
export function NodeProgress(props: { node: GraphNode }) {
  const n = () => props.node;
  const step = () => stepOf(n());
  const segment = (i: number) => {
    if (n().state === "skipped") return "skipped";
    if (n().state === "blocked" || n().state === "failed") return i <= Math.max(0, step()) ? "stopped" : "";
    return i < step() ? "done" : i === step() ? "current" : "";
  };
  return (
    <Show
      when={n().kind === "agent"}
      fallback={
        <div
          class="node-progress single"
          classList={{
            current: ACTIVE_STATES.includes(n().state),
            done: n().state === "merged",
            stopped: n().state === "blocked" || n().state === "failed",
            skipped: n().state === "skipped",
          }}
        >
          <span />
        </div>
      }
    >
      <div class="node-progress">
        <For each={AGENT_STEPS}>{(s, i) => <span class={segment(i())} title={t(`orchestrator.steps.${s.id}`)} />}</For>
      </div>
    </Show>
  );
}

/** Temps passé dans l'état actuel, pour un nœud qui tourne ou qui attend : « 2 min 05 s »
 *  (« 2:05 » en version courte, pour les cartes). */
export function nodeTimer(node: Pick<GraphNode, "state" | "since">, short = false): string | null {
  const waiting = ACTIVE_STATES.includes(node.state) || node.state === "blocked";
  if (!waiting || !node.since) return null;
  const secs = nowSecs() - node.since;
  return short ? formatClock(secs) : formatDuration(secs);
}
