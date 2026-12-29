// Affichage des questions du cœur. La décision (bypass, délai) est testée dans
// crates/ideuh-core/src/core/question.rs.
import { describe, expect, it, vi } from "vitest";

vi.mock("./i18n", async (orig) => ({
  ...(await orig<typeof import("./i18n")>()),
  t: (key: string, params?: object) => (params ? `${key} ${JSON.stringify(params)}` : key),
}));

import { autoNotice, questionDialog, type McpRequest } from "./mcpAsk";

const run: McpRequest = {
  kind: "run",
  graphId: 3,
  title: "G",
  nodes: 2,
  parallelism: 2,
  agentModel: "sonnet",
  autonomy: "auto",
  executor: "claude",
};
const merge: McpRequest = { kind: "merge", cleanup: true, repo: "", branch: "ideuh/run-3", target: "main" };
const cleanup: McpRequest = { kind: "cleanup", project: "p", count: 12, size: "1 Go", items: [] };

describe("questionDialog", () => {
  it("demandes de Claude : un bouton par choix, boîte non refermable", () => {
    for (const [q, ok] of [
      [run, "orchestrator.mcp.run"],
      [merge, "orchestrator.mcp.merge"],
      [cleanup, "orchestrator.mcp.cleanup"],
    ] as const) {
      const { message, options } = questionDialog(q);
      expect(message).toContain(`${ok}Confirm`);
      expect(options).toEqual({
        title: "orchestrator.mcp.title",
        okLabel: ok,
        cancelLabel: "orchestrator.mcp.refuse",
        dismissible: false,
      });
    }
  });

  it("lancement : l'exécuteur est nommé s'il n'est pas Claude", () => {
    expect(questionDialog(run).message).toContain('"model":"sonnet"');
    expect(questionDialog({ ...run, executor: "codex", agentModel: "x" }).message).toContain('"model":"codex x"');
  });

  it("nettoyage : dix éléments au plus", () => {
    const items = Array.from({ length: 12 }, (_, i) => `e${i}`);
    const { message } = questionDialog({ ...cleanup, items });
    expect(message).toContain("e9\\n…");
    expect(message).not.toContain("e10");
  });

  it("modifications locales : action risquée, refermable", () => {
    const { message, options } = questionDialog({ kind: "localChanges", files: ["a.txt", "b.txt"] });
    expect(message).toContain('"count":2,"files":"a.txt\\nb.txt"');
    expect(options).toMatchObject({ kind: "warning", okLabel: "tasks.run.stashAndMerge" });
    expect(options.dismissible).toBeUndefined();
  });
});

it("autoNotice : un message par demande", () => {
  expect(autoNotice(run)).toBe('orchestrator.mcp.autoRun {"id":3}');
  expect(autoNotice(merge)).toBe("orchestrator.mcp.autoMerge");
  expect(autoNotice(cleanup)).toBe('orchestrator.mcp.autoCleanup {"project":"p"}');
});
