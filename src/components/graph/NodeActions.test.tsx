import { render } from "solid-js/web";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { GraphNode } from "../../lib/api";
import { emit, mockBackend } from "../../test/backend";
import NodeActions from "./NodeActions";

// Nœud bloqué qui attend une décision de l'utilisateur.
const node = { id: "n1", title: "Nœud", kind: "agent", state: "blocked", deps: [] } as unknown as GraphNode;

let root: HTMLDivElement;
let dispose: () => void;
const decisions = () => root.querySelector<HTMLFieldSetElement>("fieldset.ro-fieldset");

beforeEach(() => {
  vi.clearAllMocks();
  mockBackend({});
  emit("lease:changed", null);
  root = document.createElement("div");
  document.body.append(root);
  dispose = render(() => <NodeActions graph={1} node={node} />, root);
});

afterEach(() => {
  dispose();
  root.remove();
});

describe("décisions d'un nœud en lecture seule", () => {
  it("sont désactivées quand une autre instance pilote le projet", () => {
    expect(decisions()).not.toBeNull();
    expect(decisions()!.disabled).toBe(false);

    emit("lease:changed", { pid: 77, app: "IDEuh" });
    expect(decisions()!.disabled).toBe(true);
  });

  it("reviennent actives quand le bail est libéré", () => {
    emit("lease:changed", { pid: 77, app: "IDEuh" });
    emit("lease:changed", null);
    expect(decisions()!.disabled).toBe(false);
  });
});
