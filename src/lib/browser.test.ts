import { describe, expect, it } from "vitest";
import capabilities from "../../src-tauri/capabilities/default.json";

describe("capabilities des pages web", () => {
  it("aucune capacité IPC ne vise une vue de page web (web-*)", () => {
    // Pas d'entrée remote : les adresses distantes n'ont accès à aucune commande.
    expect(capabilities).not.toHaveProperty("remote");
    // Seules l'interface, ses fenêtres de nœud et les onglets de projet reçoivent des capacités.
    expect(capabilities.windows).toEqual(["main", "node-*"]);
    expect(capabilities.webviews).toEqual(["tab-*"]);
    const patterns = [...capabilities.windows, ...capabilities.webviews];
    expect(patterns.some((p) => p.startsWith("web"))).toBe(false);
  });
});
