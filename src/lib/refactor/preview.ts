// Aperçu d'un refactoring (fenêtre : src/components/RefactorPreview.tsx) : plan montré,
// changements cochés, et décision attendue par qui l'a demandé.
import { createStore, reconcile } from "solid-js/store";
import { currentText } from "./apply";
import { allKeys, previewEdit, type EditPreview, type Plan } from "./plan";

interface PreviewState {
  plan: Plan | null;
  /** Aperçus des éditions, par étape (calculés à l'ouverture). */
  lines: Record<number, EditPreview[]>;
  /** Changements cochés. */
  checked: Record<string, boolean>;
  /** Fichiers repliés. */
  collapsed: Record<number, boolean>;
}

export const [preview, setPreview] = createStore<PreviewState>({ plan: null, lines: {}, checked: {}, collapsed: {} });
let settle: ((applied: boolean) => void) | null = null;

/**
 * Montre le plan et attend la décision : appliqué (changements cochés seulement) ou
 * abandonné. Renvoie true s'il a été appliqué.
 */
export async function previewPlan(plan: Plan): Promise<boolean> {
  settle?.(false);
  const lines: Record<number, EditPreview[]> = {};
  await Promise.all(
    plan.steps.map(async (step, i) => {
      if (step.kind !== "edit") return;
      const text = await currentText(step.path).catch(() => "");
      lines[i] = step.edits.map((e) => previewEdit(text, e));
    }),
  );
  const checked = Object.fromEntries([...allKeys(plan)].map((k) => [k, true]));
  setPreview(reconcile({ plan, lines, checked, collapsed: {} }));
  return new Promise((resolve) => (settle = resolve));
}

export function closePreview(applied: boolean) {
  setPreview("plan", null);
  settle?.(applied);
  settle = null;
}
