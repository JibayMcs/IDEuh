import { describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ convertFileSrc: (p: string) => `asset://localhost${p}` }));

import type { GraphMedia } from "../../lib/api";
import { buildScene } from "./scene";
import { latestImages, screenAt } from "./screens";
import { SCREENS } from "./sprites";

let next = 1;
const media = (nodeId: string, path: string, at: number): GraphMedia => ({
  id: next++,
  nodeId,
  at,
  path,
  source: path,
  tool: "Read",
  size: 1,
  read: true,
  written: false,
  received: false,
  seen: false,
});

describe("dernière image d'un nœud", () => {
  it("garde l'image la plus récente de chaque nœud, sans vidéo ni son", () => {
    const old = media("a", "/p/old.png", 10);
    const shot = media("a", "/p/shot.webp", 30);
    const video = media("a", "/p/clip.mp4", 50);
    const other = media("b", "/p/b.jpg", 5);
    const latest = latestImages([old, shot, video, other, media("c", "/p/song.mp3", 99)]);
    expect(latest.get("a")).toBe(shot);
    expect(latest.get("b")).toBe(other);
    expect(latest.has("c")).toBe(false);
  });

  it("à égalité d'instant, la dernière enregistrée l'emporte", () => {
    const first = media("a", "/p/1.png", 10);
    const second = media("a", "/p/2.png", 10);
    expect(latestImages([second, first]).get("a")).toBe(second);
  });
});

describe("écran sous la souris", () => {
  it("trouve l'écran du poste d'un agent, pas celui d'une revue", () => {
    const scene = buildScene(
      [
        { id: "a", title: "A", kind: "agent", state: "running", depends: [] },
        { id: "r", title: "R", kind: "review", state: "pending", depends: ["a"] },
      ],
      {},
    );
    const a = scene.stations.find((s) => s.id === "a")!;
    const r = SCREENS.agent!;
    expect(screenAt(scene, a.machine.x + r.x + 2, a.machine.y + r.y + 2)).toBe("a");
    expect(screenAt(scene, a.machine.x + r.x + r.w + 4, a.machine.y + r.y + 2)).toBeNull();
    const rev = scene.stations.find((s) => s.id === "r")!;
    expect(screenAt(scene, rev.machine.x + 20, rev.machine.y + 8)).toBeNull();
  });
});
