// Décision pour les demandes de Claude par le MCP (lancer un graphe, fusionner un run) :
// validées sans boîte de confirmation quand le bypass global des permissions est actif.

/** Demandes du MCP qui passent par l'interface. */
export type McpAskKind = "run" | "merge";

/**
 * « auto » : la demande est validée sans rien demander (bypass actif) ;
 * « ask » : la boîte de confirmation s'affiche comme d'habitude.
 */
export type McpAskDecision = "auto" | "ask";

/** Décide d'une demande du MCP d'après le réglage bypass au moment de la demande. */
export function mcpAskDecision(bypass: boolean, _kind: McpAskKind): McpAskDecision {
  return bypass ? "auto" : "ask";
}
