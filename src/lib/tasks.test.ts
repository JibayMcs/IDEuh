import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Finding, GateResult, RunInfo, TaskInfo, VerifyOutcome } from "./api";
import { mockBackend } from "../test/backend";

vi.mock("./claude", async (original) => ({
  ...(await original<typeof import("./claude")>()),
  submitToClaude: vi.fn(),
}));

const { submitToClaude } = await import("./claude");
const { setSettingsStore } = await import("./settings");
const { setState, state } = await import("./store");
const tasks = await import("./tasks");

const task = (id: string, extra: Partial<TaskInfo> = {}): TaskInfo => ({
  id,
  slug: id,
  title: `Tâche ${id}`,
  repo: "",
  prompt: "",
  branch: `agent/${id}`,
  cwd: `/p/.agent-worktrees/${id}`,
  worktree: `/p/.agent-worktrees/${id}`,
  baseBranch: "main",
  baseSha: "abc",
  model: null,
  autonomy: "auto",
  sessionId: `s-${id}`,
  createdAt: 0,
  exists: true,
  uncommitted: 0,
  ahead: 1,
  merged: false,
  started: true,
  attempts: 0,
  needsHuman: false,
  verification: null,
  review: null,
  graph: null,
  executor: "claude",
  ...extra,
});

const run = (items: RunInfo["items"]): RunInfo => ({
  repo: "",
  number: 1,
  branch: "ideuh/run-1",
  target: "main",
  worktree: "/p/.agent-worktrees/_run-1",
  cwd: "/p/.agent-worktrees/_run-1",
  baseSha: "abc",
  createdAt: 0,
  items,
  processing: false,
});

const gate = (name: string, passed: boolean): GateResult => ({
  name,
  command: "",
  passed,
  code: passed ? 0 : 1,
  durationMs: 0,
  output: "",
});

const outcome = (extra: Partial<VerifyOutcome>): VerifyOutcome => ({
  skipped: false,
  passed: true,
  results: [],
  attempts: 0,
  maxAttempts: 3,
  repair: null,
  needsHuman: false,
  ...extra,
});

beforeEach(() => {
  vi.clearAllMocks();
  setState({
    project: { root: "/p", name: "p" },
    tasks: [],
    runs: [],
    repos: [],
    activeRepo: "",
    toast: null,
    focusTask: null,
  });
  setSettingsStore("tasks", "review", "off");
  localStorage.clear();
});

describe("liste des tâches", () => {
  it("charge les tâches et le run du projet", async () => {
    mockBackend({
      task_list: () => [task("a"), task("b")],
      run_list: () => [run([{ taskId: "a", title: "A", status: "queued", message: null, results: null, sha: null }])],
      repo_list: () => [{ id: "", dir: "/p", branch: "main" }],
    });
    await tasks.refreshTasks();
    expect(state.tasks.map((x) => x.id)).toEqual(["a", "b"]);
    expect(tasks.runItemOf("a")?.status).toBe("queued");
    expect(tasks.runItemOf("b")).toBeUndefined();
  });

  it("projet à plusieurs dépôts : un run par dépôt, dépôt du panneau Git choisi et gardé", async () => {
    const front = {
      ...run([{ taskId: "b", title: "B", status: "integrated", message: null, results: null, sha: null }]),
      repo: "front",
    };
    mockBackend({
      task_list: () => [task("a", { repo: "api" }), task("b", { repo: "front" })],
      run_list: () => [{ ...run([]), repo: "api" }, front],
      repo_list: () => [
        { id: "api", dir: "/p/api", branch: "main" },
        { id: "front", dir: "/p/front", branch: "dev" },
      ],
      git_status: () => ({ isRepo: true, branch: "main", changes: [] }),
    });
    await tasks.refreshTasks();
    // Pas de dépôt à la racine : le premier est choisi.
    expect(state.activeRepo).toBe("api");
    expect(tasks.runOf("front")?.items[0].taskId).toBe("b");
    expect(tasks.runItemOf("b")?.status).toBe("integrated");
    expect(tasks.branchOf("front")).toBe("dev");
    tasks.selectRepo("front");
    expect(state.activeRepo).toBe("front");
    expect(localStorage.getItem("ideuh.activeRepo:/p")).toBe("front");
  });

  it("ignore une réponse arrivée après un changement de projet", async () => {
    let release!: () => void;
    const gateOpen = new Promise<void>((r) => (release = r));
    mockBackend({
      task_list: async () => {
        await gateOpen;
        return [task("vieux")];
      },
      run_list: () => [],
      repo_list: () => [],
    });
    const pending = tasks.refreshTasks();
    setState("project", { root: "/autre", name: "autre" });
    release();
    await pending;
    expect(state.tasks).toEqual([]);
  });

  it("retrouve une tâche par sa session", async () => {
    setState("tasks", [task("a"), task("b")]);
    expect(tasks.taskBySession("s-b")?.id).toBe("b");
    expect(tasks.taskById("zz")).toBeUndefined();
  });
});

describe("tâches pilotées par l'orchestrateur", () => {
  it("occupée tant que son nœud est actif", () => {
    const of = (state: NonNullable<TaskInfo["graph"]>["state"]) =>
      tasks.graphBusy(task("a", { graph: { graphId: 1, nodeId: "t1", state } }));
    expect(of("running")).toBe(true);
    expect(of("integrating")).toBe(true);
    expect(of("blocked")).toBe(false);
    expect(of("merged")).toBe(false);
    expect(tasks.graphBusy(task("a"))).toBe(false);
  });

  it("fusion et suppression refusées pendant que l'agent travaille", async () => {
    const backend = mockBackend({});
    const busy = task("a", { graph: { graphId: 1, nodeId: "t1", state: "repairing" } });
    await tasks.mergeTask(busy);
    await tasks.removeTask(busy);
    expect(backend.calls).toEqual([]);
    expect(state.toast).toContain("Tâche a");
  });
});

describe("création", () => {
  it("retient l'autonomie choisie et rafraîchit la liste", async () => {
    const backend = mockBackend({
      task_create: () => ({ task: task("n"), notes: ["dépendances copiées"] }),
      task_list: () => [task("n")],
      run_list: () => [],
      repo_list: () => [],
      git_status: () => ({ isRepo: true, branch: "main", changes: [] }),
    });
    expect(tasks.lastAutonomy()).toBe("auto");
    const ok = await tasks.createTask({ title: "N", prompt: "p", base: null, model: null, autonomy: "edits" });
    expect(ok).toBe(true);
    expect(tasks.lastAutonomy()).toBe("edits");
    expect(backend.argsOf("task_create")[0]).toMatchObject({ root: "/p", task: { autonomy: "edits" } });
    expect(state.tasks.map((x) => x.id)).toEqual(["n"]);
    expect(state.toast).toBe("dépendances copiées");
  });

  it("signale l'échec", async () => {
    mockBackend({});
    vi.spyOn(console, "error").mockImplementation(() => {});
    expect(await tasks.createTask({ title: "N", prompt: "p", base: null, model: null, autonomy: "auto" })).toBe(false);
    expect(state.toast).toContain("task_create");
  });
});

describe("vérification", () => {
  const backend = (out: VerifyOutcome) =>
    mockBackend({
      task_verify: () => out,
      task_list: () => [task("a")],
      run_list: () => [],
      repo_list: () => [],
    });

  it("réussite : notification, plus de gate en cours", async () => {
    backend(outcome({ results: [gate("types", true), gate("tests", true)] }));
    await tasks.verifyTask(task("a"));
    expect(state.toast).toContain("Tâche a");
    expect(tasks.gateRun.a).toBeUndefined();
    expect(submitToClaude).not.toHaveBeenCalled();
  });

  it("échec avec réparation : le rapport part à l'agent de la tâche", async () => {
    backend(outcome({ passed: false, results: [gate("tests", false)], repair: "Corrige les tests", attempts: 1 }));
    await tasks.verifyTask(task("a"), { repair: true });
    expect(submitToClaude).toHaveBeenCalledWith("s-a", "Corrige les tests");
    expect(state.toast).toContain("tests");
  });

  it("vérification automatique sans changement : rien à signaler", async () => {
    backend(outcome({ skipped: true }));
    await tasks.verifyTask(task("a"), { auto: true });
    expect(state.toast).toBeNull();
  });

  it("une seule vérification à la fois par tâche", async () => {
    let finish!: (o: VerifyOutcome) => void;
    const b = mockBackend({
      task_verify: () => new Promise<VerifyOutcome>((r) => (finish = r)),
      task_list: () => [],
      run_list: () => [],
      repo_list: () => [],
    });
    const first = tasks.verifyTask(task("a"));
    await tasks.verifyTask(task("a"));
    expect(b.argsOf("task_verify")).toHaveLength(1);
    finish(outcome({}));
    await first;
  });
});

describe("relecture", () => {
  it("les points externes et mineurs ne comptent pas parmi ceux à corriger", async () => {
    const finding = (severity: Finding["severity"]): Finding => ({
      severity,
      file: "a",
      line: null,
      title: "t",
      detail: "d",
    });
    mockBackend({
      task_review: () => ({
        skipped: false,
        review: {
          verdict: "changes",
          summary: "",
          findings: [finding("blocker"), finding("external"), finding("minor")],
        },
        approved: false,
        repair: "Corrige",
        needsHuman: false,
      }),
      task_list: () => [task("a")],
      run_list: () => [],
      repo_list: () => [],
    });
    await tasks.reviewTask(task("a"), { repair: true });
    expect(submitToClaude).toHaveBeenCalledWith("s-a", "Corrige");
    expect(state.toast).toMatch(/\b1 (point|issue)\b/);
  });
});
