import { describe, expect, it } from "vitest";
import { parseLive } from "./liveChecks";

const mark = (o: object) => `\n\u001e${JSON.stringify(o)}\n`;

describe("parseLive", () => {
  it("découpe le journal en étapes et en gates", () => {
    const text =
      mark({ phase: "verify", at: 1000 }) +
      mark({ note: "waiting", at: 1100 }) +
      mark({ start: "build", command: "dotnet build", at: 2000 }) +
      "Restoring...\nBuild succeeded." +
      mark({ end: "build", passed: true, code: 0, ms: 3000, at: 5000 }) +
      mark({ start: "tests", command: "dotnet test", at: 5000 }) +
      "Passed 12\n" +
      mark({ end: "tests", passed: false, code: 1, ms: 800, at: 5800 }) +
      mark({ phase: "integrate:ideuh/run-3", at: 9000 }) +
      mark({ start: "build", command: "dotnet build", at: 9100 }) +
      "en cours";
    const phases = parseLive(text);
    expect(phases.map((p) => p.kind)).toEqual(["verify", "integrate:ideuh/run-3"]);
    expect(phases[0].notes).toEqual([{ kind: "waiting", detail: undefined, at: 1100 }]);
    expect(phases[0].gates.map((g) => [g.name, g.passed, g.ms, g.output])).toEqual([
      ["build", true, 3000, "Restoring...\nBuild succeeded."],
      ["tests", false, 800, "Passed 12"],
    ]);
    // Gate en cours : pas de fin, sortie partielle.
    const running = phases[1].gates[0];
    expect([running.end, running.output]).toEqual([undefined, "en cours"]);
  });

  it("lit le processus, la cause et le nettoyage d'une gate", () => {
    const text =
      mark({ start: "tests", command: "godot", at: 1 }) +
      mark({ process: "tests", pid: 42, scope: "ideuh-gate-1-a.scope", at: 2 }) +
      "sortie" +
      mark({ end: "tests", passed: false, code: null, ms: 5, cause: "timeout", cleanupConfirmed: true, at: 6 });
    const [g] = parseLive(text)[0].gates;
    expect([g.pid, g.scope, g.cause, g.cleanupConfirmed, g.output]).toEqual([
      42,
      "ideuh-gate-1-a.scope",
      "timeout",
      true,
      "sortie",
    ]);
  });

  it("ignore un journal vide ou des marqueurs illisibles", () => {
    expect(parseLive("")).toEqual([]);
    expect(parseLive("\u001e{pas du json\nsortie hors gate")).toEqual([]);
  });
});
