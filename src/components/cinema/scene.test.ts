import { describe, expect, it } from "vitest";
import type { NodeKind, NodeState } from "../../lib/api";
import { MERGE } from "../../lib/graphLayout";
import {
  buildScene,
  cratePosition,
  hitTest,
  hueOf,
  POSE_FRAMES,
  type SceneInput,
  stationPose,
} from "./scene";

const node = (id: string, depends: string[] = [], state: NodeState = "pending", kind: NodeKind = "agent"): SceneInput => ({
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
