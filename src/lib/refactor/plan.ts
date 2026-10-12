// Refactorings : un « plan » est la suite ordonnée des changements à faire (éditions de
// texte, créations, renommages, suppressions de fichiers), venu d'un serveur de langage
// (WorkspaceEdit) ou d'un renommage textuel. Il s'affiche en aperçu (cases à cocher) avant
// d'être appliqué. Fonctions pures (testées) ; l'application est dans apply.ts.
import type { LspPosition, LspTextEdit, LspWorkspaceEdit } from "../lsp/convert";
import { fromUriPath } from "../platform";

export type Step =
  | { kind: "edit"; path: string; edits: LspTextEdit[] }
  | { kind: "create"; path: string; overwrite?: boolean; ignoreIfExists?: boolean }
  | { kind: "rename"; from: string; to: string }
  | { kind: "delete"; path: string };

export interface Plan {
  title: string;
  steps: Step[];
  /** Renommage textuel : occurrences trouvées par recherche, à vérifier. */
  textual?: boolean;
}

/** `file:///chemin%20avec%20espaces` → `/chemin avec espaces`. */
export function uriToPath(uri: string): string {
  return fromUriPath(decodeURIComponent(uri.replace(/^file:\/\//, "")));
}

/** Plan d'une édition LSP, dans l'ordre (les créations précèdent les éditions qui s'y appliquent). */
export function fromWorkspaceEdit(edit: LspWorkspaceEdit | null | undefined, title: string): Plan {
  const steps: Step[] = [];
  for (const [uri, edits] of Object.entries(edit?.changes ?? {}))
    if (edits.length) steps.push({ kind: "edit", path: uriToPath(uri), edits });
  for (const change of edit?.documentChanges ?? []) {
    if ("textDocument" in change) {
      if (change.edits.length)
        steps.push({ kind: "edit", path: uriToPath(change.textDocument.uri), edits: change.edits });
    } else if (change.kind === "create" && change.uri) {
      const options = (change as { options?: { overwrite?: boolean; ignoreIfExists?: boolean } }).options;
      steps.push({ kind: "create", path: uriToPath(change.uri), ...options });
    } else if (change.kind === "rename" && change.oldUri && change.newUri) {
      steps.push({ kind: "rename", from: uriToPath(change.oldUri), to: uriToPath(change.newUri) });
    } else if (change.kind === "delete" && change.uri) {
      steps.push({ kind: "delete", path: uriToPath(change.uri) });
    }
  }
  return { title, steps };
}

/** Fichiers touchés par le plan. */
export function touchedPaths(plan: Plan): string[] {
  const paths = plan.steps.flatMap((s) => (s.kind === "rename" ? [s.from, s.to] : [s.path]));
  return [...new Set(paths)];
}

/** Le plan ne fait qu'éditer ce fichier (appliqué sur place, sans aperçu). */
export const onlyEdits = (plan: Plan, path: string) =>
  plan.steps.length > 0 && plan.steps.every((s) => s.kind === "edit" && s.path === path);

export function applyTextEdits(text: string, edits: LspTextEdit[]): string {
  const lineStarts = [0];
  for (let i = 0; i < text.length; i++) if (text[i] === "\n") lineStarts.push(i + 1);
  const offset = (p: LspPosition) => Math.min(text.length, (lineStarts[p.line] ?? text.length) + p.character);
  const sorted = [...edits].sort((a, b) => offset(b.range.start) - offset(a.range.start));
  let out = text;
  for (const e of sorted) out = out.slice(0, offset(e.range.start)) + e.newText + out.slice(offset(e.range.end));
  return out;
}

/** Aperçu d'une édition : la ou les lignes touchées, avant et après. */
export interface EditPreview {
  /** Ligne de départ (à partir de 1). */
  line: number;
  before: string;
  after: string;
}

const MAX_PREVIEW = 160;

/** Lignes avant / après, recentrées sur le changement si elles sont longues. */
export function previewEdit(text: string, edit: LspTextEdit): EditPreview {
  const lines = text.split("\n");
  const { start, end } = edit.range;
  const original = lines.slice(start.line, end.line + 1).join("\n");
  const local: LspTextEdit = {
    range: {
      start: { line: 0, character: start.character },
      end: { line: end.line - start.line, character: end.character },
    },
    newText: edit.newText,
  };
  let before = original.replace(/\s+$/, "");
  let after = applyTextEdits(original, [local]).replace(/\s+$/, "");
  // Indentation commune retirée, puis coupe autour du changement.
  const indent = Math.min(before.length - before.trimStart().length, after.length - after.trimStart().length);
  before = before.slice(indent);
  after = after.slice(indent);
  const from = Math.max(0, start.character - indent - 40);
  if (from > 0 || before.length > MAX_PREVIEW) {
    before = (from > 0 ? "…" : "") + before.slice(from, from + MAX_PREVIEW);
    after = (from > 0 ? "…" : "") + after.slice(from, from + MAX_PREVIEW);
  }
  return { line: start.line + 1, before, after };
}

/** Clé d'une édition dans le plan (cases à cocher de l'aperçu). */
export const editKey = (step: number, edit: number) => `${step}:${edit}`;
/** Clé d'une opération sur fichier (création, renommage, suppression). */
export const stepKey = (step: number) => `${step}`;

/** Toutes les clés (tout coché par défaut). */
export function allKeys(plan: Plan): Set<string> {
  const keys = new Set<string>();
  plan.steps.forEach((s, i) => {
    if (s.kind === "edit") s.edits.forEach((_, j) => keys.add(editKey(i, j)));
    else keys.add(stepKey(i));
  });
  return keys;
}

/** Le plan réduit aux changements cochés. */
export function selectPlan(plan: Plan, keys: Set<string>): Plan {
  const steps: Step[] = [];
  plan.steps.forEach((s, i) => {
    if (s.kind === "edit") {
      const edits = s.edits.filter((_, j) => keys.has(editKey(i, j)));
      if (edits.length) steps.push({ ...s, edits });
    } else if (keys.has(stepKey(i))) steps.push(s);
  });
  return { ...plan, steps };
}

/** Caractère d'identifiant (lettres et chiffres de toutes les langues, `_`, `$`). */
const IDENT = /[\p{L}\p{N}_$]/u;

/** Occurrences du mot entier (sensible à la casse) dans un texte : éditions de renommage. */
export function wordEdits(text: string, word: string, newName: string): LspTextEdit[] {
  const edits: LspTextEdit[] = [];
  text.split("\n").forEach((line, i) => {
    let from = 0;
    for (;;) {
      const at = line.indexOf(word, from);
      if (at < 0) break;
      from = at + word.length;
      if ((at > 0 && IDENT.test(line[at - 1])) || IDENT.test(line[at + word.length] ?? "")) continue;
      edits.push({
        range: { start: { line: i, character: at }, end: { line: i, character: at + word.length } },
        newText: newName,
      });
    }
  });
  return edits;
}

/** Nouveau chemin d'après le nom saisi : un nom simple reste dans le dossier, `a/b.ts` s'y déplace. */
export function targetPath(path: string, input: string): string {
  const base = path.slice(0, path.lastIndexOf("/"));
  const parts = [...base.split("/"), ...input.split("/")];
  const out: string[] = [];
  for (const p of parts) {
    if (p === "..") out.pop();
    else if (p && p !== ".") out.push(p);
  }
  return "/" + out.join("/");
}
