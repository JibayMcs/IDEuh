import { beforeEach, describe, expect, it, vi } from "vitest";
import { emit, mockBackend } from "../test/backend";
import { setState } from "./store";
import { leaseHolder, leaseMessage, readOnly } from "./lease";

const holder = { pid: 4242, app: "IDEuh" };
const open = (root: string) => setState({ project: { root, name: root } });

beforeEach(() => {
  vi.clearAllMocks();
  mockBackend({ project_lease: () => null });
  setState({ project: null });
});

// `refreshLease` n'est pas exporté : il est déclenché par le changement de projet.
describe("bail du projet", () => {
  it("lit le bail à l'ouverture d'un projet", async () => {
    const backend = mockBackend({ project_lease: () => holder });
    open("/p");
    await vi.waitFor(() => expect(leaseHolder()).toEqual(holder));
    expect(readOnly()).toBe(true);
    expect(backend.argsOf("project_lease")).toEqual([{ root: "/p" }]);
  });

  it("repart de zéro au changement de projet", async () => {
    mockBackend({ project_lease: ({ root }) => (root === "/p" ? holder : null) });
    open("/p");
    await vi.waitFor(() => expect(leaseHolder()).toEqual(holder));
    open("/q");
    expect(leaseHolder()).toBeNull();
    expect(readOnly()).toBe(false);
  });

  it("ignore la réponse tardive d'un projet quitté", async () => {
    let answer = (_: typeof holder) => {};
    mockBackend({
      project_lease: ({ root }) => (root === "/p" ? new Promise((done) => (answer = done)) : null),
    });
    open("/p");
    open("/q");
    answer(holder);
    await new Promise((done) => setTimeout(done));
    expect(leaseHolder()).toBeNull();
  });

  it("reste libre si la lecture échoue", async () => {
    const backend = mockBackend({});
    open("/p");
    await new Promise((done) => setTimeout(done));
    expect(backend.argsOf("project_lease")).toHaveLength(1);
    expect(leaseHolder()).toBeNull();
  });

  it("suit l'événement lease:changed", () => {
    emit("lease:changed", holder);
    expect(leaseHolder()).toEqual(holder);
    expect(readOnly()).toBe(true);
    emit("lease:changed", null);
    expect(leaseHolder()).toBeNull();
    expect(readOnly()).toBe(false);
  });

  it("message avec le PID, ou sans tant qu'il est inconnu", () => {
    expect(leaseMessage(holder)).toContain("4242");
    const unknown = leaseMessage({ pid: 0, app: "" });
    expect(unknown).toContain("IDEuh");
    expect(unknown).not.toMatch(/\d|\{/);
  });
});
