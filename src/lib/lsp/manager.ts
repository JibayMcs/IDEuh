/* @refresh reload */
// Serveurs de langage du projet ouvert : démarrage à la demande, propositions d'installation
// (boîte à outils d'IDEuh), état affiché dans l'interface.
import { createEffect, createRoot, on } from "solid-js";
import { createStore, produce, reconcile } from "solid-js/store";
import { Channel, invoke } from "@tauri-apps/api/core";
import { api } from "../api";
import { locale, t } from "../i18n";
import { openDocument } from "../documents";
import { monaco } from "../monaco";
import { settings } from "../settings";
import { LanguageClient, type ClientStatus, type ProjectSymbol } from "./client";
import * as cv from "./convert";
import type { LspDiagnostic, LspWorkspaceEdit } from "./convert";
import type { CancellationToken } from "./jsonrpc";

export interface ComponentStatus {
  id: string;
  name: string;
  version: string;
  kind: "runtime" | "server";
  installed: boolean;
  downloadSize: number | null;
  installedSize: number | null;
  otherVersions: string[];
}

export interface LanguageStatus {
  id: string;
  name: string;
  monaco: string[];
  components: ComponentStatus[];
  installed: boolean;
  systemServer: string | null;
  useSystem: boolean;
  missingProjectTools: Array<{ command: string; purpose: string }>;
}

type InstallEvent =
  | { phase: "download"; component: string; received: number; total: number }
  | { phase: "extract"; component: string }
  | { phase: "setup"; component: string; line: string }
  | { phase: "done"; component: string };

export interface InstallState {
  component?: string;
  text: string;
  /** 0..1, ou absent si on ne sait pas mesurer (npm). */
  ratio?: number;
  error?: string;
}

interface LspStore {
  languages: LanguageStatus[];
  status: Record<string, ClientStatus>;
  installing: Record<string, InstallState>;
  /** Propositions d'installation refusées (« Pas maintenant »), pour la session. */
  dismissed: Record<string, boolean>;
  logs: Record<string, string[]>;
  /** Diagnostics publiés, par langage puis par fichier (panneau « Problèmes »). */
  problems: Record<string, Record<string, LspDiagnostic[]>>;
}

export const [lsp, setLsp] = createStore<LspStore>({
  languages: [],
  status: {},
  installing: {},
  dismissed: {},
  logs: {},
  problems: {},
});

/** Fonctions fournies par l'application (évite une dépendance circulaire avec le store). */
export interface LspAppBridge {
  openAt(path: string, range?: monaco.IRange): void;
  isOpenInTab(path: string): boolean;
  notify(message: string): void;
}
let bridge: LspAppBridge | null = null;
/** Moteur de refactoring (src/lib/refactor/), branché au démarrage de l'interface. */
type EditApplier = (edit: LspWorkspaceEdit, title: string, preview: boolean) => Promise<boolean>;
let applyEditBridge: EditApplier | null = null;
export function setEditApplier(apply: EditApplier) {
  applyEditBridge = apply;
}
export function setLspBridge(b: LspAppBridge) {
  bridge = b;
}

const clients = new Map<string, LanguageClient>();
let root: string | null = null;
let modelListener: monaco.IDisposable | null = null;

export const formatSize = (bytes: number | null | undefined) =>
  bytes == null
    ? "?"
    : bytes >= 1024 ** 3
      ? t("lsp.size.gb", { n: (bytes / 1024 ** 3).toLocaleString(locale(), { maximumFractionDigits: 1 }) })
      : t("lsp.size.mb", { n: Math.round(bytes / 1024 ** 2) });

export function languageForMonaco(monacoId: string): LanguageStatus | undefined {
  return lsp.languages.find((l) => l.monaco.includes(monacoId));
}

/** Un serveur de langage répond-il pour ce langage Monaco ? (sinon, l'index prend le relais) */
export function serverActiveFor(monacoId: string): boolean {
  const l = languageForMonaco(monacoId);
  return !!l && clients.has(l.id) && lsp.status[l.id]?.state === "ready";
}

/** Client qui répond pour ce langage Monaco, s'il y en a un. */
export function clientFor(monacoId: string): LanguageClient | undefined {
  const l = languageForMonaco(monacoId);
  return l && serverActiveFor(monacoId) ? clients.get(l.id) : undefined;
}

/** Clients actifs (renommage de fichiers : chacun peut avoir des imports à corriger). */
export const activeClients = () => [...clients.values()].filter((c) => c.running);

/** Le serveur peut-il démarrer (copie gérée installée, ou serveur du système choisi et trouvé) ? */
export function canStart(l: LanguageStatus): boolean {
  return l.useSystem ? !!(settings.lsp?.[l.id]?.systemPath || l.systemServer) : l.installed;
}

export async function refreshToolchain() {
  try {
    setLsp("languages", reconcile(await invoke<LanguageStatus[]>("toolchain_status"), { key: "id" }));
  } catch (e) {
    console.error(e);
  }
}

function log(lang: string, line: string) {
  // Tableau remplacé d'un bloc : un `splice` dans le store, une fois les 2000 lignes atteintes,
  // réveillerait chaque index à chaque ligne (serveurs bavards pendant les builds).
  setLsp("logs", lang, (list = []) => [...(list.length >= 2000 ? list.slice(-1999) : list), line]);
}

function hostFor(lang: string) {
  return {
    root: root!,
    openAt: (path: string, range?: monaco.IRange) => bridge?.openAt(path, range),
    isOpenInTab: (path: string) => bridge?.isOpenInTab(path) ?? false,
    ensureModel: (path: string) => openDocument(path),
    readFile: async (path: string) => {
      const c = await api.readFile(path).catch(() => null);
      return c?.kind === "text" ? c.content : null;
    },
    writeFile: (path: string, text: string) => api.writeFile(path, text),
    notify: (m: string) => bridge?.notify(m),
    status: (s: ClientStatus) => setLsp("status", lang, { ...s }),
    log: (line: string) => log(lang, line),
    diagnostics: (path: string, list: LspDiagnostic[]) =>
      setLsp(
        produce((s) => {
          const byFile = (s.problems[lang] ??= {});
          if (list.length) byFile[path] = list;
          else delete byFile[path];
        }),
      ),
    clearDiagnostics: () => setLsp("problems", lang, undefined!),
    applyEdit: (edit: LspWorkspaceEdit, title: string, preview: boolean) =>
      applyEditBridge ? applyEditBridge(edit, title, preview) : Promise.resolve(false),
  };
}

/** Dernière interaction de l'utilisateur avec un fichier de chaque langage (mise en veille). */
const lastActivity = new Map<string, number>();
/** Fichiers ouverts par un geste de l'utilisateur, en attente d'affichage. */
const userIntents = new Set<string>();

/**
 * Raisons de démarrage connues (clés `lsp.reason.*`), traduites au moment d'écrire le journal.
 * Tout autre texte passé comme raison est repris tel quel.
 */
const REASONS = new Set([
  "fileInteraction",
  "autoOpen",
  "menuStart",
  "restart",
  "symbolSearch",
  "editorClick",
  "editorKey",
  "tabClick",
  "commandPalette",
]);
const reasonText = (reason: string) => (REASONS.has(reason) ? t(`lsp.reason.${reason}`) : reason);

function startClient(l: LanguageStatus, reason: string) {
  if (!root || clients.has(l.id) || settings.analysis.mode === "off") return;
  log(l.id, t("lsp.log.starting", { reason: reasonText(reason) }));
  lastActivity.set(l.id, Date.now());
  const client = new LanguageClient({ id: l.id, name: l.name, monaco: l.monaco }, hostFor(l.id));
  clients.set(l.id, client);
  void client.start();
}

/** Arrête un serveur (veille, mode désactivé…) ; ses diagnostics disparaissent avec lui. */
async function stopClient(id: string, message: string) {
  const client = clients.get(id);
  if (!client) return;
  clients.delete(id);
  await client.stop();
  setLsp("status", id, { state: "stopped", message, progress: undefined });
}

/** Mode automatique : un document s'ouvre (même par restauration), on démarre son serveur. */
function ensureFor(model: monaco.editor.ITextModel) {
  if (model.uri.scheme !== "file" || settings.analysis.mode !== "auto") return;
  const l = languageForMonaco(model.getLanguageId());
  if (l && canStart(l)) startClient(l, "autoOpen");
}

/**
 * L'utilisateur interagit avec un fichier (clic, frappe) : on démarre l'analyse de son
 * langage si besoin (mode « à la demande ») et on repousse sa mise en veille.
 * `reason` : identifiant de raison connu (voir REASONS) ou texte déjà traduit, pour le journal.
 */
export function activateFor(monacoId: string | undefined, reason = "fileInteraction") {
  if (!monacoId || settings.analysis.mode === "off") return;
  const l = languageForMonaco(monacoId);
  if (!l) return;
  lastActivity.set(l.id, Date.now());
  if (canStart(l)) startClient(l, reason);
}

/** Un geste de l'utilisateur ouvre ce fichier (arbre, Ctrl+P, onglet, navigation…). */
export function markUserIntent(path: string) {
  userIntents.add(path);
}

/** L'éditeur affiche le fichier : si son ouverture venait de l'utilisateur, on active l'analyse. */
export function consumeUserIntent(path: string, monacoId: string) {
  if (userIntents.delete(path))
    activateFor(monacoId, t("lsp.reason.userOpen", { file: path.split("/").pop() ?? path }));
}

/** Menu de l'indicateur : démarrer tout de suite, ou mettre en veille. */
export function startLanguageNow(id: string) {
  const l = lsp.languages.find((x) => x.id === id);
  if (l && canStart(l)) {
    lastActivity.set(id, Date.now());
    startClient(l, "menuStart");
  }
}

export function sleepLanguage(id: string) {
  void stopClient(id, t("lsp.status.sleeping"));
}

// Mise en veille des serveurs sans interaction depuis `idle_stop_minutes`.
setInterval(() => {
  const minutes = settings.analysis.idleStopMinutes;
  if (!minutes) return;
  const limit = Date.now() - minutes * 60_000;
  for (const id of [...clients.keys()]) {
    if ((lastActivity.get(id) ?? 0) < limit) {
      void stopClient(id, t("lsp.status.idleTimeout", { minutes }));
    }
  }
}, 30_000);

/** Langage dont l'installation est à proposer pour ce document (bandeau de l'éditeur). */
export function offerFor(monacoId: string | undefined): LanguageStatus | undefined {
  if (!monacoId) return undefined;
  const l = languageForMonaco(monacoId);
  if (!l || canStart(l) || lsp.dismissed[l.id] || settings.analysis.mode === "off") return undefined;
  return l;
}

export async function startLsp(projectRoot: string) {
  await stopLsp();
  root = projectRoot;
  await refreshToolchain();
  modelListener = monaco.editor.onDidCreateModel(ensureFor);
  for (const m of monaco.editor.getModels()) ensureFor(m);
}

export async function stopLsp() {
  modelListener?.dispose();
  modelListener = null;
  const all = [...clients.values()];
  clients.clear();
  await Promise.all(all.map((c) => c.stop()));
  setLsp("status", reconcile({}));
  setLsp("problems", reconcile({}));
  root = null;
}

export async function restartLanguage(id: string) {
  const client = clients.get(id);
  clients.delete(id);
  await client?.stop();
  setLsp("status", id, undefined!);
  await refreshToolchain();
  const l = lsp.languages.find((x) => x.id === id);
  if (
    l &&
    canStart(l) &&
    monaco.editor.getModels().some((m) => m.uri.scheme === "file" && l.monaco.includes(m.getLanguageId()))
  ) {
    startClient(l, "restart");
  }
}

export async function installLanguage(id: string) {
  const l = lsp.languages.find((x) => x.id === id);
  if (!l || lsp.installing[id]) return;
  const names = Object.fromEntries(l.components.map((c) => [c.id, c.name]));
  setLsp("installing", id, { text: t("lsp.install.preparing") });
  const channel = new Channel<InstallEvent>();
  channel.onmessage = (ev) => {
    const name = names[ev.component] ?? ev.component;
    if (ev.phase === "download") {
      const ratio = ev.total ? ev.received / ev.total : undefined;
      setLsp("installing", id, {
        component: ev.component,
        ratio,
        text: t("lsp.install.downloading", { name, received: formatSize(ev.received), total: formatSize(ev.total) }),
      });
    } else if (ev.phase === "extract")
      setLsp("installing", id, { component: ev.component, text: t("lsp.install.extracting", { name }) });
    else if (ev.phase === "setup") {
      setLsp("installing", id, {
        component: ev.component,
        ratio: undefined,
        text: t("lsp.install.installing", { name }),
      });
      log(id, ev.line);
    }
  };
  try {
    await invoke("toolchain_install", { language: id, onEvent: channel });
    setLsp("installing", id, undefined!);
    await restartLanguage(id);
  } catch (e) {
    setLsp("installing", id, { text: t("lsp.install.failed"), error: String(e) });
  }
}

export async function uninstallLanguage(id: string) {
  const client = clients.get(id);
  clients.delete(id);
  await client?.stop();
  setLsp("status", id, undefined!);
  await invoke("toolchain_uninstall", { language: id });
  await refreshToolchain();
}

export function dismissOffer(id: string) {
  setLsp("dismissed", id, true);
}

export function clearInstallError(id: string) {
  setLsp("installing", id, undefined!);
}

/** Ctrl+T : symboles de tout le projet, auprès de chaque serveur actif. */
export async function searchSymbols(
  query: string,
  token?: CancellationToken,
): Promise<Array<ProjectSymbol & { language: string }>> {
  const results = await Promise.all(
    [...clients.entries()].map(async ([id, c]) =>
      (await c.workspaceSymbols(query, token).catch(() => [])).map((s) => ({ ...s, language: id })),
    ),
  );
  return results.flat();
}

/** Après un enregistrement depuis l'éditeur. */
export function lspDidSave(path: string) {
  for (const c of clients.values()) c.didSave(path);
}

/** Fichiers modifiés hors de l'éditeur (watcher). */
export async function lspFilesChanged(paths: string[]) {
  if (!clients.size || !paths.length) return;
  const exists = await api.pathsExist(paths).catch(() => paths.map(() => true));
  const changes = paths.map((path, i) => ({ path, exists: exists[i] }));
  for (const c of clients.values()) c.filesChanged(changes);
}

// Changement de mode d'analyse : appliqué tout de suite.
createRoot(() => {
  createEffect(
    on(
      () => settings.analysis.mode,
      (mode, before) => {
        if (before === undefined || !root) return;
        if (mode === "off") {
          for (const id of [...clients.keys()]) void stopClient(id, t("lsp.status.disabled"));
        } else if (mode === "auto") {
          for (const m of monaco.editor.getModels()) ensureFor(m);
        }
      },
    ),
  );
});

// Changement de l'option « serveur du système » : on relance le langage concerné.
createRoot(() => {
  createEffect(
    on(
      () => JSON.stringify(settings.lsp ?? {}),
      (now, before) => {
        if (before === undefined || !root) return;
        const a = JSON.parse(now);
        const b = JSON.parse(before);
        for (const id of Object.keys(a)) if (JSON.stringify(a[id]) !== JSON.stringify(b[id])) void restartLanguage(id);
      },
    ),
  );
});

// Navigation vers un autre fichier (aller à la définition, références…).
monaco.editor.registerEditorOpener({
  openCodeEditor(_source, resource, selectionOrPosition) {
    if (resource.scheme !== "file" || !bridge) return false;
    const range =
      selectionOrPosition && "startLineNumber" in selectionOrPosition
        ? selectionOrPosition
        : selectionOrPosition
          ? monaco.Range.fromPositions(selectionOrPosition)
          : undefined;
    bridge.openAt(cv.modelPath(resource), range);
    return true;
  },
});
