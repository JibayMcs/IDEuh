// Listener `mcp:ask` (demandes de Claude par le MCP) : en bypass, la demande est validée sans
// boîte de confirmation ; hors bypass, elle est confirmée. La décision pure est dans mcpAsk.test.ts.
import { beforeEach, describe, expect, it, vi } from "vitest";
import { emit, mockBackend } from "../test/backend";
import { setSettingsStore } from "./settings";
import { setState } from "./store";

const mocks = vi.hoisted(() => ({ ask: vi.fn(), merge: vi.fn(), notify: vi.fn(), report: vi.fn() }));

vi.mock("./dialogs", async (orig) => ({ ...(await orig<typeof import("./dialogs")>()), ask: mocks.ask }));
vi.mock("./tasks", async (orig) => ({
  ...(await orig<typeof import("./tasks")>()),
  mergeRunResult: mocks.merge,
}));
vi.mock("./store", async (orig) => ({
  ...(await orig<typeof import("./store")>()),
  notify: mocks.notify,
  reportError: mocks.report,
}));
vi.mock("./i18n", async (orig) => ({
  ...(await orig<typeof import("./i18n")>()),
  t: (key: string) => key,
}));

import "./orchestrator";

const runAsk = {
  id: 7,
  kind: "run",
  graphId: 3,
  title: "Graphe",
  nodes: 2,
  parallelism: 2,
  agentModel: "sonnet",
  autonomy: "auto",
  executor: "claude",
};
const mergeAsk = { id: 8, kind: "merge", cleanup: false, repo: "", branch: "run/3", target: "main" };

/** Réponses du backend : `mcp_reply` consigne ce que IDEuh renvoie à Claude. */
const backend = () =>
  mockBackend({
    mcp_reply: () => null,
    graph_get: () => Promise.reject(new Error("graphe absent du test")),
  });

beforeEach(() => {
  vi.clearAllMocks();
  mocks.merge.mockResolvedValue({ ok: true, message: "fusionné" });
  mocks.ask.mockResolvedValue(true);
  setState({ project: { root: "/p", name: "p" }, tabs: [], activeTab: null, graphs: [] });
});

describe("mcp:ask en bypass", () => {
  beforeEach(() => setSettingsStore("security", "bypassPermissions", true));

  it("lancement de graphe : pas de boîte, réponse ok, notification", async () => {
    const b = backend();
    emit("mcp:ask", runAsk);
    await vi.waitFor(() => expect(b.argsOf("mcp_reply")).toHaveLength(1));
    expect(mocks.ask).not.toHaveBeenCalled();
    expect(b.argsOf("mcp_reply")[0]).toEqual({ id: 7, ok: true, message: "" });
    expect(mocks.notify).toHaveBeenCalledWith("orchestrator.mcp.autoRun", "info");
  });

  it("fusion : pas de boîte, fusion menée, réponse ok, notification", async () => {
    const b = backend();
    emit("mcp:ask", mergeAsk);
    await vi.waitFor(() => expect(b.argsOf("mcp_reply")).toHaveLength(1));
    expect(mocks.ask).not.toHaveBeenCalled();
    expect(mocks.merge).toHaveBeenCalledWith("", false);
    expect(b.argsOf("mcp_reply")[0]).toEqual({ id: 8, ok: true, message: "fusionné" });
    expect(mocks.notify).toHaveBeenCalledWith("orchestrator.mcp.autoMerge", "info");
  });
});

describe("mcp:ask hors bypass", () => {
  beforeEach(() => setSettingsStore("security", "bypassPermissions", false));

  it("lancement confirmé : la boîte est ouverte, réponse ok, pas de notification automatique", async () => {
    const b = backend();
    emit("mcp:ask", runAsk);
    await vi.waitFor(() => expect(b.argsOf("mcp_reply")).toHaveLength(1));
    expect(mocks.ask).toHaveBeenCalledTimes(1);
    expect(b.argsOf("mcp_reply")[0]).toEqual({ id: 7, ok: true, message: "" });
    expect(mocks.notify).not.toHaveBeenCalled();
  });

  it("lancement refusé : réponse refusée, aucune notification", async () => {
    mocks.ask.mockResolvedValue(false);
    const b = backend();
    emit("mcp:ask", runAsk);
    await vi.waitFor(() => expect(b.argsOf("mcp_reply")).toHaveLength(1));
    expect(b.argsOf("mcp_reply")[0]).toEqual({ id: 7, ok: false, message: "" });
    expect(mocks.notify).not.toHaveBeenCalled();
  });

  it("fusion refusée : pas de fusion, réponse refusée", async () => {
    mocks.ask.mockResolvedValue(false);
    const b = backend();
    emit("mcp:ask", mergeAsk);
    await vi.waitFor(() => expect(b.argsOf("mcp_reply")).toHaveLength(1));
    expect(mocks.merge).not.toHaveBeenCalled();
    expect(b.argsOf("mcp_reply")[0]).toEqual({ id: 8, ok: false, message: "" });
  });
});
