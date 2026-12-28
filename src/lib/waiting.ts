// Attentes de ressources annoncées par le backend (crates/ideuh-core/src/resources.rs : Wait::message),
// écrites en français dans l'activité et le message d'un nœud : traduites ici à l'affichage.
import { t } from "./i18n";

const PATTERNS: [RegExp, string][] = [
  [/^en attente de la ressource (.+)$/, "tasks.wait.resource"],
  [/^en attente des ressources (.+)$/, "tasks.wait.resources"],
  [/^en attente de la machine entière \(.*\)$/, "tasks.wait.machine"],
  [/^en attente de la fin d'une gate exclusive \(.*\)$/, "tasks.wait.barrier"],
  [/^en file d'attente \(une autre vérification tourne\)$/, "tasks.wait.queueUnknown"],
  [/^en file d'attente \(occupée par (.+)\)$/, "tasks.wait.queue"],
];

/** Texte d'une activité ou d'un message ; inchangé si ce n'est pas une attente de ressource. */
export function translateWait(text: string): string {
  for (const [pattern, key] of PATTERNS) {
    const m = pattern.exec(text);
    if (m) return t(key, { resource: m[1] ?? "", holders: m[1] ?? "" });
  }
  return text;
}
