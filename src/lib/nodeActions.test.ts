import { describe, expect, it } from "vitest";
import type { NodeKind, NodeState } from "./api";
import { canFix, decisionActions, nodeActions, runActions, talkMode } from "./nodeActions";

const n = (kind: NodeKind, state: NodeState, taskId: string | null = null) => ({ kind, state, taskId });

describe("actions d'un nœud selon son état", () => {
  it("agent arrêté : consigne, revérifier, repartir de zéro, valider, ignorer", () => {
    expect(decisionActions(n("agent", "blocked", "t1"))).toEqual(["instruct", "retry", "reset", "markDone", "skip"]);
    // Sans tâche, pas de worktree à recréer.
    expect(decisionActions(n("agent", "blocked"))).not.toContain("reset");
  });

  it("agent en échec : relancer ou ignorer, pas de correction", () => {
    expect(decisionActions(n("agent", "failed"))).toEqual(["retry", "skip"]);
    expect(canFix(n("agent", "failed"))).toBe(false);
  });

  it("vérification arrêtée : corriger, relancer, valider tel quel, ignorer", () => {
    expect(decisionActions(n("check", "blocked"))).toEqual(["fix", "retry", "markDone", "skip"]);
    expect(decisionActions(n("shell", "failed"))).toEqual(["fix", "retry", "skip"]);
  });

  it("action humaine et validation : leurs boutons propres", () => {
    expect(decisionActions(n("human", "blocked"))).toEqual(["done", "skip"]);
    expect(decisionActions(n("approval", "blocked"))).toEqual(["fix", "approve", "skip"]);
    expect(decisionActions(n("approval", "blocked"), { run: true })).toEqual(["fix", "approve", "seeChanges", "skip"]);
  });

  it("aucune décision tant que le nœud n'attend rien", () => {
    for (const state of ["pending", "running", "merged"] as NodeState[])
      expect(decisionActions(n("agent", state, "t1"))).toEqual([]);
  });

  it("agent au travail : suivre, regarder, prendre la main, arrêter", () => {
    expect(runActions(n("agent", "running", "t1"), { session: true, mainWindow: true })).toEqual([
      "follow",
      "watch",
      "takeOver",
      "stop",
    ]);
    // Fenêtre détachée ou session inconnue : pas de reprise en main.
    expect(runActions(n("agent", "running", "t1"), { session: true })).toEqual(["follow", "watch", "stop"]);
    // En vérification : on ne l'arrête pas.
    expect(runActions(n("agent", "verifying", "t1"))).toEqual(["follow", "watch"]);
  });

  it("agent arrêté : sa session s'ouvre, et toutes ses actions sans doublon", () => {
    expect(runActions(n("agent", "blocked", "t1"))).toEqual(["follow", "session"]);
    expect(nodeActions(n("agent", "blocked", "t1"))).toEqual([
      "instruct",
      "retry",
      "reset",
      "markDone",
      "skip",
      "follow",
      "session",
    ]);
  });

  it("nœud en attente : seulement l'ignorer", () => {
    expect(runActions(n("agent", "pending"))).toEqual(["skip"]);
    expect(nodeActions(n("check", "ready"))).toEqual(["skip"]);
  });
});

describe("message « Parler »", () => {
  it("suit l'état du nœud", () => {
    expect(talkMode(n("agent", "blocked"))).toBe("instruct");
    expect(talkMode(n("review", "blocked"))).toBe("fix");
    expect(talkMode(n("test", "failed"))).toBe("fix");
    expect(talkMode(n("agent", "running"))).toBe("busy");
    expect(talkMode(n("explore", "running"))).toBe("busy");
    expect(talkMode(n("agent", "merged"))).toBe("none");
    expect(talkMode(n("human", "blocked"))).toBe("none");
  });
});
