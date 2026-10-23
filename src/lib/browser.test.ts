import { describe, expect, it } from "vitest";

// Toutes les capacités du dossier src-tauri/capabilities (pas seulement `default`).
const files = import.meta.glob<Record<string, unknown>>("../../src-tauri/capabilities/*.json", {
  eager: true,
  import: "default",
});
const capabilities = Object.entries(files);

describe("capabilities des pages web", () => {
  it("le dossier contient au moins la capacité de l'interface", () => {
    expect(capabilities.length).toBeGreaterThan(0);
  });

  it("aucune capacité ne déclare remote : une origine http(s) n'a donc aucun accès à l'IPC", () => {
    // Dans Tauri 2, une origine distante n'accède à l'IPC que si une capacité la déclare dans
    // `remote.urls`. Les pages web (http/https) restent donc sans aucune commande.
    for (const [file, cap] of capabilities) expect(cap, file).not.toHaveProperty("remote");
  });

  it("aucune capacité ne vise une vue de page web (web-*)", () => {
    for (const [file, cap] of capabilities) {
      const targets = [...((cap.windows as string[]) ?? []), ...((cap.webviews as string[]) ?? [])];
      expect(
        targets.filter((p) => p === "*" || p.startsWith("web")),
        file,
      ).toEqual([]);
    }
  });

  it("l'interface, ses fenêtres de nœud et les onglets de projet gardent leurs capacités", () => {
    const main = files["../../src-tauri/capabilities/default.json"];
    expect(main.windows).toEqual(["main", "node-*"]);
    expect(main.webviews).toEqual(["tab-*"]);
  });
});
