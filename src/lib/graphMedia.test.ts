import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({ graphMedia: vi.fn(), graphMediaSeen: vi.fn(async () => {}) }));
vi.mock("./events", () => ({ listen: vi.fn(async () => () => {}) }));
vi.mock("./api", () => ({ api: { graphMedia: mocks.graphMedia, graphMediaSeen: mocks.graphMediaSeen } }));
vi.mock("./store", () => ({ reportError: vi.fn(), state: { project: { root: "/p" } } }));

import { createComputed, createRoot } from "solid-js";
import type { GraphMedia } from "./api";
import {
  buildMediaIndex,
  loadMedia,
  markSeen,
  mediaCount,
  nodeMedia,
  scheduleMediaReload,
  unseenCount,
} from "./graphMedia";

const item = (id: number, nodeId: string, seen = false): GraphMedia => ({
  id,
  nodeId,
  at: id,
  path: `/p/${id}.png`,
  source: "",
  tool: "",
  size: 1,
  read: false,
  written: false,
  received: true,
  seen,
});

describe("index des médias", () => {
  it("groupe par nœud et compte les non vus en un passage", () => {
    const { byNode, counts } = buildMediaIndex([item(1, "a"), item(2, "b", true), item(3, "a", true), item(4, "a")]);
    expect(byNode.get("a")?.map((m) => m.id)).toEqual([1, 3, 4]);
    expect(counts).toEqual({
      total: 4,
      unseen: 2,
      nodes: { a: { count: 3, unseen: 2 }, b: { count: 1, unseen: 0 } },
    });
  });

  it("liste vide : rien", () => {
    expect(buildMediaIndex([]).counts).toEqual({ total: 0, unseen: 0, nodes: {} });
  });
});

describe("médias d'un graphe", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    mocks.graphMedia.mockReset();
  });
  afterEach(() => vi.useRealTimers());

  it("nodeMedia, mediaCount et unseenCount lisent l'index", async () => {
    mocks.graphMedia.mockResolvedValue([item(1, "a"), item(2, "a", true), item(3, "b")]);
    await loadMedia(7);
    expect(nodeMedia(7, "a").map((m) => m.id)).toEqual([1, 2]);
    expect(nodeMedia(7, "zzz")).toEqual([]);
    expect(mediaCount(7)).toBe(3);
    expect(mediaCount(7, "a")).toBe(2);
    expect(unseenCount(7)).toBe(2);
    expect(unseenCount(7, "a")).toBe(1);
    expect(unseenCount(99)).toBe(0);
  });

  it("markSeen éteint les pastilles du nœud puis du graphe", async () => {
    mocks.graphMedia.mockResolvedValue([item(1, "a"), item(2, "b")]);
    await loadMedia(8);
    markSeen(8, "a");
    expect(unseenCount(8, "a")).toBe(0);
    expect(unseenCount(8, "b")).toBe(1);
    markSeen(8, null);
    expect(unseenCount(8)).toBe(0);
    expect(mocks.graphMediaSeen).toHaveBeenCalledTimes(2);
  });

  it("la lecture de « seen » dans une vue suit markSeen (pastille, vignette)", async () => {
    mocks.graphMedia.mockResolvedValue([item(1, "a")]);
    await loadMedia(11);
    const seen: boolean[] = [];
    const dispose = createRoot((d) => {
      createComputed(() => seen.push(nodeMedia(11, "a")[0].seen));
      return d;
    });
    markSeen(11, "a");
    expect(seen).toEqual([false, true]);
    dispose();
  });

  it("regroupe les rechargements déclenchés par graph:media", async () => {
    mocks.graphMedia.mockResolvedValue([]);
    for (let i = 0; i < 20; i++) {
      scheduleMediaReload(9);
      await vi.advanceTimersByTimeAsync(50);
    }
    expect(mocks.graphMedia).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(400);
    expect(mocks.graphMedia).toHaveBeenCalledTimes(1);
  });

  it("ignore une réponse périmée arrivée après une plus récente", async () => {
    let slow!: (v: GraphMedia[]) => void;
    mocks.graphMedia.mockImplementationOnce(() => new Promise<GraphMedia[]>((r) => (slow = r)));
    mocks.graphMedia.mockResolvedValueOnce([item(1, "a"), item(2, "a")]);
    const first = loadMedia(10);
    await loadMedia(10);
    slow([item(1, "a")]);
    await first;
    expect(mediaCount(10, "a")).toBe(2);
  });
});
