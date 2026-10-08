import { describe, expect, it } from "vitest";
import { blocks, inlineParts } from "./inlineMarkdown";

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

  it("reconnaît puces et titres", () => {
    expect(blocks("## Bilan\n- un\n2. deux\ntexte").map((b) => b.kind)).toEqual(["h", "li", "li", "p"]);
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
