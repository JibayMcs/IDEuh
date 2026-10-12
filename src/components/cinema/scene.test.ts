import { describe, expect, it } from "vitest";
import type { NodeKind, NodeState } from "../../lib/api";
import { MERGE } from "../../lib/graphLayout";
import {
  beltTraffic,
  buildScene,
  cratePosition,
  FORKLIFT_W,
  forkliftAt,
  hitTest,
  hueOf,
  overlaps,
  parcelX,
  POSE_FRAMES,
  porterAt,
  type SceneInput,
  stationPose,
} from "./scene";

const node = (
  id: string,
  depends: string[] = [],
  state: NodeState = "pending",
  kind: NodeKind = "agent",
): SceneInput => ({
  id,
  title: id,
  kind,
  state,
  depends,
});

describe("buildScene", () => {
  it("range les stations en colonnes selon les couches de dépendances", () => {
    const s = buildScene([node("t1"), node("t2", ["t1"]), node("t3", ["t1"]), node("t4", ["t2", "t3"])]);
    const at = (id: string) => s.stations.find((st) => st.id === id)!;
    expect(["t1", "t2", "t3", "t4"].map((id) => at(id).layer)).toEqual([1, 2, 2, 3]);
    expect(at("t1").x).toBeLessThan(at("t2").x);
    expect(at("t2").x).toBe(at("t3").x);
    expect(at("t3").x).toBeLessThan(at("t4").x);
    // Deux stations d'une même couche ne se chevauchent pas.
    expect(Math.abs(at("t2").y - at("t3").y)).toBeGreaterThanOrEqual(at("t2").h);
    // Le portail ferme la chaîne, le tapis y mène, sous toutes les stations.
    for (const st of s.stations) {
      expect(st.x + st.w).toBeLessThanOrEqual(s.portal.x);
      expect(st.y + st.h).toBeLessThanOrEqual(s.belt.y);
    }
    expect(s.belt.x + s.belt.w).toBe(s.portal.x);
    expect(s.portal.x + s.portal.w).toBeLessThanOrEqual(s.width);
    expect(s.belt.y + s.belt.h).toBeLessThanOrEqual(s.height);
  });

  it("pose un tuyau par dépendance connue, de l'amont vers l'aval", () => {
    const s = buildScene([node("a"), node("b", ["a", "fantome"]), node("c", ["a", "b"])]);
    expect(s.pipes.map((p) => `${p.from}>${p.to}`).sort()).toEqual(["a>b", "a>c", "b>c"]);
    for (const p of s.pipes) {
      const first = p.points[0];
      const last = p.points[p.points.length - 1];
      expect(first.x).toBeLessThan(last.x);
      // Segments orthogonaux seulement.
      p.points.slice(1).forEach((q, i) => expect(q.x === p.points[i].x || q.y === p.points[i].y).toBe(true));
    }
  });

  it("garde les charges CPU, une teinte stable par nœud, et tient sans nœud", () => {
    const s = buildScene([node("a"), node("b")], { cpu: { a: 140 }, changedAt: { b: 12 } });
    expect(s.stations.find((st) => st.id === "a")!.cpu).toBe(140);
    expect(s.stations.find((st) => st.id === "b")!.changedAt).toBe(12);
    expect(s.stations.find((st) => st.id === "b")!.cpu).toBeNull();
    expect(hueOf("a")).toBe(hueOf("a"));
    expect(hueOf("a")).not.toBe(hueOf("b"));
    const empty = buildScene([]);
    expect(empty.stations).toEqual([]);
    expect(empty.width).toBeGreaterThan(0);
  });
});

describe("décor", () => {
  // Graphe d'une vingtaine de nœuds sur plusieurs couches, avec des dépendances croisées.
  const big = Array.from({ length: 20 }, (_, i) =>
    node(`n${i}`, i < 4 ? [] : [`n${i - 4}`, ...(i % 3 ? [`n${i - 3}`] : [])]),
  );

  it("tire le même décor de la même graine, un autre d'une autre", () => {
    const a = buildScene(big);
    // Les états changent à chaque instant : le décor, lui, ne bouge pas.
    const b = buildScene(big.map((n) => ({ ...n, state: "running" as NodeState })));
    expect(b.seed).toBe(a.seed);
    expect(b.decor).toEqual(a.decor);
    expect(b.decorKey).toBe(a.decorKey);
    const c = buildScene(big, { seed: "un autre graphe" });
    expect(c.seed).not.toBe(a.seed);
    expect(c.decor).not.toEqual(a.decor);
  });

  it("est riche : mur, fenêtres, lampes, étagères, caisses, plantes...", () => {
    const kinds = new Set<string>();
    for (const seed of ["a", "b", "c", "d", "e"]) for (const d of buildScene(big, { seed }).decor) kinds.add(d.kind);
    for (const k of ["window", "lamp", "shelf", "crates", "plant", "pallet", "stain", "cable", "extinguisher"])
      expect(kinds).toContain(k);
    const s = buildScene(big);
    expect(s.decor.filter((d) => d.kind === "window").length).toBeGreaterThanOrEqual(4);
    expect(s.wall.y).toBe(0);
    for (const st of s.stations) expect(st.y).toBeGreaterThanOrEqual(s.wall.y + s.wall.h);
  });

  it("ne pose rien sur une station, un tuyau, le tapis, l'allée ni le portail", () => {
    for (const seed of ["x", "y", "z", "graphe 42", "cinéma"]) {
      for (const nodes of [big, big.slice(0, 3), [node("seul")], []]) {
        const s = buildScene(nodes, { seed });
        const belt = { ...s.belt, y: s.belt.y - 3, h: s.belt.h + 3 };
        for (const d of s.decor) {
          for (const st of s.stations) expect(overlaps(d, st), `${d.kind} sur ${st.id}`).toBe(false);
          expect(overlaps(d, s.portal), `${d.kind} sur le portail`).toBe(false);
          expect(overlaps(d, belt), `${d.kind} sur le tapis`).toBe(false);
          expect(overlaps(d, s.lane), `${d.kind} dans l'allée`).toBe(false);
          for (const p of s.pipes)
            p.points.slice(1).forEach((q, i) => {
              const a = p.points[i];
              const seg = {
                x: Math.min(a.x, q.x) - 2,
                y: Math.min(a.y, q.y) - 2,
                w: Math.abs(q.x - a.x) + 4,
                h: Math.abs(q.y - a.y) + 4,
              };
              expect(overlaps(d, seg), `${d.kind} sur un tuyau`).toBe(false);
            });
          // Dans l'usine, et pas un pixel de travers.
          expect(d.x).toBeGreaterThanOrEqual(0);
          expect(d.y).toBeGreaterThanOrEqual(0);
          expect(d.x + d.w).toBeLessThanOrEqual(s.width);
          expect(d.y + d.h).toBeLessThanOrEqual(s.height);
          expect(Number.isInteger(d.x) && Number.isInteger(d.y)).toBe(true);
        }
      }
    }
  });
});

describe("animations de l'usine", () => {
  it("roule des colis sur le tapis quand des nœuds attendent la fusion", () => {
    const idle = buildScene([node("a", [], "running")]);
    expect(beltTraffic(idle).parcels).toBe(0);
    const busy = buildScene([node("a", [], "queued"), node("b", [], "integrating")]);
    const { parcels, speed } = beltTraffic(busy);
    expect(parcels).toBeGreaterThan(0);
    for (const t of [0, 3.3, 17.9])
      for (let i = 0; i < parcels; i++) {
        const x = parcelX(busy, i, parcels, t, speed);
        expect(x).toBeGreaterThanOrEqual(busy.belt.x);
        expect(x).toBeLessThanOrEqual(busy.portal.x + 8);
      }
  });

  it("fait passer le chariot dans l'allée de temps en temps", () => {
    const s = buildScene([node("a"), node("b", ["a"]), node("c", ["b"])]);
    const seen = Array.from({ length: 240 }, (_, i) => forkliftAt(s, i / 2));
    expect(seen.some((f) => f === null)).toBe(true);
    const moving = seen.filter((f) => f !== null);
    expect(moving.some((f) => f.dir === 1 && f.loaded)).toBe(true);
    expect(moving.some((f) => f.dir === -1)).toBe(true);
    for (const f of moving) {
      expect(f.y).toBeGreaterThanOrEqual(s.lane.y - 1);
      expect(f.x + FORKLIFT_W).toBeLessThanOrEqual(s.portal.x);
    }
  });

  it("envoie un porteur au portail juste après la fusion", () => {
    const s = buildScene([node("a", [], "merged"), node("b", [], "running")], { changedAt: { a: 10, b: 10 } });
    const [a, b] = s.stations;
    expect(porterAt(s, b, 11)).toBeNull();
    expect(porterAt(s, a, 9)).toBeNull();
    const p1 = porterAt(s, a, 10.5)!;
    const p2 = porterAt(s, a, 12)!;
    expect(p2.x).toBeGreaterThan(p1.x);
    expect(p1.y).toBeGreaterThanOrEqual(s.lane.y);
    expect(porterAt(s, a, 100)).toBeNull();
  });

  it("multiplie les étincelles avec la charge CPU", () => {
    const sparks = (cpu: number) => stationPose("running", "agent", 0, { cpu });
    expect(sparks(30).sparks).toBe(false);
    expect(sparks(70).sparks).toBe(true);
    expect(sparks(180).sparkCount).toBeGreaterThan(sparks(70).sparkCount);
  });
});

describe("stationPose", () => {
  it("choisit la pose selon l'état", () => {
    const pose = (state: NodeState, kind: NodeKind = "agent", since?: number) =>
      stationPose(state, kind, 10, { since }).pose;
    expect(pose("pending")).toBe("sleep");
    expect(pose("pending", "agent", 1)).toBe("wait");
    expect(pose("ready")).toBe("idle");
    expect(pose("running")).toBe("type");
    expect(pose("running", "test")).toBe("inspect");
    expect(pose("running", "review")).toBe("read");
    expect(pose("verifying")).toBe("inspect");
    expect(pose("repairing")).toBe("repair");
    expect(pose("reviewing")).toBe("read");
    expect(pose("queued", "agent", 0.5)).toBe("carry");
    expect(pose("merged", "agent", 1)).toBe("jump");
    expect(pose("merged")).toBe("idle");
    expect(pose("blocked")).toBe("alert");
    expect(pose("failed")).toBe("slump");
    expect(pose("skipped")).toBe("sleep");
  });

  it("allume le bon voyant, fait clignoter les alertes, éteint les stations sautées", () => {
    expect(stationPose("merged", "agent", 0).light).toBe("green");
    expect(stationPose("failed", "agent", 0).light).toBe("grey");
    const blocked = [0, 0.25, 0.5, 0.75].map((t) => stationPose("blocked", "agent", t));
    expect(blocked.every((p) => p.light === "red")).toBe(true);
    expect(new Set(blocked.map((p) => p.lightOn)).size).toBe(2);
    const skipped = stationPose("skipped", "shell", 0);
    expect(skipped).toMatchObject({ light: "off", machineOn: false, dim: true });
    expect(stationPose("queued", "agent", 0).crate).toBe(true);
    expect(stationPose("integrating", "agent", 0).crate).toBe(true);
    expect(stationPose("running", "agent", 0).crate).toBe(false);
  });

  it("anime les poses sur leurs images", () => {
    const frames = new Set(Array.from({ length: 40 }, (_, i) => stationPose("running", "agent", i / 20).frame));
    expect(frames.size).toBe(POSE_FRAMES.type);
    for (const f of frames) expect(f).toBeLessThan(POSE_FRAMES.type);
  });

  it("règle la fumée sur la charge CPU des postes actifs", () => {
    const smoke = (cpu?: number, state: NodeState = "running") => stationPose(state, "shell", 0, { cpu }).smoke;
    expect(smoke()).toBeGreaterThan(0);
    expect(smoke(10)).toBeLessThan(smoke(90));
    expect(smoke(250)).toBeLessThanOrEqual(1.5);
    expect(smoke(90, "pending")).toBe(0);
    expect(stationPose("running", "shell", 0, { cpu: 95 }).sparks).toBe(true);
  });
});

describe("cratePosition", () => {
  it("met une caisse sur le tapis, entre la station et le portail", () => {
    const s = buildScene([node("a", [], "integrating"), node("b", [], "running")]);
    const [a, b] = s.stations;
    expect(cratePosition(s, b, 1)).toBeNull();
    for (const t of [0, 1.3, 2.7]) {
      const p = cratePosition(s, a, t)!;
      expect(p.y).toBeGreaterThanOrEqual(s.belt.y);
      expect(p.x).toBeGreaterThanOrEqual(a.x);
      expect(p.x).toBeLessThan(s.portal.x);
    }
  });
});

describe("hitTest", () => {
  it("renvoie le nœud sous le point, le portail, ou rien", () => {
    const s = buildScene([node("a"), node("b", ["a"])]);
    const b = s.stations.find((st) => st.id === "b")!;
    expect(hitTest(s, b.x + 1, b.y + 1)).toBe("b");
    expect(hitTest(s, b.worker.x + 8, b.worker.y + 10)).toBe("b");
    expect(hitTest(s, s.portal.x + 10, s.portal.y + 10)).toBe(MERGE);
    expect(hitTest(s, 0, 0)).toBeNull();
    expect(hitTest(s, b.x + b.w, b.y)).toBeNull();
  });
});
