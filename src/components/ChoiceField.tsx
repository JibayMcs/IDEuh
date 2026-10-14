import { createSignal, For, Show } from "solid-js";
import { t } from "../lib/i18n";

const OTHER = "\u0000other";

/**
 * Liste de choix avec « Autre… » : une valeur hors liste (identifiant complet d'un modèle,
 * police non détectée) se saisit librement. Sans choix proposés, simple champ texte.
 * `empty` ajoute en tête un choix vide (valeur héritée, libellé donné).
 */
export default function ChoiceField(props: {
  value: string;
  options: readonly string[];
  onChange: (value: string) => void;
  empty?: string;
  placeholder?: string;
  disabled?: boolean;
  class?: string;
}) {
  const known = (v: string) => props.options.includes(v) || (props.empty !== undefined && v === "");
  const [other, setOther] = createSignal(false);
  const custom = () => other() || !known(props.value);
  let input: HTMLInputElement | undefined;
  return (
    <span class={`choice-field ${props.class ?? ""}`}>
      <Show when={props.options.length}>
        <select
          value={custom() ? OTHER : props.value}
          disabled={props.disabled}
          onChange={(e) => {
            const v = e.currentTarget.value;
            if (v === OTHER) {
              setOther(true);
              requestAnimationFrame(() => input?.focus());
              return;
            }
            setOther(false);
            props.onChange(v);
          }}
        >
          <Show when={props.empty !== undefined}>
            <option value="">{props.empty}</option>
          </Show>
          <For each={props.options}>{(o) => <option value={o}>{o}</option>}</For>
          <option value={OTHER}>{t("common.choice.other")}</option>
        </select>
      </Show>
      <Show when={custom() || !props.options.length}>
        <input
          ref={input}
          type="text"
          value={props.value}
          placeholder={props.placeholder}
          disabled={props.disabled}
          onInput={(e) => props.onChange(e.currentTarget.value)}
        />
      </Show>
    </span>
  );
}
