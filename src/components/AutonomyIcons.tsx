import { For } from "solid-js";
import { AUTONOMIES, type Autonomy } from "../lib/api";
import { t } from "../lib/i18n";

/** Icônes des niveaux d'autonomie : bac à sable (bouclier), modifications (crayon), bypass (éclair). */
const PATHS: Record<Autonomy, string> = {
  auto: "M8 1.8 13 3.6v4c0 3.1-2.1 5.6-5 6.6-2.9-1-5-3.5-5-6.6v-4Z",
  edits: "M10.6 2.4l3 3L6 13H3v-3Zm-1.8 1.8 3 3",
  bypass: "M9 1.5 3.5 9H8l-1 5.5L12.5 7H8Z",
};

/** Choix compact de l'autonomie des agents : trois icônes, libellé et explication en infobulle. */
export default function AutonomyIcons(props: { value: Autonomy; disabled?: boolean; onChange: (a: Autonomy) => void }) {
  return (
    <div class="autonomy-icons" role="radiogroup" aria-label={t("orchestrator.config.autonomy")}>
      <For each={AUTONOMIES}>
        {(a) => (
          <button
            class="icon-btn"
            classList={{ on: props.value === a, danger: a === "bypass" }}
            role="radio"
            aria-checked={props.value === a}
            disabled={props.disabled}
            title={`${t(`tasks.autonomy.${a}`)} : ${t(`orchestrator.autonomy.${a}`)}`}
            onClick={() => props.onChange(a)}
          >
            <svg viewBox="0 0 16 16" width="15" height="15">
              <path d={PATHS[a]} />
            </svg>
          </button>
        )}
      </For>
    </div>
  );
}
