import { describe, expect, it } from "vitest";
import { commitGraph, graphWidth } from "./commitGraph";

const c = (id: string, ...parents: string[]) => ({ id, parents });

describe("graphe des branches", () => {
  it("historique linéaire : une seule voie", () => {
    const rows = commitGraph([c("c", "b"), c("b", "a"), c("a")]);
    expect(rows.map((r) => r.col)).toEqual([0, 0, 0]);
    expect(rows.map((r) => r.parents)).toEqual([[0], [0], []]);
    expect(graphWidth(rows)).toBe(1);
  });

  it("une branche fusionnée ouvre puis referme une voie", () => {
    // m fusionne f (branche : f → base) dans main (m → x → base).
    const rows = commitGraph([c("m", "x", "f"), c("f", "base"), c("x", "base"), c("base")]);
    expect(rows[0]).toMatchObject({ col: 0, parents: [0, 1] });
    expect(rows[1]).toMatchObject({ col: 1, incoming: [1], parents: [1] });
    // x : voie 0 ; son parent `base`, attendu en voie 1, revient en voie 0 (tronc à gauche).
    expect(rows[2]).toMatchObject({ col: 0, parents: [0], bottom: ["base"] });
    expect(rows[3]).toMatchObject({ col: 0, incoming: [0] });
    expect(graphWidth(rows)).toBe(2);
  });

  it("deux têtes de branche sans lien direct", () => {
    const rows = commitGraph([c("a2", "a1"), c("b1", "root"), c("a1", "root"), c("root")]);
    expect(rows.map((r) => r.col)).toEqual([0, 1, 0, 0]);
    expect(rows[3].incoming).toEqual([0]);
  });
});
