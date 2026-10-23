import { For } from "solid-js";
import { readOnlyRefusal } from "../../lib/graphEdit";
import { t } from "../../lib/i18n";
import { state } from "../../lib/store";

/** Dossiers en lecture seule refusés d'après leur texte (le backend revérifie le chemin résolu). */
export function readOnlyErrors(paths: string[]): string[] {
  return paths.flatMap((path) => {
    const refusal = readOnlyRefusal(path, state.project?.root);
    if (refusal === "pattern") return [t("orchestrator.form.readOnlyPattern", { path, chars: "* ? [ ] { }" })];
    if (refusal === "project") return [t("orchestrator.form.readOnlyProject", { path })];
    return [];
  });
}

/** Erreurs de validation des dossiers en lecture seule, sous leur champ. */
export default function ReadOnlyErrors(props: { paths: string[] }) {
  return (
    <For each={readOnlyErrors(props.paths)}>{(e) => <span class="graph-form-hint graph-form-error">{e}</span>}</For>
  );
}
