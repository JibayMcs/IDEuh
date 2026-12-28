import { render } from "solid-js/web";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { RunInfo } from "../lib/api";
import { setState, state } from "../lib/store";
import { emit, mockBackend } from "../test/backend";
import RunReview, { openRunReview } from "./RunReview";

const REPO = "/r";

// Run prêt à fusionner : une tâche intégrée, sur la branche cible, sans graphe qui bloque.
const run: RunInfo = {
  repo: REPO,
  number: 1,
  branch: "ideuh/run-1",
  target: "main",
  worktree: "/w",
  cwd: "/p",
  baseSha: "abc",
  createdAt: 0,
  processing: false,
  items: [{ taskId: "t1", title: "Tâche", status: "integrated", message: null, results: null, sha: null }],
};

let root: HTMLDivElement;
let dispose: (() => void) | undefined;
const merge = () => root.querySelector<HTMLButtonElement>("button.success");

beforeEach(() => {
  vi.clearAllMocks();
  emit("lease:changed", null);
  mockBackend({ run_files: () => [], run_merge_blocker: () => null, graph_list: () => [] });
  setState({
    project: { root: "/p", name: "p" },
    runs: [run],
    repos: [{ id: REPO, branch: "main" }] as typeof state.repos,
  });
  root = document.createElement("div");
  document.body.append(root);
  dispose = render(() => <RunReview />, root);
  openRunReview(REPO);
});

afterEach(() => {
  dispose?.();
  root.remove();
});

describe("fusion du run en lecture seule", () => {
  it("le bouton « Fusionner » est désactivé quand une autre instance pilote le projet", async () => {
    await vi.waitFor(() => expect(merge()).not.toBeNull());
    expect(merge()!.disabled).toBe(false);

    emit("lease:changed", { pid: 77, app: "IDEuh" });
    expect(merge()!.disabled).toBe(true);
  });
});
