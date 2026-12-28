import { createEffect, createSignal, For, on, Show } from "solid-js";
import { createStore } from "solid-js/store";
import type { GraphNode } from "../../lib/api";
import { t } from "../../lib/i18n";
import { decisionActions, hasReport, type NodeActionId } from "../../lib/nodeActions";
import { defaultChoice, fixMode, fixRequest, type FindingChoice } from "../../lib/nodeFix";
import { fixNode, instructNode, nodeAction, resetNode } from "../../lib/orchestrator";
import { runOf } from "../../lib/tasks";
import { readOnly } from "../../lib/lease";
import { openRunReview } from "../RunReview";

const SEVERITY = { blocker: "BLOQUANT", major: "MAJEUR", minor: "mineur" } as const;
const severityLabel = (s: keyof typeof SEVERITY | "external") =>
  s === "external" ? t("orchestrator.fix.external") : SEVERITY[s];

/** Points de la relecture : corriger, écarter (avec une raison) ou laisser. */
function Findings(props: {
  node: GraphNode;
  choices: FindingChoice[];
  reasons: string[];
  setChoice: (i: number, c: FindingChoice) => void;
  setReason: (i: number, r: string) => void;
}) {
  return (
    <div class="node-findings">
      <For each={props.node.review?.findings ?? []}>
        {(f, i) => (
          <div class="node-finding" classList={{ [`sev-${f.severity}`]: true, off: props.choices[i()] !== "fix" }}>
            <div class="node-finding-head">
              <span class={`finding-sev sev-${f.severity}`}>{severityLabel(f.severity)}</span>
              <span class="node-finding-title">{f.title}</span>
              <select
                value={props.choices[i()]}
                onChange={(e) => props.setChoice(i(), e.currentTarget.value as FindingChoice)}
                title={t("orchestrator.fix.choiceHint")}
              >
                <option value="fix">{t("orchestrator.fix.choice.fix")}</option>
                <option value="dismiss">{t("orchestrator.fix.choice.dismiss")}</option>
                <option value="leave">{t("orchestrator.fix.choice.leave")}</option>
              </select>
            </div>
            <div class="tree-dim node-finding-at">{f.line ? `${f.file}:${f.line}` : f.file}</div>
            <div class="node-finding-detail">{f.detail}</div>
            <Show when={props.choices[i()] === "dismiss"}>
              <input
                class="node-finding-reason"
                placeholder={t("orchestrator.fix.reasonPlaceholder")}
                value={props.reasons[i()] ?? ""}
                onInput={(e) => props.setReason(i(), e.currentTarget.value)}
              />
            </Show>
          </div>
        )}
      </For>
    </div>
  );
}

/**
 * Nœud qui attend l'utilisateur (« à vous ») ou refusé : ce qu'il peut faire, expliqué, et
 * les actions qui font avancer le graphe (corriger, écarter, consigne à l'agent…).
 */
export default function NodeActions(props: { graph: number; node: GraphNode }) {
  const n = () => props.node;
  const [store, setStore] = createStore<{ choices: FindingChoice[]; reasons: string[] }>({ choices: [], reasons: [] });
  const [instruction, setInstruction] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  // Nouveau nœud ou nouvelle relecture : choix par défaut.
  createEffect(
    on(
      () => [n().id, n().review] as const,
      () => {
        setStore({ choices: (n().review?.findings ?? []).map(defaultChoice), reasons: [] });
        setInstruction("");
      },
    ),
  );

  const blocked = () => n().state === "blocked";
  const failed = () => n().state === "failed";
  const kind = () => n().kind;
  const request = () => fixRequest(store.choices, store.reasons, instruction());
  const mode = () => fixMode(request(), hasReport(n()));
  // Règles dans lib/nodeActions (testées).
  const actions = () => new Set(decisionActions(n(), { run: !!runOf(n().repo ?? "") }));
  const has = (a: NodeActionId) => actions().has(a);

  const run = async (action: () => Promise<boolean>) => {
    setBusy(true);
    try {
      if (await action()) setInstruction("");
    } finally {
      setBusy(false);
    }
  };
  const fix = () => void run(() => fixNode(props.graph, n().id, request()));
  const instruct = () => void run(() => instructNode(props.graph, n().id, instruction()));

  const help = () => {
    if (failed()) return t("orchestrator.help.failed");
    if (!blocked()) return "";
    switch (kind()) {
      case "review":
        return n().review?.findings.length ? t("orchestrator.help.review") : t("orchestrator.help.other");
      case "check":
      case "test":
      case "shell":
        return t("orchestrator.help.check");
      case "agent":
        return t("orchestrator.help.agent");
      case "approval":
        return t("orchestrator.help.approval");
      case "human":
        return t("orchestrator.help.human");
      default:
        return t("orchestrator.help.other");
    }
  };

  return (
    <Show when={blocked() || failed()}>
      <fieldset class="ro-fieldset" disabled={readOnly()}>
        <div class="node-help">
          <div class="node-help-title">{t("orchestrator.help.title")}</div>
          <div>{help()}</div>
        </div>
        <Show when={blocked() && kind() === "review" && n().review?.findings.length}>
          <Findings
            node={n()}
            choices={store.choices}
            reasons={store.reasons}
            setChoice={(i, c) => setStore("choices", i, c)}
            setReason={(i, r) => setStore("reasons", i, r)}
          />
        </Show>
        <Show when={has("fix") || has("instruct")}>
          <textarea
            class="node-instruction"
            rows={3}
            placeholder={
              kind() === "agent"
                ? t("orchestrator.fix.agentPlaceholder")
                : kind() === "review"
                  ? t("orchestrator.fix.extraPlaceholder")
                  : t("orchestrator.fix.instructionPlaceholder")
            }
            value={instruction()}
            onInput={(e) => setInstruction(e.currentTarget.value)}
          />
        </Show>
        <div class="verify-actions">
          <Show when={has("fix")}>
            <button
              class="primary"
              disabled={busy() || mode() === "none"}
              title={t("orchestrator.fix.fixHint")}
              onClick={fix}
            >
              {mode() === "rerun"
                ? t(kind() === "review" ? "orchestrator.fix.validate" : "orchestrator.fix.rerun")
                : kind() === "review"
                  ? t("orchestrator.fix.fixCount", { count: request().findings.length })
                  : t("orchestrator.fix.fix")}
            </button>
          </Show>
          <Show when={has("instruct")}>
            <button
              class="primary"
              disabled={busy() || !instruction().trim()}
              title={t("orchestrator.fix.sendHint")}
              onClick={instruct}
            >
              {t("orchestrator.fix.send")}
            </button>
          </Show>
          <Show when={has("done")}>
            <button class="primary" onClick={() => void nodeAction(props.graph, n().id, "done")}>
              {t("orchestrator.node.done")}
            </button>
          </Show>
          <Show when={has("approve")}>
            <button onClick={() => void nodeAction(props.graph, n().id, "done")}>
              {t("orchestrator.node.approve")}
            </button>
          </Show>
          <Show when={has("seeChanges")}>
            <button onClick={() => openRunReview(n().repo ?? "")}>{t("orchestrator.node.seeChanges")}</button>
          </Show>
          <Show when={has("retry")}>
            <button
              onClick={() => void nodeAction(props.graph, n().id, "retry")}
              title={kind() === "agent" ? t("orchestrator.node.recheckHint") : t("orchestrator.node.retryHint")}
            >
              {kind() === "agent" ? t("orchestrator.node.recheck") : t("orchestrator.node.retry")}
            </button>
          </Show>
          <Show when={has("reset")}>
            <button onClick={() => void resetNode(props.graph, n().id)} title={t("orchestrator.node.resetHint")}>
              {t("orchestrator.node.reset")}
            </button>
          </Show>
          <Show when={has("markDone")}>
            <button
              onClick={() => void nodeAction(props.graph, n().id, "done")}
              title={t("orchestrator.node.doneHint")}
            >
              {t("orchestrator.node.markDone")}
            </button>
          </Show>
          <Show when={has("cancelClimb")}>
            <button
              onClick={() => void nodeAction(props.graph, n().id, "cancel_climb")}
              title={t("orchestrator.node.cancelClimbHint")}
            >
              {t("orchestrator.node.cancelClimb")}
            </button>
          </Show>
          <Show when={has("skip")}>
            <button
              onClick={() => void nodeAction(props.graph, n().id, "skip")}
              title={t("orchestrator.node.skipHint")}
            >
              {t("orchestrator.node.skip")}
            </button>
          </Show>
        </div>
      </fieldset>
    </Show>
  );
}
