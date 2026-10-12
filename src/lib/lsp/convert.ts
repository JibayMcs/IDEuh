// Conversions entre le protocole LSP et Monaco. Les positions LSP sont en base 0 (lignes et
// caractères UTF-16) ; Monaco compte en base 1, également en unités UTF-16.
import { monaco } from "../monaco";
import { fromUriPath } from "../platform";

export interface LspPosition {
  line: number;
  character: number;
}
export interface LspRange {
  start: LspPosition;
  end: LspPosition;
}
export interface LspLocation {
  uri: string;
  range: LspRange;
}
export interface LspLocationLink {
  targetUri: string;
  targetRange: LspRange;
  targetSelectionRange: LspRange;
  originSelectionRange?: LspRange;
}
export interface LspTextEdit {
  range: LspRange;
  newText: string;
}
export interface LspDiagnostic {
  range: LspRange;
  severity?: 1 | 2 | 3 | 4;
  code?: string | number | { value: string | number; target: string };
  source?: string;
  message: string;
  tags?: number[];
}
export interface LspWorkspaceEdit {
  changes?: Record<string, LspTextEdit[]>;
  documentChanges?: Array<
    | { textDocument: { uri: string; version?: number | null }; edits: LspTextEdit[] }
    | { kind: "create" | "rename" | "delete"; uri?: string; oldUri?: string; newUri?: string }
  >;
}

export const toPosition = (p: monaco.IPosition): LspPosition => ({ line: p.lineNumber - 1, character: p.column - 1 });

export const toRange = (r: monaco.IRange): LspRange => ({
  start: { line: r.startLineNumber - 1, character: r.startColumn - 1 },
  end: { line: r.endLineNumber - 1, character: r.endColumn - 1 },
});

export const fromRange = (r: LspRange): monaco.IRange => ({
  startLineNumber: r.start.line + 1,
  startColumn: r.start.character + 1,
  endLineNumber: r.end.line + 1,
  endColumn: r.end.character + 1,
});

/** URI de fichier LSP → chemin absolu (les serveurs n'encodent pas tous pareil). */
export const uriToPath = (uri: string): string => fromUriPath(monaco.Uri.parse(uri).path);
/** Chemin du fichier d'un modèle Monaco (`/c:/x` → `C:/x` sous Windows). */
export const modelPath = (uri: monaco.Uri): string => fromUriPath(uri.path);
export const pathToUri = (path: string): string => monaco.Uri.file(path).toString();

export function fromLocations(
  result: LspLocation | LspLocation[] | LspLocationLink[] | null,
): Array<monaco.languages.Location & { originSelectionRange?: monaco.IRange }> {
  if (!result) return [];
  const list = Array.isArray(result) ? result : [result];
  return list.map((l) =>
    "targetUri" in l
      ? {
          uri: monaco.Uri.file(uriToPath(l.targetUri)),
          range: fromRange(l.targetSelectionRange ?? l.targetRange),
          originSelectionRange: l.originSelectionRange ? fromRange(l.originSelectionRange) : undefined,
        }
      : { uri: monaco.Uri.file(uriToPath(l.uri)), range: fromRange(l.range) },
  );
}

export function fromMarkup(
  content: string | { kind?: string; language?: string; value: string } | null | undefined,
): monaco.IMarkdownString | undefined {
  if (!content) return undefined;
  if (typeof content === "string") return { value: content };
  // MarkedString { language, value } : bloc de code.
  if (content.language) return { value: "```" + content.language + "\n" + content.value + "\n```" };
  if (content.kind === "plaintext") return { value: content.value.replace(/[\\`*_{}[\]()#+\-.!|<>]/g, "\\$&") };
  return { value: content.value, supportThemeIcons: false };
}

export function fromSeverity(s?: number): monaco.MarkerSeverity {
  switch (s) {
    case 1:
      return monaco.MarkerSeverity.Error;
    case 2:
      return monaco.MarkerSeverity.Warning;
    case 3:
      return monaco.MarkerSeverity.Info;
    default:
      return monaco.MarkerSeverity.Hint;
  }
}

export function toMarker(d: LspDiagnostic): monaco.editor.IMarkerData {
  const code =
    typeof d.code === "object"
      ? { value: String(d.code.value), target: monaco.Uri.parse(d.code.target) }
      : d.code?.toString();
  return {
    ...fromRange(d.range),
    severity: fromSeverity(d.severity),
    message: d.message,
    source: d.source,
    code,
    tags: d.tags?.map((t) => (t === 1 ? monaco.MarkerTag.Unnecessary : monaco.MarkerTag.Deprecated)),
  };
}

const K = monaco.languages.CompletionItemKind;
/** Ordre des `CompletionItemKind` LSP (1 = Text…). */
const COMPLETION_KINDS = [
  K.Text,
  K.Method,
  K.Function,
  K.Constructor,
  K.Field,
  K.Variable,
  K.Class,
  K.Interface,
  K.Module,
  K.Property,
  K.Unit,
  K.Value,
  K.Enum,
  K.Keyword,
  K.Snippet,
  K.Color,
  K.File,
  K.Reference,
  K.Folder,
  K.EnumMember,
  K.Constant,
  K.Struct,
  K.Event,
  K.Operator,
  K.TypeParameter,
];
export const fromCompletionKind = (k?: number) => (k && COMPLETION_KINDS[k - 1]) ?? K.Text;

const S = monaco.languages.SymbolKind;
const SYMBOL_KINDS = [
  S.File,
  S.Module,
  S.Namespace,
  S.Package,
  S.Class,
  S.Method,
  S.Property,
  S.Field,
  S.Constructor,
  S.Enum,
  S.Interface,
  S.Function,
  S.Variable,
  S.Constant,
  S.String,
  S.Number,
  S.Boolean,
  S.Array,
  S.Object,
  S.Key,
  S.Null,
  S.EnumMember,
  S.Struct,
  S.Event,
  S.Operator,
  S.TypeParameter,
];
export const fromSymbolKind = (k: number) => SYMBOL_KINDS[k - 1] ?? S.Variable;

/** WorkspaceEdit LSP → édition Monaco (fichiers ouverts ou non : Monaco passe par nos modèles). */
export function fromWorkspaceEdit(edit: LspWorkspaceEdit | null | undefined): monaco.languages.WorkspaceEdit {
  const edits: monaco.languages.IWorkspaceTextEdit[] = [];
  const push = (uri: string, list: LspTextEdit[], version?: number | null) => {
    const resource = monaco.Uri.file(uriToPath(uri));
    for (const e of list) {
      edits.push({
        resource,
        versionId: version ?? undefined,
        textEdit: { range: fromRange(e.range), text: e.newText },
      });
    }
  };
  for (const [uri, list] of Object.entries(edit?.changes ?? {})) push(uri, list);
  for (const change of edit?.documentChanges ?? []) {
    if ("textDocument" in change) push(change.textDocument.uri, change.edits, change.textDocument.version);
  }
  return { edits };
}
