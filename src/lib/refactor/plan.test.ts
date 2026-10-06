import { describe, expect, it } from "vitest";
import {
  allKeys,
  applyTextEdits,
  editKey,
  fromWorkspaceEdit,
  onlyEdits,
  previewEdit,
  selectPlan,
  stepKey,
  targetPath,
  touchedPaths,
  wordEdits,
} from "./plan";

const edit = (line: number, start: number, end: number, newText: string) => ({
  range: { start: { line, character: start }, end: { line, character: end } },
  newText,
});

describe("plans de refactoring", () => {
  it("convertit une édition LSP, dans l'ordre", () => {
    const plan = fromWorkspaceEdit(
      {
        changes: { "file:///p/a%20b.ts": [edit(0, 0, 1, "x")] },
        documentChanges: [
          { kind: "create", uri: "file:///p/neuf.ts" },
          { textDocument: { uri: "file:///p/neuf.ts", version: null }, edits: [edit(0, 0, 0, "export {}")] },
          { kind: "rename", oldUri: "file:///p/old.ts", newUri: "file:///p/new.ts" },
          { kind: "delete", uri: "file:///p/vieux.ts" },
        ],
      },
      "Renommer",
    );
    expect(plan.steps.map((s) => s.kind)).toEqual(["edit", "create", "edit", "rename", "delete"]);
    expect(plan.steps[0]).toMatchObject({ path: "/p/a b.ts" });
    expect(touchedPaths(plan)).toEqual(["/p/a b.ts", "/p/neuf.ts", "/p/old.ts", "/p/new.ts", "/p/vieux.ts"]);
    expect(onlyEdits(plan, "/p/a b.ts")).toBe(false);
    expect(onlyEdits(fromWorkspaceEdit({ changes: { "file:///p/a.ts": [edit(0, 0, 1, "x")] } }, ""), "/p/a.ts")).toBe(
      true,
    );
  });

  it("garde seulement les changements cochés", () => {
    const plan = fromWorkspaceEdit(
      {
        documentChanges: [
          { textDocument: { uri: "file:///p/a.ts" }, edits: [edit(0, 0, 1, "x"), edit(2, 0, 1, "y")] },
          { kind: "rename", oldUri: "file:///p/old.ts", newUri: "file:///p/new.ts" },
        ],
      },
      "",
    );
    expect(allKeys(plan)).toEqual(new Set([editKey(0, 0), editKey(0, 1), stepKey(1)]));
    const keys = new Set([editKey(0, 1)]);
    expect(selectPlan(plan, keys).steps).toEqual([{ kind: "edit", path: "/p/a.ts", edits: [edit(2, 0, 1, "y")] }]);
  });

  it("applique des éditions et prépare leur aperçu", () => {
    const text = "fn main() {\n    let total = compte(1);\n}\n";
    const e = edit(1, 16, 22, "somme");
    expect(applyTextEdits(text, [e])).toBe("fn main() {\n    let total = somme(1);\n}\n");
    expect(previewEdit(text, e)).toEqual({ line: 2, before: "let total = compte(1);", after: "let total = somme(1);" });
  });

  it("déduit le chemin cible d'un renommage", () => {
    expect(targetPath("/p/src/a.ts", "b.ts")).toBe("/p/src/b.ts");
    expect(targetPath("/p/src/a.ts", "lib/b.ts")).toBe("/p/src/lib/b.ts");
    expect(targetPath("/p/src/a.ts", "../b.ts")).toBe("/p/b.ts");
  });

  it("trouve les occurrences d'un mot entier", () => {
    const text = "var vie = 3\nfunc perdre():\n\tvie -= 1 # vies, vie_max, $vie\n";
    expect(wordEdits(text, "vie", "sante").map((e) => [e.range.start.line, e.range.start.character])).toEqual([
      [0, 4],
      [2, 1],
    ]);
  });
});
