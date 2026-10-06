// Annotations Git (blame) de l'éditeur : auteur, date et commit de chaque ligne, dans la
// marge entre les numéros et le code ; le détail du commit au survol de la ligne.
import { createStore } from "solid-js/store";
import { api, type Blame } from "./api";
import { locale, t } from "./i18n";
import type { monaco } from "./monaco";
import { gitRootFor } from "./store";

/** Fichiers annotés (chemin absolu). */
export const [blamed, setBlamed] = createStore<Record<string, boolean | undefined>>({});
export const toggleBlame = (path: string) => setBlamed(path, !blamed[path] || undefined);

const UNCOMMITTED = "0".repeat(40);
/** Largeur de la marge annotée (px). */
export const BLAME_WIDTH = 230;

let style: HTMLStyleElement | null = null;
const css = (text: string) => `"${text.replace(/\\/g, "\\\\").replace(/"/g, '\\"').replace(/\n/g, " ")}"`;

/** Texte de la marge pour un commit : hash court, auteur, date. */
export function blameLabel(id: string, c: Blame["commits"][string]) {
  if (id === UNCOMMITTED) return t("blame.uncommitted");
  const date = new Date(c.time * 1000).toLocaleDateString(locale(), {
    day: "2-digit",
    month: "2-digit",
    year: "2-digit",
  });
  return `${c.short} ${c.author} ${date}`;
}

/** Décorations du blame (une par ligne) ; la marge n'affiche le commit qu'en tête de chaque bloc. */
export function blameDecorations(blame: Blame): monaco.editor.IModelDeltaDecoration[] {
  const rules = Object.entries(blame.commits).map(
    ([id, c]) => `.blame-${id.slice(0, 12)}::before { content: ${css(blameLabel(id, c))}; }`,
  );
  style ??= document.head.appendChild(document.createElement("style"));
  style.textContent = rules.join("\n");
  return blame.lines.map((id, i) => {
    const c = blame.commits[id];
    const cont = i > 0 && blame.lines[i - 1] === id;
    const when = c && id !== UNCOMMITTED ? new Date(c.time * 1000).toLocaleString(locale()) : "";
    return {
      range: { startLineNumber: i + 1, startColumn: 1, endLineNumber: i + 1, endColumn: 1 },
      options: {
        isWholeLine: true,
        linesDecorationsClassName: `blame-line blame-${id.slice(0, 12)}${cont ? " blame-cont" : ""}${
          id === UNCOMMITTED ? " blame-new" : ""
        }`,
        hoverMessage:
          c && id !== UNCOMMITTED ? { value: `**${c.summary}**\n\n\`${c.short}\` · ${c.author} · ${when}` } : undefined,
      },
    };
  });
}

/** Blame du fichier tel qu'il est sur le disque. */
export async function loadBlame(path: string): Promise<Blame | null> {
  const root = gitRootFor(path);
  return root ? api.gitBlame(root, path) : null;
}
