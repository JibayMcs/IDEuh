import { afterEach, describe, expect, it, vi } from "vitest";
import { setSettingsStore } from "./settings";
import { levelOf, limitLabel, parseResets } from "./usage";

describe("quota Claude", () => {
  afterEach(() => vi.useRealTimers());

  it("traduit les libellés de /usage", () => {
    setSettingsStore("appearance", "language", "fr");
    expect(limitLabel("Current session")).toMatch(/Session/);
    expect(limitLabel("Current week (all models)")).toMatch(/tous modèles/);
    expect(limitLabel("Current week (Fable)")).toMatch(/Fable/);
    expect(limitLabel("Autre chose")).toBe("Autre chose");
  });

  it("lit les échéances de Claude", () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date(2026, 9, 5, 12, 0));
    const today = parseResets("1:50pm (Europe/Paris)")!;
    expect([today.getDate(), today.getHours(), today.getMinutes()]).toEqual([5, 13, 50]);
    // Heure déjà passée : c'est demain.
    expect(parseResets("9am")!.getDate()).toBe(6);
    const dated = parseResets("Oct 12, 2pm (Europe/Paris)")!;
    expect([dated.getMonth(), dated.getDate(), dated.getHours()]).toEqual([9, 12, 14]);
    expect(parseResets("bientôt")).toBeUndefined();
  });

  it("niveaux de couleur", () => {
    expect([levelOf(10), levelOf(60), levelOf(85)]).toEqual(["low", "mid", "high"]);
  });
});
