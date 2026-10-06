import { describe, expect, it } from "vitest";
import { fromIndex, mergeSymbols, type FoundSymbol } from "./symbols";

const server = (name: string, path: string, line: number): FoundSymbol => ({
  name,
  kind: 5,
  path,
  range: { startLineNumber: line, startColumn: 1, endLineNumber: line + 10, endColumn: 1 },
  language: "csharp",
});

describe("symboles du projet", () => {
  it("convertit un résultat de l'index", () => {
    const s = fromIndex({
      name: "_Ready",
      kind: "method",
      container: "Main",
      line: 99,
      col: 26,
      endCol: 32,
      path: "/p/Main.cs",
      language: "csharp",
    });
    expect(s).toMatchObject({
      kind: 6,
      container: "Main",
      range: { startLineNumber: 99, startColumn: 26, endColumn: 32 },
    });
  });

  it("réunit index et serveurs sans doublons", () => {
    const indexed = [
      fromIndex({ name: "Main", kind: "class", line: 41, col: 22, endCol: 26, path: "/p/Main.cs", language: "csharp" }),
    ];
    // Le serveur situe la classe à son commentaire (2 lignes plus haut) : même symbole.
    const merged = mergeSymbols(indexed, [server("Main", "/p/Main.cs", 39), server("Main", "/p/Autre.cs", 3)]);
    expect(merged.map((s) => `${s.path}:${s.range?.startLineNumber}`)).toEqual(["/p/Main.cs:41", "/p/Autre.cs:3"]);
  });
});
