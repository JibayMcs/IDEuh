import { describe, expect, it } from "vitest";
import { fileLinks, overlap } from "./fileLinks";

describe("fichiers partagés", () => {
  it("recouvre comme l'ordonnanceur", () => {
    expect(overlap("src/lib/**", "src/lib/api.ts")).toBe(true);
    expect(overlap("./package.json", "package.json")).toBe(true);
    expect(overlap("src/ui/**", "src/api/**")).toBe(false);
  });

  it("relie les nœuds aux verrous incompatibles, sauf dépendance directe", () => {
    const ex = (pattern: string) => ({ pattern, mode: "exclusive" as const });
    const sh = (pattern: string) => ({ pattern, mode: "shared" as const });
    const links = fileLinks([
      { id: "a1", depends: [], locks: [ex("routes/web.php")] },
      { id: "a2", depends: [], locks: [sh("routes/**")] },
      { id: "a3", depends: ["a1"], locks: [ex("routes/web.php")] },
      { id: "a4", depends: [], locks: [sh("routes/web.php")] },
    ]);
    expect(links).toEqual([
      { a: "a1", b: "a2", patterns: ["routes/web.php"], dir: "ab" },
      { a: "a1", b: "a4", patterns: ["routes/web.php"], dir: "ab" },
      { a: "a2", b: "a3", patterns: ["routes/web.php"], dir: "ba" },
      { a: "a3", b: "a4", patterns: ["routes/web.php"], dir: "ab" },
    ]);
  });
});
