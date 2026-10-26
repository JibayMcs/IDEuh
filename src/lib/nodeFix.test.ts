import { describe, expect, it } from "vitest";
import type { Finding } from "./api";
import { defaultChoice, fixMode, fixRequest } from "./nodeFix";

const f = (severity: Finding["severity"]): Finding => ({ severity, file: "a", line: null, title: "t", detail: "d" });

describe("correction d'un nœud", () => {
  it("coche d'office les points bloquants et majeurs", () => {
    expect([f("blocker"), f("major"), f("minor")].map(defaultChoice)).toEqual(["fix", "fix", "leave"]);
  });

  it("laisse d'office les points externes", () => {
    expect([f("external")].map(defaultChoice)).toEqual(["leave"]);
  });

  it("construit la demande et devine son effet", () => {
    const req = fixRequest(["fix", "dismiss", "leave", "fix"], ["", " hors du dépôt ", "", ""], "  ");
    expect(req).toEqual({ findings: [0, 3], dismiss: [[1, "hors du dépôt"]], instruction: "" });
    expect(fixMode(req, false)).toBe("fix");
    const onlyDismiss = fixRequest(["dismiss"], ["faux positif"], "");
    expect(fixMode(onlyDismiss, false)).toBe("rerun");
    expect(fixMode(fixRequest(["leave"], [], ""), false)).toBe("none");
    // Vérification en échec : son rapport suffit à lancer une correction.
    expect(fixMode(fixRequest([], [], ""), true)).toBe("fix");
  });
});
