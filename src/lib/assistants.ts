// Assistants du registre du cœur (`assistants_list`) : les intégrés et ceux que les réglages
// déclarent. Chargés avec les réglages (lib/settings.ts) ; module sans effet à l'import.
import { createStore, reconcile } from "solid-js/store";

export interface Rung {
  model: string;
  effort: string;
  confirm: boolean;
}

export interface AssistantInfo {
  id: string;
  name: string;
  /** Déclaré par les réglages (`[[assistants.custom]]`). */
  declared: boolean;
  quotas: boolean;
  effort: boolean;
  /** Ouvre des sessions dans un terminal. */
  interactive: boolean;
  /** Modèles proposés (le champ accepte aussi tout autre nom). */
  models: string[];
  ladder: Rung[];
}

/** Modèles Claude proposés (le champ accepte aussi un identifiant complet). */
export const CLAUDE_MODELS = ["opus", "sonnet", "haiku", "fable"];

const builtin = (id: string, name: string, quotas: boolean, models: string[] = []): AssistantInfo => ({
  id,
  name,
  declared: false,
  quotas,
  effort: true,
  interactive: true,
  models,
  ladder: [],
});

/** En attendant la réponse du cœur : les assistants intégrés. */
const [store, setStore] = createStore<{ list: AssistantInfo[] }>({
  list: [
    builtin("claude", "Claude", true, CLAUDE_MODELS),
    builtin("codex", "Codex", true),
    builtin("local", "Modèle local", false),
  ],
});

export const assistants = () => store.list;
export const assistantOf = (id: string) => store.list.find((a) => a.id === id);
export const setAssistants = (list: AssistantInfo[]) => setStore("list", reconcile(list, { key: "id" }));
export const modelSuggestions = (id: string) => [...(assistantOf(id)?.models ?? [])];

/** Modèle que l'assistant d'un agent peut recevoir : un alias de Claude ne veut rien dire pour
 *  un autre, sauf s'il le déclare. */
export function keepsModel(id: string, model: string): boolean {
  if (id === "claude" || !CLAUDE_MODELS.includes(model)) return true;
  const a = assistantOf(id);
  return !!a?.declared && (a.models.includes(model) || a.ladder.some((r) => r.model === model));
}
