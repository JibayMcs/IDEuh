import { For } from "solid-js";
import type { Executor } from "../lib/api";
import { assistantOf, assistants } from "../lib/assistants";
import { t } from "../lib/i18n";

/** Nom affiché d'un assistant : traduit pour les intégrés, sinon celui de sa déclaration. */
export function executorName(id: Executor): string {
  if (id === "claude" || id === "codex" || id === "local") return t(`orchestrator.executor.${id}`);
  return assistantOf(id)?.name ?? id;
}

/** Choix possibles : la liste du registre, et la valeur en place si elle n'y est plus. */
export function executorIds(current?: Executor | null): Executor[] {
  const ids = assistants().map((a) => a.id);
  return current && !ids.includes(current) ? [...ids, current] : ids;
}

/** Choix de l'assistant d'un agent ou d'un rôle. */
export default function ExecutorSelect(props: {
  value: Executor;
  onChange: (value: Executor) => void;
  disabled?: boolean;
  /** Sessions interactives : sans modèle local ni assistant qui n'en ouvre pas. */
  noLocal?: boolean;
}) {
  const options = () =>
    executorIds(props.value).filter(
      (x) => !props.noLocal || x === props.value || (x !== "local" && (assistantOf(x)?.interactive ?? false)),
    );
  return (
    <select disabled={props.disabled} onChange={(e) => props.onChange(e.currentTarget.value)}>
      <For each={options()}>
        {(x) => (
          <option value={x} selected={x === props.value}>
            {executorName(x)}
          </option>
        )}
      </For>
    </select>
  );
}
