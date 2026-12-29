import { beforeEach, describe, expect, it, vi } from "vitest";
import type { RunInfo, TaskInfo } from "./api";
import { emit, mockBackend } from "../test/backend";

vi.mock("./claude", async (original) => ({
  ...(await original<typeof import("./claude")>()),
  submitToClaude: vi.fn(),
}));

const { submitToClaude } = await import("./claude");
const { setState, state } = await import("./store");
const tasks = await import("./tasks");

const task = (id: string, extra: Partial<TaskInfo> = {}): TaskInfo => ({
  id,
  slug: id,
  title: `Tâche ${id}`,
  repo: "",
  prompt: "",
  branch: `agent/${id}`,
  cwd: `/p/.ideuh/worktrees/${id}`,
  worktree: `/p/.ideuh/worktrees/${id}`,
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
  worktree: "/p/.ideuh/worktrees/_run-1",
  cwd: "/p/.ideuh/worktrees/_run-1",
  baseSha: "abc",
  createdAt: 0,
  items,
  processing: false,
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

describe("étapes annoncées par le cœur", () => {
  const step = (extra: object) => emit("tasks:step", { taskId: "a", title: "Tâche a", ...extra });

  it("fin de tour d'un agent : aucune décision ici, le cœur est seul pilote", async () => {
    const backend = mockBackend({});
    setState("tasks", [task("a")]);
    for (const event of ["SessionStart", "UserPromptSubmit", "Notification", "Stop"])
      emit("claude:hook", { sessionId: "s-a", event });
    // Vérifiée : la relecture automatique est aussi l'affaire du cœur.
    step({ step: "verified", count: 2 });
    step({ step: "repairSent", gates: ["tests"], attempt: 1, max: 3 });
    await Promise.resolve();
    const started = backend.calls.map((c) => c.cmd).filter((c) => /^(task_|desktop_|run_)/.test(c));
    expect(started).toEqual([]);
    expect(submitToClaude).not.toHaveBeenCalled();
  });

  it("gate en cours, puis plus rien", () => {
    emit("tasks:gate", { taskId: "a", gate: "tests" });
    expect(tasks.gateRun.a).toBe("tests");
    emit("tasks:gate", { taskId: "a", gate: null });
    expect(tasks.gateRun.a).toBeUndefined();
  });

  it("relecture en cours, puis finie, sans message", () => {
    step({ step: "reviewStarted" });
    expect(tasks.reviewRun.a).toBe(true);
    step({ step: "reviewEnded" });
    expect(tasks.reviewRun.a).toBeUndefined();
    expect(state.toast).toBeNull();
  });

  it.each([
    [{ step: "verified", count: 2 }, /2/],
    [{ step: "verifyFailed", gates: ["types", "tests"] }, /types, tests/],
    [{ step: "repairSent", gates: ["tests"], attempt: 1, max: 3 }, /tests.*1\/3/],
    [{ step: "needsHuman", max: 3 }, /3/],
    [{ step: "approved", count: 1 }, /\b1\b/],
    [{ step: "reviewRepairSent", count: 1 }, /\b1 (point|issue)\b/],
    [{ step: "reviewChanges", count: 2 }, /\b2 (points|issues)\b/],
  ])("message de l'étape %o", (s, shown) => {
    step(s);
    expect(state.toast).toContain("Tâche a");
    expect(state.toast).toMatch(shown);
  });

  it("étape automatique impossible : l'erreur est montrée", () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    step({ step: "failed", message: "gates.toml illisible" });
    expect(state.toast).toContain("gates.toml illisible");
  });
});

describe("actions manuelles", () => {
  const git = { git_status: () => ({ isRepo: true, branch: "main", changes: [] }) };

  it("vérification et relecture demandées au cœur, sans réparation", async () => {
    const backend = mockBackend({ task_verify: () => null, task_review: () => null });
    await tasks.verifyTask(task("a"));
    await tasks.reviewTask(task("a"));
    const args = { root: "/p", id: "a", options: { auto: false, repair: false } };
    expect(backend.calls).toEqual([
      { cmd: "task_verify", args },
      { cmd: "task_review", args },
    ]);
  });

  it("nouvelle tentative : compteur remis à zéro, puis vérification avec réparation", async () => {
    const backend = mockBackend({ task_retry: () => null, task_verify: () => null });
    await tasks.retryTask(task("a"));
    expect(backend.calls.map((c) => c.cmd)).toEqual(["task_retry", "task_verify"]);
    expect(backend.argsOf("task_verify")[0]).toMatchObject({ options: { auto: false, repair: true } });
  });

  it("une annulation ne se signale pas, une erreur si", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    let error = "annulé";
    mockBackend({ task_verify: () => Promise.reject(error) });
    await tasks.verifyTask(task("a"));
    expect(state.toast).toBeNull();
    error = "worktree disparu";
    await tasks.verifyTask(task("a"));
    expect(state.toast).toContain("worktree disparu");
  });

  it.each([
    ["task_request_repair", tasks.requestRepair],
    ["task_send_review", tasks.sendReview],
    ["task_ask_integration", tasks.askToIntegrate],
  ])("%s : le cœur transmet le message, la session s'ouvre", async (cmd, action) => {
    const backend = mockBackend({ [cmd]: () => null, ...git });
    setState({ claudeTabs: [], activeClaude: null });
    await action(task("a"));
    expect(backend.argsOf(cmd)).toEqual([{ root: "/p", id: "a" }]);
    expect(state.activeClaude).toBe("s-a");
    expect(submitToClaude).not.toHaveBeenCalled();
  });

  it("message impossible à composer : la session ne s'ouvre pas", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    mockBackend({ task_request_repair: () => Promise.reject("aucune vérification en échec") });
    setState({ claudeTabs: [], activeClaude: null });
    await tasks.requestRepair(task("a"));
    expect(state.toast).toContain("aucune vérification en échec");
    expect(state.activeClaude).toBeNull();
  });
});

describe("fusion du run", () => {
  const lists = {
    task_list: () => [],
    run_list: () => [],
    repo_list: () => [],
    git_status: () => ({ isRepo: true, branch: "main", changes: [] }),
  };

  it("menée par le cœur : un seul appel, son issue est rendue", async () => {
    const backend = mockBackend({ run_merge: () => true });
    expect(await tasks.mergeRun("", true)).toBe(true);
    expect(backend.calls).toEqual([{ cmd: "run_merge", args: { root: "/p", repo: "", cleanup: true } }]);
  });

  it("début : les vues des tâches supprimées et du worktree du run se ferment", () => {
    mockBackend(lists);
    const tab = (id: string, extra: object) => ({ id, kind: "task" as const, path: `/p/${id}`, ...extra });
    setState({
      tasks: [task("a"), task("b")],
      tabs: [tab("a", { task: "a" }), tab("b", { task: "b" }), tab("run", { wt: "/w" }), tab("autre", {})],
      activeTab: null,
    });
    emit("run:merge", { step: "started", worktree: "/w", tasks: ["a"] });
    expect(state.tabs.map((x) => x.id)).toEqual(["b", "autre"]);
    setState("tabs", []);
  });

  it.each(["merged", "conflicts", "failed"])("fin (%s) : message du cœur, listes relues", async (step) => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const backend = mockBackend(lists);
    emit("run:merge", { step, message: "Run : abc" });
    expect(state.toast).toContain("Run : abc");
    await vi.waitFor(() => expect(backend.argsOf("run_list")).toHaveLength(1));
  });

  it("renoncement : aucun message", () => {
    mockBackend(lists);
    emit("run:merge", { step: "declined" });
    expect(state.toast).toBeNull();
  });
});
