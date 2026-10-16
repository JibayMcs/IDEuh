import { createEffect, For, Show } from "solid-js";
import {
  EXECUTORS,
  modelSuggestions,
  type Executor,
  type GraphConfig,
  type GraphNode,
  type NodeKind,
} from "../lib/api";
import { agentExecutor, agentModel, formatLocks, parseLocks, removeLink, type EditNode } from "../lib/graphEdit";
import { t } from "../lib/i18n";
import { editNodes } from "../lib/orchestrator";
import { Close } from "./Icon";
import ChoiceField from "./ChoiceField";
import { RepoSelect } from "./RepoSelect";
import { settings } from "../lib/settings";
import { rungLabel } from "./graph/Canvas";
import { multiRepo } from "../lib/store";

export const NODE_KINDS: NodeKind[] = [
  "agent",
  "explore",
  "shell",
  "check",
  "test",
  "review",
  "approval",
  "human",
  "notify",
];

/** Une valeur par ligne, lignes vides ignorées. */
const toLines = (v: string) =>
  v
    .split("\n")
    .map((l) => l.trim())
    .filter(Boolean);

/**
 * Zone de texte éditée ligne à ligne. Le texte n'est réécrit que s'il diffère vraiment de ce
 * qui est tapé, sinon la ligne vide qu'on vient d'ouvrir disparaîtrait.
 */
function LinesInput(props: {
  value: string;
  parse: (text: string) => unknown;
  same: (text: string) => boolean;
  onChange: (text: string) => void;
  rows?: number;
  placeholder?: string;
}) {
  let el!: HTMLTextAreaElement;
  createEffect(() => {
    const v = props.value;
    if (!props.same(el.value)) el.value = v;
  });
  return (
    <textarea
      ref={el}
      class="graph-form-lines"
      rows={props.rows ?? 3}
      placeholder={props.placeholder}
      onInput={(e) => props.onChange(e.currentTarget.value)}
    />
  );
}

/** Formulaire d'un nœud modifiable : les changements sont appliqués et enregistrés aussitôt. */
export default function GraphNodeForm(props: {
  graph: number;
  node: GraphNode;
  config: GraphConfig;
  onDuplicate: () => void;
  onDelete: () => void;
  onClose: () => void;
}) {
  const n = () => props.node;
  const shared = () => t("orchestrator.lock.shared");
  const set = (patch: Partial<EditNode>) =>
    editNodes(props.graph, (nodes) => nodes.map((x) => (x.id === n().id ? { ...x, ...patch } : x)));
  const lines = (key: "checks" | "acceptance" | "paths") => ({
    value: n()[key].join("\n"),
    parse: toLines,
    same: (text: string) => JSON.stringify(toLines(text)) === JSON.stringify(n()[key]),
    onChange: (text: string) => set({ [key]: toLines(text) }),
  });
  const has = (...kinds: NodeKind[]) => kinds.includes(n().kind);
  /** Échelle de l'assistant du nœud (palier de départ). */
  const ladder = () => {
    const x = agentExecutor(n(), props.config);
    return x === "claude" ? settings.assistants.claudeLadder : x === "codex" ? settings.assistants.codexLadder : [];
  };

  return (
    <aside class="graph-details graph-form">
      <div class="graph-details-head">
        <strong>{t("orchestrator.form.title", { id: n().id })}</strong>
        <span class="spacer" />
        <button class="icon-btn" onClick={props.onClose}>
          <Close />
        </button>
      </div>

      <label class="graph-form-field">
        <span>{t("orchestrator.form.name")}</span>
        <input value={n().title} onInput={(e) => set({ title: e.currentTarget.value })} />
      </label>
      <label class="graph-form-field">
        <span>{t("orchestrator.form.kind")}</span>
        <select
          value={n().kind}
          onChange={(e) => {
            const kind = e.currentTarget.value as NodeKind;
            set({ kind, command: kind === "shell" ? (n().command ?? "") : n().command });
          }}
        >
          <For each={NODE_KINDS}>{(k) => <option value={k}>{t(`orchestrator.kind.${k}`)}</option>}</For>
        </select>
        <span class="tree-dim graph-form-hint">{t(`orchestrator.kindHint.${n().kind}`)}</span>
      </label>
      <Show when={multiRepo() && !has("human", "approval", "notify")}>
        <label class="graph-form-field" title={t("repos.nodeHint")}>
          <span>{t("repos.label")}</span>
          <RepoSelect value={n().repo ?? ""} onChange={(repo) => set({ repo })} />
        </label>
      </Show>
      <label class="graph-form-field">
        <span>{t(`orchestrator.goalLabel.${n().kind}`)}</span>
        <textarea rows={6} value={n().goal} onInput={(e) => set({ goal: e.currentTarget.value })} />
      </label>
      <Show when={has("shell")}>
        <label class="graph-form-field">
          <span>{t("orchestrator.detail.command")}</span>
          <input
            class="mono"
            value={n().command ?? ""}
            placeholder="npm install"
            onInput={(e) => set({ command: e.currentTarget.value })}
          />
        </label>
      </Show>
      <Show when={has("agent")}>
        <label class="graph-form-field" title={t("orchestrator.executor.hint")}>
          <span>{t("orchestrator.executor.label")}</span>
          <select
            value={n().executor ?? ""}
            onChange={(e) => set({ executor: (e.currentTarget.value || null) as Executor | null })}
          >
            <option value="">
              {t("orchestrator.executor.inherit", { name: t(`orchestrator.executor.${props.config.executor}`) })}
            </option>
            <For each={EXECUTORS}>{(x) => <option value={x}>{t(`orchestrator.executor.${x}`)}</option>}</For>
          </select>
        </label>
      </Show>
      <Show when={has("agent", "explore", "review")}>
        <label class="graph-form-field">
          <span>{t("orchestrator.form.model")}</span>
          <ChoiceField
            value={n().model ?? ""}
            options={modelSuggestions(has("agent") ? agentExecutor(n(), props.config) : "claude")}
            empty={t("orchestrator.form.inherited")}
            placeholder={
              has("review")
                ? t("orchestrator.form.reviewModel")
                : has("agent")
                  ? (agentModel({ model: null, executor: n().executor }, props.config) ??
                    t("orchestrator.executor.defaultModel"))
                  : props.config.agentModel
            }
            onChange={(v) => set({ model: v.trim() || null })}
          />
        </label>
        <Show
          when={n().model}
          fallback={
            <Show when={props.config.escalate && ladder().length > 1}>
              <label class="graph-form-field" title={t("orchestrator.form.tierHint")}>
                <span>{t("orchestrator.form.tier")}</span>
                <select
                  onChange={(e) => {
                    const v = parseInt(e.currentTarget.value, 10);
                    set({ tier: v > 0 ? v : null });
                  }}
                >
                  <For each={ladder().slice(0, -1)}>
                    {(r, i) => (
                      <option value={i()} selected={(n().tier ?? 0) === i()}>
                        {i() + 1}. {rungLabel(r)}
                      </option>
                    )}
                  </For>
                </select>
              </label>
            </Show>
          }
        >
          <label class="graph-form-field" title={t("orchestrator.form.effortHint")}>
            <span>{t("orchestrator.form.effort")}</span>
            <ChoiceField
              value={n().effort ?? ""}
              options={["low", "medium", "high", "xhigh", "max"]}
              empty={t("orchestrator.form.inherited")}
              onChange={(v) => set({ effort: v.trim() || null })}
            />
          </label>
        </Show>
      </Show>
      <Show when={has("agent", "check", "test")}>
        <label class="graph-form-field">
          <span>
            {has("check")
              ? t("orchestrator.form.checkCommands")
              : has("test")
                ? t("orchestrator.form.testCommands")
                : t("orchestrator.detail.checks")}
          </span>
          <LinesInput {...lines("checks")} placeholder={has("agent") ? "cargo build" : "dotnet test\ncargo test"} />
        </label>
      </Show>
      <Show when={has("agent")}>
        <label class="graph-form-field">
          <span>{t("orchestrator.detail.acceptance")}</span>
          <LinesInput {...lines("acceptance")} />
        </label>
        <label class="graph-form-field">
          <span>{t("orchestrator.detail.paths")}</span>
          <LinesInput {...lines("paths")} placeholder="src/lib/**" />
        </label>
      </Show>
      <label class="graph-form-field">
        <span>{t("orchestrator.detail.locks")}</span>
        <LinesInput
          value={formatLocks(n().locks, shared())}
          parse={(text) => parseLocks(text, shared())}
          same={(text) => JSON.stringify(parseLocks(text, shared())) === JSON.stringify(n().locks)}
          onChange={(text) => set({ locks: parseLocks(text, shared()) })}
          placeholder={`src/api/**\npackage.json (${shared()})`}
        />
        <span class="tree-dim graph-form-hint">{t("orchestrator.form.locksHint", { shared: shared() })}</span>
      </label>
      <label class="graph-form-field">
        <span>{t("orchestrator.form.risk")}</span>
        <select value={n().risk} onChange={(e) => set({ risk: e.currentTarget.value as GraphNode["risk"] })}>
          <For each={["low", "medium", "high"] as const}>
            {(r) => <option value={r}>{t(`orchestrator.risk.${r}`)}</option>}
          </For>
        </select>
      </label>
      <div class="graph-form-field">
        <span>{t("orchestrator.detail.depends")}</span>
        <div class="graph-form-deps">
          <For each={n().depends} fallback={<span class="tree-dim">{t("orchestrator.form.noDeps")}</span>}>
            {(d) => (
              <span class="graph-dep">
                <code>{d}</code>
                <button
                  class="icon-btn"
                  title={t("orchestrator.form.unlink")}
                  onClick={() => editNodes(props.graph, (nodes) => removeLink(nodes, d, n().id))}
                >
                  <Close />
                </button>
              </span>
            )}
          </For>
        </div>
        <span class="tree-dim graph-form-hint">{t("orchestrator.form.linkHint")}</span>
      </div>
      <div class="verify-actions">
        <button onClick={props.onDuplicate}>{t("orchestrator.form.duplicate")}</button>
        <button class="danger-btn" onClick={props.onDelete}>
          {t("orchestrator.form.delete")}
        </button>
      </div>
    </aside>
  );
}
