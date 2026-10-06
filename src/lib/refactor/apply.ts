// Application d'un plan de refactoring, et son annulation (le dernier seulement).
// Les fichiers ouverts dans un onglet sont modifiés dans l'éditeur (annulables par Ctrl+Z,
// à enregistrer comme toute modification) ; les autres directement sur le disque.
import { api, basename, dirname } from "../api";
import { closeDocument } from "../documents";
import { remapTabs } from "../explorer";
import { t } from "../i18n";
import { fromRange } from "../lsp/convert";
import { monaco } from "../monaco";
import { notify, state } from "../store";
import { applyTextEdits, type Plan } from "./plan";

type Inverse = () => Promise<unknown>;

let last: { title: string; inverses: Inverse[] } | null = null;

/** Modèle d'un fichier ouvert dans un onglet. */
function tabModel(path: string): monaco.editor.ITextModel | null {
  if (!state.tabs.some((tab) => tab.kind === "file" && tab.path === path)) return null;
  return monaco.editor.getModel(monaco.Uri.file(path));
}

/** Texte actuel : celui de l'onglet s'il est ouvert, sinon celui du disque. */
export async function currentText(path: string): Promise<string> {
  const model = tabModel(path);
  if (model) return model.getValue();
  const content = await api.readFile(path);
  if (content.kind !== "text") throw new Error(t("refactor.notText", { path }));
  return content.content;
}

function replaceAll(model: monaco.editor.ITextModel, text: string) {
  model.pushEditOperations([], [{ range: model.getFullModelRange(), text }], () => null);
}

/** Applique le plan dans l'ordre ; en cas d'erreur, ce qui a été fait reste annulable. */
export async function applyPlan(plan: Plan): Promise<void> {
  const inverses: Inverse[] = [];
  try {
    for (const step of plan.steps) {
      if (step.kind === "edit") {
        const model = tabModel(step.path);
        if (model) {
          const before = model.getValue();
          model.pushEditOperations(
            [],
            step.edits.map((e) => ({ range: fromRange(e.range), text: e.newText })),
            () => null,
          );
          inverses.push(async () => replaceAll(model, before));
        } else {
          const before = await currentText(step.path);
          await api.writeFile(step.path, applyTextEdits(before, step.edits));
          inverses.push(() => api.writeFile(step.path, before));
        }
      } else if (step.kind === "create") {
        const [exists] = await api.pathsExist([step.path]);
        if (exists) {
          if (step.ignoreIfExists) continue;
          if (!step.overwrite) throw new Error(t("refactor.exists", { path: step.path }));
          const before = await currentText(step.path);
          await api.writeFile(step.path, "");
          inverses.push(() => api.writeFile(step.path, before));
        } else {
          await api.fsCreate(dirname(step.path), basename(step.path), false);
          inverses.push(() => api.fsTrash(step.path));
        }
      } else if (step.kind === "rename") {
        await api.fsMove(step.from, step.to);
        remapTabs(step.from, step.to);
        inverses.push(async () => {
          await api.fsMove(step.to, step.from);
          remapTabs(step.to, step.from);
        });
      } else {
        const before = await currentText(step.path).catch(() => null);
        closeDocument(step.path);
        await api.fsTrash(step.path);
        if (before !== null)
          inverses.push(async () => {
            await api.fsCreate(dirname(step.path), basename(step.path), false);
            await api.writeFile(step.path, before);
          });
      }
    }
  } finally {
    last = { title: plan.title, inverses };
  }
  notify(t("refactor.applied", { title: plan.title }), "info", { label: t("refactor.undo"), run: undoLastRefactor });
}

/** Annule le dernier refactoring appliqué. */
export async function undoLastRefactor() {
  const done = last;
  last = null;
  if (!done) return notify(t("refactor.nothingToUndo"), "info");
  try {
    for (const inverse of [...done.inverses].reverse()) await inverse();
    notify(t("refactor.undone", { title: done.title }), "info");
  } catch (e) {
    notify(String(e));
  }
}
