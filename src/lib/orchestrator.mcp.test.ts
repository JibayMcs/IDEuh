// Questions du cœur à l'utilisateur : `mcp:ask` ouvre la boîte et rend le choix, `mcp:expired` la
// referme, `mcp:auto` signale une demande acceptée sans confirmation. Le bypass et le délai sont
// décidés par le cœur (crates/ideuh-core/src/core/question.rs).
import { beforeEach, describe, expect, it, vi } from "vitest";
import { emit, mockBackend } from "../test/backend";
import { answer, dialog } from "./dialogs";
import { setSettingsStore } from "./settings";
import { setState, state } from "./store";

const mocks = vi.hoisted(() => ({ notify: vi.fn(), report: vi.fn() }));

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

const run = {
  kind: "run",
  graphId: 3,
  title: "Graphe",
  nodes: 2,
  parallelism: 2,
  agentModel: "sonnet",
  autonomy: "auto",
  executor: "claude",
};
const merge = { kind: "merge", cleanup: false, repo: "", branch: "run/3", target: "main" };
const ask = (id: number, question: object) => emit("mcp:ask", { id, timeout: 900, ...question });

const backend = () =>
  mockBackend({
    mcp_reply: () => null,
    graph_get: () => Promise.reject(new Error("graphe absent du test")),
  });

beforeEach(() => {
  vi.clearAllMocks();
  setSettingsStore("security", "bypassPermissions", false);
  setState({ project: { root: "/p", name: "p" }, tabs: [], activeTab: null, graphs: [] });
});

describe("mcp:ask", () => {
  it.each([true, false])("le choix de l'utilisateur est rendu au cœur : %s", async (ok) => {
    const b = backend();
    ask(7, run);
    expect(dialog()?.message).toBe("orchestrator.mcp.runConfirm");
    expect(state.activeTab).toBe("graph:3");
    answer(ok);
    await vi.waitFor(() => expect(b.argsOf("mcp_reply")).toEqual([{ id: 7, ok }]));
    expect(dialog()).toBeNull();
    expect(mocks.notify).not.toHaveBeenCalled();
  });

  it("fusion acceptée : le cœur la mène, rien n'est lancé d'ici", async () => {
    const b = backend();
    ask(8, merge);
    answer(true);
    await vi.waitFor(() => expect(b.argsOf("mcp_reply")).toEqual([{ id: 8, ok: true }]));
    expect(b.argsOf("run_merge")).toEqual([]);
  });

  it("le bypass n'est pas décidé ici : une question reçue est toujours posée", () => {
    setSettingsStore("security", "bypassPermissions", true);
    backend();
    ask(9, { kind: "localChanges", files: ["a.txt"] });
    expect(dialog()?.message).toBe("tasks.run.localChanges");
    answer(false);
  });
});

describe("mcp:expired", () => {
  it("referme la boîte sans répondre, puis montre la question suivante", async () => {
    const b = backend();
    ask(10, merge);
    ask(11, run);
    ask(12, merge);
    // En attente, puis affichée : les deux sont retirées.
    emit("mcp:expired", { id: 11 });
    emit("mcp:expired", { id: 10 });
    expect(dialog()?.message).toBe("orchestrator.mcp.mergeConfirm");
    answer(true);
    await vi.waitFor(() => expect(b.argsOf("mcp_reply")).toEqual([{ id: 12, ok: true }]));
    expect(dialog()).toBeNull();
  });
});

describe("mcp:auto", () => {
  it("lancement et fusion sont signalés, sans boîte ni réponse", () => {
    const b = backend();
    emit("mcp:auto", run);
    expect(state.activeTab).toBe("graph:3");
    expect(mocks.notify).toHaveBeenLastCalledWith("orchestrator.mcp.autoRun", "info");
    emit("mcp:auto", merge);
    expect(mocks.notify).toHaveBeenLastCalledWith("orchestrator.mcp.autoMerge", "info");
    expect(dialog()).toBeNull();
    expect(b.argsOf("mcp_reply")).toEqual([]);
  });
});
