// Logique pure des pages web natives : adresses acceptées, rectangle de la zone, titre.
// (Les adresses sont revalidées côté Rust, browser.rs : ceci sert la saisie et les extensions.)

const FORBIDDEN_SCHEME =
  /^(javascript|data|file|vbscript|blob|about|mailto|ftp|ideuh|tauri|chrome|view-source|ws|wss):/i;
const LOCAL_HOST = /^(localhost|127\.\d+\.\d+\.\d+|\[::1\]|0\.0\.0\.0)(:\d+)?([/?#]|$)/i;

/**
 * Adresse http(s) à charger, ou `null` si la saisie n'en est pas une. Sans schéma, https est
 * supposé (http pour localhost) ; tout autre schéma (javascript:, file:, data:…) est refusé,
 * ainsi que les adresses sans hôte ou avec identifiants.
 */
export function normalizeWebUrl(input: string): string | null {
  const text = input.trim();
  if (!text || /\s/.test(text) || FORBIDDEN_SCHEME.test(text)) return null;
  const withScheme = /^[a-z][a-z0-9+.-]*:\/\//i.test(text)
    ? text
    : `${LOCAL_HOST.test(text) ? "http" : "https"}://${text}`;
  try {
    const url = new URL(withScheme);
    if (url.protocol !== "http:" && url.protocol !== "https:") return null;
    if (!url.hostname || url.username || url.password) return null;
    return url.href;
  } catch {
    return null;
  }
}

export interface Box {
  left: number;
  top: number;
  width: number;
  height: number;
}

export interface WebRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

/**
 * Rectangle à donner à la vue native pour une zone mesurée (`getBoundingClientRect`) : entiers,
 * dans la fenêtre ; `null` si la zone est vide (masquée, repliée) : la vue se masque alors.
 */
export function webRect(box: Box, viewport: Size): WebRect | null {
  const x = Math.max(0, Math.round(box.left));
  const y = Math.max(0, Math.round(box.top));
  const width = Math.round(Math.min(box.left + box.width, viewport.width) - x);
  const height = Math.round(Math.min(box.top + box.height, viewport.height) - y);
  return width >= 1 && height >= 1 ? { x, y, width, height } : null;
}

export interface Size {
  width: number;
  height: number;
}

/** Ce qu'on demande à la vue native : rectangle (ou aucun), visibilité, taille de l'interface. */
export interface Placement {
  rect: WebRect | null;
  visible: boolean;
  viewport: Size;
}

const near = (a: number, b: number, tolerance: number) => Math.abs(a - b) <= tolerance;

/**
 * Deux rectangles identiques à `tolerance` pixel près : une zone mesurée en fractions de pixel
 * peut osciller d'un pixel à l'arrondi, ce qui ne doit pas déplacer la vue native.
 */
export function sameRect(a: WebRect | null, b: WebRect | null, tolerance = 1): boolean {
  if (!a || !b) return a === b;
  return (
    near(a.x, b.x, tolerance) &&
    near(a.y, b.y, tolerance) &&
    near(a.width, b.width, tolerance) &&
    near(a.height, b.height, tolerance)
  );
}

/** La vue native est déjà placée ainsi (à `tolerance` pixel près) : rien à renvoyer. */
export function samePlacement(a: Placement | undefined, b: Placement, tolerance = 1): boolean {
  return (
    !!a &&
    a.visible === b.visible &&
    sameRect(a.rect, b.rect, tolerance) &&
    near(a.viewport.width, b.viewport.width, tolerance) &&
    near(a.viewport.height, b.viewport.height, tolerance)
  );
}

/**
 * Regroupe les demandes d'une même image : `request(clé)` peut être appelé autant de fois qu'on
 * veut (ResizeObserver, fenêtre, contrôle périodique), `run` ne reçoit chaque clé qu'une fois, à
 * l'image suivante (`schedule`, `requestAnimationFrame` par défaut).
 */
export function frameBatch<K>(
  run: (keys: K[]) => void,
  schedule: (callback: () => void) => unknown = requestAnimationFrame,
): (key: K) => void {
  const pending = new Set<K>();
  return (key) => {
    if (pending.has(key)) return;
    if (!pending.size)
      schedule(() => {
        const keys = [...pending];
        pending.clear();
        run(keys);
      });
    pending.add(key);
  };
}

/**
 * Menus, palettes et boîtes de dialogue sous lesquels la vue native passerait (elle est dessinée
 * au-dessus de l'interface) : elle se masque tant que l'un d'eux est ouvert. Classes exactes,
 * présentes seulement à l'ouverture (`.menu-item`, `.menu-label` de l'accueil ne comptent pas).
 */
export const OVERLAY = ".modal-backdrop, .menu, .quick-open, .context-menu";

export const overlayOpen = (root: ParentNode) => !!root.querySelector(OVERLAY);

/** Titre à afficher : celui de la page, sinon son hôte, sinon l'adresse. */
export function pageTitle(title: string | undefined, url: string): string {
  const t = title?.trim();
  if (t) return t;
  try {
    return new URL(url).hostname || url;
  } catch {
    return url;
  }
}
