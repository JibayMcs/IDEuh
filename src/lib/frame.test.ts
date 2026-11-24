import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { frameScheduler } from "./frame";

// Images d'animation simulées : `flush` joue l'image prévue, comme le ferait le navigateur.
let frames: Map<number, FrameRequestCallback>;
let nextId: number;
const flush = () => {
  const due = [...frames.values()];
  frames.clear();
  due.forEach((cb) => cb(0));
};

describe("frameScheduler (glisser de groupe)", () => {
  beforeEach(() => {
    frames = new Map();
    nextId = 1;
    vi.stubGlobal(
      "requestAnimationFrame",
      vi.fn((cb: FrameRequestCallback) => {
        const id = nextId++;
        frames.set(id, cb);
        return id;
      }),
    );
    vi.stubGlobal(
      "cancelAnimationFrame",
      vi.fn((id: number) => frames.delete(id)),
    );
  });
  afterEach(() => vi.unstubAllGlobals());

  it("une seule image prévue, même pour plusieurs positions de souris", () => {
    const run = vi.fn();
    const f = frameScheduler(run);
    f.schedule();
    f.schedule();
    f.schedule();
    expect(frames.size).toBe(1);
    flush();
    expect(run).toHaveBeenCalledTimes(1);
  });

  it("après une image, la suivante se reprogramme", () => {
    const run = vi.fn();
    const f = frameScheduler(run);
    f.schedule();
    flush();
    f.schedule();
    expect(frames.size).toBe(1);
    flush();
    expect(run).toHaveBeenCalledTimes(2);
  });

  it("cancel efface l'image prévue : rien ne s'applique après le relâchement", () => {
    const run = vi.fn();
    const f = frameScheduler(run);
    f.schedule();
    f.cancel();
    expect(cancelAnimationFrame).toHaveBeenCalledTimes(1);
    expect(frames.size).toBe(0);
    flush();
    expect(run).not.toHaveBeenCalled();
  });

  it("cancel sans image prévue ne fait rien", () => {
    const f = frameScheduler(vi.fn());
    f.cancel();
    expect(cancelAnimationFrame).not.toHaveBeenCalled();
  });

  it("après cancel, un nouveau geste reprogramme normalement", () => {
    const run = vi.fn();
    const f = frameScheduler(run);
    f.schedule();
    f.cancel();
    f.schedule();
    expect(frames.size).toBe(1);
    flush();
    expect(run).toHaveBeenCalledTimes(1);
  });
});
