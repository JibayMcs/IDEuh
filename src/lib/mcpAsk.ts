// Décision pour les demandes de Claude par le MCP (lancer un graphe, fusionner un run,
// nettoyer le disque) :
// validées sans boîte de confirmation quand le bypass global des permissions est actif.

/** Demandes du MCP qui passent par l'interface. */
export type McpAskKind = "run" | "merge" | "cleanup";

/**
 * « auto » : la demande est validée sans rien demander (bypass actif) ;
 * « ask » : la boîte de confirmation s'affiche comme d'habitude.
 */
export type McpAskDecision = "auto" | "ask";

/**
 * Sortes validées sans confirmation en bypass. Une sorte absente (ou ajoutée plus tard) demande
 * toujours confirmation : le type force à se prononcer à l'ajout d'une sorte.
 */
const AUTO_IN_BYPASS: Record<McpAskKind, boolean> = {
  run: true,
  merge: true,
  cleanup: true,
};

/** Décide d'une demande du MCP d'après le réglage bypass au moment de la demande, et sa sorte. */
export function mcpAskDecision(bypass: boolean, kind: McpAskKind): McpAskDecision {
  return bypass && AUTO_IN_BYPASS[kind] === true ? "auto" : "ask";
}
