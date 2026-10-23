/* @refresh reload */
// Pages web natives (voir src-tauri/src/browser.rs) : une vue web Tauri enfant de la fenêtre
// est posée sur une zone de l'interface, soit un onglet de l'éditeur (`kind: "web"`), soit le
// panneau latéral « web ». Ici : le registre des pages, le suivi du rectangle de leur zone
// (ResizeObserver, fenêtre, zoom), le masquage sous les menus et boîtes de dialogue, et
// l'API utilisée par la palette et les extensions.
import { invoke } from "@tauri-apps/api/core";
import { createEffect, createRoot, createSignal, on } from "solid-js";
import { createStore } from "solid-js/store";
import { listen } from "./events";
import { t } from "./i18n";
import { revealEditor, showView, toggleView, viewVisible } from "./layout";
import { isActiveTab, thisTab } from "./projectTabs";
import { notify, reportError, setState, state, tabId } from "./store";
import { frameBatch, normalizeWebUrl, overlayOpen, pageTitle, type Placement, samePlacement, webRect } from "./webUrl";

export type WebPlacement = "tab" | "panel";

export interface WebPage {
  id: string;
  url: string;
  /** Titre du document, une fois chargé. */
  title?: string;
  placement: WebPlacement;
  loading: boolean;
}

/** Identifiant de l'unique page du panneau latéral. */
export const PANEL_PAGE = "panel";

export const [webPages, setWebPages] = createStore<WebPage[]>([]);

export const webPage = (id: string) => webPages.find((p) => p.id === id);
export const webTitle = (id: string) => {
  const p = webPage(id);
  return p ? pageTitle(p.title, p.url) : t("web.title");
};
/** Identifiant de page d'un onglet de l'éditeur (`path` = `web:<id>`). */
const webTabId = (id: string) => tabId("web", `web:${id}`);
export const webIdOf = (path: string) => path.slice("web:".length);

let seq = 0;
/** Pages dont la vue native existe déjà. */
const opened = new Set<string>();
/** Zone (élément du DOM) où chaque page est affichée en ce moment. */
const hosts = new Map<string, HTMLElement>();
/** Dernier placement envoyé à Rust, pour ne rien renvoyer d'inutile. */
const sent = new Map<string, Placement>();
/** Pages à renvoyer même sans changement (onglet réaffiché : Rust a masqué ses vues). */
const forced = new Set<string>();

/** Un menu, une palette ou une boîte de dialogue est ouvert : la vue native passerait dessus. */
const [overlay, setOverlay] = createSignal(false);

const viewport = () => ({ width: window.innerWidth, height: window.innerHeight });

function wanted(id: string): Placement {
  const host = hosts.get(id);
  if (!host?.isConnected) return { rect: null, visible: false, viewport: viewport() };
  const b = host.getBoundingClientRect();
  const rect = webRect({ left: b.left, top: b.top, width: b.width, height: b.height }, viewport());
  return { rect, visible: !!rect && !overlay() && isActiveTab(), viewport: viewport() };
}

/**
 * Aligne la vue native sur sa zone (affichée seulement si la zone l'est), et seulement si le
 * placement a changé de plus d'un pixel : poser la vue ne doit pas relancer de mise en page.
 */
function sync(id: string) {
  const force = forced.delete(id);
  if (!opened.has(id)) return;
  const next = wanted(id);
  if (!force && samePlacement(sent.get(id), next)) return;
  sent.set(id, next);
  const rect = next.rect ?? { x: 0, y: 0, width: 0, height: 0 };
  void invoke("web_bounds", { id, rect, viewport: next.viewport, visible: next.visible }).catch(() => {});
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
  if (!page || !placement.rect) return;
  opened.add(id);
  sent.set(id, placement);
  const { rect, visible } = placement;
  void invoke("web_open", { id, url: page.url, rect, viewport: placement.viewport, visible }).then(
    // La zone a pu bouger pendant la création : on vérifie à l'image suivante.
    () => requestSync(id),
    (e) => {
      opened.delete(id);
      sent.delete(id);
      reportError(e);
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

/** Ouvre une adresse (http ou https) dans un onglet de l'éditeur ou dans le panneau latéral. */
export function openWebPage(rawUrl: string, options: { placement?: WebPlacement; title?: string } = {}): string {
  const url = normalizeWebUrl(rawUrl);
  if (!url) throw new Error(t("web.invalidUrl", { url: rawUrl }));
  const placement = options.placement ?? "tab";
  const id = placement === "panel" ? PANEL_PAGE : `w${++seq}`;
  const title = options.title?.trim() || undefined;
  const existing = webPage(id);
  if (existing) {
    setWebPages((p) => p.id === id, { url, title, loading: true });
    // Page déjà créée : on la dirige vers la nouvelle adresse.
    if (opened.has(id)) void invoke("web_nav", { id, action: "go", url }).catch(reportError);
  } else {
    setWebPages(webPages.length, { id, url, title, placement, loading: true });
  }
  if (placement === "panel") showView("web");
  else {
    revealEditor();
    const tabKey = webTabId(id);
    if (!state.tabs.some((x) => x.id === tabKey))
      setState("tabs", (tabs) => [...tabs, { id: tabKey, kind: "web", path: `web:${id}` }]);
    setState("activeTab", tabKey);
  }
  return id;
}

/** Ferme la page : sa vue native est détruite (la session de navigation reste dans les cookies). */
export function closeWebPage(id: string) {
  const page = webPage(id);
  if (!page) return;
  hosts.delete(id);
  opened.delete(id);
  sent.delete(id);
  void invoke("web_close", { id }).catch(() => {});
  setWebPages((pages) => pages.filter((p) => p.id !== id));
  closedHandlers.forEach((handler) => handler(id));
  if (page.placement === "tab") {
    const key = webTabId(id);
    const i = state.tabs.findIndex((x) => x.id === key);
    if (i < 0) return;
    const remaining = state.tabs.filter((x) => x.id !== key);
    setState("tabs", remaining);
    if (state.activeTab === key) setState("activeTab", remaining[Math.min(i, remaining.length - 1)]?.id ?? null);
  } else setState("layout", "hidden", "web", true);
}

/** Affiche la page si elle est masquée, la masque sinon (onglet : on passe à un autre). */
export function toggleWebPage(id?: string) {
  const page = id ? webPage(id) : (webPage(PANEL_PAGE) ?? webPages[webPages.length - 1]);
  if (!page) return notify(t("web.none"), "info");
  if (page.placement === "panel") return toggleView("web");
  const key = webTabId(page.id);
  if (state.activeTab === key) {
    const other = state.tabs.find((x) => x.id !== key);
    if (other) setState("activeTab", other.id);
  } else {
    revealEditor();
    setState("activeTab", key);
  }
}

const closedHandlers = new Set<(id: string) => void>();

/** Appelé quand une page est fermée (depuis l'IDE ou par une extension). */
export function onWebPageClosed(handler: (id: string) => void) {
  closedHandlers.add(handler);
}

/** La page est actuellement affichée à l'écran. */
export function webPageShown(page: WebPage): boolean {
  return page.placement === "panel" ? viewVisible("web") : state.activeTab === webTabId(page.id);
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

if (thisTab) {
  createRoot(() => {
    // Navigation dans la page : adresse, titre, chargement en cours.
    void listen<{ id: string; url?: string; title?: string; loading?: boolean }>("web:changed", ({ payload }) => {
      const { id, ...change } = payload;
      const patch = Object.fromEntries(Object.entries(change).filter(([, v]) => v != null));
      if (webPage(id)) setWebPages((p) => p.id === id, patch);
    });
    // Onglet de projet affiché ou masqué, menus ouverts : tout se resynchronise.
    createEffect(on([isActiveTab, overlay], () => syncAll(true), { defer: true }));
    window.addEventListener("resize", () => syncAll());
    // Une zone peut bouger sans changer de taille (panneau voisin redimensionné) : contrôle léger,
    // tant qu'au moins une page existe (rien n'est envoyé si rien n'a bougé).
    let poll: number | undefined;
    createEffect(() => {
      if (webPages.length && poll === undefined) poll = window.setInterval(() => syncAll(), 250);
      else if (!webPages.length && poll !== undefined) {
        window.clearInterval(poll);
        poll = undefined;
      }
    });
    // Menus et boîtes : vérifiés une fois par image au plus. Le signal ne change (et ne
    // resynchronise) que si l'état change ; masquer la vue native ne touche pas au DOM.
    const checkOverlay = frameBatch<null>(() => setOverlay(overlayOpen(document)));
    new MutationObserver(() => checkOverlay(null)).observe(document.body, { childList: true, subtree: true });
  });
}
