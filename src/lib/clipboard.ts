// Presse-papiers par le système (module Tauri) : sous Linux, le moteur web refuse la lecture
// par l'API du navigateur (NotAllowedError), et l'écriture n'y est fiable que pendant un
// geste de l'utilisateur. Fichiers et images passent par le backend (clipboard.rs).
import { invoke } from "@tauri-apps/api/core";
import { readText, writeText } from "@tauri-apps/plugin-clipboard-manager";

export const readClipboard = async () => (await readText()) ?? "";
export const copyText = (text: string) => writeText(text);

export type ClipboardData =
  | { kind: "files"; paths: string[]; cut: boolean }
  | { kind: "image"; path: string }
  | { kind: "text"; text: string }
  | { kind: "empty" };

export const readClipboardData = () => invoke<ClipboardData>("clipboard_read");
/** Copie des fichiers ou dossiers (à coller dans le gestionnaire de fichiers). */
export const copyFiles = (paths: string[]) => invoke<void>("clipboard_copy_files", { paths });
/** Copie le contenu d'une image, pas son chemin. */
export const copyImage = (path: string) => invoke<void>("clipboard_copy_image", { path });
/** Colle les fichiers copiés ou l'image du presse-papiers dans `dir` ; renvoie les chemins créés. */
export const pasteInto = (dir: string) => invoke<string[]>("clipboard_paste_into", { dir });

/** Chemin utilisable tel quel dans un shell (et par Claude Code, qui reconnaît les images). */
export const shellQuote = (path: string) => (/^[\w@%+=:,./-]+$/.test(path) ? path : `'${path.replace(/'/g, `'\\''`)}'`);

/**
 * Ce qu'il faut insérer pour un collage dans un terminal ou un champ : le texte, ou le chemin
 * des fichiers copiés, ou celui de l'image du presse-papiers enregistrée en PNG.
 */
export async function readClipboardForInsert(quote: (path: string) => string = shellQuote): Promise<string> {
  const data = await readClipboardData().catch(() => null);
  if (!data) return readClipboard();
  switch (data.kind) {
    case "files":
      return data.paths.map(quote).join(" ");
    case "image":
      return quote(data.path);
    case "text":
      return data.text;
    case "empty":
      return "";
  }
}
