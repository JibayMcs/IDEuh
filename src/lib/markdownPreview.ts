// Aperçu des fichiers Markdown dans l'éditeur : rendu par blocs (chacun sait de quelle ligne du
// source il vient, pour suivre le défilement), HTML nettoyé (un fichier peut contenir du HTML
// ou des scripts, et l'interface a accès aux commandes d'IDEuh), mode mémorisé pour tous les
// projets.
import DOMPurify from "dompurify";
import { marked, type Token } from "marked";
import { createRoot, createSignal } from "solid-js";

export type MarkdownMode = "source" | "split" | "preview";
const KEY = "ideuh.markdownMode";

const initial = (): MarkdownMode => {
  const v = localStorage.getItem(KEY);
  return v === "split" || v === "preview" ? v : "source";
};

export const [markdownMode, setMarkdownModeSignal] = createRoot(() => createSignal<MarkdownMode>(initial()));

export function setMarkdownMode(mode: MarkdownMode) {
  setMarkdownModeSignal(mode);
  localStorage.setItem(KEY, mode);
}

export const isMarkdown = (path: string) => /\.(md|markdown|mdx)$/i.test(path);

export interface PreviewBlock {
  /** Première ligne du bloc dans le source (à partir de 1). */
  line: number;
  html: string;
}

marked.use({ gfm: true });

/** Blocs rendus d'un texte Markdown, avec leur ligne de départ. Les lignes vides entre deux
 *  blocs ne produisent rien. */
export function previewBlocks(text: string): PreviewBlock[] {
  const out: PreviewBlock[] = [];
  let line = 1;
  for (const token of marked.lexer(text) as Token[]) {
    if (token.type !== "space") {
      const html = marked.parse(token.raw, { async: false }) as string;
      out.push({ line, html: DOMPurify.sanitize(html, { ADD_ATTR: ["target"] }) });
    }
    line += (token.raw.match(/\n/g) ?? []).length;
  }
  return out;
}

/** Chemin absolu d'une cible relative d'un document (`img.png`, `../doc/x.md#ancre`). */
export function resolveRelative(docPath: string, target: string): string {
  const clean = decodeURIComponent(target.split(/[?#]/)[0]);
  const parts = docPath.split("/").slice(0, -1);
  for (const seg of clean.split("/")) {
    if (seg === "..") parts.pop();
    else if (seg && seg !== ".") parts.push(seg);
  }
  return parts.join("/");
}

/** Lien vers l'extérieur (ouvert dans le navigateur du système). */
export const isExternal = (href: string) => /^(https?:|mailto:)/i.test(href);
