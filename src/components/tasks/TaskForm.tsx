import { createResource, createSignal, For } from "solid-js";
import { api, AUTONOMIES, type Autonomy, type BranchInfo, CLAUDE_MODELS } from "../../lib/api";
import { t } from "../../lib/i18n";
import { shortcutLabel, state } from "../../lib/store";
import { createTask, lastAutonomy } from "../../lib/tasks";

export const [formOpen, setFormOpen] = createSignal(false);

export const openTaskForm = () => setFormOpen(true);

/** Nouvelle tâche : titre, consigne, base, modèle et autonomie (choisis à chaque fois). */
export function TaskForm() {
  const [title, setTitle] = createSignal("");
  const [prompt, setPrompt] = createSignal("");
  const [base, setBase] = createSignal("");
  const [model, setModel] = createSignal("");
  const [autonomy, setAutonomy] = createSignal<Autonomy>(lastAutonomy());
  const [busy, setBusy] = createSignal(false);
  const [branches] = createResource(
    () => state.project?.root,
    (root) => api.gitBranches(root).catch((): BranchInfo[] => []),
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
      <div class="task-form-row">
        <label class="task-field" title={t("tasks.form.baseHint")}>
          <span>{t("tasks.form.base")}</span>
          <select value={base()} onChange={(e) => setBase(e.currentTarget.value)}>
            <option value="">{t("tasks.form.baseCurrent", { branch: state.git.branch ?? "HEAD" })}</option>
            <For each={(branches() ?? []).filter((b) => !b.remote && !b.current)}>
              {(b) => <option value={b.name}>{b.name}</option>}
            </For>
          </select>
        </label>
        <label class="task-field" title={t("tasks.form.modelHint")}>
          <span>{t("tasks.form.model")}</span>
          <input
            list="task-models"
            placeholder={t("tasks.form.modelDefault")}
            value={model()}
            onInput={(e) => setModel(e.currentTarget.value)}
          />
          <datalist id="task-models">
            <For each={CLAUDE_MODELS}>{(m) => <option value={m} />}</For>
          </datalist>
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
