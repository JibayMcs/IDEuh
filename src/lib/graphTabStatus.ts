// État affiché par l'icône d'un onglet de graphe. Fonction pure (testée) : elle ne lit que le
// statut du graphe et l'état de ses nœuds, sans rien de l'interface ni du backend.
import { ACTIVE_STATES, type Graph, type NodeState } from "./api";

/**
 * - `decision` : un nœud attend l'utilisateur (bloqué : montée à valider, approbation, nœud humain,
 *   relecture ou vérification arrêtée ; ou en échec, à relancer ou ignorer). La plus visible.
 * - `running` : un agent ou une étape travaille, ou le graphe tourne.
 * - `paused` : graphe en pause.
 * - `cancelled` : graphe annulé.
 * - `done` : graphe terminé, prêt à fusionner.
 * - `none` : brouillon ou rien en cours (pas d'icône).
 */
export type GraphTabState = "decision" | "running" | "paused" | "cancelled" | "done" | "none";

export function graphTabState(
  status: Graph["status"] | undefined,
  nodes: readonly { state: NodeState }[] = [],
): GraphTabState {
  // Annulé : c'est terminé, rien ne reste à décider ni à suivre.
  if (status === "cancelled") return "cancelled";
  if (nodes.some((n) => n.state === "blocked" || n.state === "failed")) return "decision";
  if (status === "paused") return "paused";
  if (status === "running" || nodes.some((n) => ACTIVE_STATES.includes(n.state))) return "running";
  if (status === "done") return "done";
  return "none";
}
