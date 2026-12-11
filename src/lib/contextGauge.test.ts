import { describe, expect, it } from "vitest";
import { CONTEXT_ALERT, CONTEXT_WARN, contextLevel, contextPercent } from "./contextGauge";

const at = (tokens: number, window = 200_000) => ({ tokens, window, overflow: tokens > window });

describe("seuils de la jauge de contexte", () => {
  it("reste neutre sous 70 %", () => {
    expect(contextLevel(at(139_999))).toBe("ok");
    expect(contextLevel(null)).toBe("ok");
  });

  it("avertit à partir de 70 %, seuil inclus", () => {
    expect(CONTEXT_WARN).toBe(0.7);
    expect(contextLevel(at(140_000))).toBe("warn");
    expect(contextLevel(at(169_999))).toBe("warn");
  });

  it("alerte à partir de 85 %, seuil inclus", () => {
    expect(CONTEXT_ALERT).toBe(0.85);
    expect(contextLevel(at(170_000))).toBe("alert");
    expect(contextLevel(at(200_000))).toBe("alert");
  });

  it("suit la fenêtre du modèle : 1M tokens ne sont pas en alerte à 170k", () => {
    expect(contextLevel(at(170_000, 1_000_000))).toBe("ok");
    expect(contextLevel(at(850_000, 1_000_000))).toBe("alert");
  });

  it("alerte et plafonne à 100 % un contexte plus grand que sa fenêtre", () => {
    expect(contextLevel({ ...at(250_000), overflow: true })).toBe("alert");
    expect(contextPercent({ ...at(250_000), overflow: true })).toBe(100);
  });

  it("ne divise pas par zéro sur une fenêtre inconnue", () => {
    expect(contextLevel(at(10, 0))).toBe("ok");
    expect(contextPercent(at(10, 0))).toBe(0);
  });
});

describe("pourcentage affiché", () => {
  it("arrondit et borne à 0-100", () => {
    expect(contextPercent(at(142_000))).toBe(71);
    expect(contextPercent(at(250_000))).toBe(100);
    expect(contextPercent(at(-5))).toBe(0);
  });
});
