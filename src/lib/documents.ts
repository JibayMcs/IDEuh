/* @refresh reload */
// Documents ouverts : un modèle Monaco par fichier, partagé entre l'onglet fichier
// et le côté « modifié » du diff (on peut donc éditer directement depuis le diff).
import { createStore } from "solid-js/store";
import { api, type FileContent } from "./api";
import { monaco } from "./monaco";
import { settings } from "./settings";

interface Doc {
  model: monaco.editor.ITextModel;
  savedVersion: number;
  viewState: monaco.editor.ICodeEditorViewState | null;
}

export type DocStatus =
  | { kind: "loading" }
  | { kind: "ready" }
  | { kind: "binary" }
  | { kind: "tooLarge"; size: number }
  | { kind: "error"; message: string };

const docs = new Map<string, Doc>();

/** États réactifs consommés par l'UI (onglets, explorateur). */
export const [docState, setDocState] = createStore<{
  status: Record<string, DocStatus>;
  dirty: Record<string, boolean>;
  /** Modifié sur disque alors qu'on a des modifications non sauvegardées. */
  conflict: Record<string, boolean>;
}>({ status: {}, dirty: {}, conflict: {} });

function refreshDirty(path: string) {
  const doc = docs.get(path);
  if (doc) setDocState("dirty", path, doc.model.getAlternativeVersionId() !== doc.savedVersion);
}

function statusOf(content: FileContent): DocStatus {
  if (content.kind === "binary") return { kind: "binary" };
  if (content.kind === "tooLarge") return { kind: "tooLarge", size: content.size };
  return { kind: "ready" };
}

export function getModel(path: string): monaco.editor.ITextModel | undefined {
  return docs.get(path)?.model;
}

export async function openDocument(path: string): Promise<monaco.editor.ITextModel | undefined> {
  const existing = docs.get(path);
  if (existing) return existing.model;

  setDocState("status", path, { kind: "loading" });
  try {
    const content = await api.readFile(path);
    setDocState("status", path, statusOf(content));
    if (content.kind !== "text") return undefined;
    // Une ouverture concurrente a pu créer le modèle pendant l'attente.
    const raced = docs.get(path);
    if (raced) return raced.model;

    const model = monaco.editor.createModel(content.content, undefined, monaco.Uri.file(path));
    model.updateOptions({ tabSize: settings.editor.tabSize });
    docs.set(path, { model, savedVersion: model.getAlternativeVersionId(), viewState: null });
    model.onDidChangeContent(() => refreshDirty(path));
    return model;
  } catch (e) {
    setDocState("status", path, { kind: "error", message: String(e) });
    return undefined;
  }
}

export function closeDocument(path: string) {
  const doc = docs.get(path);
  if (!doc) return;
  doc.model.dispose();
  docs.delete(path);
  setDocState("status", path, undefined!);
  setDocState("dirty", path, undefined!);
  setDocState("conflict", path, undefined!);
}

export async function saveDocument(path: string) {
  const doc = docs.get(path);
  if (!doc) return;
  await api.writeFile(path, doc.model.getValue());
  doc.savedVersion = doc.model.getAlternativeVersionId();
  setDocState("conflict", path, false);
  refreshDirty(path);
}

export function saveViewState(path: string, state: monaco.editor.ICodeEditorViewState | null) {
  const doc = docs.get(path);
  if (doc) doc.viewState = state;
}

export function getViewState(path: string) {
  return docs.get(path)?.viewState ?? null;
}

/**
 * Un fichier ouvert a changé sur disque (typiquement : Claude vient de l'éditer).
 * Sans modification locale, on recharge en conservant l'historique d'annulation ;
 * sinon on signale le conflit plutôt que d'écraser le travail en cours.
 */
export async function reloadFromDisk(path: string) {
  const doc = docs.get(path);
  if (!doc) return;
  let content: FileContent;
  try {
    content = await api.readFile(path);
  } catch {
    return; // Supprimé : l'onglet reste ouvert avec le dernier contenu connu.
  }
  if (content.kind !== "text" || content.content === doc.model.getValue()) return;
  if (docState.dirty[path]) {
    setDocState("conflict", path, true);
    return;
  }
  doc.model.pushEditOperations(
    [],
    [{ range: doc.model.getFullModelRange(), text: content.content }],
    () => null,
  );
  doc.savedVersion = doc.model.getAlternativeVersionId();
  refreshDirty(path);
}

/** Résolution d'un conflit : on abandonne les modifications locales au profit du disque. */
export async function discardAndReload(path: string) {
  const doc = docs.get(path);
  if (!doc) return;
  doc.savedVersion = doc.model.getAlternativeVersionId();
  setDocState("dirty", path, false);
  setDocState("conflict", path, false);
  await reloadFromDisk(path);
}

export function openPaths(): string[] {
  return [...docs.keys()];
}
