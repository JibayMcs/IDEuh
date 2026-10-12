import { describe, expect, it } from "vitest";
import { clampView, fitView, MAX_ZOOM, maxScale, minScale, panBy, toScene, zoomAt, zoomStep } from "./camera";
import { bubbleAlpha, layoutBubbles, shortActivity } from "./bubbles";

const scene = { width: 400, height: 200 };
const view = { width: 1000, height: 800 };

/** La scène couvre toute la vue : aucun vide visible. */
function covers(v: { scale: number; x: number; y: number }) {
  expect(v.x).toBeLessThanOrEqual(0);
  expect(v.y).toBeLessThanOrEqual(0);
  expect(v.x + scene.width * v.scale).toBeGreaterThanOrEqual(view.width - 1e-6);
  expect(v.y + scene.height * v.scale).toBeGreaterThanOrEqual(view.height - 1e-6);
}

describe("bornes de la caméra", () => {
  it("zoom minimal : les bords de la scène touchent ceux de la vue", () => {
    // 1000 / 400 = 2.5 ; 800 / 200 = 4 : la hauteur impose 4.
    expect(minScale(scene, view)).toBe(4);
    expect(minScale(scene, { width: 2000, height: 400 })).toBe(5);
  });

  it("zoom maximal : un multiple raisonnable du minimum", () => {
    expect(maxScale(scene, view)).toBe(4 * MAX_ZOOM);
  });

  it("zoom arrière borné au minimum, zoom avant borné au maximum", () => {
    expect(clampView({ scale: 1, x: 0, y: 0 }, scene, view).scale).toBe(4);
    expect(clampView({ scale: 100, x: 0, y: 0 }, scene, view).scale).toBe(4 * MAX_ZOOM);
    expect(zoomStep(4, -1, scene, view)).toBe(4);
    expect(zoomStep(4, 1, scene, view)).toBe(5);
    expect(zoomStep(4 * MAX_ZOOM, 1, scene, view)).toBe(4 * MAX_ZOOM);
  });

  it("cadrage : la scène remplit la vue, centrée", () => {
    const v = fitView(scene, view);
    expect(v.scale).toBe(4);
    covers(v);
    expect(v.x).toBe(-300);
    expect(v.y).toBe(0);
  });

  it("cadrage fractionnaire quand l'échelle entière couperait trop la scène", () => {
    const v = fitView({ width: 100, height: 100 }, { width: 210, height: 100 });
    expect(v.scale).toBeCloseTo(2.1);
    expect(fitView({ width: 100, height: 100 }, { width: 290, height: 100 }).scale).toBe(3);
  });

  it("déplacement borné au sol", () => {
    const start = fitView(scene, view);
    covers(panBy(start, 5000, 5000, scene, view));
    covers(panBy(start, -5000, -5000, scene, view));
    expect(panBy(start, 5000, 0, scene, view).x).toBe(0);
    expect(panBy(start, -5000, 0, scene, view).x).toBe(view.width - scene.width * 4);
    // Dans les bornes, le déplacement est libre.
    expect(panBy(start, 100, 0, scene, view).x).toBe(start.x + 100);
  });

  it("zoom vers le point sous la souris", () => {
    const start = fitView(scene, view);
    const before = toScene(start, 500, 400);
    const v = zoomAt(start, 500, 400, 8, scene, view);
    expect(v.scale).toBe(8);
    const after = toScene(v, 500, 400);
    expect(after.x).toBeCloseTo(before.x, 0);
    expect(after.y).toBeCloseTo(before.y, 0);
    covers(v);
  });

  it("zoom arrière près d'un bord : la scène reste collée à la vue", () => {
    const zoomed = zoomAt(fitView(scene, view), 0, 0, 12, scene, view);
    covers(zoomAt(zoomed, 999, 799, 4, scene, view));
  });
});

describe("texte des bulles", () => {
  it("garde un texte court tel quel, espaces resserrés", () => {
    expect(shortActivity("Edit  math.ts")).toBe("Edit math.ts");
    expect(shortActivity("gate : tests")).toBe("gate : tests");
  });

  it("réduit les chemins au nom de fichier", () => {
    expect(shortActivity("Read src/components/cinema/CinemaView.tsx")).toBe("Read CinemaView.tsx");
    expect(shortActivity('Bash cat "/home/me/notes.md"')).toBe('Bash cat "notes.md"');
    expect(shortActivity("Glob src/lib/")).toBe("Glob lib");
  });

  it("laisse les URL entières (puis coupe si besoin)", () => {
    expect(shortActivity("WebFetch https://x.io/a")).toBe("WebFetch https://x.io/a");
  });

  it("coupe vers 40 caractères, entre deux mots si possible", () => {
    const long = "Bash npm run test -- --reporter verbose --run src/components";
    const s = shortActivity(long);
    expect(s.length).toBeLessThanOrEqual(40);
    expect(s.endsWith("...")).toBe(true);
    expect(s.startsWith("Bash npm run test")).toBe(true);
    expect(s).not.toMatch(/ \.\.\.$/);
    const word = shortActivity("x".repeat(100));
    expect(word).toBe(`${"x".repeat(37)}...`);
  });

  it("apparaît, reste, puis s'estompe", () => {
    expect(bubbleAlpha(-1)).toBe(0);
    expect(bubbleAlpha(0)).toBe(0);
    expect(bubbleAlpha(1)).toBe(1);
    expect(bubbleAlpha(4.6)).toBeGreaterThan(0);
    expect(bubbleAlpha(4.6)).toBeLessThan(1);
    expect(bubbleAlpha(10)).toBe(0);
  });

  it("deux bulles voisines ne se chevauchent jamais", () => {
    const boxes = [
      { id: "a", anchorX: 100, anchorY: 200, w: 120, h: 20 },
      { id: "b", anchorX: 130, anchorY: 205, w: 120, h: 20 },
      { id: "c", anchorX: 110, anchorY: 190, w: 120, h: 20 },
      { id: "d", anchorX: 600, anchorY: 200, w: 120, h: 20 },
    ];
    const placed = layoutBubbles(boxes, 800, 6);
    expect(placed).toHaveLength(4);
    for (const a of placed)
      for (const b of placed) {
        if (a === b) continue;
        const apart = a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y;
        expect(apart).toBe(true);
      }
    // Bulle isolée : juste au-dessus de sa pointe.
    const d = placed.find((p) => p.id === "d")!;
    expect(d.y).toBe(200 - 6 - 20);
    expect(d.x).toBe(540);
  });

  it("reste dans la largeur de la vue", () => {
    const [p] = layoutBubbles([{ id: "a", anchorX: 5, anchorY: 100, w: 120, h: 20 }], 800, 6);
    expect(p.x).toBeGreaterThanOrEqual(0);
  });
});
