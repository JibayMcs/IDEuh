/* @refresh reload */
import { createEffect, createMemo, createRoot } from "solid-js";
import { createStore, produce, reconcile } from "solid-js/store";
import { listen } from "@tauri-apps/api/event";
import { ask, open as openDialog } from "@tauri-apps/plugin-dialog";
import {
  api,
  dirname,
  type ChangeKind,
  type Conversation,
  type FsChanged,
  type GitStatus,
  type ProjectInfo,
} from "./api";
import { closeDocument, docState, openPaths, reloadFromDisk, saveDocument } from "./documents";

export interface Tab {
  id: string;
  kind: "file" | "diff";
  path: string;
}

export interface Layout {
  left: number;
  right: number;
  bottom: number;
  showLeft: boolean;
  showRight: boolean;
  showBottom: boolean;
}

const LAYOUT_KEY = "ideuh.layout";
const defaultLayout: Layout = { left: 280, right: 520, bottom: 240, showLeft: true, showRight: true, showBottom: true };

function loadLayout(): Layout {
  try {
    return { ...defaultLayout, ...JSON.parse(localStorage.getItem(LAYOUT_KEY) ?? "{}") };
  } catch {
    return defaultLayout;
  }
}

interface State {
  project: ProjectInfo | null;
  git: GitStatus;
  /** Incrémenté à chaque rafraîchissement Git (les diffs ouverts rechargent le contenu HEAD). */
  gitRevision: number;
  tabs: Tab[];
  activeTab: string | null;
  conversations: Conversation[];
  /** Conversations dont le terminal Claude est vivant (onglets du panneau droit). */
  claudeTabs: string[];
  activeClaude: string | null;
  expanded: Record<string, boolean>;
  /** Incrémenté quand le contenu d'un dossier change : les nœuds de l'arbre rechargent. */
  dirVersion: Record<string, number>;
  layout: Layout;
  toast: string | null;
}

export const [state, setState] = createStore<State>({
  project: null,
  git: { isRepo: false, branch: null, changes: [] },
  gitRevision: 0,
  tabs: [],
  activeTab: null,
  conversations: [],
  claudeTabs: [],
  activeClaude: null,
  expanded: {},
  dirVersion: {},
  layout: loadLayout(),
  toast: null,
});

export const changeByPath = createRoot(() =>
  createMemo(() => {
    const map = new Map<string, ChangeKind>();
    for (const c of state.git.changes) map.set(c.path, c.kind);
    return map;
  }),
);

createRoot(() => {
  createEffect(() => localStorage.setItem(LAYOUT_KEY, JSON.stringify({ ...state.layout })));
});

// ---------------------------------------------------------------------------
// Notifications
// ---------------------------------------------------------------------------

let toastTimer: number | undefined;
export function notify(message: string) {
  setState("toast", message);
  clearTimeout(toastTimer);
  toastTimer = window.setTimeout(() => setState("toast", null), 5000);
}

export function reportError(e: unknown) {
  console.error(e);
  notify(String(e));
}

// ---------------------------------------------------------------------------
// Projet
// ---------------------------------------------------------------------------

export async function openProject(path: string) {
  try {
    const project = await api.projectOpen(path);
    for (const p of openPaths()) closeDocument(p);
    setState({
      project,
      tabs: [],
      activeTab: null,
      claudeTabs: [],
      activeClaude: null,
      expanded: { [project.root]: true },
      dirVersion: {},
      conversations: [],
      git: { isRepo: false, branch: null, changes: [] },
    });
    document.title = `${project.name} - IDEuh`;
    await Promise.all([refreshGit(), refreshConversations()]);
  } catch (e) {
    reportError(e);
  }
}

export async function pickProject() {
  const dir = await openDialog({ directory: true, multiple: false, title: "Ouvrir un dossier" });
  if (typeof dir === "string") await openProject(dir);
}

// ---------------------------------------------------------------------------
// Git
// ---------------------------------------------------------------------------

export async function refreshGit() {
  const root = state.project?.root;
  if (!root) return;
  try {
    const git = await api.gitStatus(root);
    if (state.project?.root !== root) return;
    setState("git", reconcile(git, { key: "path" }));
    setState("gitRevision", (v) => v + 1);
  } catch (e) {
    reportError(e);
  }
}

let gitTimer: number | undefined;
function scheduleGitRefresh() {
  clearTimeout(gitTimer);
  gitTimer = window.setTimeout(refreshGit, 150);
}

// ---------------------------------------------------------------------------
// Onglets
// ---------------------------------------------------------------------------

export function openFile(path: string) {
  const id = `file:${path}`;
  if (!state.tabs.some((t) => t.id === id)) setState("tabs", (tabs) => [...tabs, { id, kind: "file", path }]);
  setState("activeTab", id);
}

export function openDiff(path: string) {
  const id = `diff:${path}`;
  if (!state.tabs.some((t) => t.id === id)) setState("tabs", (tabs) => [...tabs, { id, kind: "diff", path }]);
  setState("activeTab", id);
}

export async function closeTab(id: string) {
  const tab = state.tabs.find((t) => t.id === id);
  if (!tab) return;
  const lastView = !state.tabs.some((t) => t.id !== id && t.path === tab.path);
  if (lastView && docState.dirty[tab.path]) {
    const discard = await ask(`${tab.path}\n\nLes modifications non enregistrées seront perdues.`, {
      title: "Fermer sans enregistrer ?",
      kind: "warning",
      okLabel: "Fermer sans enregistrer",
      cancelLabel: "Annuler",
    });
    if (!discard) return;
  }
  // Recalculé après l'attente : la liste a pu changer pendant la boîte de dialogue.
  const idx = state.tabs.findIndex((t) => t.id === id);
  if (idx < 0) return;
  const remaining = state.tabs.filter((t) => t.id !== id);
  setState("tabs", remaining);
  if (state.activeTab === id) setState("activeTab", remaining[Math.min(idx, remaining.length - 1)]?.id ?? null);
  // Le modèle est partagé entre onglet fichier et diff : on ne le libère qu'une fois les deux fermés.
  if (!remaining.some((t) => t.path === tab.path)) closeDocument(tab.path);
}

export function activeTab(): Tab | undefined {
  return state.tabs.find((t) => t.id === state.activeTab);
}

export async function saveActive() {
  const tab = activeTab();
  if (!tab) return;
  try {
    await saveDocument(tab.path);
    scheduleGitRefresh();
  } catch (e) {
    reportError(e);
  }
}

// ---------------------------------------------------------------------------
// Explorateur
// ---------------------------------------------------------------------------

export function toggleDir(path: string) {
  setState("expanded", path, (v) => !v);
}

// ---------------------------------------------------------------------------
// Conversations Claude
// ---------------------------------------------------------------------------

export async function refreshConversations() {
  const root = state.project?.root;
  if (!root) return;
  try {
    const list = await api.conversationsList(root);
    if (state.project?.root === root) setState("conversations", reconcile(list, { key: "id" }));
  } catch (e) {
    reportError(e);
  }
}

export function openClaude(id: string) {
  if (!state.claudeTabs.includes(id)) setState("claudeTabs", (t) => [...t, id]);
  setState("activeClaude", id);
  setState("layout", "showRight", true);
}

export function closeClaude(id: string) {
  const idx = state.claudeTabs.indexOf(id);
  const remaining = state.claudeTabs.filter((t) => t !== id);
  setState("claudeTabs", remaining);
  if (state.activeClaude === id) setState("activeClaude", remaining[Math.min(idx, remaining.length - 1)] ?? null);
}

export async function newConversation() {
  const root = state.project?.root;
  if (!root) return;
  try {
    const id = await api.conversationCreate(root);
    await refreshConversations();
    openClaude(id);
  } catch (e) {
    reportError(e);
  }
}

export async function renameConversation(id: string, title: string) {
  const root = state.project?.root;
  if (!root) return;
  try {
    await api.conversationRename(root, id, title);
    await refreshConversations();
  } catch (e) {
    reportError(e);
  }
}

export async function hideConversation(id: string) {
  const root = state.project?.root;
  if (!root) return;
  try {
    closeClaude(id);
    await api.conversationHide(root, id);
    await refreshConversations();
  } catch (e) {
    reportError(e);
  }
}

/** Conversations affichées : on masque celles jamais utilisées, sauf si leur terminal est ouvert. */
export function visibleConversations(): Conversation[] {
  return state.conversations.filter((c) => !c.empty || state.claudeTabs.includes(c.id));
}

export function conversationTitle(id: string): string {
  return state.conversations.find((c) => c.id === id)?.title ?? "Nouvelle conversation";
}

// ---------------------------------------------------------------------------
// Mise en page
// ---------------------------------------------------------------------------

export function togglePanel(panel: "showLeft" | "showRight" | "showBottom") {
  setState("layout", panel, (v) => !v);
}

export function resizePanel(panel: "left" | "right" | "bottom", size: number) {
  const limits = { left: [160, 700], right: [280, 1200], bottom: [100, 900] } as const;
  const [min, max] = limits[panel];
  setState("layout", panel, Math.round(Math.min(max, Math.max(min, size))));
}

// ---------------------------------------------------------------------------
// Événements backend
// ---------------------------------------------------------------------------

listen<FsChanged>("fs:changed", ({ payload }) => {
  const root = state.project?.root;
  if (!root) return;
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
  scheduleGitRefresh();
});

listen<string>("settings:error", ({ payload }) => notify(`Réglages non appliqués : ${payload}`));

let convTimer: number | undefined;
listen("conversations:changed", () => {
  clearTimeout(convTimer);
  convTimer = window.setTimeout(refreshConversations, 200);
});
