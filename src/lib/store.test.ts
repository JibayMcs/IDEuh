import { describe, expect, it } from "vitest";
import { setSettingsStore } from "./settings";
import { moveItem, shortcutLabel, tabId } from "./store";

describe("utilitaires du store", () => {
  it("moveItem : position d'insertion calculée avant retrait", () => {
    expect(moveItem(["a", "b", "c", "d"], 0, 3)).toEqual(["b", "c", "a", "d"]);
    expect(moveItem(["a", "b", "c", "d"], 3, 1)).toEqual(["a", "d", "b", "c"]);
    expect(moveItem(["a", "b"], 0, 2)).toEqual(["b", "a"]);
  });

  it("tabId distingue les onglets d'un même fichier", () => {
    expect(tabId("file", "/p/a.ts")).toBe("file:/p/a.ts");
    expect(tabId("review", "/p/a.ts", "conv")).toBe("review:conv:/p/a.ts");
    expect(tabId("commit", "/p/a.ts", "abc")).not.toBe(tabId("commit", "/p/a.ts", "def"));
  });

  it("raccourcis affichés dans la langue de l'interface", () => {
    setSettingsStore("appearance", "language", "fr");
    expect(shortcutLabel("Ctrl+Shift+F")).toBe("Ctrl+Maj+F");
    setSettingsStore("appearance", "language", "en");
    expect(shortcutLabel("Ctrl+Shift+F")).toBe("Ctrl+Shift+F");
  });
});
