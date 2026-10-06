import { afterEach, describe, expect, it } from "vitest";
import { setSettingsStore } from "./settings";
import { relativeTime } from "./time";

describe("relativeTime", () => {
  const now = Date.UTC(2026, 9, 6, 12, 0, 0);
  const ago = (s: number) => relativeTime(now / 1000 - s, now);
  afterEach(() => setSettingsStore("appearance", "language", "fr"));

  it("lit un horodatage en secondes et suit les seuils", () => {
    setSettingsStore("appearance", "language", "fr");
    expect(ago(30)).toBe("à l'instant");
    expect(ago(5 * 60)).toBe("il y a 5 min");
    expect(ago(3 * 3600)).toBe("il y a 3 h");
    expect(ago(30 * 3600)).toBe("hier");
    expect(ago(3 * 86400)).toBe("il y a 3 j");
  });

  it("donne la date au-delà d'une semaine, dans la langue de l'interface", () => {
    setSettingsStore("appearance", "language", "en");
    expect(ago(5 * 60)).toBe("5 min ago");
    expect(ago(20 * 86400)).toMatch(/2026/);
  });
});
