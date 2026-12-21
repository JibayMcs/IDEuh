import { createEffect, For, on, onCleanup, Show } from "solid-js";
import { createStore, reconcile } from "solid-js/store";
import { ACTIVE_STATES, api, type GraphNode } from "../../lib/api";
import { nowSecs } from "../../lib/clock";
import { formatClock } from "../../lib/format";
import { t } from "../../lib/i18n";
import { type LiveGate, type LivePhase, parseLive } from "../../lib/liveChecks";
import { state } from "../../lib/store";
import { Check, CircleX } from "../Icon";

/** Nœuds dont les vérifications ont un journal : agents, jalons, tests, commandes. */
export const hasChecks = (node: GraphNode) => ["agent", "check", "test", "shell"].includes(node.kind);

/** Étapes gardées à l'écran (les plus récentes). */
const SHOWN_PHASES = 8;

/**
 * Ce qui se passe après le travail de l'agent : vérifications (chaque gate, son état, sa durée
 * et sa sortie en direct), réparations, relecture, file d'intégration et intégration dans le
 * run. Relu chaque seconde tant que le nœud est en cours, une fois sinon.
 */
export default function NodeChecks(props: { graph: number; node: GraphNode }) {
  // Mis à jour sur place (étapes et gates reconnues par leur rang) : les sections dépliées
  // à la main et le défilement des sorties survivent au rafraîchissement.
  const [live, setLive] = createStore<{ phases: LivePhase[] }>({ phases: [] });
  const phases = () => live.phases;
  const active = () => ACTIVE_STATES.includes(props.node.state);
  let timer: number | undefined;
  let last = "";
  const load = async () => {
    const root = state.project?.root;
    if (!root) return;
    const text = await api.graphNodeLive(root, props.graph, props.node.id).catch(() => "");
    // Journal inchangé : rien à redessiner.
    if (text !== last) {
      last = text;
      setLive("phases", reconcile(parseLive(text).slice(-SHOWN_PHASES), { merge: true }));
    }
  };
  createEffect(
    on(
      () => [props.node.id, active()] as const,
      ([, running]) => {
        clearInterval(timer);
        last = "";
        void load();
        if (running) timer = window.setInterval(() => void load(), 1000);
      },
    ),
  );
  onCleanup(() => clearInterval(timer));

  const phaseLabel = (kind: string) => {
    const [k, detail] = kind.split(/:(.*)/s);
    return t(`orchestrator.checks.phase.${k}`, { branch: detail ?? "" });
  };
  const time = (ms: number) => (ms ? new Date(ms).toLocaleTimeString() : "");
  /** Dernière gate du journal encore sans fin, nœud en cours : elle tourne. */
  const running = (p: LivePhase, g: LiveGate) =>
    active() && g.end === undefined && p === phases()[phases().length - 1] && g === p.gates[p.gates.length - 1];
  const duration = (p: LivePhase, g: LiveGate) =>
    g.ms !== undefined
      ? formatClock(g.ms / 1000)
      : running(p, g)
        ? formatClock(nowSecs() - g.start / 1000)
        : t("orchestrator.checks.interrupted");

  /** Processus de la gate (PID, scope ou groupe) et état de son nettoyage. */
  const processTitle = (g: LiveGate) => {
    if (g.pid === undefined) return undefined;
    const where = g.scope
      ? t("orchestrator.checks.scope", { pid: g.pid, scope: g.scope })
      : t("orchestrator.checks.group", { pid: g.pid });
    if (g.cleanupConfirmed === undefined) return where;
    return `${where}\n${t(g.cleanupConfirmed ? "orchestrator.checks.cleaned" : "orchestrator.checks.notCleaned")}`;
  };

  return (
    <div class="node-checks">
      <For each={phases()} fallback={<div class="tree-dim chat-empty">{t("orchestrator.checks.empty")}</div>}>
        {(p) => (
          <section class="checks-phase">
            <div class="checks-phase-head">
              <span>{phaseLabel(p.kind)}</span>
              <span class="tree-dim">{time(p.at)}</span>
            </div>
            <For each={p.notes}>
              {(note) => (
                <div class="checks-note" classList={{ warn: note.kind === "conflict" }}>
                  {t(`orchestrator.checks.note.${note.kind}`, {
                    gate: note.gate ?? "",
                    resource: note.resource ?? "",
                    holders: note.resource ?? "",
                  })}
                  <Show when={note.detail}>
                    <pre>{note.detail}</pre>
                  </Show>
                </div>
              )}
            </For>
            <For each={p.gates}>
              {(g) => (
                <details
                  class="checks-gate"
                  classList={{ failed: g.passed === false, running: running(p, g) }}
                  open={running(p, g) || g.passed === false}
                >
                  <summary>
                    <span class="checks-icon">
                      <Show when={!running(p, g)} fallback={<span class="spin" />}>
                        <Show when={g.passed} fallback={<CircleX size={13} />}>
                          <Check size={13} />
                        </Show>
                      </Show>
                    </span>
                    <span class="checks-name">{g.name}</span>
                    <span class="checks-command tree-dim" title={processTitle(g)}>
                      {g.command}
                    </span>
                    <Show when={g.cause && !["passed", "failed"].includes(g.cause)}>
                      <span class="gate-env">{t(`tasks.verify.cause.${g.cause}`)}</span>
                    </Show>
                    <Show when={g.code !== undefined && g.code !== null && !g.passed}>
                      <span class="tree-dim">{t("orchestrator.checks.code", { code: g.code! })}</span>
                    </Show>
                    <span class="checks-time tree-dim">{duration(p, g)}</span>
                  </summary>
                  <Show when={g.error || g.output}>
                    {/* Sortie en cours : on suit la fin tant qu'on n'est pas remonté. */}
                    <pre
                      class="checks-output"
                      ref={(el) =>
                        createEffect(
                          on(
                            () => g.output,
                            () => {
                              if (el.scrollHeight - el.scrollTop - el.clientHeight < 40 || running(p, g))
                                el.scrollTop = el.scrollHeight;
                            },
                          ),
                        )
                      }
                    >
                      {g.error || g.output}
                    </pre>
                  </Show>
                </details>
              )}
            </For>
          </section>
        )}
      </For>
    </div>
  );
}
