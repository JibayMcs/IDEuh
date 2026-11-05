import { describe, expect, it } from "vitest";
import { handoffBlocker, handoffPending, handoffStart, handoffStep, type HandoffEvent } from "./handoff";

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
  it("working puis idle termine", () => {
    expect(run([act("working")]).phase).toBe("working");
    expect(run([act("working"), act("idle")]).phase).toBe("done");
  });
  it("waiting garde l'attente ouverte", () => {
    expect(run([act("working"), act("waiting")]).phase).toBe("working");
    expect(run([act("working"), act("waiting"), act("working"), act("idle")]).phase).toBe("done");
  });
  it("délai maximal", () => {
    expect(run([{ type: "tick", now: 15 * MIN - 1 }]).phase).toBe("sent");
    expect(run([{ type: "tick", now: 15 * MIN }]).phase).toBe("timeout");
    expect(run([act("working"), { type: "tick", now: 2 * MIN }], 2 * MIN).phase).toBe("timeout");
  });
  it("annulation", () => {
    expect(run([{ type: "cancel" }]).phase).toBe("cancelled");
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
  const ok = { engine: "claude", ready: true, activity: "idle" as const, inProgress: false };
  it("libre", () => expect(handoffBlocker(ok)).toBeNull());
  it("Codex", () => expect(handoffBlocker({ ...ok, engine: "codex" })).toBe("notClaude"));
  it("pas prête", () => expect(handoffBlocker({ ...ok, ready: false, activity: undefined })).toBe("notReady"));
  it("occupée", () => expect(handoffBlocker({ ...ok, activity: "working" })).toBe("busy"));
  it("déjà en cours", () => expect(handoffBlocker({ ...ok, inProgress: true })).toBe("inProgress"));
});
