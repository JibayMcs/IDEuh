import { describe, expect, it } from "vitest";
import { mockBackend } from "../test/backend";

const { setState, state } = await import("./store");
const run = await import("./run");

describe("configurations d'exécution", () => {
  it("lance une configuration détectée sans variables d'environnement", async () => {
    setState("project", { root: "/p", name: "p" });
    // Le backend omet `env` quand il est vide.
    const detected = {
      id: "godot::Godot : Aera",
      name: "Godot : Aera",
      command: "godot --path .",
      cwd: "",
      kind: "godot",
    };
    mockBackend({ run_configs: () => ({ saved: [], detected: [detected], error: null }) });
    await run.refreshRunConfigs();
    run.runConfig(run.selectedConfig()!);
    const term = state.terminals[state.terminals.length - 1];
    expect(state.terminalInfo[term]).toMatchObject({ run: detected.id, shellCommand: "godot --path .", env: [] });
  });
});
