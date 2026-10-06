// Conflits de fusion dans l'éditeur : chaque bloc `<<<<<<< … >>>>>>>` est coloré (version
// actuelle, ancêtre commun, version entrante) et surmonté d'actions (CodeLens) pour garder
// l'une, l'autre ou les deux. Fonctionne dans tout éditeur, dont le volet central de la vue
// de fusion à trois volets.
import { monaco } from "./monaco";
import { parseConflicts, resolveBlock, type Choice } from "./conflicts";
import { t } from "./i18n";

const COMMAND = "ideuh.resolveConflict";
let installed = false;

function hasConflicts(model: monaco.editor.ITextModel) {
  return model.getValue().includes("<<<<<<<");
}

/** Remplace un bloc par la version choisie (modification annulable). */
function resolve(model: monaco.editor.ITextModel, index: number, choice: Choice) {
  const lines = model.getLinesContent();
  const block = parseConflicts(lines)[index];
  if (!block) return;
  const replacement = resolveBlock(lines, block, choice);
  const eol = model.getEOL();
  const range =
    replacement.length || block.end >= model.getLineCount()
      ? new monaco.Range(block.start, 1, block.end, model.getLineMaxColumn(block.end))
      : new monaco.Range(block.start, 1, block.end + 1, 1);
  model.pushEditOperations([], [{ range, text: replacement.join(eol) }], () => null);
}

const decorations = new WeakMap<monaco.editor.ITextModel, string[]>();

function decorate(model: monaco.editor.ITextModel) {
  if (model.isDisposed()) return;
  const blocks = hasConflicts(model) ? parseConflicts(model.getLinesContent()) : [];
  const line = (from: number, to: number, cls: string): monaco.editor.IModelDeltaDecoration[] =>
    to >= from ? [{ range: new monaco.Range(from, 1, to, 1), options: { isWholeLine: true, className: cls } }] : [];
  const next = blocks.flatMap((b) => [
    ...line(b.start, b.start, "conflict-marker conflict-ours-marker"),
    ...line(b.start + 1, (b.base ?? b.mid) - 1, "conflict-ours"),
    ...(b.base ? [...line(b.base, b.base, "conflict-marker"), ...line(b.base + 1, b.mid - 1, "conflict-base")] : []),
    ...line(b.mid, b.mid, "conflict-marker"),
    ...line(b.mid + 1, b.end - 1, "conflict-theirs"),
    ...line(b.end, b.end, "conflict-marker conflict-theirs-marker"),
  ]);
  decorations.set(model, model.deltaDecorations(decorations.get(model) ?? [], next));
}

/** À appeler une fois : commande, CodeLens et coloration de tous les modèles. */
export function installConflictSupport() {
  if (installed) return;
  installed = true;
  monaco.editor.registerCommand(COMMAND, (_accessor, uri: monaco.Uri, index: number, choice: Choice) => {
    const model = monaco.editor.getModel(uri);
    if (model) resolve(model, index, choice);
  });
  monaco.languages.registerCodeLensProvider("*", {
    provideCodeLenses: (model) => {
      if (!hasConflicts(model)) return { lenses: [], dispose: () => {} };
      const lenses = parseConflicts(model.getLinesContent()).flatMap((b, index) =>
        (["ours", "theirs", "both"] as const).map((choice) => ({
          range: new monaco.Range(b.start, 1, b.start, 1),
          command: { id: COMMAND, title: t(`conflicts.accept.${choice}`), arguments: [model.uri, index, choice] },
        })),
      );
      return { lenses, dispose: () => {} };
    },
  });
  const watch = (model: monaco.editor.ITextModel) => {
    let timer: number | undefined;
    decorate(model);
    model.onDidChangeContent(() => {
      clearTimeout(timer);
      timer = window.setTimeout(() => decorate(model), 120);
    });
  };
  monaco.editor.getModels().forEach(watch);
  monaco.editor.onDidCreateModel(watch);
}
