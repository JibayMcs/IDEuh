import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { mockBackend } from "../test/backend";

const DELAY = 500;

// happy-dom lie les méthodes sur l'instance de `localStorage` au premier accès : un patch de
// `Storage.prototype` n'y serait jamais appelé, contrairement à un navigateur. On le remplace
// par un stockage dont les méthodes restent sur le prototype.
class FakeStorage {
  #data = new Map<string, string>();
  get length() {
    return this.#data.size;
  }
  key(i: number) {
    return [...this.#data.keys()][i] ?? null;
  }
  getItem(key: string) {
    return this.#data.get(key) ?? null;
  }
  setItem(key: string, value: string) {
    this.#data.set(key, String(value));
  }
  removeItem(key: string) {
    this.#data.delete(key);
  }
  clear() {
    this.#data.clear();
  }
}
const { setItem, removeItem, clear } = FakeStorage.prototype;

type Mirror = typeof import("./localStoreMirror");
let mirror: Mirror;

const save = () => mockBackend({ local_store_save: () => null });
const entries = (backend: ReturnType<typeof mockBackend>) => backend.argsOf("local_store_save").map((a) => a.entries);

/** Installe le miroir et laisse partir la copie de l'état de départ. */
async function install() {
  mirror.installLocalStoreMirror();
  await vi.advanceTimersByTimeAsync(DELAY);
}

beforeEach(async () => {
  vi.useFakeTimers();
  vi.stubGlobal("Storage", FakeStorage);
  vi.stubGlobal("localStorage", new FakeStorage());
  vi.stubGlobal("sessionStorage", new FakeStorage());
  // Module neuf à chaque test : ni écriture en attente ni envoi en cours d'un test précédent.
  vi.resetModules();
  mirror = await import("./localStoreMirror");
});

afterEach(async () => {
  await vi.advanceTimersByTimeAsync(DELAY * 2);
  Object.assign(FakeStorage.prototype, { setItem, removeItem, clear });
  vi.unstubAllGlobals();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("miroir du localStorage", () => {
  it("copie l'état de départ, clés d'IDEuh seulement", async () => {
    localStorage.setItem("ideuh.a", "1");
    localStorage.setItem("autre", "x");
    const backend = save();
    await install();
    expect(entries(backend)).toEqual([{ "ideuh.a": "1" }]);
  });

  it("recopie setItem, removeItem et clear", async () => {
    const backend = save();
    await install();

    localStorage.setItem("ideuh.a", "1");
    await vi.advanceTimersByTimeAsync(DELAY);
    expect(entries(backend).at(-1)).toEqual({ "ideuh.a": "1" });

    localStorage.setItem("ideuh.b", "2");
    await vi.advanceTimersByTimeAsync(DELAY);
    localStorage.removeItem("ideuh.a");
    await vi.advanceTimersByTimeAsync(DELAY);
    expect(entries(backend).at(-1)).toEqual({ "ideuh.b": "2" });

    localStorage.clear();
    await vi.advanceTimersByTimeAsync(DELAY);
    expect(entries(backend).at(-1)).toEqual({});
    expect(entries(backend)).toHaveLength(5);
  });

  it("ignore les autres clés et le sessionStorage", async () => {
    const backend = save();
    await install();
    localStorage.setItem("autre", "x");
    localStorage.removeItem("autre");
    sessionStorage.setItem("ideuh.a", "1");
    sessionStorage.removeItem("ideuh.a");
    sessionStorage.clear();
    await vi.advanceTimersByTimeAsync(DELAY);
    expect(entries(backend)).toHaveLength(1);
  });

  it("regroupe les écritures rapprochées en un seul envoi", async () => {
    const backend = save();
    await install();
    localStorage.setItem("ideuh.a", "1");
    await vi.advanceTimersByTimeAsync(DELAY / 2);
    localStorage.setItem("ideuh.a", "2");
    localStorage.setItem("ideuh.b", "3");
    expect(entries(backend)).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(DELAY / 2);
    expect(entries(backend).slice(1)).toEqual([{ "ideuh.a": "2", "ideuh.b": "3" }]);
  });

  it("attend la fin de l'envoi en cours avant le suivant", async () => {
    let finish = () => {};
    const backend = mockBackend({ local_store_save: () => new Promise<void>((done) => (finish = done)) });
    await install();
    localStorage.setItem("ideuh.a", "1");
    await vi.advanceTimersByTimeAsync(DELAY * 3);
    expect(entries(backend)).toHaveLength(1);
    finish();
    await vi.advanceTimersByTimeAsync(DELAY);
    expect(entries(backend).at(-1)).toEqual({ "ideuh.a": "1" });
    expect(entries(backend)).toHaveLength(2);
    finish();
  });

  it("flushLocalStore n'envoie pas en parallèle d'un envoi en vol", async () => {
    const finishes: (() => void)[] = [];
    const backend = mockBackend({
      local_store_save: () => new Promise<void>((done) => finishes.push(done)),
    });
    await install();
    localStorage.setItem("ideuh.a", "1");
    const done = mirror.flushLocalStore();
    // Le premier envoi (l'état de départ) est encore en vol : rien de nouveau ne part.
    expect(entries(backend)).toHaveLength(1);

    finishes[0]();
    await vi.advanceTimersByTimeAsync(0);
    expect(entries(backend)).toHaveLength(2);
    expect(entries(backend)[1]).toEqual({ "ideuh.a": "1" });

    finishes[1]();
    await done;
    await vi.advanceTimersByTimeAsync(DELAY);
    expect(entries(backend)).toHaveLength(2);
  });

  it("flushLocalStore n'envoie rien de plus si l'envoi en vol couvre déjà l'écriture", async () => {
    const finishes: (() => void)[] = [];
    const backend = mockBackend({
      local_store_save: () => new Promise<void>((done) => finishes.push(done)),
    });
    await install();
    const done = mirror.flushLocalStore();
    finishes[0]();
    await done;
    expect(entries(backend)).toHaveLength(1);
  });

  it("flushLocalStore envoie immédiatement, sans second envoi ensuite", async () => {
    const backend = save();
    await install();
    localStorage.setItem("ideuh.a", "1");
    const done = mirror.flushLocalStore();
    expect(entries(backend).slice(1)).toEqual([{ "ideuh.a": "1" }]);
    await done;
    await vi.advanceTimersByTimeAsync(DELAY);
    expect(entries(backend)).toHaveLength(2);
  });

  it("flushLocalStore sans rien à copier n'envoie rien", async () => {
    const backend = save();
    await install();
    await mirror.flushLocalStore();
    expect(entries(backend)).toHaveLength(1);
  });

  it("flushLocalStore n'attend pas indéfiniment un envoi bloqué", async () => {
    mockBackend({ local_store_save: () => new Promise<void>(() => {}) });
    mirror.installLocalStoreMirror();
    let done = false;
    void mirror.flushLocalStore().then(() => (done = true));
    await vi.advanceTimersByTimeAsync(499);
    expect(done).toBe(false);
    await vi.advanceTimersByTimeAsync(1);
    expect(done).toBe(true);
  });

  it.each(["pagehide", "beforeunload"])("envoie à la fermeture (%s)", async (event) => {
    const backend = save();
    await install();
    localStorage.setItem("ideuh.a", "1");
    window.dispatchEvent(new Event(event));
    expect(entries(backend).at(-1)).toEqual({ "ideuh.a": "1" });
  });

  it("une erreur d'envoi ne casse ni le localStorage ni les copies suivantes", async () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    let fail = true;
    const backend = mockBackend({
      local_store_save: () => {
        if (fail) throw new Error("disque plein");
      },
    });
    await install();
    localStorage.setItem("ideuh.a", "1");
    await expect(mirror.flushLocalStore()).resolves.toBeUndefined();
    expect(localStorage.getItem("ideuh.a")).toBe("1");
    expect(warn).toHaveBeenCalled();

    fail = false;
    localStorage.setItem("ideuh.b", "2");
    await vi.advanceTimersByTimeAsync(DELAY);
    expect(entries(backend).at(-1)).toEqual({ "ideuh.a": "1", "ideuh.b": "2" });
  });
});
