import { createResource, createSignal, For, Show } from "solid-js";
import { api, AUTONOMIES, type Autonomy, type BranchInfo, type Executor, modelSuggestions } from "../../lib/api";
import { settings } from "../../lib/settings";
import ExecutorSelect from "../ExecutorSelect";
import { t } from "../../lib/i18n";
import { multiRepo, repoDir, shortcutLabel, state } from "../../lib/store";
import { branchOf, createTask, lastAutonomy } from "../../lib/tasks";
import ChoiceField from "../ChoiceField";
import { RepoSelect } from "../RepoSelect";

export const [formOpen, setFormOpen] = createSignal(false);

export const openTaskForm = () => setFormOpen(true);

/** Nouvelle tâche : titre, consigne, base, modèle et autonomie (choisis à chaque fois). */
export function TaskForm() {
  const [title, setTitle] = createSignal("");
  const [prompt, setPrompt] = createSignal("");
  const [base, setBase] = createSignal("");
  const [model, setModel] = createSignal("");
  const [autonomy, setAutonomy] = createSignal<Autonomy>(lastAutonomy());
  const [executor, setExecutor] = createSignal<Executor>(
    // Pas de session de tâche sur un modèle local : Codex.
    settings.assistants.tasks === "local" ? "codex" : settings.assistants.tasks,
  );
  const [busy, setBusy] = createSignal(false);
  // Dépôt de la tâche : celui du panneau Git par défaut.
  const [repo, setRepo] = createSignal(state.activeRepo);
  const [branches] = createResource(
    () => repoDir(repo()),
    (dir) => api.gitBranches(dir).catch((): BranchInfo[] => []),
  );

  const submit = async () => {
    if (!title().trim() || busy()) return;
    setBusy(true);
    const ok = await createTask({
      title: title().trim(),
      prompt: prompt().trim(),
      base: base() || null,
      model: model().trim() || null,
      autonomy: autonomy(),
      repo: repo(),
      executor: executor(),
    });
    setBusy(false);
    if (ok) setFormOpen(false);
  };
  const keys = (e: KeyboardEvent) => {
    if (e.key === "Enter" && e.ctrlKey) {
      e.preventDefault();
      void submit();
    } else if (e.key === "Escape") setFormOpen(false);
  };

  return (
    <div class="task-form" onKeyDown={keys}>
      <input
        class="task-input"
        placeholder={t("tasks.form.title")}
        value={title()}
        ref={(el) => requestAnimationFrame(() => el.focus())}
        onInput={(e) => setTitle(e.currentTarget.value)}
      />
      <textarea
        class="commit-message task-prompt"
        placeholder={t("tasks.form.prompt")}
        value={prompt()}
        onInput={(e) => setPrompt(e.currentTarget.value)}
      />
      <Show when={multiRepo()}>
        <div class="task-form-row">
          <label class="task-field" title={t("repos.taskHint")}>
            <span>{t("repos.label")}</span>
            <RepoSelect
              value={repo()}
              onChange={(r) => {
                setRepo(r);
                setBase("");
              }}
            />
          </label>
        </div>
      </Show>
      <div class="task-form-row">
        <label class="task-field" title={t("tasks.form.baseHint")}>
          <span>{t("tasks.form.base")}</span>
          <select value={base()} onChange={(e) => setBase(e.currentTarget.value)}>
            <option value="">{t("tasks.form.baseCurrent", { branch: branchOf(repo()) ?? "HEAD" })}</option>
            <For each={(branches() ?? []).filter((b) => !b.remote && !b.current)}>
              {(b) => <option value={b.name}>{b.name}</option>}
            </For>
          </select>
        </label>
        <label class="task-field" title={t("prefs.assistants.tasksHint")}>
          <span>{t("prefs.assistants.tasks")}</span>
          <ExecutorSelect
            value={executor()}
            noLocal
            onChange={(e) => {
              setExecutor(e);
              setModel("");
            }}
          />
        </label>
        <label class="task-field" title={t("tasks.form.modelHint")}>
          <span>{t("tasks.form.model")}</span>
          <ChoiceField
            value={model()}
            options={modelSuggestions(executor())}
            empty={t("tasks.form.modelDefault")}
            placeholder={t("tasks.form.modelDefault")}
            onChange={setModel}
          />
        </label>
      </div>
      <div class="task-autonomy" role="radiogroup">
        <For each={AUTONOMIES}>
          {(a) => (
            <button
              classList={{ on: autonomy() === a, danger: a === "bypass" }}
              role="radio"
              aria-checked={autonomy() === a}
              title={t(`tasks.autonomy.${a}Hint`)}
              onClick={() => setAutonomy(a)}
            >
              {t(`tasks.autonomy.${a}`)}
            </button>
          )}
        </For>
      </div>
      <div class="tree-dim task-autonomy-hint">{t(`tasks.autonomy.${autonomy()}Hint`)}</div>
      <div class="task-form-actions">
        <button onClick={() => setFormOpen(false)}>{t("common.actions.cancel")}</button>
        <button
          class="primary"
          disabled={!title().trim() || busy()}
          title={shortcutLabel("Ctrl+Enter")}
          onClick={() => void submit()}
        >
          {busy() ? t("tasks.form.creating") : t("tasks.form.create")}
        </button>
      </div>
    </div>
  );
}
