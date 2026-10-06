import { describe, expect, it } from "vitest";
import { layoutGraph, MERGE, OBJECTIVE } from "./graphLayout";

describe("layoutGraph", () => {
  it("place les tâches en couches selon leurs dépendances", () => {
    const l = layoutGraph([
      { id: "t1", depends: [] },
      { id: "t2", depends: ["t1"] },
      { id: "t3", depends: ["t1"] },
      { id: "t4", depends: ["t2", "t3"] },
    ]);
    const layer = (id: string) => l.nodes.get(id)!.layer;
    expect([layer(OBJECTIVE), layer("t1"), layer("t2"), layer("t3"), layer("t4"), layer(MERGE)]).toEqual([
      0, 1, 2, 2, 3, 4,
    ]);
    // Objectif vers les racines, feuilles vers la fusion.
    expect(l.edges).toContainEqual({ from: OBJECTIVE, to: "t1" });
    expect(l.edges).toContainEqual({ from: "t4", to: MERGE });
    expect(l.edges.filter((e) => e.to === MERGE)).toHaveLength(1);
    // Deux nœuds d'une même couche ne se chevauchent pas.
    expect(l.nodes.get("t2")!.y).not.toBe(l.nodes.get("t3")!.y);
  });

  it("résiste aux dépendances inconnues et aux cycles", () => {
    const l = layoutGraph([
      { id: "a", depends: ["b", "fantome"] },
      { id: "b", depends: ["a"] },
    ]);
    expect(l.nodes.size).toBe(4);
    expect(l.edges.some((e) => e.from === "fantome")).toBe(false);
  });

  it("réduit les croisements", () => {
    // x1 → y2 et x2 → y1 : les enfants doivent suivre l'ordre de leurs parents.
    const l = layoutGraph([
      { id: "x1", depends: [] },
      { id: "x2", depends: [] },
      { id: "y1", depends: ["x2"] },
      { id: "y2", depends: ["x1"] },
    ]);
    const y = (id: string) => l.nodes.get(id)!.y;
    expect(Math.sign(y("x1") - y("x2"))).toBe(Math.sign(y("y2") - y("y1")));
  });

  it("garde les positions choisies à la main", () => {
    const l = layoutGraph([
      { id: "a", depends: [], x: 500, y: 300 },
      { id: "b", depends: ["a"] },
    ]);
    const a = l.nodes.get("a")!;
    const o = l.nodes.get(OBJECTIVE)!;
    // Le nœud placé reste où il est ; l'objectif à gauche de l'ensemble, la fusion à droite.
    expect([a.x, a.y]).toEqual([500, 300]);
    expect(l.minX).toBe(Math.min(...[...l.nodes.values()].map((p) => p.x)));
    expect(o.x).toBeLessThan(a.x);
    expect(l.nodes.get(MERGE)!.x).toBeGreaterThan(Math.max(a.x, l.nodes.get("b")!.x));
    expect(l.minX + l.width).toBeGreaterThan(a.x);
  });
});
