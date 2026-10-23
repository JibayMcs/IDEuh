import { describe, expect, it } from "vitest";
import { frameBatch, normalizeWebUrl, overlayOpen, pageTitle, sameRect, samePlacement, webRect } from "./webUrl";

describe("normalizeWebUrl", () => {
  it("accepte http et https", () => {
    expect(normalizeWebUrl("https://example.com/a?b=1")).toBe("https://example.com/a?b=1");
    expect(normalizeWebUrl("  http://example.com  ")).toBe("http://example.com/");
  });
  it("complète le schéma manquant", () => {
    expect(normalizeWebUrl("example.com/doc")).toBe("https://example.com/doc");
    expect(normalizeWebUrl("localhost:3000")).toBe("http://localhost:3000/");
    expect(normalizeWebUrl("127.0.0.1:8080/x")).toBe("http://127.0.0.1:8080/x");
  });
  it("refuse les autres schémas et les saisies invalides", () => {
    for (const bad of [
      "",
      "   ",
      "javascript:alert(1)",
      "JavaScript:alert(1)",
      "file:///etc/passwd",
      "data:text/html,<b>x</b>",
      "ftp://example.com",
      "ideuh://localhost/",
      "mailto:a@b.c",
      "about:blank",
      "https://",
      "https://user:pw@example.com",
      "deux mots",
    ])
      expect(normalizeWebUrl(bad), bad).toBeNull();
  });
});

describe("webRect", () => {
  const viewport = { width: 1000, height: 800 };
  it("arrondit et garde la zone", () => {
    expect(webRect({ left: 100.4, top: 40.6, width: 300.2, height: 200 }, viewport)).toEqual({
      x: 100,
      y: 41,
      width: 301,
      height: 200,
    });
  });
  it("rogne ce qui dépasse de la fenêtre", () => {
    expect(webRect({ left: -20, top: 0, width: 1200, height: 900 }, viewport)).toEqual({
      x: 0,
      y: 0,
      width: 1000,
      height: 800,
    });
  });
  it("renvoie null pour une zone vide ou hors fenêtre", () => {
    expect(webRect({ left: 10, top: 10, width: 0, height: 100 }, viewport)).toBeNull();
    expect(webRect({ left: 1000, top: 0, width: 100, height: 100 }, viewport)).toBeNull();
  });
});

describe("sameRect et samePlacement", () => {
  const rect = { x: 100, y: 40, width: 400, height: 300 };
  const viewport = { width: 1000, height: 800 };
  const placed = { rect, visible: true, viewport };
  it("tolère un pixel d'écart", () => {
    expect(sameRect(rect, { x: 101, y: 39, width: 401, height: 299 })).toBe(true);
    expect(sameRect(rect, { ...rect, width: 402 })).toBe(false);
    expect(sameRect(rect, { ...rect, x: 98 })).toBe(false);
    expect(sameRect(rect, { ...rect, y: 40.4 }, 0)).toBe(false);
  });
  it("distingue une zone vide d'une zone", () => {
    expect(sameRect(null, null)).toBe(true);
    expect(sameRect(rect, null)).toBe(false);
    expect(sameRect(null, rect)).toBe(false);
  });
  it("compare aussi la visibilité et la taille de l'interface", () => {
    expect(samePlacement(undefined, placed)).toBe(false);
    expect(samePlacement(placed, { ...placed, rect: { ...rect, x: 101 } })).toBe(true);
    expect(samePlacement(placed, { ...placed, visible: false })).toBe(false);
    expect(samePlacement(placed, { ...placed, viewport: { width: 1000, height: 820 } })).toBe(false);
    expect(samePlacement(placed, { ...placed, viewport: { width: 1001, height: 800 } })).toBe(true);
  });
});

describe("frameBatch", () => {
  it("regroupe les demandes d'une image, chaque clé une seule fois", () => {
    const frames: (() => void)[] = [];
    const runs: string[][] = [];
    const request = frameBatch<string>(
      (keys) => runs.push(keys),
      (cb) => frames.push(cb),
    );
    request("a");
    request("b");
    request("a");
    expect(frames).toHaveLength(1);
    expect(runs).toEqual([]);
    frames.shift()!();
    expect(runs).toEqual([["a", "b"]]);
    // Image suivante : une nouvelle demande, un nouvel envoi.
    request("a");
    expect(frames).toHaveLength(1);
    frames.shift()!();
    expect(runs).toEqual([["a", "b"], ["a"]]);
  });
  it("une demande faite pendant l'envoi attend l'image suivante", () => {
    const frames: (() => void)[] = [];
    let runs = 0;
    const request: (k: string) => void = frameBatch<string>(
      () => {
        runs++;
        request("again");
      },
      (cb) => frames.push(cb),
    );
    request("a");
    frames.shift()!();
    expect(runs).toBe(1);
    expect(frames).toHaveLength(1);
  });
});

describe("overlayOpen", () => {
  it("ne voit que les menus et boîtes ouverts, pas les classes voisines toujours présentes", () => {
    const root = document.createElement("div");
    root.innerHTML = `<div class="menu-label"></div><div class="menu-item"></div><div class="view-menu-wrap"></div>
      <div class="quick-open-hint"></div>`;
    expect(overlayOpen(root)).toBe(false);
    for (const cls of ["menu", "menu view-menu", "context-menu", "quick-open", "modal-backdrop dialog-backdrop"]) {
      const el = document.createElement("div");
      el.className = cls;
      root.append(el);
      expect(overlayOpen(root), cls).toBe(true);
      el.remove();
    }
    expect(overlayOpen(root)).toBe(false);
  });
});

describe("pageTitle", () => {
  it("préfère le titre, puis l'hôte", () => {
    expect(pageTitle("Doc", "https://a.dev/x")).toBe("Doc");
    expect(pageTitle(" ", "https://a.dev/x")).toBe("a.dev");
    expect(pageTitle(undefined, "pas une adresse")).toBe("pas une adresse");
  });
});
