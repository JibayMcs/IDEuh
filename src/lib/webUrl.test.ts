import { describe, expect, it } from "vitest";
import { normalizeWebUrl, pageTitle, webRect } from "./webUrl";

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

describe("pageTitle", () => {
  it("préfère le titre, puis l'hôte", () => {
    expect(pageTitle("Doc", "https://a.dev/x")).toBe("Doc");
    expect(pageTitle(" ", "https://a.dev/x")).toBe("a.dev");
    expect(pageTitle(undefined, "pas une adresse")).toBe("pas une adresse");
  });
});
