// Onglets de projets : chaque onglet de la fenêtre est une vue web avec son propre projet
// (voir tabs.rs). Ici : l'onglet de cette vue, la liste des onglets, et les actions.
import { createRoot, createSignal } from "solid-js";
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
export const closeTab = (label: string) => void api.tabClose(label).catch(reportError);
