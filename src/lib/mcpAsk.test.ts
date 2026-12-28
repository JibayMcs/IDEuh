import { describe, expect, it } from "vitest";
import { mcpAskDecision, type McpAskKind } from "./mcpAsk";

describe("mcpAskDecision", () => {
  it("lancer un graphe : validé sans demander en bypass, confirmé sinon", () => {
    expect(mcpAskDecision(true, "run")).toBe("auto");
    expect(mcpAskDecision(false, "run")).toBe("ask");
  });

  it("fusionner un run : validé sans demander en bypass, confirmé sinon", () => {
    expect(mcpAskDecision(true, "merge")).toBe("auto");
    expect(mcpAskDecision(false, "merge")).toBe("ask");
  });

  it("nettoyer le disque : validé sans demander en bypass, confirmé sinon", () => {
    expect(mcpAskDecision(true, "cleanup")).toBe("auto");
    expect(mcpAskDecision(false, "cleanup")).toBe("ask");
  });

  it("une sorte future demande confirmation, bypass actif ou non", () => {
    const future = "delete" as McpAskKind;
    expect(mcpAskDecision(true, future)).toBe("ask");
    expect(mcpAskDecision(false, future)).toBe("ask");
  });
});
