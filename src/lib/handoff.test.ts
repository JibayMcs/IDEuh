import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import {
  DEFAULT_HANDOFF_TIMEOUT_MIN,
  HANDOFF_START_MS,
  HANDOFF_TIMEOUT_MAX,
  HANDOFF_TIMEOUT_MIN,
  clampHandoffTimeout,
  handoffBlocker,
  handoffInterrupts,
  handoffPending,
  handoffStart,
  handoffStep,
  type HandoffEvent,
} from "./handoff";

const MIN = 60_000;
const act = (activity: "idle" | "working" | "waiting" | undefined): HandoffEvent => ({ type: "activity", activity });
const run = (evs: HandoffEvent[], timeout = 15 * MIN) =>
  evs.reduce((s, e) => handoffStep(s, e, timeout), handoffStart(0));

describe("handoffStep", () => {
  it("démarre en attente", () => {
    const s = handoffStart(5);
    expect(s).toEqual({ phase: "sent", startedAt: 5 });
    expect(handoffPending(s)).toBe(true);
  });
  it("idle juste après l'envoi n'est pas la fin", () => {
    expect(run([act("idle")]).phase).toBe("sent");
  });
  it("aucun tour dans le délai : commande non reconnue", () => {
    expect(HANDOFF_START_MS).toBe(45_000);
    expect(run([{ type: "tick", now: HANDOFF_START_MS - 1 }]).phase).toBe("sent");
    expect(run([{ type: "tick", now: HANDOFF_START_MS }]).phase).toBe("unrecognized");
    expect(handoffPending(run([{ type: "tick", now: HANDOFF_START_MS }]))).toBe(false);
  });
  it("un tour qui démarre tard (après 20 s) n'est pas « non reconnue »", () => {
    expect(run([{ type: "tick", now: 30_000 }, act("working"), { type: "tick", now: 50_000 }]).phase).toBe("working");
    expect(run([act("working"), { type: "tick", now: 5 * MIN }]).phase).toBe("working");
  });
  it("working puis idle termine", () => {
    expect(run([act("working")]).phase).toBe("working");
    expect(run([act("working"), act("idle")]).phase).toBe("done");
  });
  it("waiting garde l'attente ouverte", () => {
    expect(run([act("working"), act("waiting")]).phase).toBe("working");
    expect(run([act("working"), act("waiting"), act("working"), act("idle")]).phase).toBe("done");
  });
  it("délai maximal", () => {
    expect(run([act("working"), { type: "tick", now: 15 * MIN - 1 }]).phase).toBe("working");
    expect(run([act("working"), { type: "tick", now: 15 * MIN }]).phase).toBe("timeout");
    expect(run([act("working"), { type: "tick", now: 2 * MIN }], 2 * MIN).phase).toBe("timeout");
    expect(DEFAULT_HANDOFF_TIMEOUT_MIN).toBe(15);
  });
  it("annulation", () => {
    expect(run([{ type: "cancel" }]).phase).toBe("cancelled");
  });
  it("annuler pendant l'attente ou le tour interrompt Claude, pas une passation finie", () => {
    expect(handoffInterrupts(handoffStart(0))).toBe(true);
    expect(handoffInterrupts(run([act("working")]))).toBe(true);
    expect(handoffInterrupts(run([act("working"), act("idle")]))).toBe(false);
    expect(handoffInterrupts(run([{ type: "cancel" }]))).toBe(false);
    expect(handoffInterrupts(undefined)).toBe(false);
  });
  it("session perdue", () => {
    expect(run([act(undefined)]).phase).toBe("lost");
  });
  it("un état final ne change plus", () => {
    const s = run([{ type: "cancel" }, act("working"), act("idle")]);
    expect(s.phase).toBe("cancelled");
    expect(handoffPending(s)).toBe(false);
    expect(run([act("working"), act("idle"), { type: "cancel" }]).phase).toBe("done");
  });
});

describe("handoffBlocker", () => {
  const ok = { engine: "claude", ready: true, pluginLoaded: true, activity: "idle" as const, inProgress: false };
  it("libre", () => expect(handoffBlocker(ok)).toBeNull());
  it("session lancée sans le plugin", () => expect(handoffBlocker({ ...ok, pluginLoaded: false })).toBe("noPlugin"));
  it("Codex", () => expect(handoffBlocker({ ...ok, engine: "codex" })).toBe("notClaude"));
  it("session de tâche : motif dédié, même sans plugin ni passation", () => {
    expect(handoffBlocker({ ...ok, task: true })).toBe("taskSession");
    expect(handoffBlocker({ ...ok, task: true, pluginLoaded: false })).toBe("taskSession");
    expect(handoffBlocker({ ...ok, task: true, inProgress: true })).toBe("taskSession");
  });
  it("pas prête", () => expect(handoffBlocker({ ...ok, ready: false, activity: undefined })).toBe("notReady"));
  it("occupée", () => expect(handoffBlocker({ ...ok, activity: "working" })).toBe("busy"));
  it("déjà en cours", () => expect(handoffBlocker({ ...ok, inProgress: true })).toBe("inProgress"));
});

describe("bornes du délai de passation", () => {
  it("mêmes valeurs que côté Rust (crates/ideuh-core/src/settings.rs)", () => {
    const rust = readFileSync(resolve(process.cwd(), "crates/ideuh-core/src/settings.rs"), "utf8");
    const rustValue = (name: string) => Number(rust.match(new RegExp(`pub const ${name}: u32 = (\\d+);`))?.[1]);
    expect(HANDOFF_TIMEOUT_MIN).toBe(rustValue("HANDOFF_TIMEOUT_MIN"));
    expect(HANDOFF_TIMEOUT_MAX).toBe(rustValue("HANDOFF_TIMEOUT_MAX"));
    expect(DEFAULT_HANDOFF_TIMEOUT_MIN).toBe(rustValue("DEFAULT_HANDOFF_TIMEOUT_MIN"));
  });

  it("ramène une valeur dans les bornes, arrondie à la minute", () => {
    expect(clampHandoffTimeout(500)).toBe(120);
    expect(clampHandoffTimeout(0)).toBe(1);
    expect(clampHandoffTimeout(20.4)).toBe(20);
    expect(clampHandoffTimeout(NaN)).toBe(DEFAULT_HANDOFF_TIMEOUT_MIN);
  });
});
