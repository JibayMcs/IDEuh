// Différences entre Linux et Windows côté interface. Sous Windows, le backend envoie ses
// chemins avec des `/` (`C:/Users/moi/projet/src/a.ts`) : le reste de l'interface les traite
// comme des chemins Unix. Restent les URI `file:` de Monaco et des serveurs de langage
// (`file:///c%3A/…`, chemin `/c:/…`) et la reconnaissance d'un chemin absolu.

export const isWindows = typeof navigator !== "undefined" && /Windows/i.test(navigator.userAgent);

/** `/c:/x/a.ts` (chemin d'une URI de fichier sous Windows) → `C:/x/a.ts`. */
export function windowsUriPath(path: string): string {
  const m = /^\/([A-Za-z]):(\/.*)?$/.exec(path);
  return m ? `${m[1].toUpperCase()}:${m[2] ?? "/"}` : path;
}

/** Chemin d'une URI de fichier (`monaco.Uri.path`) → chemin tel que le backend l'écrit. */
export const fromUriPath = (path: string): string => (isWindows ? windowsUriPath(path) : path);

/** Chemin absolu : `/…`, ou `C:/…` sous Windows. */
export const isAbsolute = (path: string): boolean => path.startsWith("/") || (isWindows && /^[A-Za-z]:\//.test(path));
