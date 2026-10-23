import { describe, expect, it } from "vitest";
import { defaultLayout, normalizeLayout, VIEWS } from "./layoutModel";

describe("normalizeLayout", () => {
  it("garde une disposition valide", () => {
    const saved = { ...defaultLayout(), left: 333, hidden: { search: true } };
    const layout = normalizeLayout(saved);
    expect(layout.left).toBe(333);
    expect(layout.hidden).toEqual({ search: true });
  });

  it("repart de la disposition par défaut si elle est abîmée", () => {
    expect(normalizeLayout(null)).toEqual(defaultLayout());
    expect(normalizeLayout("n'importe quoi")).toEqual(defaultLayout());
    const doublon = { ...defaultLayout(), zones: { left: ["files", "files"], right: [], bottom: [] } };
    expect(normalizeLayout(doublon)).toEqual(defaultLayout());
    const inconnu = { ...defaultLayout(), zones: { left: ["fantome"], right: [], bottom: [] } };
    expect(normalizeLayout(inconnu)).toEqual(defaultLayout());
  });

  it("ajoute, repliés, les panneaux apparus depuis l'enregistrement", () => {
    const ancien = { ...defaultLayout(), zones: { left: ["files"], right: ["claude"], bottom: ["terminal"] } };
    const layout = normalizeLayout(ancien);
    const placed = Object.values(layout.zones).flat();
    expect([...placed].sort()).toEqual([...VIEWS].sort());
    // Détail d'un nœud : dans la zone gauche, masqué tant qu'il n'est pas ancré.
    expect(layout.zones.left).toEqual(["files", "node"]);
    expect(layout.hidden.node).toBe(true);
    expect(layout.collapsed.changes).toBe(true);
    // Tâches : en tête de la zone droite, au-dessus de Claude ; Extensions et Page web à la fin.
    expect(layout.zones.right).toEqual(["tasks", "claude", "extensions", "web"]);
    // Page web : masquée tant qu'aucune page n'est ouverte.
    expect(layout.hidden.web).toBe(true);
    expect(layout.zones.bottom[0]).toBe("terminal");
  });
});
