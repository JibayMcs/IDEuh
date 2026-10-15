// Commandes de refactoring : renommer le symbole (F2), renommer ou déplacer un fichier en
// mettant à jour ses références, et application des éditions des serveurs de langage.
//
// - Un serveur répond pour le langage : il calcule le renommage. Un seul fichier touché :
//   appliqué sur place (Ctrl+Z l'annule) ; sinon, aperçu.
// - Aucun serveur : renommage textuel (mot entier, même casse, fichiers du même langage),
//   toujours en aperçu, les occurrences à vérifier.
import { invoke } from "@tauri-apps/api/core";
import { t } from "../i18n";
import { activeClients, clientFor, setEditApplier } from "../lsp/manager";
import { monaco } from "../monaco";
import { notify, reportError, state } from "../store";
import { applyPlan } from "./apply";
import { previewPlan } from "./preview";
import { fromWorkspaceEdit, onlyEdits, wordEdits, type Plan, type Step } from "./plan";
import { fromUriPath } from "../platform";

// Éditions venues des serveurs (actions de code, commandes) : moteur commun.
setEditApplier(async (edit, title, preview) => {
  const plan = fromWorkspaceEdit(edit, title);
  if (!plan.steps.length) return true;
  if (preview) return previewPlan(plan);
  try {
    await applyPlan(plan);
    return true;
  } catch (e) {
    reportError(e);
    return false;
  }
});

/** Saisie du nouveau nom au curseur (widget de l'éditeur) ; null si abandon. */
function askName(editor: monaco.editor.ICodeEditor, range: monaco.IRange, initial: string): Promise<string | null> {
  return new Promise((resolve) => {
    const dom = document.createElement("div");
    dom.className = "rename-box";
    const input = document.createElement("input");
    input.value = initial;
    const hint = document.createElement("div");
    hint.className = "rename-hint";
    hint.textContent = t("refactor.renameHint");
    dom.append(input, hint);
    const widget: monaco.editor.IContentWidget = {
      getId: () => "ideuh.rename",
      getDomNode: () => dom,
      getPosition: () => ({
        position: { lineNumber: range.startLineNumber, column: range.startColumn },
        preference: [
          monaco.editor.ContentWidgetPositionPreference.BELOW,
          monaco.editor.ContentWidgetPositionPreference.ABOVE,
        ],
      }),
    };
    let done = false;
    const finish = (value: string | null) => {
      if (done) return;
      done = true;
      editor.removeContentWidget(widget);
      // Rendue après la frappe : Entrée ne doit pas arriver dans l'éditeur.
      setTimeout(() => editor.focus());
      resolve(value);
    };
    input.addEventListener("keydown", (e) => {
      e.stopPropagation();
      if (e.key !== "Enter" && e.key !== "Escape") return;
      e.preventDefault();
      finish(e.key === "Enter" ? input.value.trim() || null : null);
    });
    input.addEventListener("blur", () => finish(null));
    editor.addContentWidget(widget);
    requestAnimationFrame(() => {
      input.focus();
      input.select();
    });
  });
}

interface SearchHit {
  path: string;
  matches: { line: number; column: number; endColumn: number }[];
}

/** Extensions des fichiers du même langage (TypeScript et JavaScript vont ensemble). */
function sameLanguageGlobs(languageId: string): string {
  const family = ["typescript", "javascript"].includes(languageId) ? ["typescript", "javascript"] : [languageId];
  const exts = monaco.languages
    .getLanguages()
    .filter((l) => family.includes(l.id))
    .flatMap((l) => l.extensions ?? []);
  return [...new Set(exts)].map((e) => `*${e}`).join(", ");
}

/** Renommage textuel : occurrences du mot entier dans les fichiers du même langage. */
async function textualPlan(model: monaco.editor.ITextModel, word: string, newName: string): Promise<Plan> {
  const root = state.project!.root;
  const include = sameLanguageGlobs(model.getLanguageId()) || `*.${model.uri.path.split(".").pop()}`;
  const result = await invoke<{ files: SearchHit[]; truncated: boolean }>("search_text", {
    root,
    query: { query: word, regex: false, caseSensitive: true, wholeWord: true, include, exclude: "" },
  });
  if (result.truncated) notify(t("refactor.truncated"), "info");
  const byPath = new Map<string, Step>();
  for (const f of result.files)
    byPath.set(f.path, {
      kind: "edit",
      path: f.path,
      edits: f.matches.map((m) => ({
        range: {
          start: { line: m.line - 1, character: m.column - 1 },
          end: { line: m.line - 1, character: m.endColumn - 1 },
        },
        newText: newName,
      })),
    });
  // Onglets ouverts : leur texte, éventuellement non enregistré, fait foi.
  for (const tab of state.tabs) {
    const open = tab.kind === "file" && monaco.editor.getModel(monaco.Uri.file(tab.path));
    if (!open || (!byPath.has(tab.path) && open.getLanguageId() !== model.getLanguageId())) continue;
    const edits = wordEdits(open.getValue(), word, newName);
    if (edits.length) byPath.set(tab.path, { kind: "edit", path: tab.path, edits });
    else byPath.delete(tab.path);
  }
  // Le fichier courant d'abord.
  const steps = [...byPath.values()].sort(
    (a, b) =>
      Number(b.kind === "edit" && b.path === fromUriPath(model.uri.path)) -
      Number(a.kind === "edit" && a.path === fromUriPath(model.uri.path)),
  );
  return { title: t("refactor.renameTitle", { from: word, to: newName }), steps, textual: true };
}

/** Renommer le symbole sous le curseur (F2). */
export async function renameSymbol(editor: monaco.editor.ICodeEditor) {
  const model = editor.getModel();
  const position = editor.getPosition();
  if (!model || !position || !state.project) return;
  const client = clientFor(model.getLanguageId());
  const server = client?.canRename ? client : undefined;
  const word = model.getWordAtPosition(position);
  let target: { range: monaco.IRange; text: string } | null | undefined = server
    ? await server.prepareRename(model, position)
    : undefined;
  if (target === undefined && word)
    target = {
      range: new monaco.Range(position.lineNumber, word.startColumn, position.lineNumber, word.endColumn),
      text: word.word,
    };
  if (!target) return notify(t("refactor.nothingToRename"), "info");
  const newName = await askName(editor, target.range, target.text);
  if (!newName || newName === target.text) return;
  try {
    let plan: Plan;
    if (server) {
      const edit = await server.rename(model, position, newName);
      if (!edit) return notify(t("refactor.renameImpossible"));
      plan = fromWorkspaceEdit(edit, t("refactor.renameTitle", { from: target.text, to: newName }));
    } else plan = await textualPlan(model, target.text, newName);
    if (!plan.steps.length) return notify(t("refactor.nothingToRename"), "info");
    // Un seul fichier, par un serveur : sur place, comme une frappe (Ctrl+Z).
    if (!plan.textual && onlyEdits(plan, fromUriPath(model.uri.path))) {
      const step = plan.steps[0] as Extract<Step, { kind: "edit" }>;
      editor.pushUndoStop();
      editor.executeEdits(
        "ideuh.rename",
        step.edits.map((e) => ({
          range: new monaco.Range(
            e.range.start.line + 1,
            e.range.start.character + 1,
            e.range.end.line + 1,
            e.range.end.character + 1,
          ),
          text: e.newText,
        })),
      );
      editor.pushUndoStop();
      return;
    }
    await previewPlan(plan);
  } catch (e) {
    reportError(e);
  }
}

/**
 * Renomme ou déplace un fichier (ou dossier) ; les serveurs de langage proposent d'abord
 * les éditions qui suivent (imports, déclarations de modules), montrées en aperçu.
 * Renvoie le nouveau chemin, ou null si l'utilisateur a renoncé.
 */
export async function movePath(from: string, to: string): Promise<string | null> {
  const files = [{ oldUri: monaco.Uri.file(from).toString(), newUri: monaco.Uri.file(to).toString() }];
  const edits = await Promise.all(activeClients().map((c) => c.willRenameFiles(files).catch(() => null)));
  const steps: Step[] = edits.flatMap((e) => fromWorkspaceEdit(e, "").steps);
  const plan: Plan = {
    title: t("refactor.moveTitle", { from: rel(from), to: rel(to) }),
    // Éditions d'abord : elles visent les fichiers à leur ancienne place.
    steps: [...steps, { kind: "rename", from, to }],
  };
  if (steps.length) {
    if (!(await previewPlan(plan))) return null;
  } else await applyPlan(plan);
  for (const c of activeClients()) c.didRenameFiles(files);
  return to;
}

const rel = (path: string) => {
  const root = state.project?.root ?? "";
  return path.startsWith(root + "/") ? path.slice(root.length + 1) : path;
};
