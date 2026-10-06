import { describe, expect, it } from "vitest";
import { relativeTime } from "./time";

describe("relativeTime", () => {
  const now = 1_700_000_000_000;
  it("lit l'horodatage en secondes", () => {
    expect(relativeTime(now / 1000 - 300, now)).toBe(relativeTime(now / 1000 - 330, now));
    expect(relativeTime(now / 1000 - 300, now)).not.toBe(relativeTime(now / 1000 - 7200, now));
  });
});
