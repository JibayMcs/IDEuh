/* @refresh reload */
// Tâches parallèles (palier 1 de l'orchestrateur) : chacune a sa branche `agent/<slug>`, son
// worktree dans `.agent-worktrees/` et sa session Claude, ouverte dans le panneau Claude.
import { reconcile } from "solid-js/store";
import { ask } from "@tauri-apps/plugin-dialog";
import { api, type Autonomy, type NewTask, type TaskInfo } from "./api";
import { claudeStatus } from "./claude";
import { closeClaude, openClaude } from "./conversations";
import { t } from "./i18n";
import { revealEditor, showView } from "./layout";
import { addTerminal, closeTerminal, refreshGit } from "./project";
import { notify, reportError, setState, state, tabId } from "./store";

let loaded: Promise<void> | null = null;

export async function refreshTasks() {
  const root = state.project?.root;
  if (!root) return;
  const run = api.taskList(root).then(
    (list) => {
      if (state.project?.root === root) setState("tasks", reconcile(list, { key: "id" }));
    },
    (e) => reportError(e),
  );
  loaded = run;
  return run;
}

/** Liste des tâches chargée (les sessions restaurées en ont besoin pour se lancer). */
export function tasksLoaded(): Promise<void> {
  return loaded ?? refreshTasks() ?? Promise.resolve();
}

export function resetTasks() {
  loaded = null;
  setState("tasks", []);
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

export function openTaskSession(task: TaskInfo) {
  openClaude(task.sessionId);
}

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

/** Supprime la tâche : session, terminaux et onglets fermés, puis worktree et branche. */
export async function removeTask(task: TaskInfo) {
  const root = state.project?.root;
  if (!root) return;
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
  closeClaude(task.sessionId);
  for (const id of state.terminals.filter((id) => state.terminalInfo[id]?.cwd === task.cwd)) closeTerminal(id);
  setState("tabs", (tabs) => tabs.filter((x) => x.task !== task.id));
  if (state.activeTab && !state.tabs.some((x) => x.id === state.activeTab))
    setState("activeTab", state.tabs[0]?.id ?? null);
  try {
    // Laisse Claude et les shells se terminer avant de retirer leur dossier.
    await new Promise((r) => setTimeout(r, 300));
    await api.taskRemove(root, task.id, unmerged);
  } catch (e) {
    reportError(e);
  }
  await refreshTasks();
}
