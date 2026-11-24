import { describe, expect, it } from "vitest";
import type { NodeState } from "./api";
import { graphTabState } from "./graphTabStatus";

const nodes = (...states: NodeState[]) => states.map((state) => ({ state }));

describe("état de l'icône d'un onglet de graphe", () => {
  it("brouillon sans activité : aucune icône", () => {
    expect(graphTabState("draft", nodes("pending", "ready"))).toBe("none");
    expect(graphTabState(undefined)).toBe("none");
  });

  it("au moins un nœud actif : en cours", () => {
    expect(graphTabState("running", nodes("running", "pending"))).toBe("running");
    expect(graphTabState("running", nodes("merged", "queued"))).toBe("running");
    expect(graphTabState("running", nodes("verifying"))).toBe("running");
    // Graphe en cours sans nœud chargé (liste seulement) : déjà en cours.
    expect(graphTabState("running")).toBe("running");
  });

  it("un nœud bloqué ou en échec attend une décision, et l'emporte sur « en cours »", () => {
    expect(graphTabState("running", nodes("running", "blocked"))).toBe("decision");
    expect(graphTabState("running", nodes("failed", "running"))).toBe("decision");
    expect(graphTabState("paused", nodes("blocked"))).toBe("decision");
    expect(graphTabState("done", nodes("merged", "failed"))).toBe("decision");
  });

  it("une montée, une approbation ou un nœud humain en attente sont des nœuds bloqués", () => {
    expect(graphTabState("running", nodes("merged", "blocked", "pending"))).toBe("decision");
  });

  it("graphe en pause sans décision en attente : en pause", () => {
    expect(graphTabState("paused", nodes("merged", "pending", "ready"))).toBe("paused");
  });

  it("graphe annulé : annulé, même si des nœuds attendaient", () => {
    expect(graphTabState("cancelled", nodes("blocked", "running"))).toBe("cancelled");
    expect(graphTabState("cancelled", nodes("skipped"))).toBe("cancelled");
  });

  it("graphe terminé sans nœud en attente : terminé", () => {
    expect(graphTabState("done", nodes("merged", "skipped"))).toBe("done");
  });

  it("les états sans action ni décision ne déclenchent rien", () => {
    const idle: NodeState[] = ["pending", "ready", "merged", "skipped", "escalated"];
    expect(graphTabState("draft", nodes(...idle))).toBe("none");
  });
});
