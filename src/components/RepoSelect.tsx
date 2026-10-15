import { For, Show } from "solid-js";
import { t } from "../lib/i18n";
import { focusedTask, multiRepo, state } from "../lib/store";
import { repoLabel, selectRepo } from "../lib/tasks";
import { GitFork } from "./Icon";

/** Liste des dépôts du projet ; une valeur hors liste (dépôt disparu) reste affichée. */
export function RepoSelect(props: { value: string; onChange: (repo: string) => void; class?: string; title?: string }) {
  const known = () => state.repos.some((r) => r.id === props.value);
  return (
    <select class={props.class} title={props.title} onChange={(e) => props.onChange(e.currentTarget.value)}>
      <For each={state.repos}>
        {(r) => (
          <option value={r.id} selected={r.id === props.value}>
            {repoLabel(r.id)}
          </option>
        )}
      </For>
      <Show when={!known()}>
        <option value={props.value} selected>
          {props.value ? t("repos.missing", { repo: props.value }) : t("repos.choose")}
        </option>
      </Show>
    </select>
  );
}

/** Dépôt du panneau Git (projet à plusieurs dépôts, hors tâche suivie). */
export function RepoSwitch(props: { compact?: boolean }) {
  return (
    <Show when={multiRepo() && !focusedTask()}>
      <label class="repo-switch" classList={{ compact: props.compact }} title={t("repos.switchHint")}>
        <GitFork size={12} />
        <RepoSelect value={state.activeRepo} onChange={selectRepo} />
      </label>
    </Show>
  );
}
