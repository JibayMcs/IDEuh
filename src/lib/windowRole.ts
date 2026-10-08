// Rôle de cette fenêtre : la principale, ou la fenêtre détachée d'un nœud de graphe
// (`?nodeWindow=<graphe>`). Les deux chargent les mêmes modules ; seule la principale réagit
// aux événements qui agissent hors de l'affichage (alertes, vérifications, quota, Git,
// serveurs de langage, confirmations du MCP), sinon tout serait fait deux fois.

export const windowParams = new URLSearchParams(location.search);
export const isMainWindow = !windowParams.has("nodeWindow");
