import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const dir = "examples/plugins/page-web";

describe("exemple d'extension Page web", () => {
  const manifest = JSON.parse(readFileSync(`${dir}/plugin.json`, "utf8"));

  it("demande la permission browser", () => {
    expect(manifest.permissions).toContain("browser");
  });

  it("son main existe, est du JavaScript valide et utilise l'API browser", () => {
    const code = readFileSync(`${dir}/${manifest.main}`, "utf8");
    expect(() => new Function(code)).not.toThrow();
    expect(code).toContain("ideuh.browser.open");
    expect(code).toContain("ideuh.browser.move");
  });

  it("propose les trois emplacements", () => {
    const code = readFileSync(`${dir}/${manifest.main}`, "utf8");
    for (const placement of ["window", "tab", "panel"]) expect(code).toMatch(new RegExp(`\\b${placement}:`));
  });
});
