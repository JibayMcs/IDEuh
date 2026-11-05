/* @refresh reload */
// Hôte des extensions : chargement, iframes sandboxées, API `ideuh` (appels relayés par
// messages, permissions vérifiées ici), commandes de palette et événements de l'IDE.
import { invoke } from "@tauri-apps/api/core";
import { createEffect, createRoot, createSignal, on } from "solid-js";
import { createStore, produce } from "solid-js/store";
import { api } from "../api";
import {
  closeWebPage,
  listWebPages,
  moveWebPage,
  onWebPageClosed,
  openWebPage,
  panelPage,
  toggleWebPage,
  webPage,
} from "../browser";
import { isPlacement, type WebPlacement } from "../webPages";
import { openDocument } from "../documents";
import { projectFiles } from "../explorer";
import { addTerminal } from "../project";
import { notify, reportError, state } from "../store";
import { activeTab, openAt, selectedText } from "../tabs";
import { showView } from "../layout";
import { settings } from "../settings";

export interface PluginManifest {
  name: string;
  version: string;
  description: string;
  main: string;
  permissions: string[];
  panel: { title: string } | null;
}

export interface PluginInfo {
  id: string;
  path: string;
  manifest: PluginManifest | null;
  error: string | null;
  enabled: boolean;
  /** Livrée avec IDEuh (aucun fichier dans le dossier de l'utilisateur). */
  builtin: boolean;
}

export interface PluginCommand {
  plugin: string;
  id: string;
  title: string;
}

export const [plugins, setPlugins] = createSignal<PluginInfo[]>([]);
export const [pluginCommands, setPluginCommands] = createStore<PluginCommand[]>([]);
/** Dernière erreur de chaque extension (script, API refusée…). */
export const [pluginErrors, setPluginErrors] = createStore<Record<string, string | undefined>>({});
/** Code chargé de chaque extension active (l'iframe est créée par le panneau Extensions). */
export const [pluginCode, setPluginCode] = createStore<Record<string, string | undefined>>({});

const frames = new Map<string, Window>();
const subscriptions = new Map<string, Set<string>>();

/** Méthodes de l'API et permission requise (absente : toujours permise). */
const PERMISSION: Record<string, string | undefined> = {
  "editor.activeFile": "editor",
  "editor.selection": "editor",
  "editor.text": "editor",
  "editor.open": "editor",
  "fs.readFile": "fs",
  "fs.listFiles": "fs",
  "terminal.run": "terminal",
  "events.subscribe": "events",
  "browser.open": "browser",
  "browser.move": "browser",
  "browser.toggle": "browser",
  "browser.close": "browser",
  "browser.list": "browser",
};

/** Page web native ouverte par chaque extension (une extension n'agit que sur les siennes). */
const webOwners = new Map<string, string>();
// Page fermée depuis l'IDE : elle ne reste pas dans la table.
onWebPageClosed((page) => webOwners.delete(page));
const ownPage = (plugin: string, page: unknown) => {
  const id = String(page);
  if (!webPage(id) || webOwners.get(id) !== plugin) throw new Error(`page web inconnue : ${id}`);
  return id;
};
const checkedPlacement = (placement: unknown): WebPlacement => {
  if (!isPlacement(placement))
    throw new Error(`placement inconnu : ${String(placement)} (« window », « tab » ou « panel »)`);
  return placement;
};
/** Le panneau est unique : celui d'une autre extension ne peut être ni pris ni fermé. */
const panelFreeFor = (plugin: string) => {
  const panel = panelPage();
  if (panel && webOwners.get(panel.id) !== plugin) throw new Error("le panneau web est occupé par une autre extension");
};

/**
 * Données persistantes de chaque extension (`ideuh.storage`) : gardées par l'IDE dans le
 * stockage local de sa fenêtre, car l'iframe sandboxée n'a pas d'origine ni de stockage propre.
 */
const storageKey = (plugin: string) => `ideuh.plugin.${plugin}`;
function pluginData(plugin: string): Record<string, unknown> {
  try {
    const data = JSON.parse(localStorage.getItem(storageKey(plugin)) ?? "{}");
    return data && typeof data === "object" && !Array.isArray(data) ? data : {};
  } catch {
    return {};
  }
}

/** Liste les extensions et charge le code de celles qui sont actives. */
export async function loadPlugins() {
  try {
    const list = await invoke<PluginInfo[]>("plugins_list");
    setPluginCommands([]);
    setPluginErrors({});
    subscriptions.clear();
    const code: Record<string, string | undefined> = {};
    for (const p of list) {
      if (!p.enabled || !p.manifest) continue;
      try {
        code[p.id] = await invoke<string>("plugin_code", { id: p.id });
      } catch (e) {
        setPluginErrors(p.id, String(e));
      }
    }
    setPluginCode(produce((c) => Object.keys(c).forEach((k) => delete c[k])));
    setPluginCode(code);
    setPlugins(list);
  } catch (e) {
    reportError(e);
  }
}

/** L'iframe de l'extension s'est chargée (fenêtre à qui répondre). */
export function attachFrame(id: string, win: Window | null) {
  if (win) frames.set(id, win);
  else frames.delete(id);
}

function pluginOf(source: MessageEventSource | null) {
  for (const [id, win] of frames) if (win === source) return id;
  return null;
}

/** Traite un appel d'extension (`ideuh.<méthode>`) : permissions du manifeste, puis l'action. */
export async function dispatch(id: string, method: string, args: unknown[]): Promise<unknown> {
  const plugin = plugins().find((p) => p.id === id);
  const needed = PERMISSION[method];
  if (needed && !plugin?.manifest?.permissions.includes(needed))
    throw new Error(`permission « ${needed} » absente du manifeste (${method})`);
  const path = () => {
    const tab = activeTab();
    return tab && tab.kind !== "graph" && tab.kind !== "web" ? tab.path : null;
  };
  switch (method) {
    case "notify":
      return notify(`${plugin?.manifest?.name ?? id} : ${String(args[0])}`, args[1] === "info" ? "info" : "error");
    case "commands.register": {
      const c = args[0] as { id: string; title: string };
      setPluginCommands(produce((list) => list.push({ plugin: id, id: c.id, title: c.title })));
      return;
    }
    case "project.root":
      return state.project?.root ?? null;
    case "editor.activeFile":
      return path();
    case "editor.selection":
      return selectedText();
    case "editor.text": {
      const p = path();
      return p ? ((await openDocument(p))?.getValue() ?? null) : null;
    }
    case "editor.open": {
      const line = Number(args[1]) || 1;
      return openAt(String(args[0]), { startLineNumber: line, startColumn: 1, endLineNumber: line, endColumn: 1 });
    }
    case "fs.readFile": {
      const content = await api.readFile(String(args[0]));
      return content.kind === "text" ? content.content : null;
    }
    case "fs.listFiles":
      return projectFiles();
    case "terminal.run": {
      const root = state.project?.root;
      if (!root) return;
      addTerminal({ cwd: root, title: String(args[1] ?? plugin?.manifest?.name ?? id), shellCommand: String(args[0]) });
      return showView("terminal");
    }
    case "browser.open": {
      const url = String(args[0]);
      // Seules les adresses http(s) complètes : pas de schéma implicite pour une extension.
      if (!/^https?:\/\//i.test(url)) throw new Error(`adresse http ou https attendue : ${url}`);
      const options = (args[1] ?? {}) as { placement?: unknown; title?: unknown };
      // Sans emplacement : onglet de l'éditeur, comme avant l'onglet global.
      const placement = checkedPlacement(options.placement ?? "tab");
      if (placement === "panel") panelFreeFor(id);
      const page = openWebPage(url, {
        placement,
        title: typeof options.title === "string" ? options.title : undefined,
      });
      webOwners.set(page, id);
      return page;
    }
    case "browser.move": {
      const page = ownPage(id, args[0]);
      const placement = checkedPlacement(args[1]);
      if (placement === "panel" && panelPage()?.id !== page) panelFreeFor(id);
      return moveWebPage(page, placement);
    }
    case "browser.toggle":
      return toggleWebPage(ownPage(id, args[0]));
    case "browser.close":
      closeWebPage(ownPage(id, args[0]));
      return;
    case "browser.list":
      return listWebPages().filter((p) => webOwners.get(p.id) === id);
    case "events.subscribe":
      subscriptions.set(id, new Set([...(subscriptions.get(id) ?? []), String(args[0])]));
      return;
    case "storage.get":
      return pluginData(id)[String(args[0])] ?? null;
    case "storage.set": {
      const data = pluginData(id);
      data[String(args[0])] = args[1] ?? null;
      localStorage.setItem(storageKey(id), JSON.stringify(data));
      return;
    }
    case "panel.show":
      return showView("extensions");
  }
  throw new Error(`méthode inconnue : ${method}`);
}

window.addEventListener("message", (e) => {
  const m = e.data;
  if (!m || m.ideuh !== 1) return;
  const id = pluginOf(e.source);
  if (!id) return;
  const reply = (value?: unknown, error?: string) =>
    frames.get(id)?.postMessage({ ideuh: 1, type: "reply", id: m.id, value, error }, "*");
  if (m.type === "call")
    dispatch(id, m.method, m.args ?? []).then(
      (value) => reply(value),
      (err) => {
        setPluginErrors(id, String(err));
        reply(undefined, String(err));
      },
    );
  else if (m.type === "error") setPluginErrors(id, String(m.message));
});

/** Lance une commande d'extension (palette). */
export function runPluginCommand(c: PluginCommand) {
  frames.get(c.plugin)?.postMessage({ ideuh: 1, type: "command", command: c.id }, "*");
}

/** Événement de l'IDE pour les extensions abonnées (`fileSaved`, `activeFileChanged`…). */
export function emitPluginEvent(event: string, payload: unknown) {
  for (const [id, events] of subscriptions)
    if (events.has(event)) frames.get(id)?.postMessage({ ideuh: 1, type: "event", event, payload }, "*");
}

// Extensions activées ou désactivées dans les préférences : rechargement.
createRoot(() =>
  createEffect(
    on(
      () => JSON.stringify(settings.plugins?.disabled ?? []),
      () => void loadPlugins(),
      { defer: true },
    ),
  ),
);
