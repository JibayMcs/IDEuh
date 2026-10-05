/* @refresh reload */
import { createEffect, createMemo, createRoot } from "solid-js";
import { createStore, produce, reconcile } from "solid-js/store";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { ask, open as openDialog } from "@tauri-apps/plugin-dialog";
import {
  api,
  basename,
  dirname,
  type ChangeKind,
  type Conversation,
  type FsChanged,
  type GitStatus,
  type ProjectInfo,
} from "./api";
import { sendToClaude } from "./claude";
import { checkMcp, resetMcp } from "./mcp";
import { lspDidSave, lspFilesChanged, markUserIntent, setLspBridge, startLsp } from "./lsp/manager";
import type { monaco } from "./monaco";
import { closeDocument, docState, openPaths, reloadFromDisk, saveDocument } from "./documents";
import { t } from "./i18n";

export interface Tab {
  id: string;
  /** file : éditeur ; diff : HEAD / copie de travail ; review : avant la conversation / maintenant ;
   *  commit : changements d'un commit (lecture seule). */
  kind: "file" | "diff" | "review" | "commit";
  path: string;
  /** Conversation Claude dont on revoit les modifications (onglets « review »). */
  conv?: string;
  /** Commit affiché (onglets « commit ») et ancien chemin d'un fichier renommé. */
  rev?: string;
  oldPath?: string;
}

export function tabId(kind: Tab["kind"], path: string, extra?: string): string {
  return kind === "review" || kind === "commit" ? `${kind}:${extra}:${path}` : `${kind}:${path}`;
}

export type TreeEdit = { kind: "create"; dir: string; isDir: boolean } | { kind: "rename"; path: string };

/** Zones d'ancrage des panneaux, autour de l'éditeur. */
export type ZoneId = "left" | "right" | "bottom";
/** Panneaux déplaçables d'une zone à l'autre. */
export type ViewId = "files" | "changes" | "claude" | "terminal" | "problems" | "history" | "search";
export const VIEWS: ViewId[] = ["files", "changes", "claude", "terminal", "problems", "history", "search"];
const SHOW_KEY = { left: "showLeft", right: "showRight", bottom: "showBottom" } as const;

export interface Layout {
  left: number;
  right: number;
  bottom: number;
  showLeft: boolean;
  showRight: boolean;
  showBottom: boolean;
  /** Zone centrale (éditeur) affichée ; masquée, les panneaux latéraux prennent sa place. */
  showCenter: boolean;
  /** Panneaux de chaque zone, dans l'ordre d'affichage. */
  zones: Record<ZoneId, ViewId[]>;
  /** Panneaux masqués (menu Afficher) : ils gardent leur place dans `zones` pour y revenir. */
  hidden: Partial<Record<ViewId, boolean>>;
  collapsed: Partial<Record<ViewId, boolean>>;
  /** Part de l'espace de la zone occupée par chaque panneau déplié. */
  weights: Partial<Record<ViewId, number>>;
  /** Liste des conversations, en haut du panneau Claude. */
  conversationsHeight: number;
  conversationsCollapsed: boolean;
}

const LAYOUT_KEY = "ideuh.layout";
const defaultLayout = (): Layout => ({
  left: 280,
  right: 520,
  bottom: 240,
  showLeft: true,
  showRight: true,
  showBottom: true,
  showCenter: true,
  zones: { left: ["files", "changes", "search"], right: ["claude"], bottom: ["terminal", "problems", "history"] },
  hidden: {},
  collapsed: { problems: true, history: true, search: true },
  weights: { files: 2, changes: 1 },
  conversationsHeight: 180,
  conversationsCollapsed: false,
});

/** Disposition enregistrée → disposition valide (panneaux ajoutés depuis, fichier abîmé…). */
function normalizeLayout(saved: unknown): Layout {
  const base = defaultLayout();
  try {
    if (!saved || typeof saved !== "object") return base;
    const layout: Layout = { ...base, ...(saved as Partial<Layout>) };
    layout.hidden = { ...(layout.hidden ?? {}) };
    // Mise en page corrompue (panneau inconnu ou en double) : on repart de zéro.
    const placed = Object.values(layout.zones ?? {}).flat();
    if (placed.some((v) => !VIEWS.includes(v)) || new Set(placed).size !== placed.length) return base;
    // Panneaux ajoutés depuis : placés en bas et repliés, sans toucher au reste.
    for (const v of VIEWS) {
      if (!placed.includes(v)) {
        layout.zones = { ...layout.zones, bottom: [...layout.zones.bottom, v] };
        layout.collapsed = { ...layout.collapsed, [v]: true };
      }
    }
    return layout;
  } catch {
    return base;
  }
}

function loadLayout(): Layout {
  try {
    return normalizeLayout(JSON.parse(localStorage.getItem(LAYOUT_KEY) ?? "null"));
  } catch {
    return defaultLayout();
  }
}

/** Le fichier de disposition a été lu : on peut l'écrire sans écraser son contenu. */
let layoutLoaded = false;

/**
 * Charge `~/.config/ideuh/layout.json` (à appeler avant d'afficher l'espace de travail).
 * Sans fichier, la disposition du stockage local est reprise puis enregistrée dans le fichier.
 */
export async function initLayout() {
  try {
    const saved = await invoke<unknown>("layout_load");
    if (saved) setState("layout", reconcile(normalizeLayout(saved)));
  } catch (e) {
    console.warn("Disposition non chargée", e);
  }
  layoutLoaded = true;
  saveLayoutSoon();
}

let layoutTimer: number | undefined;
function saveLayoutSoon() {
  if (!layoutLoaded) return;
  clearTimeout(layoutTimer);
  const layout = JSON.parse(JSON.stringify(state.layout));
  layoutTimer = window.setTimeout(() => void invoke("layout_save", { layout }).catch((e) => console.warn(e)), 400);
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
  /** Terminaux du panneau bas (identifiants locaux, un PTY chacun). */
  terminals: number[];
  activeTerminal: number | null;
  expanded: Record<string, boolean>;
  /** Fichiers récemment ouverts, du plus récent au plus ancien (Ctrl+P sans requête). */
  recentFiles: string[];
  /** Saisie de nom en cours dans l'arbre (création ou renommage). */
  treeEdit: TreeEdit | null;
  /** Incrémenté quand le contenu d'un dossier change : les nœuds de l'arbre rechargent. */
  dirVersion: Record<string, number>;
  layout: Layout;
  toast: string | null;
  /** Les erreurs restent en rouge ; les confirmations (commit, push…) sont neutres. */
  toastKind: "error" | "info";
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
  terminals: [],
  activeTerminal: null,
  expanded: {},
  treeEdit: null,
  recentFiles: [],
  dirVersion: {},
  layout: loadLayout(),
  toast: null,
  toastKind: "error",
});

export const changeByPath = createRoot(() =>
  createMemo(() => {
    const map = new Map<string, ChangeKind>();
    for (const c of state.git.changes) map.set(c.path, c.kind);
    return map;
  }),
);

createRoot(() => {
  createEffect(() => {
    // Lecture profonde : l'effet suit aussi zones, poids, panneaux masqués…
    const json = JSON.stringify(state.layout);
    localStorage.setItem(LAYOUT_KEY, json);
    saveLayoutSoon();
  });
});

// ---------------------------------------------------------------------------
// Notifications
// ---------------------------------------------------------------------------

let toastTimer: number | undefined;
export function notify(message: string, kind: "error" | "info" = "error") {
  setState({ toast: message, toastKind: kind });
  clearTimeout(toastTimer);
  toastTimer = window.setTimeout(() => setState("toast", null), 5000);
}

export function reportError(e: unknown) {
  console.error(e);
  notify(String(e));
}

const KEY_NAMES: Record<string, string> = { ctrl: "ctrl", shift: "shift", alt: "alt", enter: "enter" };

/** Raccourci à afficher (« Ctrl+Shift+F » → « Ctrl+Maj+F » en français). */
export function shortcutLabel(combo: string): string {
  return combo
    .split(/\+(?=.)/)
    .map((k) => (KEY_NAMES[k.toLowerCase()] ? t(`app.keys.${KEY_NAMES[k.toLowerCase()]}`) : k))
    .join("+");
}

// ---------------------------------------------------------------------------
// Projet
// ---------------------------------------------------------------------------

/** Ce qu'on retrouve en rouvrant un projet. */
interface Session {
  tabs: Tab[];
  activeTab: string | null;
  claudeTabs: string[];
  activeClaude: string | null;
  terminals: number;
  expanded: string[];
  recentFiles?: string[];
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
    if (root) sessionTimer = window.setTimeout(() => localStorage.setItem(sessionKey(root), JSON.stringify(session)), 300);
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
  const paths = [...new Set([...session.tabs.map((t) => t.path), ...session.expanded, ...recent])];
  const exists = await api.pathsExist(paths).catch(() => paths.map(() => false));
  const alive = new Set(paths.filter((_, i) => exists[i]));
  if (state.project?.root !== root) return;

  // Un onglet de commit montre l'historique : le fichier peut avoir disparu depuis.
  const tabs = session.tabs.filter((t) => t.kind === "commit" || alive.has(t.path));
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
    setState({
      project,
      tabs: [],
      activeTab: null,
      claudeTabs: [],
      activeClaude: null,
      terminals: [],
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
    void checkMcp(project.root);
    await Promise.all([refreshGit(), refreshConversations(), restoreSession(project.root), startLsp(project.root)]);
  } catch (e) {
    reportError(e);
  }
}

export async function pickProject() {
  const dir = await openDialog({ directory: true, multiple: false, title: t("app.openFolder") });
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

/** Un fichier ouvert par l'utilisateur réaffiche l'éditeur s'il était masqué (il prend alors le focus). */
function revealEditor() {
  if (!state.layout.showCenter) setState("layout", "showCenter", true);
}

export function toggleEditor() {
  setState("layout", "showCenter", (v) => !v);
}

export function openFile(path: string) {
  revealEditor();
  const id = `file:${path}`;
  markUserIntent(path);
  setState("recentFiles", (r) => [path, ...r.filter((p) => p !== path)].slice(0, 30));
  if (!state.tabs.some((t) => t.id === id)) setState("tabs", (tabs) => [...tabs, { id, kind: "file", path }]);
  setState("activeTab", id);
}

/** Diff « avant la conversation » / état actuel, pour un fichier modifié par Claude. */
export function openReview(conv: string, path: string) {
  revealEditor();
  const id = tabId("review", path, conv);
  markUserIntent(path);
  if (!state.tabs.some((t) => t.id === id)) setState("tabs", (tabs) => [...tabs, { id, kind: "review", path, conv }]);
  setState("activeTab", id);
}

/** Changements d'un fichier dans un commit (parent / commit, lecture seule). */
export function openCommitDiff(rev: string, path: string, oldPath?: string | null) {
  revealEditor();
  const id = tabId("commit", path, rev);
  if (!state.tabs.some((t) => t.id === id))
    setState("tabs", (tabs) => [...tabs, { id, kind: "commit", path, rev, oldPath: oldPath ?? undefined }]);
  setState("activeTab", id);
}

export function openDiff(path: string) {
  revealEditor();
  const id = `diff:${path}`;
  markUserIntent(path);
  if (!state.tabs.some((t) => t.id === id)) setState("tabs", (tabs) => [...tabs, { id, kind: "diff", path }]);
  setState("activeTab", id);
}

export async function closeTab(id: string) {
  const tab = state.tabs.find((t) => t.id === id);
  if (!tab) return;
  const lastView = !state.tabs.some((t) => t.id !== id && t.path === tab.path);
  if (lastView && docState.dirty[tab.path]) {
    const discard = await ask(t("editor.unsaved.message", { path: tab.path }), {
      title: t("editor.unsaved.title"),
      kind: "warning",
      okLabel: t("editor.unsaved.ok"),
      cancelLabel: t("common.actions.cancel"),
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

/** Ferme plusieurs onglets, un par un (confirmation pour chaque fichier non enregistré). */
export async function closeTabs(ids: string[]) {
  for (const id of ids) await closeTab(id);
}

/** Onglets à gauche ou à droite d'un onglet, ou tous les autres. */
export function tabsBeside(id: string, side: "left" | "right" | "others"): string[] {
  const i = state.tabs.findIndex((t) => t.id === id);
  if (i < 0) return [];
  const ids = state.tabs.map((t) => t.id);
  return side === "left" ? ids.slice(0, i) : side === "right" ? ids.slice(i + 1) : ids.filter((x) => x !== id);
}

/** Onglets sans modification non enregistrée. */
export const unmodifiedTabs = () => state.tabs.filter((t) => !docState.dirty[t.path]).map((t) => t.id);

/** Déplie l'arbre jusqu'au fichier, affiche le panneau Fichiers et fait défiler jusqu'à lui. */
export function revealInTree(path: string) {
  const root = state.project?.root;
  if (!root || !path.startsWith(root + "/")) return;
  const parts = path.slice(root.length + 1).split("/").slice(0, -1);
  setState(
    "expanded",
    produce((e) => {
      let dir = root;
      e[root] = true;
      for (const p of parts) e[(dir = `${dir}/${p}`)] = true;
    }),
  );
  showView("files");
  // Les dossiers se chargent à l'ouverture : on attend qu'ils soient affichés.
  let tries = 0;
  const scroll = () => {
    const row = document.querySelector(`.tree-row[data-path="${CSS.escape(path)}"]`);
    if (row) row.scrollIntoView({ block: "center" });
    else if (tries++ < 20) setTimeout(scroll, 50);
  };
  scroll();
}

export function activeTab(): Tab | undefined {
  return state.tabs.find((t) => t.id === state.activeTab);
}

export async function saveActive() {
  const tab = activeTab();
  if (!tab) return;
  try {
    await saveDocument(tab.path);
    lspDidSave(tab.path);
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

const isUnder = (path: string, base: string) => path === base || path.startsWith(base + "/");

export function startCreate(dir: string, isDir: boolean) {
  setState("expanded", dir, true);
  setState("treeEdit", { kind: "create", dir, isDir });
}

export function startRename(path: string) {
  setState("treeEdit", { kind: "rename", path });
}

export function cancelTreeEdit() {
  setState("treeEdit", null);
}

/** Valide la saisie de l'arbre : crée le fichier/dossier ou renomme. */
export async function commitTreeEdit(name: string) {
  const edit = state.treeEdit;
  setState("treeEdit", null);
  name = name.trim();
  if (!edit || !name) return;
  try {
    if (edit.kind === "create") {
      const path = await api.fsCreate(edit.dir, name, edit.isDir);
      if (!edit.isDir) openFile(path);
    } else {
      if (name === basename(edit.path)) return;
      // Les modèles Monaco sont liés au chemin : on refuse plutôt que de perdre des modifications.
      if (openPaths().some((p) => isUnder(p, edit.path) && docState.dirty[p])) {
        notify(t("files.saveBeforeRename"));
        return;
      }
      const newPath = await api.fsRename(edit.path, name);
      remapTabs(edit.path, newPath);
    }
  } catch (e) {
    reportError(e);
  }
}

/** Après un renommage : les onglets sous l'ancien chemin pointent vers le nouveau. */
function remapTabs(oldBase: string, newBase: string) {
  const remap = (p: string) => (isUnder(p, oldBase) ? newBase + p.slice(oldBase.length) : p);
  for (const p of openPaths()) if (isUnder(p, oldBase)) closeDocument(p);
  const active = state.tabs.find((t) => t.id === state.activeTab);
  const tabs = state.tabs.map((t) => {
    const path = remap(t.path);
    return { ...t, path, id: tabId(t.kind, path, t.conv ?? t.rev) };
  });
  setState({
    tabs,
    activeTab: active ? tabId(active.kind, remap(active.path), active.conv ?? active.rev) : state.activeTab,
    expanded: Object.fromEntries(Object.entries(state.expanded).map(([k, v]) => [remap(k), v])),
  });
}

export async function trashPath(path: string, isDir: boolean) {
  const dirty = openPaths().filter((p) => isUnder(p, path) && docState.dirty[p]);
  const ok = await ask(
    t("files.trash.message", { path }) + (dirty.length ? "\n" + t("files.trash.dirty", { count: dirty.length }) : ""),
    {
      title: isDir ? t("files.trash.titleDir") : t("files.trash.titleFile"),
      kind: "warning",
      okLabel: t("common.actions.delete"),
      cancelLabel: t("common.actions.cancel"),
    },
  );
  if (!ok) return;
  try {
    await api.fsTrash(path);
    const remaining = state.tabs.filter((t) => !isUnder(t.path, path));
    for (const p of openPaths()) if (isUnder(p, path)) closeDocument(p);
    setState({
      tabs: remaining,
      activeTab: remaining.some((t) => t.id === state.activeTab) ? state.activeTab : (remaining[0]?.id ?? null),
    });
  } catch (e) {
    reportError(e);
  }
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
  showView("claude");
}

export function closeClaude(id: string) {
  const idx = state.claudeTabs.indexOf(id);
  const remaining = state.claudeTabs.filter((t) => t !== id);
  setState("claudeTabs", remaining);
  if (state.activeClaude === id) setState("activeClaude", remaining[Math.min(idx, remaining.length - 1)] ?? null);
}

export async function newConversation(): Promise<string | undefined> {
  const root = state.project?.root;
  if (!root) return;
  try {
    const id = await api.conversationCreate(root);
    await refreshConversations();
    openClaude(id);
    return id;
  } catch (e) {
    reportError(e);
  }
}

/**
 * Mentionne un fichier (et éventuellement des lignes) dans la session Claude active,
 * au format `@chemin#L10-20`. Sans session ouverte, on en crée une.
 */
export async function mentionInClaude(path: string, lines?: { start: number; end: number }) {
  const root = state.project?.root;
  if (!root) return;
  const rel = path.startsWith(root + "/") ? path.slice(root.length + 1) : path;
  const range = lines ? (lines.start === lines.end ? `#L${lines.start}` : `#L${lines.start}-${lines.end}`) : "";
  const text = `@${rel}${range} `;
  let id = state.activeClaude && state.claudeTabs.includes(state.activeClaude) ? state.activeClaude : undefined;
  if (!id) id = await newConversation();
  if (!id) return;
  openClaude(id);
  sendToClaude(id, text);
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
  return state.conversations.find((c) => c.id === id)?.title ?? t("app.newConversation");
}

// ---------------------------------------------------------------------------
// Liste des fichiers du projet (Ctrl+P)
// ---------------------------------------------------------------------------

let filesCache: { root: string; files: Promise<string[]> } | null = null;

/** Fichiers du projet en chemins relatifs, mis en cache jusqu'au prochain changement sur disque. */
export function projectFiles(): Promise<string[]> {
  const root = state.project?.root;
  if (!root) return Promise.resolve([]);
  if (filesCache?.root !== root) {
    filesCache = { root, files: api.listFiles(root).catch((e) => (reportError(e), [])) };
  }
  return filesCache.files;
}

// ---------------------------------------------------------------------------
// Terminaux du panneau bas
// ---------------------------------------------------------------------------

let nextTerminal = 1;

export function addTerminal() {
  const id = nextTerminal++;
  setState("terminals", (t) => [...t, id]);
  setState("activeTerminal", id);
}

export function closeTerminal(id: number) {
  const idx = state.terminals.indexOf(id);
  const remaining = state.terminals.filter((t) => t !== id);
  setState("terminals", remaining);
  if (state.activeTerminal === id) setState("activeTerminal", remaining[Math.min(idx, remaining.length - 1)] ?? null);
}

// ---------------------------------------------------------------------------
// Mise en page
// ---------------------------------------------------------------------------

export function togglePanel(panel: "showLeft" | "showRight" | "showBottom") {
  setState("layout", panel, (v) => !v);
}

export function zoneOf(view: ViewId): ZoneId {
  return (Object.keys(state.layout.zones) as ZoneId[]).find((z) => state.layout.zones[z].includes(view)) ?? "left";
}

/** Panneaux d'une zone qui ne sont pas masqués (ceux qu'on dessine). */
export function visibleViews(zone: ZoneId): ViewId[] {
  return state.layout.zones[zone].filter((v) => !state.layout.hidden[v]);
}

export function zoneShown(zone: ZoneId): boolean {
  return state.layout[SHOW_KEY[zone]] && visibleViews(zone).length > 0;
}

/** Le contenu du panneau est à l'écran (non masqué, zone affichée, panneau déplié). */
export function viewVisible(view: ViewId): boolean {
  return !state.layout.hidden[view] && zoneShown(zoneOf(view)) && !state.layout.collapsed[view];
}

export function showView(view: ViewId) {
  setState("layout", "hidden", view, false);
  setState("layout", SHOW_KEY[zoneOf(view)], true);
  setState("layout", "collapsed", view, false);
}

/** Menu Afficher : masque complètement un panneau, ou le remet à sa place (déplié). */
export function setViewHidden(view: ViewId, hidden: boolean) {
  if (hidden) setState("layout", "hidden", view, true);
  else showView(view);
}

/** Retour à la disposition par défaut (tailles, positions, panneaux masqués). */
export function resetLayout() {
  setState("layout", reconcile(defaultLayout()));
}

/** Alt+1/2/3 : affiche le panneau, ou le replie (et masque la zone s'il était le seul déplié). */
export function toggleView(view: ViewId) {
  if (!viewVisible(view)) return showView(view);
  const zone = zoneOf(view);
  const othersOpen = visibleViews(zone).some((v) => v !== view && !state.layout.collapsed[v]);
  if (othersOpen) setState("layout", "collapsed", view, true);
  else setState("layout", SHOW_KEY[zone], false);
}

export function toggleCollapsed(view: ViewId) {
  setState("layout", "collapsed", view, (c) => !c);
}

/** Déplace un panneau dans une zone, à la position `index` (calculée avant retrait). */
export function moveView(view: ViewId, zone: ZoneId, index: number) {
  const from = zoneOf(view);
  const oldIndex = state.layout.zones[from].indexOf(view);
  if (from === zone && (index === oldIndex || index === oldIndex + 1)) return;
  setState(
    "layout",
    "zones",
    produce((zones) => {
      zones[from] = zones[from].filter((v) => v !== view);
      const at = from === zone && oldIndex < index ? index - 1 : index;
      zones[zone].splice(Math.max(0, Math.min(at, zones[zone].length)), 0, view);
    }),
  );
  showView(view);
}

export function resizeConversations(height: number) {
  setState("layout", "conversationsHeight", Math.round(Math.min(800, Math.max(60, height))));
}

export function setViewWeights(weights: Partial<Record<ViewId, number>>) {
  setState("layout", "weights", (w) => ({ ...w, ...weights }));
}

/** Déplace l'élément `from` d'une liste à la position d'insertion `to` (calculée avant retrait). */
export function moveItem<T>(list: readonly T[], from: number, to: number): T[] {
  const out = [...list];
  const [item] = out.splice(from, 1);
  out.splice(from < to ? to - 1 : to, 0, item);
  return out;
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
  if (payload.paths.length) filesCache = null;
  void lspFilesChanged(payload.paths);
  scheduleGitRefresh();
});

// ---------------------------------------------------------------------------
// Navigation (aller à la définition…)
// ---------------------------------------------------------------------------

const pendingReveal = new Map<string, monaco.IRange>();
let revealHandler: ((path: string, range: monaco.IRange) => boolean) | null = null;

/** L'éditeur enregistre ici sa façon de montrer une position dans le fichier affiché. */
export function setRevealHandler(handler: typeof revealHandler) {
  revealHandler = handler;
}

let selectionProvider: (() => string) | null = null;

/** L'éditeur indique comment lire sa sélection (Ctrl+Maj+F la reprend comme recherche). */
export function setSelectionProvider(provider: typeof selectionProvider) {
  selectionProvider = provider;
}

export const selectedText = () => selectionProvider?.() ?? "";

/** Position à montrer à l'ouverture d'un fichier (consommée une seule fois). */
export function takePendingReveal(path: string): monaco.IRange | undefined {
  const r = pendingReveal.get(path);
  pendingReveal.delete(path);
  return r;
}

/** Ouvre un fichier et y place le curseur. */
export function openAt(path: string, range?: monaco.IRange) {
  openFile(path);
  if (range && !revealHandler?.(path, range)) pendingReveal.set(path, range);
}

setLspBridge({
  openAt,
  isOpenInTab: (path) => state.tabs.some((t) => t.path === path),
  notify,
});

listen<string>("settings:error", ({ payload }) => notify(t("app.settingsError", { error: payload })));

let convTimer: number | undefined;
listen("conversations:changed", () => {
  clearTimeout(convTimer);
  convTimer = window.setTimeout(refreshConversations, 200);
});
