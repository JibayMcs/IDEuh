import { For } from "solid-js";
import { EXECUTORS, type Executor } from "../lib/api";
import { t } from "../lib/i18n";

/** Choix de l'assistant : Claude Code, Codex CLI ou un modèle local (Ollama, via Codex). */
export default function ExecutorSelect(props: {
  value: Executor;
  onChange: (value: Executor) => void;
  disabled?: boolean;
  /** Sans modèle local (sessions interactives : pas encore prises en charge). */
  noLocal?: boolean;
}) {
  const options = () => (props.noLocal ? EXECUTORS.filter((x) => x !== "local") : EXECUTORS);
  return (
    <select disabled={props.disabled} onChange={(e) => props.onChange(e.currentTarget.value as Executor)}>
      <For each={options()}>
        {(x) => (
          <option value={x} selected={x === props.value}>
            {t(`orchestrator.executor.${x}`)}
          </option>
        )}
      </For>
    </select>
  );
}
