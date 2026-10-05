/* @refresh reload */
// État des serveurs MCP vus par Claude depuis le projet (`claude mcp list`). La vérification
// lance chaque serveur (≈ 4 s) : faite à l'ouverture du projet et à la demande seulement.
import { createStore } from "solid-js/store";
import { api, type McpServer } from "./api";

export const [mcp, setMcp] = createStore<{
  servers: McpServer[];
  checking: boolean;
  checkedAt?: number;
  error?: string;
}>({ servers: [], checking: false });

let current = 0;

export async function checkMcp(root: string) {
  const run = ++current;
  setMcp({ checking: true, error: undefined });
  try {
    const servers = await api.mcpList(root);
    if (run !== current) return;
    setMcp({ servers, checkedAt: Date.now(), checking: false });
  } catch (e) {
    if (run !== current) return;
    setMcp({ error: String(e), checking: false, checkedAt: Date.now() });
  }
}

/** Projet fermé ou changé : les résultats précédents ne valent plus. */
export function resetMcp() {
  current++;
  setMcp({ servers: [], checking: false, checkedAt: undefined, error: undefined });
}
