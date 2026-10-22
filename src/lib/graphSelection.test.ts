import { describe, expect, it } from "vitest";
import { movedGroup, nodesInRect, rectBetween, snappedOffset, snapTo, toggleId } from "./graphSelection";

const boxes = [
  { id: "a", x: 0, y: 0, w: 100, h: 50 },
  { id: "b", x: 200, y: 0, w: 100, h: 50 },
  { id: "c", x: 0, y: 200, w: 100, h: 50 },
];

describe("nodesInRect", () => {
  it("prend les cartes touchées, même partiellement", () => {
    expect(nodesInRect({ x1: 90, y1: 40, x2: 210, y2: 60 }, boxes)).toEqual(["a", "b"]);
  });
  it("ignore les cartes hors du rectangle", () => {
    expect(nodesInRect({ x1: 110, y1: 10, x2: 190, y2: 100 }, boxes)).toEqual([]);
  });
  it("accepte des coins dans le désordre", () => {
    expect(nodesInRect({ x1: 50, y1: 220, x2: 10, y2: 100 }, boxes)).toEqual(["c"]);
  });
  it("normalise le rectangle", () => {
    expect(rectBetween({ x: 5, y: 9 }, { x: 1, y: 2 })).toEqual({ x1: 1, y1: 2, x2: 5, y2: 9 });
  });
});

describe("toggleId", () => {
  it("ajoute puis retire sans modifier l'original", () => {
    const base = new Set(["a"]);
    const added = toggleId(base, "b");
    expect([...added]).toEqual(["a", "b"]);
    expect([...toggleId(added, "a")]).toEqual(["b"]);
    expect([...base]).toEqual(["a"]);
  });
});

describe("déplacement groupé", () => {
  it("aimante le nœud saisi et garde les positions relatives", () => {
    const starts = [
      { id: "a", x: 100, y: 100 },
      { id: "b", x: 203, y: 150 },
    ];
    const offset = snappedOffset(starts[0], 13, 5, 8);
    expect(offset).toEqual({ dx: 12, dy: 4 });
    const moved = movedGroup(starts, offset);
    expect(moved).toEqual([
      ["a", 112, 104],
      ["b", 215, 154],
    ]);
    expect(moved[1][1] - moved[0][1]).toBe(starts[1].x - starts[0].x);
  });
  it("un décalage nul reste nul sur une position alignée", () => {
    expect(snappedOffset({ x: 64, y: 32 }, 2, -3, 8)).toEqual({ dx: 0, dy: 0 });
    expect(snapTo(13, 8)).toBe(16);
  });
});
