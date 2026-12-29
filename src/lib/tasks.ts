/* @refresh reload */
// Tâches parallèles (palier 1 de l'orchestrateur) : chacune a sa branche `agent/<slug>`, son
// worktree dans `.ideuh/worktrees/` et sa session Claude, ouverte dans le panneau Claude.
// Palier 2 : vérification, réparation et relecture. Leur enchaînement automatique est mené par le
// cœur (crates/ideuh-core/src/tasks/auto.rs) : ici, l'affichage de ses étapes et les actions
// demandées à la main.
import { createRoot, createEffect, on } from "solid-js";
import { createStore, reconcile } from "solid-js/store";
import { listen } from "./events";
import { ask } from "./dialogs";
import {
  ACTIVE_STATES,
  api,
  type Autonomy,
  type NewTask,
  type RepoRef,
  type RunItem,
  type TaskInfo,
  type TaskStep,
} from "./api";
import { claudeStatus } from "./claude";
import { closeClaude, openClaude } from "./conversations";
import { t } from "./i18n";
import { revealEditor, showView } from "./layout";
import { addTerminal, closeTerminal, refreshGit } from "./project";
import { multiRepo, notify, reportError, setState, state, tabId } from "./store";
import { openFile } from "./tabs";
import { isMainWindow } from "./windowRole";

let loaded: Promise<void> | null = null;

export async function refreshTasks() {
  const root = state.project?.root;
  if (!root) return;
  const run = Promise.all([api.taskList(root), api.runList(root), api.repoList(root)]).then(
    ([list, runs, repos]) => {
      if (state.project?.root !== root) return;
      setState("tasks", reconcile(list, { key: "id" }));
      setState("runs", reconcile(runs, { key: "repo" }));
      setRepos(repos);
    },
    (e) => reportError(e),
  );
  loaded = run;
  return run;
}

const repoKey = (root: string) => `ideuh.activeRepo:${root}`;

/** Dépôts du projet ; le dépôt choisi pour le panneau Git reste valide (sinon : la racine si
 *  c'en est un, sinon le premier). */
function setRepos(repos: RepoRef[]) {
  setState("repos", reconcile(repos, { key: "id" }));
  const root = state.project?.root;
  if (!root || repos.some((r) => r.id === state.activeRepo)) return;
  let saved: string | null = null;
  try {
    saved = localStorage.getItem(repoKey(root));
  } catch {
    // Stockage indisponible : choix par défaut.
  }
  const next = repos.find((r) => r.id === saved) ?? repos.find((r) => r.id === "") ?? repos[0];
  if (next && next.id !== state.activeRepo) {
    setState("activeRepo", next.id);
    void refreshGit();
  }
}

/** Dépôts du projet, à l'ouverture (avant le premier état Git). */
export async function refreshRepos() {
  const root = state.project?.root;
  if (!root) return;
  const repos = await api.repoList(root).catch(() => []);
  if (state.project?.root === root) setRepos(repos);
}

/** Change le dépôt du panneau Git (choix gardé par projet). */
export function selectRepo(repo: string) {
  const root = state.project?.root;
  if (!root || state.activeRepo === repo) return;
  if (state.focusTask) focusTask(null);
  setState("activeRepo", repo);
  try {
    localStorage.setItem(repoKey(root), repo);
  } catch {
    // Stockage indisponible : choix pour cette session seulement.
  }
  void refreshGit();
}

/** Branche courante d'un dépôt du projet. */
export const branchOf = (repo: string) =>
  repo === state.activeRepo && !state.focusTask ? state.git.branch : state.repos.find((r) => r.id === repo)?.branch;

/** Run ouvert d'un dépôt. */
export const runOf = (repo: string) => state.runs.find((r) => r.repo === repo);

/** Nom d'un dépôt pour l'interface. */
export const repoLabel = (repo: string) => repo || (state.project?.name ?? ".");

/** Préfixe « dépôt : » quand le projet en a plusieurs, rien sinon. */
export const multiRepoLabel = (repo: string) => (multiRepo() ? `${repoLabel(repo)} : ` : "");

/** Liste des tâches chargée (les sessions restaurées en ont besoin pour se lancer). */
export function tasksLoaded(): Promise<void> {
  return loaded ?? refreshTasks() ?? Promise.resolve();
}

export function resetTasks() {
  loaded = null;
  setState({ tasks: [], runs: [], repos: [], activeRepo: "" });
}

let timer: number | undefined;
/** Rafraîchissement groupé : un agent qui écrit génère des rafales d'événements. */
export function scheduleTasksRefresh(delay = 600) {
  clearTimeout(timer);
  timer = window.setTimeout(refreshTasks, delay);
}

export const taskById = (id: string) => state.tasks.find((x) => x.id === id);
export const taskBySession = (sessionId: string) => state.tasks.find((x) => x.sessionId === sessionId);

const AUTONOMY_KEY = "ideuh.taskAutonomy";
export const lastAutonomy = (): Autonomy => {
  const v = localStorage.getItem(AUTONOMY_KEY);
  return v === "edits" || v === "bypass" ? v : "auto";
};

/** Crée la tâche (branche + worktree) et ouvre aussitôt sa session Claude. */
export async function createTask(task: NewTask): Promise<boolean> {
  const root = state.project?.root;
  if (!root) return false;
  try {
    localStorage.setItem(AUTONOMY_KEY, task.autonomy);
    const { task: created, notes } = await api.taskCreate(root, task);
    await refreshTasks();
    openTaskSession(created);
    if (notes.length) notify(notes.join(" · "), "info");
    return true;
  } catch (e) {
    reportError(e);
    return false;
  }
}

/** La tâche est pilotée par l'orchestrateur, qui travaille dessus en ce moment (son agent sans
 *  interface peut être en plein tour). */
export const graphBusy = (task: TaskInfo) => !!task.graph && ACTIVE_STATES.includes(task.graph.state);

/** Ouvre la session de la tâche et la suit : Git (branche, Modifications) porte sur son worktree.
 *  Une tâche sur laquelle l'orchestrateur travaille n'ouvre pas sa session (deux Claude sur une
 *  même session) : on la suit seulement. */
export function openTaskSession(task: TaskInfo) {
  focusTask(task, true);
  // L'agent du graphe travaille : on le regarde (prendre la main se fait depuis son nœud).
  if (graphBusy(task)) {
    void import("./orchestrator").then((o) => o.watchAgent(task.graph!.graphId, task.graph!.nodeId));
    return;
  }
  openClaude(task.sessionId);
}

/**
 * Suit une tâche (ou revient au projet avec `null`) : la branche de la barre de titre, les
 * Modifications, le commit et l'historique portent sur son worktree. La branche de la tâche
 * ne peut pas être extraite dans le projet lui-même : Git refuse une branche déjà extraite
 * dans un autre worktree.
 */
export function focusTask(task: TaskInfo | null, reveal = false) {
  const id = task?.exists ? task.id : null;
  if (state.focusTask !== id) {
    setState("focusTask", id);
    void refreshGit();
  }
  if (id && reveal) showView("changes");
}

// La tâche suivie accompagne l'onglet Claude actif : une conversation ordinaire ramène au projet.
createRoot(() =>
  createEffect(
    on(
      () => state.activeClaude,
      (id) => {
        if (!id) return;
        const task = taskBySession(id);
        focusTask(task ?? null);
      },
      { defer: true },
    ),
  ),
);

/** Terminal du panneau bas ouvert dans le worktree de la tâche. */
export function openTaskTerminal(task: TaskInfo) {
  const existing = state.terminals.find((id) => state.terminalInfo[id]?.cwd === task.cwd);
  if (existing !== undefined) setState("activeTerminal", existing);
  else addTerminal({ cwd: task.cwd, title: task.title });
  showView("terminal");
}

/** Diff d'un fichier de la tâche : sa base / le fichier du worktree (modifiable). */
export function openTaskDiff(task: TaskInfo, path: string, oldPath?: string | null) {
  revealEditor();
  const id = tabId("task", path);
  if (!state.tabs.some((x) => x.id === id))
    setState("tabs", (tabs) => [
      ...tabs,
      { id, kind: "task", path, task: task.id, rev: task.baseSha, oldPath: oldPath ?? undefined },
    ]);
  setState("activeTab", id);
}

export async function mergeTask(task: TaskInfo) {
  const root = state.project?.root;
  if (!root) return;
  if (graphBusy(task)) {
    notify(t("tasks.graphBusy", { title: task.title }));
    return;
  }
  const working = claudeStatus[task.sessionId]?.activity === "working";
  const ok = await ask(
    t(working ? "tasks.merge.confirmWorking" : "tasks.merge.confirm", {
      title: task.title,
      branch: task.branch,
      target: state.git.branch ?? "HEAD",
    }),
    {
      title: t("tasks.merge.title"),
      kind: "info",
      okLabel: t("tasks.actions.merge"),
      cancelLabel: t("common.actions.cancel"),
    },
  );
  if (!ok) return;
  try {
    const summary = await api.taskMerge(root, task.id);
    notify(t("tasks.merge.done", { summary }), "info");
  } catch (e) {
    reportError(e);
  }
  await Promise.all([refreshGit(), refreshTasks()]);
}

/** Ferme ce qui montre la tâche (session, terminaux, onglets) avant la suppression de son worktree. */
function closeTaskViews(task: TaskInfo) {
  if (state.focusTask === task.id) focusTask(null);
  closeClaude(task.sessionId);
  for (const id of state.terminals.filter((id) => state.terminalInfo[id]?.cwd === task.cwd)) closeTerminal(id);
  setState("tabs", (tabs) => tabs.filter((x) => x.task !== task.id));
  if (state.activeTab && !state.tabs.some((x) => x.id === state.activeTab))
    setState("activeTab", state.tabs[0]?.id ?? null);
}

/** Supprime la tâche : session, terminaux et onglets fermés, puis worktree et branche. */
export async function removeTask(task: TaskInfo) {
  const root = state.project?.root;
  if (!root) return;
  if (graphBusy(task)) {
    notify(t("tasks.graphBusy", { title: task.title }));
    return;
  }
  const unmerged = task.uncommitted > 0 || (task.ahead > 0 && !task.merged);
  const ok = await ask(
    unmerged
      ? t("tasks.remove.confirmUnmerged", { title: task.title, commits: task.ahead, files: task.uncommitted })
      : t("tasks.remove.confirm", { title: task.title, branch: task.branch }),
    {
      title: t("tasks.remove.title"),
      kind: unmerged ? "warning" : "info",
      okLabel: t("common.actions.delete"),
      cancelLabel: t("common.actions.cancel"),
    },
  );
  if (!ok) return;
  closeTaskViews(task);
  try {
    // Laisse Claude et les shells se terminer avant de retirer leur dossier.
    await new Promise((r) => setTimeout(r, 300));
    await api.taskRemove(root, task.id, unmerged);
  } catch (e) {
    reportError(e);
  }
  await refreshTasks();
}

// ---------------------------------------------------------------------------
// Vérification (gates), réparation et relecture par un second Claude (lecture seule)
// ---------------------------------------------------------------------------

/** Vérifications en cours : gate qui tourne, par tâche. */
export const [gateRun, setGateRun] = createStore<Record<string, string | undefined>>({});

listen<{ taskId: string; gate: string | null }>("tasks:gate", ({ payload }) =>
  setGateRun(payload.taskId, payload.gate ?? undefined),
);

/** Relectures en cours, par tâche. */
export const [reviewRun, setReviewRun] = createStore<Record<string, boolean | undefined>>({});

/** Étape franchie par une tâche, annoncée par le cœur : indicateur de relecture et message. */
listen<TaskStep>("tasks:step", ({ payload }) => {
  if (payload.step === "reviewStarted") setReviewRun(payload.taskId, true);
  else if (payload.step === "reviewEnded") setReviewRun(payload.taskId, undefined);
  else if (isMainWindow) showStep(payload);
});

function showStep(s: TaskStep) {
  const { title } = s;
  switch (s.step) {
    case "verified":
      return notify(t("tasks.verify.passed", { title, count: s.count }), "info");
    case "verifyFailed":
      return notify(t("tasks.verify.failed", { title, gates: s.gates.join(", ") }));
    case "repairSent":
      return notify(
        t("tasks.verify.repairSent", { title, gates: s.gates.join(", "), attempt: s.attempt, max: s.max }),
        "info",
      );
    case "needsHuman":
      return notify(t("tasks.verify.needsHuman", { title, max: s.max }));
    case "approved":
      return notify(t("tasks.review.approved", { title, count: s.count }), "info");
    case "reviewRepairSent":
      return notify(t("tasks.review.repairSent", { title, count: s.count }), "info");
    case "reviewChanges":
      return notify(t("tasks.review.changes", { title, count: s.count }));
    case "failed":
      return reportError(s.message);
  }
}

/** Action manuelle confiée au cœur, qui en annonce le résultat ; une annulation n'est pas une erreur. */
async function taskAction(run: (root: string) => Promise<void>): Promise<boolean> {
  const root = state.project?.root;
  if (!root) return false;
  try {
    await run(root);
    return true;
  } catch (e) {
    if (String(e) !== "annulé") reportError(e);
    return false;
  }
}

/** Lance les gates dans le worktree de la tâche ; `repair` : en cas d'échec, le rapport part à l'agent. */
export const verifyTask = (task: TaskInfo, opts: { repair?: boolean } = {}) =>
  taskAction((root) => api.taskVerify(root, task.id, { auto: false, repair: !!opts.repair }));

export const cancelVerify = (task: TaskInfo) => void api.taskVerifyCancel(task.id);

/** Transmet le rapport de la dernière vérification en échec à l'agent (à la demande). */
export async function requestRepair(task: TaskInfo) {
  if (await taskAction((root) => api.taskRequestRepair(root, task.id))) openTaskSession(task);
}

/** Décision humaine : tentatives remises à zéro, nouvelle vérification avec réparation. */
export async function retryTask(task: TaskInfo) {
  if (await taskAction((root) => api.taskRetry(root, task.id))) await verifyTask(task, { repair: true });
}

/** Ouvre `.ideuh/gates.toml`, créé d'après la détection s'il n'existait pas. */
export async function editGates() {
  const root = state.project?.root;
  if (!root) return;
  try {
    openFile(await api.gatesEdit(root));
  } catch (e) {
    reportError(e);
  }
}

/** Lance la relecture de la tâche. */
export const reviewTask = (task: TaskInfo) =>
  taskAction((root) => api.taskReview(root, task.id, { auto: false, repair: false }));

export const cancelReview = (task: TaskInfo) => void api.taskReviewCancel(task.id);

/** Transmet la dernière revue à l'agent (à la demande). */
export async function sendReview(task: TaskInfo) {
  if (await taskAction((root) => api.taskSendReview(root, task.id))) openTaskSession(task);
}

// ---------------------------------------------------------------------------
// File d'intégration (branche ideuh/run-N) et fusion du run
// ---------------------------------------------------------------------------

listen("tasks:queue", () => scheduleTasksRefresh(150));

/** Place de la tâche dans le run ouvert, s'il y en a une. */
export const runItemOf = (taskId: string): RunItem | undefined => {
  for (const run of state.runs) {
    const item = run.items.find((i) => i.taskId === taskId);
    if (item) return item;
  }
  return undefined;
};

/** Met la tâche dans la file : fusion dans `ideuh/run-N`, gates sur l'état intégré. */
export async function enqueueTask(task: TaskInfo) {
  const root = state.project?.root;
  if (!root) return;
  if (claudeStatus[task.sessionId]?.activity === "working") {
    const ok = await ask(t("tasks.run.confirmWorking", { title: task.title }), {
      title: t("tasks.run.title"),
      kind: "warning",
      okLabel: t("tasks.actions.enqueue"),
      cancelLabel: t("common.actions.cancel"),
    });
    if (!ok) return;
  }
  try {
    await api.taskEnqueue(root, task.id);
  } catch (e) {
    reportError(e);
  }
  await refreshTasks();
}

export async function dequeueTask(task: TaskInfo) {
  const root = state.project?.root;
  if (root) await api.taskDequeue(root, task.id).catch(reportError);
  await refreshTasks();
}

/** Conflit ou échec dans la file : l'agent intègre le run dans sa branche et corrige. */
export async function askToIntegrate(task: TaskInfo) {
  if (await taskAction((root) => api.taskAskIntegration(root, task.id))) openTaskSession(task);
}

export const cancelRun = () => state.project && void api.runCancel(state.project.root).catch(reportError);
export const resumeRun = () => state.project && void api.runResume(state.project.root).catch(reportError);

/** Fusionne le run dans la branche de l'utilisateur ; `cleanup` supprime les tâches intégrées. */
export const mergeRun = async (repo: string, cleanup: boolean) => (await mergeRunResult(repo, cleanup)).ok;

/** Fusion du run, avec ce qu'il en est (rendu à Claude quand il l'a demandée par le MCP). */
export async function mergeRunResult(repo: string, cleanup: boolean): Promise<{ ok: boolean; message: string }> {
  const root = state.project?.root;
  const run = runOf(repo);
  if (!root || !run) return { ok: false, message: "" };
  try {
    if (cleanup)
      for (const task of state.tasks.filter((x) =>
        run.items.some((i) => i.taskId === x.id && i.status === "integrated"),
      ))
        closeTaskViews(task);
    // Onglets ouverts sur le worktree du run, qui disparaît.
    setState("tabs", (tabs) => tabs.filter((x) => x.wt !== run.worktree));
    let outcome = await api.runMerge(root, repo, cleanup);
    if (outcome.kind === "localChanges") {
      const files = outcome.files;
      const ok = await ask(t("tasks.run.localChanges", { count: files.length, files: files.slice(0, 10).join("\n") }), {
        title: t("tasks.run.title"),
        kind: "warning",
        okLabel: t("tasks.run.stashAndMerge"),
        cancelLabel: t("common.actions.cancel"),
      });
      if (!ok) return { ok: false, message: "" };
      outcome = await api.runMerge(root, repo, cleanup, true);
    }
    let message = "";
    if (outcome.kind === "conflicts") {
      message = [
        t("tasks.run.mergedConflicts", { summary: outcome.summary, files: outcome.files.join(", ") }),
        ...(outcome.notes ?? []),
      ].join(" ");
      notify(message);
      showView("changes");
    } else if (outcome.kind === "merged") {
      message = [t("tasks.run.merged", { summary: outcome.summary }), ...(outcome.notes ?? [])].join(" ");
      notify(message, "info");
    }
    return { ok: outcome.kind !== "localChanges", message };
  } catch (e) {
    reportError(e);
    return { ok: false, message: String(e) };
  } finally {
    await Promise.all([refreshGit(), refreshTasks()]);
  }
}

export async function abandonRun(repo: string) {
  const root = state.project?.root;
  const run = runOf(repo);
  if (!root || !run) return;
  const ok = await ask(t("tasks.run.abandonConfirm", { branch: run.branch }), {
    title: t("tasks.run.title"),
    kind: "warning",
    okLabel: t("tasks.run.abandon"),
    cancelLabel: t("common.actions.cancel"),
  });
  if (!ok) return;
  await api.runAbandon(root, repo).catch(reportError);
  await refreshTasks();
}

/** Run déjà fusionné hors d'IDEuh (sans que ce soit détectable) : clos comme fusionné. */
export async function markRunMerged(repo: string) {
  const root = state.project?.root;
  const run = runOf(repo);
  if (!root || !run) return;
  const ok = await ask(t("tasks.run.markMergedConfirm", { branch: run.branch, target: run.target }), {
    title: t("tasks.run.title"),
    okLabel: t("tasks.run.markMerged"),
    cancelLabel: t("common.actions.cancel"),
  });
  if (!ok) return;
  await api.runMarkMerged(root, repo).catch(reportError);
  await refreshTasks();
}

/** Diff d'un fichier du run : base du run / worktree du run. */
export function openRunDiff(repo: string, path: string, oldPath?: string | null) {
  const run = runOf(repo);
  if (!run) return;
  revealEditor();
  const id = tabId("task", path);
  if (!state.tabs.some((x) => x.id === id))
    setState("tabs", (tabs) => [
      ...tabs,
      { id, kind: "task", path, wt: run.worktree, rev: run.baseSha, oldPath: oldPath ?? undefined },
    ]);
  setState("activeTab", id);
}
