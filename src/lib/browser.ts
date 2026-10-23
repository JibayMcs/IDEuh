/* @refresh reload */
// Pages web natives (voir src-tauri/src/browser.rs) : une vue web Tauri enfant de la fenêtre
// est posée sur une zone de l'interface, à l'un des trois emplacements (webPages.ts) : onglet
// global de la fenêtre (gardé par Rust, tabs.rs, et affiché sous la barre des onglets), onglet
// de l'éditeur (`kind: "web"`) ou panneau latéral « web ». Ici : le registre des pages, le
// suivi du rectangle de leur zone (ResizeObserver, mises en page, fenêtre, zoom), le masquage
// sous les menus et boîtes de dialogue, le déplacement, et l'API de la palette et des extensions.
import { invoke } from "@tauri-apps/api/core";
import { createEffect, createRoot, createSignal, on } from "solid-js";
import { createStore, reconcile } from "solid-js/store";
import { api } from "./api";
import { listen } from "./events";
import { t } from "./i18n";
import { revealEditor, showView, toggleView, viewVisible } from "./layout";
import { activateTab, isActiveTab, myLabel, tabsInfo, thisTab } from "./projectTabs";
import { notify, reportError, setState, state, tabId } from "./store";
import {
  mergeWindowPages,
  newPageId,
  planMove,
  restoredProjectPages,
  savedProjectPages,
  type SavedWebPage,
  type WebPage,
  type WebPlacement,
} from "./webPages";
import { frameBatch, normalizeWebUrl, overlayOpen, pageTitle, type Placement, samePlacement, webRect } from "./webUrl";

export type { WebPage, WebPlacement } from "./webPages";

/** Erreur de `web_open` quand la vue ne peut pas être posée (browser.rs, `LAYER_ERROR`). */
const LAYER_ERROR = "web-layer-unavailable";

export const [webPages, setWebPages] = createStore<WebPage[]>([]);

export const webPage = (id: string) => webPages.find((p) => p.id === id);
export const webTitle = (id: string) => {
  const p = webPage(id);
  return p ? pageTitle(p.title, p.url) : t("web.title");
};
/** Page du panneau latéral (une au plus). */
export const panelPage = () => webPages.find((p) => p.placement === "panel");
/** Onglet global affiché par-dessus le projet, si cette vue est l'onglet de projet actif. */
export const activeWindowPage = () => {
  const id = tabsInfo().activeWeb;
  return id && isActiveTab() && webPage(id)?.placement === "window" ? id : null;
};
/** Identifiant de page d'un onglet de l'éditeur (`path` = `web:<id>`). */
const webTabId = (id: string) => tabId("web", `web:${id}`);
export const webIdOf = (path: string) => path.slice("web:".length);

/** Pages dont la vue native existe déjà. */
const opened = new Set<string>();
/** Pages dont la vue n'a pas pu être créée : pas de nouvel essai avant le prochain affichage. */
const failed = new Set<string>();
/** Zone (élément du DOM) où chaque page est affichée en ce moment. */
const hosts = new Map<string, HTMLElement>();
/** Dernier placement envoyé à Rust, pour ne rien renvoyer d'inutile. */
const sent = new Map<string, Placement>();
/** Pages à renvoyer même sans changement (onglet réaffiché : Rust a masqué ses vues). */
const forced = new Set<string>();

/** Un menu, une palette ou une boîte de dialogue est ouvert : la vue native passerait dessus. */
const [overlay, setOverlay] = createSignal(false);

const viewport = () => ({ width: window.innerWidth, height: window.innerHeight });

/** La page appartient à la fenêtre : seul l'onglet de projet actif la place. */
const isGlobal = (id: string) => webPage(id)?.placement === "window";

function wanted(id: string): Placement {
  const host = hosts.get(id);
  if (!host?.isConnected) return { rect: null, visible: false, viewport: viewport() };
  const b = host.getBoundingClientRect();
  const rect = webRect({ left: b.left, top: b.top, width: b.width, height: b.height }, viewport());
  // Un onglet global affiché recouvre tout le projet : ses pages passeraient dessus.
  const covered = !isGlobal(id) && !!activeWindowPage();
  return { rect, visible: !!rect && !overlay() && !covered && isActiveTab(), viewport: viewport() };
}

/**
 * Aligne la vue native sur sa zone (affichée seulement si la zone l'est), et seulement si le
 * placement a changé de plus d'un pixel : poser la vue ne doit pas relancer de mise en page.
 */
function sync(id: string) {
  const force = forced.delete(id);
  if (!opened.has(id)) return;
  const global = isGlobal(id);
  // Un onglet global n'est placé que par l'onglet de projet affiché (Rust masque les autres).
  if (global && !isActiveTab()) return;
  const next = wanted(id);
  if (!force && samePlacement(sent.get(id), next)) return;
  sent.set(id, next);
  const rect = next.rect ?? { x: 0, y: 0, width: 0, height: 0 };
  void invoke("web_bounds", { id, rect, viewport: next.viewport, visible: next.visible, global }).catch(() => {});
}

/** Toutes les demandes d'une image sont regroupées : au plus un envoi par page et par image. */
const request = frameBatch<string>((ids) => ids.forEach(sync));

function requestSync(id: string, force = false) {
  if (force) forced.add(id);
  request(id);
}

const syncAll = (force = false) => [...opened].forEach((id) => requestSync(id, force));

function openNative(id: string) {
  const page = webPage(id);
  const placement = wanted(id);
  if (!page || !placement.rect || failed.has(id)) return;
  const global = page.placement === "window";
  if (global && !isActiveTab()) return;
  opened.add(id);
  sent.set(id, placement);
  const { rect, visible } = placement;
  void invoke("web_open", { id, url: page.url, rect, viewport: placement.viewport, visible, global }).then(
    // La zone a pu bouger pendant la création : on vérifie à l'image suivante.
    () => requestSync(id),
    (e) => {
      opened.delete(id);
      sent.delete(id);
      failed.add(id);
      // Linux : la couche où poser les pages manque. La page n'est pas affichée plutôt que de
      // repousser l'interface : on l'explique, et le navigateur du système reste possible.
      if (String(e) === LAYER_ERROR)
        notify(t("web.layerFailed"), "error", { label: t("web.openExternal"), run: () => openInSystemBrowser(id) });
      else reportError(e);
    },
  );
}

const observer = new ResizeObserver(() => {
  // Zone encore vide à l'attache (pas encore mise en page) : la vue s'ouvre à sa première taille.
  for (const id of hosts.keys()) if (!opened.has(id)) openNative(id);
  syncAll();
});

/**
 * La zone `el` affiche la page `id` : la vue native la suit jusqu'à `detach` (qui la masque).
 * Retourne la fonction de détachement.
 */
export function attachWebHost(id: string, el: HTMLElement): () => void {
  hosts.set(id, el);
  observer.observe(el);
  failed.delete(id);
  if (opened.has(id)) requestSync(id, true);
  else openNative(id);
  return () => {
    if (hosts.get(id) === el) hosts.delete(id);
    observer.unobserve(el);
    // Tout de suite, sans attendre l'image : la vue ne doit pas rester sur le contenu suivant.
    forced.add(id);
    sync(id);
  };
}

/** Ajoute l'onglet de l'éditeur de la page (sans l'activer si `activate` est faux). */
function addEditorTab(id: string, activate: boolean) {
  const key = webTabId(id);
  if (!state.tabs.some((x) => x.id === key))
    setState("tabs", (tabs) => [...tabs, { id: key, kind: "web", path: `web:${id}` }]);
  if (activate) {
    revealEditor();
    setState("activeTab", key);
  }
}

/** Retire l'onglet de l'éditeur de la page (la vue native n'est pas touchée). */
function removeEditorTab(id: string) {
  const key = webTabId(id);
  const i = state.tabs.findIndex((x) => x.id === key);
  if (i < 0) return;
  const remaining = state.tabs.filter((x) => x.id !== key);
  setState("tabs", remaining);
  if (state.activeTab === key) setState("activeTab", remaining[Math.min(i, remaining.length - 1)]?.id ?? null);
}

/** Affiche la page à son emplacement (onglet global : par-dessus le projet actif). */
export function showWebPage(id: string) {
  const page = webPage(id);
  if (!page) return;
  if (page.placement === "window") void api.tabWebOpen(id, page.url, page.title).catch(reportError);
  else if (page.placement === "panel") showView("web");
  else addEditorTab(id, true);
}

/**
 * Ouvre une adresse (http ou https) à l'emplacement voulu (onglet global par défaut). Le
 * panneau ne garde qu'une page : y ouvrir une adresse y dirige celle qui s'y trouve.
 */
export function openWebPage(rawUrl: string, options: { placement?: WebPlacement; title?: string } = {}): string {
  const url = normalizeWebUrl(rawUrl);
  if (!url) throw new Error(t("web.invalidUrl", { url: rawUrl }));
  const placement = options.placement ?? "window";
  const title = options.title?.trim() || undefined;
  const existing = placement === "panel" ? panelPage() : undefined;
  const id = existing?.id ?? newPageId();
  if (existing) {
    setWebPages((p) => p.id === id, { url, title, loading: true });
    // Page déjà créée : on la dirige vers la nouvelle adresse.
    if (opened.has(id)) void invoke("web_nav", { id, action: "go", url }).catch(reportError);
  } else {
    setWebPages(webPages.length, { id, url, title, placement, loading: true });
  }
  showWebPage(id);
  return id;
}

/** Oublie une page localement (sa vue n'est pas fermée : elle appartient à un autre). */
function forget(id: string) {
  hosts.delete(id);
  opened.delete(id);
  failed.delete(id);
  sent.delete(id);
}

/** Ferme la page : sa vue native est détruite (la session de navigation reste dans les cookies). */
export function closeWebPage(id: string) {
  const page = webPage(id);
  if (!page) return;
  forget(id);
  if (page.placement === "window") void api.tabWebClose(id, false).catch(reportError);
  else void invoke("web_close", { id }).catch(() => {});
  setWebPages((pages) => pages.filter((p) => p.id !== id));
  closedHandlers.forEach((handler) => handler(id));
  if (page.placement === "tab") removeEditorTab(id);
  else if (page.placement === "panel") setState("layout", "hidden", "web", true);
}

/**
 * Déplace la page vers un autre emplacement, sans la recharger : la même vue native est
 * replacée sur sa nouvelle zone (et change de propriétaire côté Rust).
 */
export function moveWebPage(id: string, to: WebPlacement) {
  const page = webPage(id);
  if (!page) return;
  const from = page.placement;
  if (from !== to) {
    const { pages, displaced } = planMove([...webPages], id, to);
    setWebPages(reconcile(pages));
    if (from === "window") void api.tabWebClose(id, true).catch(reportError);
    else if (from === "tab") removeEditorTab(id);
    if (displaced) addEditorTab(displaced, false);
  }
  showWebPage(id);
  requestSync(id, true);
}

/** Page affichée en ce moment, la plus en vue d'abord (onglet global, éditeur, panneau). */
export function currentWebPage(): string | null {
  const win = activeWindowPage();
  if (win) return win;
  const tab = state.tabs.find((x) => x.id === state.activeTab);
  if (tab?.kind === "web" && state.layout.showCenter) return webIdOf(tab.path);
  const panel = panelPage();
  return panel && viewVisible("web") ? panel.id : null;
}

/** Affiche la page si elle est masquée, la masque sinon (onglet : on passe à un autre). */
export function toggleWebPage(id?: string) {
  const page = id ? webPage(id) : (webPage(currentWebPage() ?? "") ?? panelPage() ?? webPages[webPages.length - 1]);
  if (!page) return notify(t("web.none"), "info");
  if (page.placement === "panel") return toggleView("web");
  if (page.placement === "window") {
    if (activeWindowPage() === page.id) return activateTab(myLabel);
    return showWebPage(page.id);
  }
  const key = webTabId(page.id);
  if (state.activeTab === key) {
    const other = state.tabs.find((x) => x.id !== key);
    if (other) setState("activeTab", other.id);
  } else addEditorTab(page.id, true);
}

const closedHandlers = new Set<(id: string) => void>();

/** Appelé quand une page est fermée (depuis l'IDE ou par une extension) ou quitte ce projet. */
export function onWebPageClosed(handler: (id: string) => void) {
  closedHandlers.add(handler);
}

export function navigateWeb(id: string, action: "back" | "forward" | "reload" | "go", url?: string) {
  if (action === "go") {
    const target = normalizeWebUrl(url ?? "");
    if (!target) return notify(t("web.invalidUrl", { url: url ?? "" }));
    setWebPages((p) => p.id === id, { url: target, loading: true });
    if (!opened.has(id)) return;
    url = target;
  }
  void invoke("web_nav", { id, action, url }).catch(reportError);
}

export function openInSystemBrowser(id: string) {
  const page = webPage(id);
  if (page) void invoke("open_url", { url: page.url }).catch(reportError);
}

/** Pages ouvertes, pour `ideuh.browser.list()`. */
export const listWebPages = () =>
  webPages.map((p) => ({ id: p.id, url: p.url, title: pageTitle(p.title, p.url), placement: p.placement }));

/** Pages du projet (onglets de l'éditeur, panneau), pour sa session. */
export const projectWebPages = (): SavedWebPage[] => savedProjectPages(webPages);

/** Ferme les pages du projet (autre projet ouvert dans cet onglet, qui repart d'onglets vides). */
export function closeProjectWebPages() {
  const ids = webPages.filter((p) => p.placement !== "window").map((p) => p.id);
  if (!ids.length) return;
  for (const id of ids) {
    forget(id);
    void invoke("web_close", { id }).catch(() => {});
  }
  setWebPages((pages) => pages.filter((p) => !ids.includes(p.id)));
  ids.forEach((id) => closedHandlers.forEach((handler) => handler(id)));
}

/** Pages du projet retrouvées dans sa session : leurs vues s'ouvrent à leur premier affichage. */
export function restoreProjectWebPages(saved: unknown) {
  const pages = restoredProjectPages(saved).filter((p) => !webPage(p.id));
  if (pages.length) setWebPages((all) => [...all, ...pages]);
}

if (thisTab) {
  createRoot(() => {
    // Onglets globaux : gardés par Rust, communs à tous les onglets de projet.
    createEffect(
      on(
        () => tabsInfo().web,
        (tabs) => {
          const { pages, removed } = mergeWindowPages([...webPages], tabs ?? []);
          removed.forEach(forget);
          setWebPages(reconcile(pages));
          removed.forEach((id) => closedHandlers.forEach((handler) => handler(id)));
        },
      ),
    );
    // Navigation dans la page : adresse, titre, chargement en cours.
    void listen<{ id: string; url?: string; title?: string; loading?: boolean }>("web:changed", ({ payload }) => {
      const { id, ...change } = payload;
      const patch = Object.fromEntries(Object.entries(change).filter(([, v]) => v != null));
      if (webPage(id)) setWebPages((p) => p.id === id, patch);
    });
    // Onglet de projet affiché ou masqué, onglet global affiché, menus ouverts : tout se
    // resynchronise.
    createEffect(on([isActiveTab, overlay, activeWindowPage], () => syncAll(true), { defer: true }));
    window.addEventListener("resize", () => syncAll());
    // Changements du DOM : menus et boîtes (vérifiés une fois par image au plus ; le signal ne
    // change que si l'état change), et zones qui bougent sans changer de taille (barre ou
    // panneau voisin apparu) : rien n'est envoyé si rien n'a bougé.
    const checkLayout = frameBatch<null>(() => {
      setOverlay(overlayOpen(document));
      opened.forEach(sync);
    });
    new MutationObserver(() => checkLayout(null)).observe(document.body, { childList: true, subtree: true });
  });
}
