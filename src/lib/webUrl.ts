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
export function webRect(box: Box, viewport: { width: number; height: number }): WebRect | null {
  const x = Math.max(0, Math.round(box.left));
  const y = Math.max(0, Math.round(box.top));
  const width = Math.round(Math.min(box.left + box.width, viewport.width) - x);
  const height = Math.round(Math.min(box.top + box.height, viewport.height) - y);
  return width >= 1 && height >= 1 ? { x, y, width, height } : null;
}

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
