/* @refresh reload */
// Projet ouvert : ouverture, session (onglets, conversations, terminaux) enregistrée et
// restaurée, statut Git, terminaux du panneau bas, événements du backend.
import { createEffect, createRoot } from "solid-js";
import { produce, reconcile } from "solid-js/store";
import { listen } from "./events";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { api, dirname, type FsChanged, type OrphanHold } from "./api";
import { closeProjectWebPages, projectWebPages, restoreProjectWebPages, webIdOf, webPage } from "./browser";
import type { SavedWebPage } from "./webPages";
import { refreshConversations } from "./conversations";
import { closeDocument, openPaths, reloadFromDisk } from "./documents";
import { invalidateProjectFiles } from "./explorer";
import { t } from "./i18n";
import { lspFilesChanged, startLsp } from "./lsp/manager";
import { refreshIndexStatus, registerIndexProviders } from "./symbolIndex";
import { checkMcp, resetMcp } from "./mcp";
import { refreshGraphs } from "./orchestrator";
import { refreshRepos, refreshTasks, resetTasks, scheduleTasksRefresh } from "./tasks";
import { gitRoot, notify, reportError, setState, state, type Tab } from "./store";
import { isMainWindow } from "./windowRole";

/** Ce qu'on retrouve en rouvrant un projet. */
interface Session {
  tabs: Tab[];
  activeTab: string | null;
  claudeTabs: string[];
  activeClaude: string | null;
  terminals: number;
  expanded: string[];
  recentFiles?: string[];
  /** Pages web du projet (onglets de l'éditeur, panneau) ; les onglets globaux sont à part. */
  webPages?: SavedWebPage[];
}

const sessionKey = (root: string) => `ideuh.session:${root}`;

function loadSession(root: string): Session | null {
  try {
    return JSON.parse(localStorage.getItem(sessionKey(root)) ?? "null");
  } catch {
    return null;
  }
}

function snapshot(): Session {
  return {
    tabs: state.tabs.map((t) => ({ ...t })),
    activeTab: state.activeTab,
    claudeTabs: [...state.claudeTabs],
    activeClaude: state.activeClaude,
    terminals: state.terminals.length,
    expanded: Object.keys(state.expanded).filter((k) => state.expanded[k]),
    recentFiles: [...state.recentFiles],
    webPages: projectWebPages(),
  };
}

function saveSession() {
  if (state.project) localStorage.setItem(sessionKey(state.project.root), JSON.stringify(snapshot()));
}

let sessionTimer: number | undefined;
createRoot(() => {
  // `snapshot()` lit tous les champs concernés : l'effet suit donc chacun d'eux.
  createEffect(() => {
    const root = state.project?.root;
    const session = snapshot();
    clearTimeout(sessionTimer);
    if (root)
      sessionTimer = window.setTimeout(() => localStorage.setItem(sessionKey(root), JSON.stringify(session)), 300);
  });
});

/** Réouvre onglets, sessions Claude et terminaux, en ignorant les fichiers disparus. */
async function restoreSession(root: string) {
  const session = loadSession(root);
  if (!session) {
    addTerminal();
    return;
  }
  const recent = session.recentFiles ?? [];
  const files = session.tabs.filter((t) => t.kind !== "graph" && t.kind !== "web").map((t) => t.path);
  const paths = [...new Set([...files, ...session.expanded, ...recent])];
  const exists = await api.pathsExist(paths).catch(() => paths.map(() => false));
  const alive = new Set(paths.filter((_, i) => exists[i]));
  if (state.project?.root !== root) return;

  // Pages web du projet : rouvertes à leur premier affichage, à leur dernière adresse.
  restoreProjectWebPages(session.webPages);
  // Un onglet de commit montre l'historique : le fichier peut avoir disparu depuis. Un graphe
  // n'est pas un fichier ; une page web, seulement si elle a été retrouvée.
  const tabs = session.tabs.filter(
    (t) =>
      t.kind === "commit" ||
      t.kind === "graph" ||
      (t.kind === "web" ? webPage(webIdOf(t.path))?.placement === "tab" : alive.has(t.path)),
  );
  setState({
    tabs,
    activeTab: tabs.some((t) => t.id === session.activeTab) ? session.activeTab : (tabs[0]?.id ?? null),
    claudeTabs: session.claudeTabs,
    activeClaude: session.activeClaude,
    expanded: Object.fromEntries([root, ...session.expanded.filter((p) => alive.has(p))].map((p) => [p, true])),
    recentFiles: recent.filter((p) => alive.has(p)),
  });
  for (let i = 0; i < Math.max(1, session.terminals); i++) addTerminal();
}

export async function openProject(path: string) {
  try {
    const project = await api.projectOpen(path);
    saveSession();
    for (const p of openPaths()) closeDocument(p);
    closeProjectWebPages();
    setState({
      project,
      tabs: [],
      activeTab: null,
      claudeTabs: [],
      activeClaude: null,
      terminals: [],
      terminalInfo: {},
      focusTask: null,
      runs: [],
      graphs: [],
      activeTerminal: null,
      treeEdit: null,
      recentFiles: [],
      expanded: { [project.root]: true },
      dirVersion: {},
      conversations: [],
      git: { isRepo: false, branch: null, changes: [] },
    });
    document.title = `${project.name} - IDEuh`;
    resetMcp();
    resetTasks();
    void checkMcp(project.root);
    registerIndexProviders();
    // Dépôt du panneau Git choisi avant le premier état Git.
    await refreshRepos();
    await Promise.all([
      refreshIndexStatus(),
      refreshGit(),
      refreshConversations(),
      refreshTasks(),
      refreshGraphs(),
      restoreSession(project.root),
      startLsp(project.root),
    ]);
  } catch (e) {
    reportError(e);
  }
}

export async function pickProject() {
  const dir = await openDialog({ directory: true, multiple: false, title: t("app.openFolder") });
  if (typeof dir === "string") await (await import("./projectTabs")).openInTab(dir);
}

// ---------------------------------------------------------------------------
// Git
// ---------------------------------------------------------------------------

export async function refreshGit() {
  const root = gitRoot();
  if (!root) return;
  try {
    const git = await api.gitStatus(root);
    if (gitRoot() !== root) return;
    setState("git", reconcile(git, { key: "path" }));
    setState("gitRevision", (v) => v + 1);
  } catch (e) {
    reportError(e);
  }
}

let gitTimer: number | undefined;
export function scheduleGitRefresh() {
  clearTimeout(gitTimer);
  gitTimer = window.setTimeout(refreshGit, 150);
}

// ---------------------------------------------------------------------------
// Terminaux du panneau bas
// ---------------------------------------------------------------------------

let nextTerminal = 1;

/** Nouveau terminal, à la racine du projet ou ailleurs (worktree d'une tâche). */
export function addTerminal(info?: (typeof state.terminalInfo)[number]) {
  const id = nextTerminal++;
  if (info) setState("terminalInfo", id, info);
  setState("terminals", (t) => [...t, id]);
  setState("activeTerminal", id);
}

export function closeTerminal(id: number) {
  const idx = state.terminals.indexOf(id);
  const remaining = state.terminals.filter((t) => t !== id);
  setState("terminals", remaining);
  setState("terminalInfo", id, undefined!);
  if (state.activeTerminal === id) setState("activeTerminal", remaining[Math.min(idx, remaining.length - 1)] ?? null);
}

// ---------------------------------------------------------------------------
// Événements backend
// ---------------------------------------------------------------------------

listen<FsChanged>("fs:changed", ({ payload }) => {
  const root = state.project?.root;
  if (!root || !isMainWindow) return;
  const open = new Set(openPaths());
  setState(
    produce((s) => {
      for (const p of payload.paths) {
        // Le dossier parent change (création/suppression) et le chemin lui-même s'il s'agit d'un dossier.
        for (const dir of [dirname(p), p]) s.dirVersion[dir] = (s.dirVersion[dir] ?? 0) + 1;
      }
    }),
  );
  for (const p of payload.paths) if (open.has(p)) void reloadFromDisk(p);
  if (payload.paths.length) {
    invalidateProjectFiles();
    void lspFilesChanged(payload.paths);
  }
  // Le travail des agents (worktrees, exclus du dépôt) ne change pas le statut du projet.
  if (payload.git || payload.paths.length) scheduleGitRefresh();
  // Commit ou fusion (refs) et travail des agents : avancement des tâches.
  if (payload.tasks || payload.git) scheduleTasksRefresh();
});

listen<string>("settings:error", ({ payload }) => notify(t("app.settingsError", { error: payload })));

// Gate d'une instance disparue dont l'arrêt n'est pas confirmé : ses ressources restent tenues.
const orphansSeen = new Set<string>();
function orphanNotice(hold: OrphanHold) {
  if (!isMainWindow || orphansSeen.has(hold.unit)) return;
  orphansSeen.add(hold.unit);
  notify(
    hold.resources
      ? t("app.orphanGate", { unit: hold.unit, resources: hold.resources })
      : t("app.orphanGateUnknown", { unit: hold.unit }),
  );
}
listen<OrphanHold & { held: boolean }>("gates:orphan", ({ payload }) => {
  if (payload.held) orphanNotice(payload);
});
void api
  .orphanHolds()
  .then((holds) => holds.forEach(orphanNotice))
  .catch(() => {});
