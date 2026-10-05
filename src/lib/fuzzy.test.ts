import { describe, expect, it } from "vitest";
import { fuzzyMatch, fuzzySearch } from "./fuzzy";

describe("recherche floue (Ctrl+P)", () => {
  it("exige les lettres dans l'ordre", () => {
    expect(fuzzyMatch("src/lib/store.ts", "store")).not.toBeNull();
    expect(fuzzyMatch("src/lib/store.ts", "erots")).toBeNull();
  });

  it("favorise le nom de fichier et les débuts de mots", () => {
    const paths = ["src/components/Terminal.tsx", "src/lib/settings.ts", "src/lib/store.ts"];
    expect(fuzzySearch(paths, "store")[0].path).toBe("src/lib/store.ts");
    expect(fuzzySearch(paths, "term")[0].path).toBe("src/components/Terminal.tsx");
  });

  it("donne les positions à surligner", () => {
    const m = fuzzyMatch("a/store.ts", "st")!;
    expect(m.positions).toEqual([2, 3]);
  });
});
