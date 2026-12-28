/* @refresh reload */
// Index de projet (backend : crates/ideuh-core/src/index/) : état de l'indexation, et relais des
// serveurs de langage dans l'éditeur. Quand aucun serveur ne répond pour un langage,
// « aller à la définition » (F12, Ctrl+clic) et le plan du fichier (Ctrl+Maj+O, fil
// d'Ariane) s'appuient sur l'index ; sinon, seuls les serveurs répondent (pas de doublons).
import { listen } from "./events";
import { createStore } from "solid-js/store";
import { api, type IndexHit, type IndexStatus } from "./api";
import { serverActiveFor } from "./lsp/manager";
import { monaco } from "./monaco";
import { state } from "./store";
import { symbolKind } from "./symbols";
import { fromUriPath } from "./platform";

export const [indexStatus, setIndexStatus] = createStore<IndexStatus>({
  disabled: false,
  truncated: false,
  maxFiles: 0,
  indexing: false,
  done: 0,
  total: 0,
  files: 0,
  symbols: 0,
});

listen<IndexStatus>("index:status", ({ payload }) => setIndexStatus(payload));

/** État au chargement de l'interface (l'indexation a pu commencer avant). */
export async function refreshIndexStatus() {
  const root = state.project?.root;
  if (root) setIndexStatus(await api.indexStatus(root).catch(() => indexStatus));
}

const rangeOf = (s: { line: number; col: number; endCol: number }) => new monaco.Range(s.line, s.col, s.line, s.endCol);

/** Langages Monaco servis par l'index (GDScript : lib/languages/gdscript.ts). */
const LANGUAGES = [
  "rust",
  "typescript",
  "javascript",
  "python",
  "go",
  "java",
  "csharp",
  "php",
  "c",
  "cpp",
  "ruby",
  "kotlin",
  "gdscript",
];

/** Définitions de l'index pour le mot sous le curseur ; celles du même langage d'abord. */
async function definitions(model: monaco.editor.ITextModel, position: monaco.Position): Promise<IndexHit[]> {
  const root = state.project?.root;
  const word = model.getWordAtPosition(position);
  if (!root || !word) return [];
  const hits = await api.indexDefinitions(root, word.word).catch(() => [] as IndexHit[]);
  const same = (h: IndexHit) => (h.language.startsWith("typescript") ? "typescript" : h.language);
  const lang = model.getLanguageId();
  const own = hits.filter((h) => same(h) === lang || (lang === "javascript" && same(h) === "typescript"));
  return own.length ? own : hits;
}

let registered = false;

export function registerIndexProviders() {
  if (registered) return;
  registered = true;
  for (const lang of LANGUAGES) {
    monaco.languages.registerDefinitionProvider(lang, {
      provideDefinition: async (model, position) => {
        if (serverActiveFor(lang)) return null;
        const hits = await definitions(model, position);
        return hits.map((h) => ({ uri: monaco.Uri.file(h.path), range: rangeOf(h) }));
      },
    });
    monaco.languages.registerDocumentSymbolProvider(lang, {
      displayName: "IDEuh",
      provideDocumentSymbols: async (model) => {
        if (serverActiveFor(lang)) return null;
        const symbols = await api.indexOutline(fromUriPath(model.uri.path), model.getValue()).catch(() => []);
        return symbols.map((s) => ({
          name: s.name,
          detail: "",
          kind: symbolKind(s.kind),
          containerName: s.container,
          tags: [],
          range: rangeOf(s),
          selectionRange: rangeOf(s),
        }));
      },
    });
  }
}

/** Plan du fichier ouvert (liste des symboles, saisie pour filtrer) : éditeur actif. */
export function openFileOutline() {
  const editors = monaco.editor.getEditors();
  const editor =
    editors.find((e) => e.hasWidgetFocus()) ?? editors.find((e) => e.getModel() && e.getDomNode()?.offsetParent);
  if (!editor) return;
  editor.focus();
  editor.trigger("ideuh", "editor.action.quickOutline", null);
}
