import { modelSuggestions, type Executor } from "../lib/api";
import { settings } from "../lib/settings";
import ExecutorSelect from "./ExecutorSelect";
import { createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { t } from "../lib/i18n";
import {
  cancelPlanning,
  closeOrchestrate,
  createEmptyGraph,
  deleteTemplate,
  graphFromTemplate,
  orchestrateOpen,
  refreshTemplates,
  templates,
  planGraph,
  planning,
} from "../lib/orchestrator";
import { hasRepos, shortcutLabel, state } from "../lib/store";
import { KindIcon } from "./graph/kinds";
import { Close } from "./Icon";
import ChoiceField from "./ChoiceField";
import { readOnly } from "../lib/lease";
import LeaseBanner from "./LeaseBanner";

const PLANNER_KEY = "ideuh.plannerModel";

/** Saisie des objectifs : le Planner en tire un graphe de tâches, à relire avant exécution. */
function Dialog() {
  void refreshTemplates();
  const [objective, setObjective] = createSignal("");
  const [model, setModel] = createSignal(
    settings.assistants.planner === "claude" ? (localStorage.getItem(PLANNER_KEY) ?? "opus") : "",
  );
  const [maxTasks, setMaxTasks] = createSignal(8);
  // Assistants du Planner et des agents : ceux des préférences, modifiables pour ce graphe.
  const [plannerExecutor, setPlannerExecutor] = createSignal<Executor>(settings.assistants.planner);
  const [executor, setExecutor] = createSignal<Executor>(settings.assistants.agents);
  const [now, setNow] = createSignal(Date.now());
  const timer = window.setInterval(() => setNow(Date.now()), 1000);
  onCleanup(() => clearInterval(timer));

  const submit = async () => {
    if (!objective().trim() || planning() || readOnly()) return;
    if (plannerExecutor() === "claude") localStorage.setItem(PLANNER_KEY, model());
    const engines = { plannerExecutor: plannerExecutor(), executor: executor() };
    if (await planGraph(objective().trim(), model().trim(), maxTasks(), engines)) closeOrchestrate();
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
            <Close />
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
            <label class="task-field" title={t("orchestrator.plannerExecutorHint")}>
              <span>{t("orchestrator.plannerExecutor")}</span>
              <ExecutorSelect
                value={plannerExecutor()}
                onChange={(e) => {
                  setPlannerExecutor(e);
                  // Un modèle de Claude ne veut rien dire pour Codex : celui de Codex par défaut.
                  setModel(e === "claude" ? (localStorage.getItem(PLANNER_KEY) ?? "opus") : "");
                }}
              />
            </label>
            <label class="task-field" title={t("orchestrator.plannerHint")}>
              <span>{t("orchestrator.planner")}</span>
              <ChoiceField
                value={model()}
                options={modelSuggestions(plannerExecutor())}
                empty={plannerExecutor() === "claude" ? undefined : t("orchestrator.executor.defaultModel")}
                onChange={setModel}
              />
            </label>
            <label class="task-field" title={t("orchestrator.executor.hint")}>
              <span>{t("orchestrator.executor.label")}</span>
              <ExecutorSelect value={executor()} onChange={setExecutor} />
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
          <div class="orchestrate-templates">
            <div class="graph-detail-label">{t("orchestrator.templates.title")}</div>
            <p class="tree-dim">{t("orchestrator.templates.intro")}</p>
            <div class="template-list">
              <For each={templates()}>
                {(tpl) => (
                  <div
                    class="template-card"
                    classList={{ disabled: !!planning() || !hasRepos() || readOnly() }}
                    title={tpl.description}
                    onClick={() => {
                      if (planning() || !hasRepos() || readOnly()) return;
                      void graphFromTemplate(tpl.id, tpl.scope, objective()).then((ok) => ok && closeOrchestrate());
                    }}
                  >
                    <div class="template-head">
                      <strong>{tpl.name}</strong>
                      <span class={`template-scope scope-${tpl.scope}`}>
                        {t(`orchestrator.templates.scope.${tpl.scope}`)}
                      </span>
                      <Show when={tpl.scope !== "builtin"}>
                        <button
                          class="icon-btn"
                          title={t("common.actions.delete")}
                          onClick={(e) => {
                            e.stopPropagation();
                            void deleteTemplate(tpl);
                          }}
                        >
                          <Close />
                        </button>
                      </Show>
                    </div>
                    <div class="tree-dim template-desc">{tpl.description}</div>
                    <div class="template-kinds">
                      <For each={tpl.kinds}>
                        {(k) => (
                          <span class="graph-node-icon" title={t(`orchestrator.kind.${k}`)}>
                            <KindIcon kind={k} />
                          </span>
                        )}
                      </For>
                    </div>
                  </div>
                )}
              </For>
            </div>
          </div>
          <Show when={planning()}>
            <div class="banner orchestrate-progress">
              <span class="spin" /> {t("orchestrator.planning", { seconds: elapsed() })}
              <span class="spacer" />
              <button onClick={cancelPlanning}>{t("common.actions.cancel")}</button>
            </div>
          </Show>
          <LeaseBanner />
          <Show when={!hasRepos()}>
            <div class="banner">{t("tasks.noRepo")}</div>
          </Show>
        </div>
        <footer class="modal-footer">
          <span class="tree-dim">{t("orchestrator.background")}</span>
          <span class="spacer" />
          <button onClick={closeOrchestrate}>{t("common.actions.close")}</button>
          <button
            disabled={!!planning() || !hasRepos() || readOnly()}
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
            disabled={!objective().trim() || !!planning() || !hasRepos() || readOnly()}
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
