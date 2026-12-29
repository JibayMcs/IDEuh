import { afterEach, describe, expect, it } from "vitest";
import { setSettingsStore, validMemoryMax } from "./settings";
import { formatCost, formatDuration, formatTokens } from "./format";

describe("limite de mémoire des Préférences", () => {
  it("suit le format de systemd", () => {
    for (const ok of ["", "none", "0", "8G", "512M", "1.5G", "100K", "2T", "50%", "12.5%", "100%"]) {
      expect(validMemoryMax(ok), ok).toBe(true);
    }
    for (const bad of ["8", "8g", "8 G", "8GB", "G", "-1G", ".5G", "1.G", "101%", "%", "infinity"]) {
      expect(validMemoryMax(bad), bad).toBe(false);
    }
  });
});

describe("formats des statistiques", () => {
  afterEach(() => setSettingsStore("appearance", "language", "fr"));

  it("durées", () => {
    expect(formatDuration(12)).toBe("12 s");
    expect(formatDuration(251)).toBe("4 min 11 s");
    expect(formatDuration(3900)).toBe("1 h 05 min");
    expect(formatDuration(-3)).toBe("0 s");
  });

  it("coûts et jetons dans la langue de l'interface", () => {
    setSettingsStore("appearance", "language", "en");
    expect(formatCost(1.5)).toBe("$1.50");
    expect(formatTokens(1234)).toBe("1.2K");
    setSettingsStore("appearance", "language", "fr");
    expect(formatCost(0.42)).toMatch(/^0,42\s\$/);
  });
});
