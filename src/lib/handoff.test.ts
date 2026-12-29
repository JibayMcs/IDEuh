import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { DEFAULT_HANDOFF_TIMEOUT_MIN, HANDOFF_TIMEOUT_MAX, HANDOFF_TIMEOUT_MIN, clampHandoffTimeout } from "./handoff";

describe("bornes du délai de passation", () => {
  it("mêmes valeurs que côté Rust (crates/ideuh-core/src/settings.rs)", () => {
    const rust = readFileSync(resolve(process.cwd(), "crates/ideuh-core/src/settings.rs"), "utf8");
    const rustValue = (name: string) => Number(rust.match(new RegExp(`pub const ${name}: u32 = (\\d+);`))?.[1]);
    expect(HANDOFF_TIMEOUT_MIN).toBe(rustValue("HANDOFF_TIMEOUT_MIN"));
    expect(HANDOFF_TIMEOUT_MAX).toBe(rustValue("HANDOFF_TIMEOUT_MAX"));
    expect(DEFAULT_HANDOFF_TIMEOUT_MIN).toBe(rustValue("DEFAULT_HANDOFF_TIMEOUT_MIN"));
  });

  it("ramène une valeur dans les bornes, arrondie à la minute", () => {
    expect(clampHandoffTimeout(500)).toBe(120);
    expect(clampHandoffTimeout(0)).toBe(1);
    expect(clampHandoffTimeout(20.4)).toBe(20);
    expect(clampHandoffTimeout(NaN)).toBe(DEFAULT_HANDOFF_TIMEOUT_MIN);
  });
});
