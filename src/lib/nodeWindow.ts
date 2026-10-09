// Panneau d'un nœud détaché dans sa propre fenêtre. La fenêtre principale l'ouvre, lui
// transmet la sélection du graphe, et fait pour elle ce qui touche à l'espace de travail
// (suivre la tâche, ouvrir la session, remettre le panneau dans le graphe).
import { createSignal } from "solid-js";
import { emit, emitTo } from "@tauri-apps/api/event";
import { listen } from "./events";
import { WebviewWindow } from "@tauri-apps/api/webviewWindow";
import { t } from "./i18n";
import { reportError, state } from "./store";
import { isMainWindow } from "./windowRole";

import { myLabel } from "./projectTabs";
import { windowParams } from "./windowRole";

/** Fenêtre d'un graphe, propre à l'onglet (deux projets peuvent avoir un graphe n° 1). */
const label = (graph: number) => `node-${myLabel || "main"}-${graph}`;

/** Graphes dont le panneau est dans une fenêtre à part (pas de panneau accroché alors). */
const [detached, setDetached] = createSignal<ReadonlySet<number>>(new Set());
export const isDetached = (graph: number) => detached().has(graph);

/** Fenêtre principale : sort le panneau du nœud dans une fenêtre (ou ramène celle qui existe). */
export async function detachNode(graph: number, node: string, title: string) {
  const existing = await WebviewWindow.getByLabel(label(graph));
  if (existing) {
    await existing.setFocus();
    await selectInWindow(graph, node);
    return;
  }
  const params = new URLSearchParams({
    nodeWindow: String(graph),
    node,
    root: state.project?.root ?? "",
    tab: myLabel,
  });
  const win = new WebviewWindow(label(graph), {
    url: `index.html?${params}`,
    title: t("orchestrator.panel.window", { title }),
    width: 560,
    height: 780,
  });
  win.once("tauri://error", (e) => reportError(String(e.payload)));
  win.once("tauri://created", () => setDetached((s) => new Set([...s, graph])));
  void win.once("tauri://destroyed", () =>
    setDetached((s) => {
      const next = new Set(s);
      next.delete(graph);
      return next;
    }),
  );
}

/** Sélection d'un nœud dans le graphe : la fenêtre détachée le suit. */
export function selectInWindow(graph: number, node: string | null) {
  if (!isDetached(graph) || !node) return Promise.resolve();
  return emitTo(label(graph), "node-window:select", { graph, node }).catch(() => undefined);
}

/** Demandes de la fenêtre détachée, exécutées par la fenêtre principale. */
export type WindowRequest =
  { kind: "follow" | "session"; taskId: string } | { kind: "attach"; graph: number; node: string };

export const askMainWindow = (request: WindowRequest) => {
  const tab = windowParams.get("tab");
  return tab
    ? emitTo({ kind: "Webview", label: tab }, "node-window:request", request)
    : emit("node-window:request", request);
};

/** Fenêtre principale : branche les demandes (le traitement vient de l'onglet du graphe). */
export function onWindowRequest(handle: (request: WindowRequest) => void) {
  if (!isMainWindow) return;
  void listen<WindowRequest>("node-window:request", ({ payload }) => handle(payload));
}
