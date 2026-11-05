import { describe, expect, it } from "vitest";
import { mcpAskDecision } from "./mcpAsk";

describe("mcpAskDecision", () => {
  it("valide sans demander le lancement et la fusion quand le bypass est actif", () => {
    expect(mcpAskDecision(true, "run")).toBe("auto");
    expect(mcpAskDecision(true, "merge")).toBe("auto");
  });

  it("demande confirmation pour le lancement et la fusion quand le bypass est inactif", () => {
    expect(mcpAskDecision(false, "run")).toBe("ask");
    expect(mcpAskDecision(false, "merge")).toBe("ask");
  });
});
