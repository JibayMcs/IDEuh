import { createSignal } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import LoadMore from "./LoadMore";

// IntersectionObserver simulé : le test décide quand la sentinelle devient visible.
class FakeObserver {
  static instances: FakeObserver[] = [];
  observed = new Set<Element>();
  observe = vi.fn((el: Element) => void this.observed.add(el));
  unobserve = vi.fn((el: Element) => void this.observed.delete(el));
  disconnect = vi.fn(() => this.observed.clear());
  constructor(
    readonly callback: (entries: { isIntersecting: boolean }[]) => void,
    readonly options?: IntersectionObserverInit,
  ) {
    FakeObserver.instances.push(this);
  }
  intersect(isIntersecting: boolean) {
    this.callback([{ isIntersecting }]);
  }
}

describe("LoadMore (pagination des médias)", () => {
  let host: HTMLDivElement;
  let dispose: () => void;

  beforeEach(() => {
    FakeObserver.instances = [];
    vi.stubGlobal("IntersectionObserver", FakeObserver);
    host = document.createElement("div");
    document.body.append(host);
  });
  afterEach(() => {
    dispose?.();
    host.remove();
    vi.unstubAllGlobals();
  });

  it("observe la sentinelle avec une marge, et appelle onMore quand elle devient visible", () => {
    const onMore = vi.fn();
    dispose = render(() => <LoadMore count={60} onMore={onMore} />, host);
    const [io] = FakeObserver.instances;
    expect(io.options?.rootMargin).toBe("240px");
    expect(io.observed.size).toBe(1);
    io.intersect(false);
    expect(onMore).not.toHaveBeenCalled();
    io.intersect(true);
    expect(onMore).toHaveBeenCalledTimes(1);
  });

  it("à chaque nouvelle tranche, réobserve la sentinelle (enchaîner les tranches)", () => {
    const onMore = vi.fn();
    const [count, setCount] = createSignal(60);
    dispose = render(() => <LoadMore count={count()} onMore={onMore} />, host);
    const [io] = FakeObserver.instances;
    io.unobserve.mockClear();
    io.observe.mockClear();
    setCount(120);
    expect(io.unobserve).toHaveBeenCalledTimes(1);
    expect(io.observe).toHaveBeenCalledTimes(1);
    expect(io.observed.size).toBe(1);
  });

  it("se détache à la destruction", () => {
    dispose = render(() => <LoadMore count={60} onMore={() => {}} />, host);
    const [io] = FakeObserver.instances;
    dispose();
    expect(io.disconnect).toHaveBeenCalledTimes(1);
    dispose = () => {};
  });

  it("sans IntersectionObserver (environnement minimal) : rendu sans erreur, jamais d'appel", () => {
    vi.stubGlobal("IntersectionObserver", undefined);
    const onMore = vi.fn();
    dispose = render(() => <LoadMore count={60} onMore={onMore} />, host);
    expect(host.querySelector(".media-more")).not.toBeNull();
    expect(onMore).not.toHaveBeenCalled();
  });
});
