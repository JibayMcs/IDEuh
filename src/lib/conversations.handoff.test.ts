// Câblage de la passation (startHandoff) : fin, annulation, commande non reconnue, délai figé
// au départ, plugin absent. La machine d'état pure est testée dans handoff.test.ts.
// Les envois passent par le vrai module Claude : des terminaux factices enregistrent ce qui
// est écrit dans chaque session.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({ create: vi.fn(), report: vi.fn() }));

vi.mock("./api", async (orig) => {
  const m = await orig<typeof import("./api")>();
  return { ...m, api: { ...m.api, conversationCreate: mocks.create, conversationsList: async () => [] } };
});
vi.mock("./store", async (orig) => ({
  ...(await orig<typeof import("./store")>()),
  reportError: mocks.report,
}));
vi.mock("./i18n", async (orig) => ({
  ...(await orig<typeof import("./i18n")>()),
  t: (key: string, params?: Record<string, unknown>) => (params ? `${key} ${JSON.stringify(params)}` : key),
}));

import { registerClaudeTerminal, setClaudeStatus } from "./claude";
import { HANDOFF_START_MS } from "./handoff";
import {
  RESUME_READY_MS,
  cancelHandoff,
  handoffDisabledReason,
  handoffs,
  setHandoffs,
  setPluginLoaded,
  startHandoff,
} from "./conversations";
import { setSettingsStore } from "./settings";
import { setState } from "./store";

const ID = "11111111-1111-4111-8111-111111111111";
const NEW_ID = "22222222-2222-4222-8222-222222222222";

/** Texte écrit dans chaque session, dans l'ordre. */
let writes: [string, string][] = [];
/** Envois (sans les Entrée « \r » qui suivent chaque commande). */
const sent = () => writes.filter(([, text]) => text !== "\r");

/** Laisse tourner les promesses (création de la conversation de reprise). */
const flush = async () => {
  for (let i = 0; i < 20; i++) await Promise.resolve();
};

beforeEach(() => {
  vi.useFakeTimers();
  writes = [];
  for (const id of [ID, NEW_ID]) {
    registerClaudeTerminal(id, { write: (text) => writes.push([id, text]), focus: () => {} });
    setClaudeStatus(id, { activity: "idle" });
  }
  mocks.create.mockReset().mockResolvedValue(NEW_ID);
  mocks.report.mockReset();
  setState("project", { root: "/projet" } as never);
  setState("conversations", [{ id: ID, engine: "claude" } as never]);
  setPluginLoaded(ID, true);
  setHandoffs(ID, undefined);
  setSettingsStore("claude", "handoffTimeoutMin", 15);
});

afterEach(() => {
  vi.clearAllTimers();
  vi.useRealTimers();
});

describe("startHandoff", () => {
  it("fin de passation : la reprise s'ouvre dans une nouvelle conversation", async () => {
    expect(handoffDisabledReason(ID)).toBeNull();
    startHandoff(ID);
    expect(sent()).toEqual([[ID, "/ideuh:handoff"]]);
    setClaudeStatus(ID, "activity", "working");
    setClaudeStatus(ID, "activity", "idle");
    expect(handoffs[ID]?.phase).toBe("done");
    await flush();
    expect(mocks.create).toHaveBeenCalledTimes(1);
    expect(sent().at(-1)).toEqual([NEW_ID, "/ideuh:reprise"]);
    expect(mocks.report).not.toHaveBeenCalled();
  });

  it("annulation : Échap interrompt le tour, puis aucune reprise ni message d'échec", async () => {
    startHandoff(ID);
    setClaudeStatus(ID, "activity", "working");
    cancelHandoff(ID);
    expect(handoffs[ID]?.phase).toBe("cancelled");
    vi.advanceTimersByTime(60_000);
    await flush();
    // Commande de passation, puis Échap (\u001b) dans le terminal : le tour de Claude s'arrête.
    expect(sent()).toEqual([
      [ID, "/ideuh:handoff"],
      [ID, "\u001b"],
    ]);
    expect(mocks.create).not.toHaveBeenCalled();
    expect(mocks.report).not.toHaveBeenCalled();
  });

  it("aucun tour dans le délai : la passation s'arrête avec le motif dédié", () => {
    startHandoff(ID);
    vi.advanceTimersByTime(HANDOFF_START_MS - 1);
    expect(handoffs[ID]?.phase).toBe("sent");
    vi.advanceTimersByTime(1);
    expect(handoffs[ID]?.phase).toBe("unrecognized");
    expect(mocks.report).toHaveBeenCalledWith("claude.handoff.unrecognized");
  });

  it("le délai est figé au départ : un changement pendant l'attente ne le modifie pas", () => {
    setSettingsStore("claude", "handoffTimeoutMin", 2);
    startHandoff(ID);
    setClaudeStatus(ID, "activity", "working");
    setSettingsStore("claude", "handoffTimeoutMin", 1);
    vi.advanceTimersByTime(90_000);
    expect(handoffs[ID]?.phase).toBe("working");
    vi.advanceTimersByTime(30_000);
    expect(handoffs[ID]?.phase).toBe("timeout");
    expect(mocks.report).toHaveBeenCalledWith('claude.handoff.timeout {"min":2}');
  });

  it("session lancée sans le plugin : rien n'est envoyé", () => {
    setPluginLoaded(ID, false);
    startHandoff(ID);
    expect(sent()).toEqual([]);
    expect(handoffs[ID]).toBeUndefined();
  });
});

describe("reprise dans la nouvelle conversation", () => {
  const terminal = (id: string) => ({ write: (text: string) => writes.push([id, text]), focus: () => {} });

  /** Passation terminée : la conversation de reprise est créée, son terminal n'est pas encore là. */
  const finishHandoff = async () => {
    registerClaudeTerminal(NEW_ID, null);
    startHandoff(ID);
    setClaudeStatus(ID, "activity", "working");
    setClaudeStatus(ID, "activity", "idle");
    await flush();
    // Laisse démarrer l'attente de la session (après la création de la conversation).
    await vi.advanceTimersByTimeAsync(0);
    expect(mocks.create).toHaveBeenCalledTimes(1);
  };

  it("la commande attend le terminal, puis la session démarrée", async () => {
    await finishHandoff();
    expect(sent().some(([id]) => id === NEW_ID)).toBe(false);
    // Le terminal de la nouvelle conversation s'enregistre, la session démarre (SessionStart).
    registerClaudeTerminal(NEW_ID, terminal(NEW_ID));
    setClaudeStatus(NEW_ID, { activity: "idle" });
    await vi.advanceTimersByTimeAsync(200);
    expect(sent().at(-1)).toEqual([NEW_ID, "/ideuh:reprise"]);
    expect(mocks.report).not.toHaveBeenCalled();
  });

  it("session qui ne démarre pas dans le délai : message clair, aucune commande", async () => {
    await finishHandoff();
    await vi.advanceTimersByTimeAsync(RESUME_READY_MS + 1000);
    expect(sent().some(([id]) => id === NEW_ID)).toBe(false);
    expect(mocks.report).toHaveBeenCalledWith("claude.handoff.resumeNotReady");
  });
});
