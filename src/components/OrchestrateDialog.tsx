import { createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { t } from "../lib/i18n";
import {
  cancelPlanning,
  closeOrchestrate,
  createEmptyGraph,
  orchestrateOpen,
  planGraph,
  planning,
} from "../lib/orchestrator";
import { shortcutLabel, state } from "../lib/store";

const MODELS = ["opus", "sonnet", "haiku", "fable"];
const PLANNER_KEY = "ideuh.plannerModel";

/** Saisie des objectifs : le Planner en tire un graphe de tâches, à relire avant exécution. */
function Dialog() {
  const [objective, setObjective] = createSignal("");
  const [model, setModel] = createSignal(localStorage.getItem(PLANNER_KEY) ?? "opus");
  const [maxTasks, setMaxTasks] = createSignal(8);
  const [now, setNow] = createSignal(Date.now());
  const timer = window.setInterval(() => setNow(Date.now()), 1000);
  onCleanup(() => clearInterval(timer));

  const submit = async () => {
    if (!objective().trim() || planning()) return;
    localStorage.setItem(PLANNER_KEY, model());
    if (await planGraph(objective().trim(), model().trim() || "opus", maxTasks())) closeOrchestrate();
  };
  const onKey = (e: KeyboardEvent) => {
    if (e.key === "Escape") closeOrchestrate();
  };
  onMount(() => window.addEventListener("keydown", onKey));
  onCleanup(() => window.removeEventListener("keydown", onKey));
  const elapsed = () => Math.round((now() - (planning()?.since ?? now())) / 1000);

  return (
    <div class="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && closeOrchestrate()}>
      <div class="modal orchestrate">
        <header class="modal-header">
          <span>{t("orchestrator.dialogTitle")}</span>
          <button class="icon-btn" onClick={closeOrchestrate}>
            ×
          </button>
        </header>
        <div class="orchestrate-body">
          <p class="tree-dim">{t("orchestrator.intro")}</p>
          <textarea
            class="commit-message orchestrate-objective"
            placeholder={t("orchestrator.placeholder")}
            value={objective()}
            disabled={!!planning()}
            ref={(el) => requestAnimationFrame(() => el.focus())}
            onInput={(e) => setObjective(e.currentTarget.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && e.ctrlKey) {
                e.preventDefault();
                void submit();
              }
            }}
          />
          <div class="task-form-row">
            <label class="task-field" title={t("orchestrator.plannerHint")}>
              <span>{t("orchestrator.planner")}</span>
              <input list="planner-models" value={model()} onInput={(e) => setModel(e.currentTarget.value)} />
              <datalist id="planner-models">
                <For each={MODELS}>{(m) => <option value={m} />}</For>
              </datalist>
            </label>
            <label class="task-field">
              <span>{t("orchestrator.maxTasks")}</span>
              <input
                type="number"
                min="1"
                max="30"
                value={maxTasks()}
                onInput={(e) => setMaxTasks(Math.max(1, Math.min(30, parseInt(e.currentTarget.value, 10) || 8)))}
              />
            </label>
          </div>
          <Show when={planning()}>
            <div class="banner orchestrate-progress">
              <span class="spin" /> {t("orchestrator.planning", { seconds: elapsed() })}
              <span class="spacer" />
              <button onClick={cancelPlanning}>{t("common.actions.cancel")}</button>
            </div>
          </Show>
          <Show when={!state.git.isRepo}>
            <div class="banner">{t("tasks.noRepo")}</div>
          </Show>
        </div>
        <footer class="modal-footer">
          <span class="tree-dim">{t("orchestrator.background")}</span>
          <span class="spacer" />
          <button onClick={closeOrchestrate}>{t("common.actions.close")}</button>
          <button
            disabled={!!planning() || !state.git.isRepo}
            title={t("orchestrator.emptyHint")}
            onClick={() => {
              const text = objective().trim();
              closeOrchestrate();
              void createEmptyGraph(text.split("\n")[0].slice(0, 80), text);
            }}
          >
            {t("orchestrator.empty")}
          </button>
          <button
            class="primary"
            disabled={!objective().trim() || !!planning() || !state.git.isRepo}
            title={shortcutLabel("Ctrl+Enter")}
            onClick={() => void submit()}
          >
            {t("orchestrator.plan")}
          </button>
        </footer>
      </div>
    </div>
  );
}

export default function OrchestrateDialog() {
  return (
    <Show when={orchestrateOpen() && state.project}>
      <Dialog />
    </Show>
  );
}
