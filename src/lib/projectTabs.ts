// Onglets de projets : chaque onglet de la fenêtre est une vue web avec son propre projet
// (voir tabs.rs). Ici : l'onglet de cette vue, la liste des onglets, et les actions.
import { createRoot, createSignal } from "solid-js";
import { createStore } from "solid-js/store";
import { ask } from "@tauri-apps/plugin-dialog";
import { t } from "./i18n";
import { listen } from "./events";
import { api, type TabsInfo } from "./api";
import { reportError, state } from "./store";

/** Onglet de cette vue (transmis avant le chargement de la page) ; absent dans une fenêtre
 *  détachée de nœud. */
export const thisTab = (window as unknown as { __IDEUH_TAB__?: { label: string; project: string | null } })
  .__IDEUH_TAB__;
export const myLabel = thisTab?.label ?? "";

export const [tabsInfo, setTabsInfo] = createRoot(() => createSignal<TabsInfo>({ tabs: [], active: myLabel }));

if (thisTab) {
  void api.tabsList().then(setTabsInfo, reportError);
  void listen<TabsInfo>("tabs:changed", ({ payload }) => setTabsInfo(payload));
}

/** Cette vue est l'onglet affiché : elle seule fait ce qui vaut pour toute l'application
 *  (quota de Claude…). */
export const isActiveTab = () => !!thisTab && tabsInfo().active === myLabel;

/** Ouvre un projet : ici si l'onglet est vide (accueil), sinon dans un nouvel onglet (ou
 *  celui où il est déjà ouvert). */
export async function openInTab(path: string) {
  const open = tabsInfo().tabs.find((t) => t.root === path && t.label !== myLabel);
  if (thisTab && open) {
    // Déjà ouvert ailleurs : on y va, et l'accueil d'où l'on vient disparaît.
    await api.tabActivate(open.label).catch(reportError);
    if (!state.project) await api.tabClose(myLabel).catch(reportError);
    return;
  }
  if (!state.project || !thisTab) return (await import("./project")).openProject(path);
  await api.tabNew(path).catch(reportError);
}

export const newTab = () => void api.tabNew(null).catch(reportError);
export const activateTab = (label: string) => void api.tabActivate(label).catch(reportError);
/** Ferme un onglet, après confirmation si quelque chose y tourne encore. */
export async function closeTab(label: string) {
  const busy = await api.tabBusy(label).catch(() => [] as string[]);
  if (busy.length) {
    const ok = await ask(t("titlebar.tabs.busyConfirm", { list: busy.map((b) => `- ${b}`).join("\n") }), {
      title: t("titlebar.tabs.busyTitle"),
      kind: "warning",
      okLabel: t("common.actions.close"),
      cancelLabel: t("common.actions.cancel"),
    });
    if (!ok) return;
  }
  await api.tabClose(label).catch(reportError);
}

/** Couleur d'un projet, stable d'une session à l'autre (teinte tirée de son chemin). */
export function projectColor(root: string): string {
  let h = 0;
  for (const c of root) h = (h * 31 + c.charCodeAt(0)) >>> 0;
  return `hsl(${h % 360} 55% 46%)`;
}

const [icons, setIcons] = createRoot(() => createStore<Record<string, string | null>>({}));
/** Logo du projet (chargé une fois), sinon `null`. */
export function projectIcon(root: string): string | null {
  if (!(root in icons)) {
    setIcons(root, null);
    void api.projectIcon(root).then(
      (i) => setIcons(root, i),
      () => {},
    );
  }
  return icons[root];
}
