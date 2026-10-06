import { afterEach, describe, expect, it } from "vitest";
import { setSettingsStore } from "./settings";
import { formatCost, formatDuration, formatTokens } from "./format";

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
