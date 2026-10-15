import { describe, expect, it, vi } from "vitest";
import { isExternal, previewBlocks, resolveRelative } from "./markdownPreview";

// DOMPurify ne fonctionne pas sous happy-dom (balises valides retirées, attributs dangereux
// gardés) : remplacé ici par un passe-plat. Le nettoyage est vérifié dans WebKit.
vi.mock("dompurify", () => ({ default: { sanitize: (html: string) => html } }));

describe("aperçu Markdown", () => {
  it("rend par blocs, avec la ligne de départ de chacun", () => {
    const blocks = previewBlocks(
      "# Titre\n\nUn paragraphe\nsur deux lignes.\n\n- a\n- b\n\n| x | y |\n|---|---|\n| 1 | 2 |\n",
    );
    expect(blocks.map((b) => b.line)).toEqual([1, 3, 6, 9]);
    expect(blocks[0].html).toContain("<h1");
    expect(blocks[2].html).toContain("<li>a</li>");
    expect(blocks[3].html).toContain("<table>");
  });

  it("résout les liens relatifs et reconnaît les liens externes", () => {
    expect(resolveRelative("/p/docs/guide.md", "../img/a%20b.png?x#y")).toBe("/p/img/a b.png");
    expect(resolveRelative("/p/docs/guide.md", "./autre.md")).toBe("/p/docs/autre.md");
    expect(isExternal("https://x.fr")).toBe(true);
    expect(isExternal("autre.md")).toBe(false);
  });
});
