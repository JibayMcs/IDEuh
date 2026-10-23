/* @refresh reload */
// Onglets de l'éditeur (fichiers, diffs, revues, commits) et navigation vers une position.
import { emitPluginEvent } from "./plugins/host";
import { createSignal } from "solid-js";
import { produce } from "solid-js/store";
import { ask } from "./dialogs";
import { closeDocument, docState, saveDocument } from "./documents";
import { closeWebPage, webIdOf } from "./browser";
import { setCursor } from "./explorer";
import { t } from "./i18n";
import { revealEditor, showView } from "./layout";
import { lspDidSave, markUserIntent, setLspBridge } from "./lsp/manager";
import type { monaco } from "./monaco";
import { scheduleGitRefresh } from "./project";
import { notify, reportError, setState, state, tabId, type Tab } from "./store";

/** Demande de focus de l'éditeur (Entrée ou double-clic dans l'explorateur). */
export const [editorFocusRequest, setEditorFocusRequest] = createSignal(0);
export const focusEditor = () => setEditorFocusRequest((n) => n + 1);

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

/** Résolution d'un conflit à trois volets (version actuelle / résultat / version entrante). */
export function openMerge(path: string) {
  revealEditor();
  const id = `merge:${path}`;
  if (!state.tabs.some((t) => t.id === id)) setState("tabs", (tabs) => [...tabs, { id, kind: "merge", path }]);
  setState("activeTab", id);
}

export async function closeTab(id: string) {
  const tab = state.tabs.find((t) => t.id === id);
  if (!tab) return;
  if (tab.kind === "web") {
    closeWebPage(webIdOf(tab.path));
    return;
  }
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
  const parts = path
    .slice(root.length + 1)
    .split("/")
    .slice(0, -1);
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
    if (row) {
      row.scrollIntoView({ block: "center" });
      setCursor(path);
    } else if (tries++ < 20) setTimeout(scroll, 50);
  };
  scroll();
}

export function activeTab(): Tab | undefined {
  return state.tabs.find((t) => t.id === state.activeTab);
}

export async function saveActive() {
  const tab = activeTab();
  if (!tab || tab.kind === "web") return;
  try {
    await saveDocument(tab.path);
    lspDidSave(tab.path);
    emitPluginEvent("fileSaved", tab.path);
    scheduleGitRefresh();
  } catch (e) {
    reportError(e);
  }
}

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
