import { createSignal, For, Show } from "solid-js";
import { t } from "../lib/i18n";

/** Valeur de l'entrée « Autre… » (sans caractère spécial : WebKit doit pouvoir la sélectionner). */
const OTHER = "__ideuh_other__";

/**
 * Liste de choix avec « Autre… » : une valeur hors liste (identifiant complet d'un modèle,
 * police non détectée) s'affiche comme un choix de plus ; « Autre… » ouvre une saisie libre.
 * Sans choix proposés, simple champ texte. `empty` ajoute en tête un choix vide (valeur
 * héritée, libellé donné).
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
  /** Saisie libre ouverte par « Autre… ». */
  const [other, setOther] = createSignal(false);
  /** Valeur hors liste (identifiant complet…) : proposée comme un choix de plus. */
  const extra = () => (props.value && !known(props.value) ? props.value : null);
  let input: HTMLInputElement | undefined;
  return (
    <span class={`choice-field ${props.class ?? ""}`}>
      <Show when={props.options.length}>
        {/* Sélection portée par chaque option : une option ajoutée après coup (valeur hors liste)
            reste bien sélectionnée. */}
        <select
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
            <option value="" selected={!other() && props.value === ""}>
              {props.empty}
            </option>
          </Show>
          <For each={props.options}>
            {(o) => (
              <option value={o} selected={!other() && props.value === o}>
                {o}
              </option>
            )}
          </For>
          <Show when={extra()}>
            {(v) => (
              <option value={v()} selected={!other()}>
                {v()}
              </option>
            )}
          </Show>
          <option value={OTHER} selected={other()}>
            {t("common.choice.other")}
          </option>
        </select>
      </Show>
      <Show when={other() || !props.options.length}>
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
