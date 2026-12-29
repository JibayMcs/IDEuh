// Affichage de la passation : Solid demande au cœur et montre ce qu'il annonce. La machine à
// états et son déroulement sont testés en Rust (crates/ideuh-core/src/handoff/).
import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  handlers: new Map<string, (e: { payload: unknown }) => unknown>(),
  start: vi.fn(async () => {}),
  cancel: vi.fn(async () => {}),
  refresh: vi.fn(async () => {}),
  report: vi.fn(),
}));

vi.mock("./events", () => ({
  listen: async (event: string, handler: (e: { payload: unknown }) => unknown) => {
    mocks.handlers.set(event, handler);
    return () => {};
  },
}));
vi.mock("./api", async (orig) => {
  const m = await orig<typeof import("./api")>();
  return {
    ...m,
    api: {
      ...m.api,
      handoffStart: mocks.start,
      handoffCancel: mocks.cancel,
      handoffRefresh: mocks.refresh,
      conversationsList: async () => [],
    },
  };
});
vi.mock("./store", async (orig) => ({
  ...(await orig<typeof import("./store")>()),
  reportError: mocks.report,
}));
vi.mock("./i18n", async (orig) => ({
  ...(await orig<typeof import("./i18n")>()),
  t: (key: string, params?: Record<string, unknown>) => (params ? `${key} ${JSON.stringify(params)}` : key),
}));

import { cancelHandoff, handoffDisabledReason, handoffs, startHandoff } from "./conversations";
import { setState, state } from "./store";

const ID = "11111111-1111-4111-8111-111111111111";
const emit = (event: string, payload: unknown) => mocks.handlers.get(event)!({ payload });

beforeEach(() => {
  mocks.report.mockReset();
  setState("project", { root: "/projet" } as never);
  setState("claudeTabs", []);
});

describe("passation affichée", () => {
  it("pas de session ou état inconnu : pas prête", () => {
    expect(handoffDisabledReason(null)).toBe("claude.handoff.blocked.notReady");
    expect(handoffDisabledReason("inconnue")).toBe("claude.handoff.blocked.notReady");
  });

  it("reprend l'état annoncé par le cœur", () => {
    emit("handoff:changed", { sessionId: ID, blocker: null, running: false });
    expect(handoffDisabledReason(ID)).toBeNull();
    emit("handoff:changed", { sessionId: ID, blocker: "inProgress", running: true });
    expect(handoffDisabledReason(ID)).toBe("claude.handoff.blocked.inProgress");
    expect(handoffs[ID]?.running).toBe(true);
  });

  it("demande l'état de la session affichée, et transmet les actions", () => {
    setState("activeClaude", ID);
    expect(mocks.refresh).toHaveBeenCalledWith("/projet", ID);
    startHandoff(ID);
    cancelHandoff(ID);
    expect(mocks.start).toHaveBeenCalledWith(ID);
    expect(mocks.cancel).toHaveBeenCalledWith(ID);
  });

  it("reprise : l'onglet de la conversation créée par le cœur s'ouvre", async () => {
    await emit("handoff:resume", { sessionId: ID });
    expect(state.claudeTabs).toContain(ID);
    expect(state.activeClaude).toBe(ID);
  });

  it("échecs signalés avec leur motif", () => {
    emit("handoff:failed", { reason: "timeout", minutes: 2, message: null });
    expect(mocks.report).toHaveBeenLastCalledWith('claude.handoff.timeout {"min":2}');
    emit("handoff:failed", { reason: "error", minutes: 2, message: "disque plein" });
    expect(mocks.report).toHaveBeenLastCalledWith("disque plein");
  });
});
