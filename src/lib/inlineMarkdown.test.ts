import { describe, expect, it } from "vitest";
import { blocks, inlineParts, plainText } from "./inlineMarkdown";

describe("messages d'agent", () => {
  it("repère le code et le gras", () => {
    expect(inlineParts("La fonction `sub(a, b)` est **ajoutée**.")).toEqual([
      { kind: "text", text: "La fonction " },
      { kind: "code", text: "sub(a, b)" },
      { kind: "text", text: " est " },
      { kind: "bold", text: "ajoutée" },
      { kind: "text", text: "." },
    ]);
    expect(inlineParts("rien")).toEqual([{ kind: "text", text: "rien" }]);
    expect(inlineParts("")).toEqual([]);
  });

  it("reconnaît puces, listes numérotées, titres et blocs de code", () => {
    expect(blocks("## Bilan\n- un\n2. deux\ntexte").map((b) => b.kind)).toEqual(["h", "li", "ol", "p"]);
    const b = blocks("1. **Pas de rôle.** fin\n```php\n$x = 1;\n```");
    expect(b[0]).toEqual({
      kind: "ol",
      num: "1",
      parts: [
        { kind: "bold", text: "Pas de rôle." },
        { kind: "text", text: " fin" },
      ],
    });
    expect(b[1]).toEqual({ kind: "pre", text: "$x = 1;" });
  });

  it("texte sans mise en forme", () => {
    expect(plainText("Le **CRM** n'a pas `x`.\n\n1. **Un.** deux\n```\ncode\n```\n## Fin")).toBe(
      "Le CRM n'a pas x. Un. deux Fin",
    );
  });

  it("code avec des backticks dedans, italique", () => {
    expect(inlineParts("déclare ``'slug' => UserRole::class`` ici")).toEqual([
      { kind: "text", text: "déclare " },
      { kind: "code", text: "'slug' => UserRole::class" },
      { kind: "text", text: " ici" },
    ]);
    expect(inlineParts("un *mot* et a*b*c")).toEqual([
      { kind: "text", text: "un " },
      { kind: "italic", text: "mot" },
      { kind: "text", text: " et a*b*c" },
    ]);
  });
});

import { formatClock } from "./format";

describe("chronos des cartes", () => {
  it("abrège les durées", () => {
    expect(formatClock(42)).toBe("42 s");
    expect(formatClock(125)).toBe("2:05");
    expect(formatClock(3725)).toBe("1:02:05");
  });
});
