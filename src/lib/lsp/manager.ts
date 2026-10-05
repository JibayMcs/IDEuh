/* @refresh reload */
// Serveurs de langage du projet ouvert : démarrage à la demande, propositions d'installation
// (boîte à outils d'IDEuh), état affiché dans l'interface.
import { createEffect, createRoot, on } from "solid-js";
import { createStore, produce, reconcile } from "solid-js/store";
import { Channel, invoke } from "@tauri-apps/api/core";
import { api } from "../api";
import { openDocument } from "../documents";
import { monaco } from "../monaco";
import { settings } from "../settings";
import { LanguageClient, type ClientStatus } from "./client";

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
}

export const [lsp, setLsp] = createStore<LspStore>({ languages: [], status: {}, installing: {}, dismissed: {}, logs: {} });

/** Fonctions fournies par l'application (évite une dépendance circulaire avec le store). */
export interface LspAppBridge {
  openAt(path: string, range?: monaco.IRange): void;
  isOpenInTab(path: string): boolean;
  notify(message: string): void;
}
let bridge: LspAppBridge | null = null;
export function setLspBridge(b: LspAppBridge) {
  bridge = b;
}

const clients = new Map<string, LanguageClient>();
let root: string | null = null;
let modelListener: monaco.IDisposable | null = null;

export const formatSize = (bytes: number | null | undefined) =>
  bytes == null ? "?" : bytes >= 1024 ** 3 ? `${(bytes / 1024 ** 3).toFixed(1)} Go` : `${Math.round(bytes / 1024 ** 2)} Mo`;

export function languageForMonaco(monacoId: string): LanguageStatus | undefined {
  return lsp.languages.find((l) => l.monaco.includes(monacoId));
}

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
  setLsp(
    produce((s) => {
      const list = (s.logs[lang] ??= []);
      list.push(line);
      if (list.length > 2000) list.splice(0, list.length - 2000);
    }),
  );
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
  };
}

function startClient(l: LanguageStatus) {
  if (!root || clients.has(l.id)) return;
  const client = new LanguageClient({ id: l.id, name: l.name, monaco: l.monaco }, hostFor(l.id));
  clients.set(l.id, client);
  void client.start();
}

/** Un document s'ouvre : on démarre son serveur, ou on propose de l'installer. */
function ensureFor(model: monaco.editor.ITextModel) {
  if (model.uri.scheme !== "file") return;
  const l = languageForMonaco(model.getLanguageId());
  if (l && canStart(l)) startClient(l);
}

/** Langage dont l'installation est à proposer pour ce document (bandeau de l'éditeur). */
export function offerFor(monacoId: string | undefined): LanguageStatus | undefined {
  if (!monacoId) return undefined;
  const l = languageForMonaco(monacoId);
  if (!l || canStart(l) || lsp.dismissed[l.id]) return undefined;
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
  root = null;
}

export async function restartLanguage(id: string) {
  const client = clients.get(id);
  clients.delete(id);
  await client?.stop();
  setLsp("status", id, undefined!);
  await refreshToolchain();
  const l = lsp.languages.find((x) => x.id === id);
  if (l && canStart(l) && monaco.editor.getModels().some((m) => m.uri.scheme === "file" && l.monaco.includes(m.getLanguageId()))) {
    startClient(l);
  }
}

export async function installLanguage(id: string) {
  const l = lsp.languages.find((x) => x.id === id);
  if (!l || lsp.installing[id]) return;
  const names = Object.fromEntries(l.components.map((c) => [c.id, c.name]));
  setLsp("installing", id, { text: "Préparation…" });
  const channel = new Channel<InstallEvent>();
  channel.onmessage = (ev) => {
    const name = names[ev.component] ?? ev.component;
    if (ev.phase === "download") {
      const ratio = ev.total ? ev.received / ev.total : undefined;
      setLsp("installing", id, {
        component: ev.component,
        ratio,
        text: `Téléchargement de ${name}… ${formatSize(ev.received)} / ${formatSize(ev.total)}`,
      });
    } else if (ev.phase === "extract") setLsp("installing", id, { component: ev.component, text: `Extraction de ${name}…` });
    else if (ev.phase === "setup") {
      setLsp("installing", id, { component: ev.component, ratio: undefined, text: `Installation de ${name}…` });
      log(id, ev.line);
    }
  };
  try {
    await invoke("toolchain_install", { language: id, onEvent: channel });
    setLsp("installing", id, undefined!);
    await restartLanguage(id);
  } catch (e) {
    setLsp("installing", id, { text: "Échec de l'installation", error: String(e) });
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
    bridge.openAt(resource.path, range);
    return true;
  },
});
