// Client LSP pour un langage. Remplace le client fourni avec Monaco 0.57, qui démarre les
// serveurs sans dossier de projet (`rootUri: null`), met les URI en minuscules (chemins
// faux sous Linux) et envoie tous les documents à tous les serveurs.
import { monaco } from "../monaco";
import { lang, t } from "../i18n";
import * as cv from "./convert";
import { Connection, type CancellationToken } from "./jsonrpc";

export type ClientState = "starting" | "ready" | "error" | "stopped";

export interface ClientStatus {
  state: ClientState;
  server?: string;
  managed?: boolean;
  message?: string;
  /** Travail en cours signalé par le serveur (indexation…). */
  progress?: string;
}

/** Ce que le client attend de l'application. */
export interface ClientHost {
  root: string;
  openAt(path: string, range?: monaco.IRange): void;
  isOpenInTab(path: string): boolean;
  ensureModel(path: string): Promise<monaco.editor.ITextModel | undefined>;
  readFile(path: string): Promise<string | null>;
  writeFile(path: string, text: string): Promise<void>;
  notify(message: string): void;
  status(s: ClientStatus): void;
  log(line: string): void;
  /** Diagnostics publiés pour un fichier (liste vide = plus de problème). */
  diagnostics(path: string, list: cv.LspDiagnostic[]): void;
  /** Le serveur s'arrête : ses diagnostics ne valent plus rien. */
  clearDiagnostics(): void;
}

/** Symbole trouvé dans le projet (Ctrl+T). */
export interface ProjectSymbol {
  name: string;
  kind: number;
  container?: string;
  path: string;
  range?: monaco.IRange;
}

export interface LanguageDef {
  /** Identifiant LSP et du catalogue (`php`, `csharp`…). */
  id: string;
  name: string;
  /** Langages Monaco servis. */
  monaco: string[];
}

let clientCounter = 0;

/** Glob LSP (`**` `*` `?` `{a,b}`) → expression régulière. */
export function globToRegExp(glob: string): RegExp {
  let re = "";
  let braces = 0;
  for (let i = 0; i < glob.length; i++) {
    const c = glob[i];
    if (c === "*") {
      if (glob[i + 1] === "*") {
        re += ".*";
        i++;
        if (glob[i + 1] === "/") i++;
      } else re += "[^/]*";
    } else if (c === "?") re += "[^/]";
    else if (c === "{") {
      braces++;
      re += "(?:";
    } else if (c === "}" && braces > 0) {
      braces--;
      re += ")";
    } else if (c === "," && braces > 0) re += "|";
    else re += c.replace(/[.+^$()|[\]\\]/g, "\\$&");
  }
  return new RegExp(`(^|/)${re}$`);
}

/** Applique des TextEdit LSP à un texte (fichier non ouvert). */
export function applyTextEdits(text: string, edits: cv.LspTextEdit[]): string {
  const lineStarts = [0];
  for (let i = 0; i < text.length; i++) if (text[i] === "\n") lineStarts.push(i + 1);
  const offset = (p: cv.LspPosition) => Math.min(text.length, (lineStarts[p.line] ?? text.length) + p.character);
  const sorted = [...edits].sort((a, b) => offset(b.range.start) - offset(a.range.start));
  let out = text;
  for (const e of sorted) out = out.slice(0, offset(e.range.start)) + e.newText + out.slice(offset(e.range.end));
  return out;
}

export class LanguageClient {
  private conn!: Connection;
  private caps: any = {};
  private disposables: monaco.IDisposable[] = [];
  private opened = new Map<string, { model: monaco.editor.ITextModel; subs: monaco.IDisposable[] }>();
  private diagnostics = new Map<string, cv.LspDiagnostic[]>();
  /** Diagnostics « pull » (LSP 3.17) : dernier résultat par document, et relance différée. */
  private resultIds = new Map<string, string>();
  private pullTimer: number | undefined;
  private watchers: RegExp[] = [];
  private progress = new Map<string | number, string>();
  private readonly owner: string;
  private readonly commandId: string;
  private status: ClientStatus = { state: "starting" };
  private stopping = false;

  constructor(
    public readonly def: LanguageDef,
    private host: ClientHost,
  ) {
    this.owner = `lsp-${def.id}-${++clientCounter}`;
    this.commandId = `ideuh.lsp.exec.${this.owner}`;
  }

  private setStatus(s: Partial<ClientStatus>) {
    this.status = { ...this.status, ...s };
    this.host.status(this.status);
  }

  async start() {
    this.setStatus({ state: "starting", message: undefined, progress: undefined });
    try {
      this.conn = await Connection.start(this.host.root, this.def.id);
    } catch (e) {
      this.setStatus({ state: "error", message: String(e) });
      return;
    }
    this.setStatus({ server: this.conn.started.server, managed: this.conn.started.managed });
    this.conn.onLog = (line) => this.host.log(line);
    this.conn.onExit = (code) => {
      this.teardown();
      if (!this.stopping)
        this.setStatus({ state: "error", message: t("lsp.status.exited", { code: code ?? "?" }), progress: undefined });
    };
    this.registerServerHandlers();

    const rootUri = cv.pathToUri(this.host.root);
    try {
      const result = await this.conn.request("initialize", {
        processId: null,
        clientInfo: { name: "IDEuh", version: "0.1" },
        // Messages des serveurs (diagnostics…) dans la langue de l'interface, quand ils la gèrent.
        locale: lang(),
        rootPath: this.host.root,
        rootUri,
        workspaceFolders: [{ uri: rootUri, name: this.host.root.split("/").pop() }],
        initializationOptions: this.conn.started.initializationOptions ?? undefined,
        capabilities: CLIENT_CAPABILITIES,
      });
      this.caps = result?.capabilities ?? {};
      this.conn.notify("initialized", {});
    } catch (e) {
      this.setStatus({ state: "error", message: t("lsp.status.initFailed", { error: String(e) }) });
      void this.conn.stop();
      return;
    }

    this.registerProviders();
    this.disposables.push(monaco.editor.onDidCreateModel((m) => this.track(m)));
    for (const m of monaco.editor.getModels()) this.track(m);
    this.setStatus({ state: "ready" });
  }

  async stop() {
    this.stopping = true;
    this.teardown();
    this.setStatus({ state: "stopped", progress: undefined });
    await this.conn?.stop();
  }

  private teardown() {
    clearTimeout(this.pullTimer);
    this.resultIds.clear();
    this.diagnostics.clear();
    this.host.clearDiagnostics();
    for (const d of this.disposables) d.dispose();
    this.disposables = [];
    for (const { model, subs } of this.opened.values()) {
      subs.forEach((s) => s.dispose());
      if (!model.isDisposed()) monaco.editor.setModelMarkers(model, this.owner, []);
    }
    this.opened.clear();
  }

  // -------------------------------------------------------------------------
  // Synchronisation des documents
  // -------------------------------------------------------------------------

  private syncKind(): number {
    const s = this.caps.textDocumentSync;
    return typeof s === "number" ? s : (s?.change ?? 1);
  }

  private track(model: monaco.editor.ITextModel) {
    if (model.uri.scheme !== "file" || !this.def.monaco.includes(model.getLanguageId())) return;
    const path = model.uri.path;
    const uri = cv.pathToUri(path);
    if (this.opened.has(uri)) return;
    this.conn.notify("textDocument/didOpen", {
      textDocument: {
        uri,
        languageId: documentLanguageId(this.def, path),
        version: model.getVersionId(),
        text: model.getValue(),
      },
    });
    this.pullSoon();
    const subs = [
      model.onDidChangeContent((e) => {
        const kind = this.syncKind();
        if (kind === 0) return;
        const contentChanges =
          kind === 2
            ? e.changes.map((c) => ({ range: cv.toRange(c.range), rangeLength: c.rangeLength, text: c.text }))
            : [{ text: model.getValue() }];
        this.conn.notify("textDocument/didChange", {
          textDocument: { uri, version: model.getVersionId() },
          contentChanges,
        });
        this.pullSoon();
      }),
      model.onWillDispose(() => {
        subs.forEach((s) => s.dispose());
        this.opened.delete(uri);
        this.resultIds.delete(uri);
        this.conn.notify("textDocument/didClose", { textDocument: { uri } });
      }),
    ];
    this.opened.set(uri, { model, subs });
    const known = this.diagnostics.get(path);
    if (known) monaco.editor.setModelMarkers(model, this.owner, known.map(cv.toMarker));
  }

  private applyDiagnostics(uri: string, diagnostics: cv.LspDiagnostic[]) {
    const path = cv.uriToPath(uri);
    this.diagnostics.set(path, diagnostics);
    this.host.diagnostics(path, diagnostics);
    const model = monaco.editor.getModel(monaco.Uri.file(path));
    if (model) monaco.editor.setModelMarkers(model, this.owner, diagnostics.map(cv.toMarker));
  }

  /**
   * Diagnostics « pull » (LSP 3.17, ex. TypeScript 7) : le client les demande. Après une
   * ouverture ou une frappe, on redemande ceux de tous les documents ouverts : une erreur
   * peut dépendre d'un autre fichier (`interFileDependencies`).
   */
  private pullSoon(delay = 250) {
    if (!this.caps.diagnosticProvider) return;
    clearTimeout(this.pullTimer);
    this.pullTimer = window.setTimeout(() => {
      for (const uri of this.opened.keys()) void this.pull(uri);
    }, delay);
  }

  private async pull(uri: string) {
    const provider = this.caps.diagnosticProvider;
    const r: { kind: "full" | "unchanged"; items?: cv.LspDiagnostic[]; resultId?: string } | null = await this.req(
      "textDocument/diagnostic",
      { textDocument: { uri }, identifier: provider?.identifier, previousResultId: this.resultIds.get(uri) },
    );
    // Document fermé entre-temps, serveur arrêté, ou réponse « rien de neuf ».
    if (!r || !this.opened.has(uri)) return;
    if (r.resultId) this.resultIds.set(uri, r.resultId);
    if (r.kind === "full") this.applyDiagnostics(uri, r.items ?? []);
  }

  /** Recherche de symboles dans tout le projet (`workspace/symbol`). */
  async workspaceSymbols(query: string, token?: CancellationToken): Promise<ProjectSymbol[]> {
    if (!this.caps.workspaceSymbolProvider || this.conn?.isClosed !== false) return [];
    const r: any[] | null = await this.req("workspace/symbol", { query }, token);
    return (r ?? [])
      .filter((s) => s.location?.uri)
      .map((s) => ({
        name: s.name,
        kind: s.kind,
        container: s.containerName,
        path: cv.uriToPath(s.location.uri),
        // WorkspaceSymbol (LSP 3.17) peut omettre la plage : on ouvrira le fichier en haut.
        range: s.location.range ? cv.fromRange(s.location.range) : undefined,
      }));
  }

  get running() {
    return this.conn?.isClosed === false;
  }

  didSave(path: string) {
    const uri = cv.pathToUri(path);
    const doc = this.opened.get(uri);
    const save = this.caps.textDocumentSync?.save;
    if (!doc || !save) return;
    this.conn.notify("textDocument/didSave", {
      textDocument: { uri },
      text: typeof save === "object" && save.includeText ? doc.model.getValue() : undefined,
    });
    this.pullSoon(0);
  }

  /** Fichiers modifiés sur disque hors de l'éditeur (Claude, git…) : on prévient le serveur. */
  filesChanged(changes: Array<{ path: string; exists: boolean }>) {
    if (this.conn?.isClosed !== false || !this.watchers.length) return;
    const relevant = changes.filter(
      (c) => !this.opened.has(cv.pathToUri(c.path)) && this.watchers.some((w) => w.test(c.path)),
    );
    if (relevant.length) {
      this.conn.notify("workspace/didChangeWatchedFiles", {
        changes: relevant.map((c) => ({ uri: cv.pathToUri(c.path), type: c.exists ? 2 : 3 })),
      });
    }
  }

  // -------------------------------------------------------------------------
  // Requêtes et notifications du serveur
  // -------------------------------------------------------------------------

  private registerServerHandlers() {
    const c = this.conn;
    c.onNotification("textDocument/publishDiagnostics", (p: { uri: string; diagnostics: cv.LspDiagnostic[] }) =>
      this.applyDiagnostics(p.uri, p.diagnostics),
    );
    // Diagnostics « pull » : le serveur signale qu'ils ont changé (projet rechargé…).
    c.onRequest("workspace/diagnostic/refresh", () => {
      this.pullSoon(0);
      return null;
    });
    c.onNotification("window/showMessage", (p: { type: number; message: string }) => {
      if (p.type <= 2) this.host.notify(t("lsp.status.serverMessage", { server: this.def.name, message: p.message }));
      this.host.log(p.message);
    });
    c.onNotification("window/logMessage", (p: { message: string }) => this.host.log(p.message));
    c.onNotification("$/progress", (p: { token: string | number; value: any }) => {
      const v = p.value ?? {};
      if (v.kind === "end") this.progress.delete(p.token);
      else {
        const prev = this.progress.get(p.token) ?? "";
        const title = v.title ?? prev.split(" · ")[0] ?? "";
        const pct = typeof v.percentage === "number" ? ` ${t("lsp.status.percent", { n: v.percentage })}` : "";
        this.progress.set(p.token, [title, v.message].filter(Boolean).join(" · ") + pct);
      }
      this.setStatus({ progress: [...this.progress.values()].pop() });
    });
    // jdtls : état du démarrage (« Starting », « Ready »…).
    c.onNotification("language/status", (p: { type: string; message: string }) => {
      this.setStatus({ progress: p.type === "Started" || p.type === "ServiceReady" ? undefined : p.message });
    });

    c.onRequest("workspace/configuration", (p: { items: Array<{ section?: string }> }) => p.items.map(() => ({})));
    c.onRequest("workspace/workspaceFolders", () => [
      { uri: cv.pathToUri(this.host.root), name: this.host.root.split("/").pop() },
    ]);
    c.onRequest("window/workDoneProgress/create", () => null);
    c.onRequest("window/showMessageRequest", (p: { message: string }) => {
      this.host.notify(t("lsp.status.serverMessage", { server: this.def.name, message: p.message }));
      return null;
    });
    c.onRequest("window/showDocument", (p: { uri: string; selection?: cv.LspRange }) => {
      this.host.openAt(cv.uriToPath(p.uri), p.selection ? cv.fromRange(p.selection) : undefined);
      return { success: true };
    });
    c.onRequest(
      "client/registerCapability",
      (p: { registrations: Array<{ method: string; registerOptions?: any }> }) => {
        for (const r of p.registrations) {
          if (r.method === "workspace/didChangeWatchedFiles") {
            for (const w of r.registerOptions?.watchers ?? []) {
              const glob = typeof w.globPattern === "string" ? w.globPattern : w.globPattern?.pattern;
              if (glob) this.watchers.push(globToRegExp(glob));
            }
          }
        }
        return null;
      },
    );
    c.onRequest("client/unregisterCapability", () => null);
    for (const refresh of [
      "workspace/semanticTokens/refresh",
      "workspace/inlayHint/refresh",
      "workspace/codeLens/refresh",
      "workspace/diagnostic/refresh",
    ]) {
      c.onRequest(refresh, () => null);
    }
    c.onRequest("workspace/applyEdit", async (p: { edit: cv.LspWorkspaceEdit }) => {
      const rest = await this.applyOutsideTabs(p.edit);
      const edits = cv.fromWorkspaceEdit(rest).edits as monaco.languages.IWorkspaceTextEdit[];
      for (const e of edits) {
        const model = monaco.editor.getModel(e.resource);
        model?.pushEditOperations([], [{ range: e.textEdit.range, text: e.textEdit.text }], () => null);
      }
      return { applied: true };
    });
  }

  /**
   * Les fichiers non ouverts dans un onglet sont modifiés directement sur disque (sinon les
   * modifications resteraient dans des modèles invisibles, jamais enregistrés). Renvoie le
   * reste de l'édition, à appliquer aux onglets ouverts.
   */
  private async applyOutsideTabs(edit: cv.LspWorkspaceEdit | null | undefined): Promise<cv.LspWorkspaceEdit> {
    const byPath = new Map<string, cv.LspTextEdit[]>();
    const add = (uri: string, list: cv.LspTextEdit[]) => {
      const path = cv.uriToPath(uri);
      byPath.set(path, [...(byPath.get(path) ?? []), ...list]);
    };
    for (const [uri, list] of Object.entries(edit?.changes ?? {})) add(uri, list);
    for (const ch of edit?.documentChanges ?? []) if ("textDocument" in ch) add(ch.textDocument.uri, ch.edits);

    const rest: Record<string, cv.LspTextEdit[]> = {};
    for (const [path, list] of byPath) {
      if (this.host.isOpenInTab(path)) {
        rest[cv.pathToUri(path)] = list;
        continue;
      }
      const text = await this.host.readFile(path);
      if (text === null) continue;
      // Un éventuel modèle caché (aperçu de définition) sera rechargé par le watcher.
      await this.host.writeFile(path, applyTextEdits(text, list));
    }
    return { changes: rest };
  }

  // -------------------------------------------------------------------------
  // Fournisseurs Monaco
  // -------------------------------------------------------------------------

  private doc(model: monaco.editor.ITextModel) {
    return { uri: cv.pathToUri(model.uri.path) };
  }

  private req<T = any>(method: string, params: unknown, token?: CancellationToken): Promise<T> {
    return this.conn.request<T>(method, params, token).catch((e) => {
      this.host.log(`${method} : ${e}`);
      return null as T;
    });
  }

  /** Crée les modèles des fichiers cibles (nécessaire à l'aperçu « peek » de Monaco). */
  private async withModels<T extends { uri: monaco.Uri }>(locs: T[]): Promise<T[]> {
    const paths = [...new Set(locs.map((l) => l.uri.path))].slice(0, 30);
    await Promise.all(paths.map((p) => this.host.ensureModel(p)));
    return locs;
  }

  private registerProviders() {
    const caps = this.caps;
    const L = monaco.languages;
    const reg = (d: monaco.IDisposable) => this.disposables.push(d);

    reg(
      monaco.editor.registerCommand(this.commandId, (_accessor, cmd: { command: string; arguments?: unknown[] }) =>
        this.req("workspace/executeCommand", { command: cmd.command, arguments: cmd.arguments }),
      ),
    );
    const toCommand = (cmd?: {
      title: string;
      command: string;
      arguments?: unknown[];
    }): monaco.languages.Command | undefined =>
      cmd ? { id: this.commandId, title: cmd.title, arguments: [cmd] } : undefined;

    for (const lang of this.def.monaco) {
      if (caps.completionProvider) {
        reg(
          L.registerCompletionItemProvider(lang, {
            triggerCharacters: caps.completionProvider.triggerCharacters,
            provideCompletionItems: async (model, position, context, token) => {
              const result = await this.req(
                "textDocument/completion",
                {
                  textDocument: this.doc(model),
                  position: cv.toPosition(position),
                  context: { triggerKind: context.triggerKind + 1, triggerCharacter: context.triggerCharacter },
                },
                token,
              );
              if (!result) return { suggestions: [] };
              const items: any[] = Array.isArray(result) ? result : (result.items ?? []);
              const defaults = Array.isArray(result) ? {} : (result.itemDefaults ?? {});
              const word = model.getWordUntilPosition(position);
              const wordRange = new monaco.Range(
                position.lineNumber,
                word.startColumn,
                position.lineNumber,
                word.endColumn,
              );
              const suggestions = items.map((item): monaco.languages.CompletionItem => {
                let range: monaco.IRange | monaco.languages.CompletionItemRanges = wordRange;
                let text: string = item.insertText ?? item.label;
                const te = item.textEdit;
                if (te) {
                  text = te.newText;
                  range =
                    "range" in te
                      ? cv.fromRange(te.range)
                      : { insert: cv.fromRange(te.insert), replace: cv.fromRange(te.replace) };
                } else if (defaults.editRange) {
                  const er = defaults.editRange;
                  text = item.textEditText ?? item.insertText ?? item.label;
                  range =
                    "start" in er
                      ? cv.fromRange(er)
                      : { insert: cv.fromRange(er.insert), replace: cv.fromRange(er.replace) };
                }
                const snippet = (item.insertTextFormat ?? defaults.insertTextFormat) === 2;
                const completion: monaco.languages.CompletionItem & { _lsp?: unknown } = {
                  label: item.labelDetails
                    ? {
                        label: item.label,
                        detail: item.labelDetails.detail,
                        description: item.labelDetails.description,
                      }
                    : item.label,
                  kind: cv.fromCompletionKind(item.kind),
                  detail: item.detail,
                  documentation: cv.fromMarkup(item.documentation),
                  sortText: item.sortText,
                  filterText: item.filterText,
                  preselect: item.preselect,
                  insertText: text,
                  insertTextRules: snippet ? L.CompletionItemInsertTextRule.InsertAsSnippet : undefined,
                  range,
                  commitCharacters: item.commitCharacters ?? defaults.commitCharacters,
                  additionalTextEdits: item.additionalTextEdits?.map((e: cv.LspTextEdit) => ({
                    range: cv.fromRange(e.range),
                    text: e.newText,
                  })),
                  tags: item.tags?.includes(1) || item.deprecated ? [L.CompletionItemTag.Deprecated] : undefined,
                  command: toCommand(item.command),
                };
                completion._lsp = item;
                return completion;
              });
              return { suggestions, incomplete: !Array.isArray(result) && !!result.isIncomplete };
            },
            resolveCompletionItem: caps.completionProvider.resolveProvider
              ? async (item: monaco.languages.CompletionItem & { _lsp?: any }, token) => {
                  const r = await this.req("completionItem/resolve", item._lsp, token);
                  if (!r) return item;
                  return {
                    ...item,
                    detail: r.detail ?? item.detail,
                    documentation: cv.fromMarkup(r.documentation) ?? item.documentation,
                    additionalTextEdits:
                      r.additionalTextEdits?.map((e: cv.LspTextEdit) => ({
                        range: cv.fromRange(e.range),
                        text: e.newText,
                      })) ?? item.additionalTextEdits,
                  };
                }
              : undefined,
          }),
        );
      }

      if (caps.hoverProvider) {
        reg(
          L.registerHoverProvider(lang, {
            provideHover: async (model, position, token) => {
              const r = await this.req(
                "textDocument/hover",
                { textDocument: this.doc(model), position: cv.toPosition(position) },
                token,
              );
              if (!r?.contents) return null;
              const contents = (Array.isArray(r.contents) ? r.contents : [r.contents])
                .map(cv.fromMarkup)
                .filter(Boolean) as monaco.IMarkdownString[];
              return { contents, range: r.range ? cv.fromRange(r.range) : undefined };
            },
          }),
        );
      }

      if (caps.signatureHelpProvider) {
        reg(
          L.registerSignatureHelpProvider(lang, {
            signatureHelpTriggerCharacters: caps.signatureHelpProvider.triggerCharacters,
            signatureHelpRetriggerCharacters: caps.signatureHelpProvider.retriggerCharacters,
            provideSignatureHelp: async (model, position, token) => {
              const r = await this.req(
                "textDocument/signatureHelp",
                { textDocument: this.doc(model), position: cv.toPosition(position) },
                token,
              );
              if (!r?.signatures?.length) return null;
              return {
                value: {
                  activeSignature: r.activeSignature ?? 0,
                  activeParameter: r.signatures[r.activeSignature ?? 0]?.activeParameter ?? r.activeParameter ?? 0,
                  signatures: r.signatures.map((s: any) => ({
                    label: s.label,
                    documentation: cv.fromMarkup(s.documentation),
                    parameters: (s.parameters ?? []).map((p: any) => ({
                      label: p.label,
                      documentation: cv.fromMarkup(p.documentation),
                    })),
                  })),
                },
                dispose: () => {},
              };
            },
          }),
        );
      }

      const locationProvider =
        (method: string) =>
        async (model: monaco.editor.ITextModel, position: monaco.Position, token: CancellationToken) => {
          const r = await this.req(method, { textDocument: this.doc(model), position: cv.toPosition(position) }, token);
          return this.withModels(cv.fromLocations(r));
        };
      if (caps.definitionProvider)
        reg(L.registerDefinitionProvider(lang, { provideDefinition: locationProvider("textDocument/definition") }));
      if (caps.declarationProvider)
        reg(L.registerDeclarationProvider(lang, { provideDeclaration: locationProvider("textDocument/declaration") }));
      if (caps.typeDefinitionProvider)
        reg(
          L.registerTypeDefinitionProvider(lang, {
            provideTypeDefinition: locationProvider("textDocument/typeDefinition"),
          }),
        );
      if (caps.implementationProvider)
        reg(
          L.registerImplementationProvider(lang, {
            provideImplementation: locationProvider("textDocument/implementation"),
          }),
        );

      if (caps.referencesProvider) {
        reg(
          L.registerReferenceProvider(lang, {
            provideReferences: async (model, position, context, token) => {
              const r = await this.req(
                "textDocument/references",
                {
                  textDocument: this.doc(model),
                  position: cv.toPosition(position),
                  context: { includeDeclaration: context.includeDeclaration },
                },
                token,
              );
              return this.withModels(cv.fromLocations(r));
            },
          }),
        );
      }

      if (caps.documentHighlightProvider) {
        reg(
          L.registerDocumentHighlightProvider(lang, {
            provideDocumentHighlights: async (model, position, token) => {
              const r = await this.req(
                "textDocument/documentHighlight",
                { textDocument: this.doc(model), position: cv.toPosition(position) },
                token,
              );
              return (r ?? []).map((h: any) => ({ range: cv.fromRange(h.range), kind: (h.kind ?? 1) - 1 }));
            },
          }),
        );
      }

      if (caps.documentSymbolProvider) {
        reg(
          L.registerDocumentSymbolProvider(lang, {
            displayName: this.def.name,
            provideDocumentSymbols: async (model, token) => {
              const r = await this.req("textDocument/documentSymbol", { textDocument: this.doc(model) }, token);
              const toSymbol = (s: any): monaco.languages.DocumentSymbol => {
                const range = cv.fromRange(s.range ?? s.location.range);
                return {
                  name: s.name,
                  detail: s.detail ?? "",
                  kind: cv.fromSymbolKind(s.kind),
                  tags: s.tags?.includes(1) ? [L.SymbolTag.Deprecated] : [],
                  range,
                  selectionRange: s.selectionRange ? cv.fromRange(s.selectionRange) : range,
                  children: s.children?.map(toSymbol),
                  containerName: s.containerName,
                };
              };
              return (r ?? []).map(toSymbol);
            },
          }),
        );
      }

      const formatOptions = (o: monaco.languages.FormattingOptions) => ({
        tabSize: o.tabSize,
        insertSpaces: o.insertSpaces,
      });
      const toEdits = (r: cv.LspTextEdit[] | null) =>
        (r ?? []).map((e) => ({ range: cv.fromRange(e.range), text: e.newText }));
      if (caps.documentFormattingProvider) {
        reg(
          L.registerDocumentFormattingEditProvider(lang, {
            displayName: this.def.name,
            provideDocumentFormattingEdits: async (model, options, token) =>
              toEdits(
                await this.req(
                  "textDocument/formatting",
                  { textDocument: this.doc(model), options: formatOptions(options) },
                  token,
                ),
              ),
          }),
        );
      }
      if (caps.documentRangeFormattingProvider) {
        reg(
          L.registerDocumentRangeFormattingEditProvider(lang, {
            displayName: this.def.name,
            provideDocumentRangeFormattingEdits: async (model, range, options, token) =>
              toEdits(
                await this.req(
                  "textDocument/rangeFormatting",
                  { textDocument: this.doc(model), range: cv.toRange(range), options: formatOptions(options) },
                  token,
                ),
              ),
          }),
        );
      }

      if (caps.renameProvider) {
        reg(
          L.registerRenameProvider(lang, {
            provideRenameEdits: async (model, position, newName, token) => {
              const r = await this.req(
                "textDocument/rename",
                { textDocument: this.doc(model), position: cv.toPosition(position), newName },
                token,
              );
              if (!r) return { edits: [], rejectReason: t("lsp.rename.impossible") };
              return cv.fromWorkspaceEdit(await this.applyOutsideTabs(r));
            },
            resolveRenameLocation:
              typeof caps.renameProvider === "object" && caps.renameProvider.prepareProvider
                ? async (model, position, token) => {
                    const r = await this.req(
                      "textDocument/prepareRename",
                      { textDocument: this.doc(model), position: cv.toPosition(position) },
                      token,
                    );
                    if (!r)
                      return { range: new monaco.Range(1, 1, 1, 1), text: "", rejectReason: t("lsp.rename.nothing") };
                    if ("start" in r) return { range: cv.fromRange(r), text: model.getValueInRange(cv.fromRange(r)) };
                    if (r.range)
                      return {
                        range: cv.fromRange(r.range),
                        text: r.placeholder ?? model.getValueInRange(cv.fromRange(r.range)),
                      };
                    const word = model.getWordAtPosition(position);
                    return word
                      ? {
                          range: new monaco.Range(
                            position.lineNumber,
                            word.startColumn,
                            position.lineNumber,
                            word.endColumn,
                          ),
                          text: word.word,
                        }
                      : { range: new monaco.Range(1, 1, 1, 1), text: "", rejectReason: t("lsp.rename.nothing") };
                  }
                : undefined,
          }),
        );
      }

      if (caps.codeActionProvider) {
        const resolvable = typeof caps.codeActionProvider === "object" && caps.codeActionProvider.resolveProvider;
        reg(
          L.registerCodeActionProvider(lang, {
            provideCodeActions: async (model, range, context, token) => {
              const lspRange = cv.toRange(range);
              const diagnostics = (this.diagnostics.get(model.uri.path) ?? []).filter(
                (d) => !(d.range.end.line < lspRange.start.line || d.range.start.line > lspRange.end.line),
              );
              const r = await this.req(
                "textDocument/codeAction",
                {
                  textDocument: this.doc(model),
                  range: lspRange,
                  context: { diagnostics, only: context.only ? [context.only] : undefined },
                },
                token,
              );
              const actions: monaco.languages.CodeAction[] = [];
              for (const a of r ?? []) {
                if (typeof a.command === "string") {
                  actions.push({ title: a.title, command: toCommand(a) });
                  continue;
                }
                const action: monaco.languages.CodeAction & { _lsp?: unknown } = {
                  title: a.title,
                  kind: a.kind,
                  isPreferred: a.isPreferred,
                  diagnostics: a.diagnostics?.map(cv.toMarker),
                  disabled: a.disabled?.reason,
                  edit: a.edit ? cv.fromWorkspaceEdit(await this.applyOutsideTabsLazily(a.edit)) : undefined,
                  command: toCommand(a.command),
                };
                action._lsp = a;
                actions.push(action);
              }
              return { actions, dispose: () => {} };
            },
            resolveCodeAction: resolvable
              ? async (action: monaco.languages.CodeAction & { _lsp?: any }, token) => {
                  if (action.edit || !action._lsp) return action;
                  const r = await this.req("codeAction/resolve", action._lsp, token);
                  return r?.edit
                    ? { ...action, edit: cv.fromWorkspaceEdit(await this.applyOutsideTabsLazily(r.edit)) }
                    : action;
                }
              : undefined,
          }),
        );
      }
    }
  }

  /**
   * Les actions de code sont proposées avant d'être choisies : on ne touche pas au disque
   * à ce stade. Les fichiers hors onglet sont donc ouverts en modèles cachés, que Monaco
   * modifiera si l'action est appliquée (cas rare : la plupart des correctifs sont locaux).
   */
  private async applyOutsideTabsLazily(edit: cv.LspWorkspaceEdit): Promise<cv.LspWorkspaceEdit> {
    const uris = [
      ...Object.keys(edit.changes ?? {}),
      ...(edit.documentChanges ?? []).flatMap((c) => ("textDocument" in c ? [c.textDocument.uri] : [])),
    ];
    await Promise.all([...new Set(uris)].map((u) => this.host.ensureModel(cv.uriToPath(u))));
    return edit;
  }
}

const CLIENT_CAPABILITIES = {
  general: { positionEncodings: ["utf-16"] },
  window: {
    workDoneProgress: true,
    showMessage: { messageActionItem: { additionalPropertiesSupport: false } },
    showDocument: { support: true },
  },
  workspace: {
    applyEdit: true,
    workspaceEdit: { documentChanges: true },
    configuration: true,
    workspaceFolders: true,
    didChangeConfiguration: { dynamicRegistration: false },
    didChangeWatchedFiles: { dynamicRegistration: true, relativePatternSupport: false },
    executeCommand: { dynamicRegistration: false },
    symbol: { dynamicRegistration: false },
    diagnostics: { refreshSupport: true },
  },
  textDocument: {
    synchronization: { dynamicRegistration: false, didSave: true, willSave: false, willSaveWaitUntil: false },
    completion: {
      dynamicRegistration: false,
      contextSupport: true,
      completionItem: {
        snippetSupport: true,
        commitCharactersSupport: true,
        documentationFormat: ["markdown", "plaintext"],
        deprecatedSupport: true,
        preselectSupport: true,
        tagSupport: { valueSet: [1] },
        insertReplaceSupport: true,
        labelDetailsSupport: true,
        resolveSupport: { properties: ["documentation", "detail", "additionalTextEdits"] },
      },
      completionList: { itemDefaults: ["commitCharacters", "editRange", "insertTextFormat"] },
    },
    hover: { dynamicRegistration: false, contentFormat: ["markdown", "plaintext"] },
    signatureHelp: {
      dynamicRegistration: false,
      signatureInformation: {
        documentationFormat: ["markdown", "plaintext"],
        parameterInformation: { labelOffsetSupport: true },
        activeParameterSupport: true,
      },
    },
    definition: { dynamicRegistration: false, linkSupport: true },
    declaration: { dynamicRegistration: false, linkSupport: true },
    typeDefinition: { dynamicRegistration: false, linkSupport: true },
    implementation: { dynamicRegistration: false, linkSupport: true },
    references: { dynamicRegistration: false },
    documentHighlight: { dynamicRegistration: false },
    documentSymbol: { dynamicRegistration: false, hierarchicalDocumentSymbolSupport: true },
    formatting: { dynamicRegistration: false },
    rangeFormatting: { dynamicRegistration: false },
    rename: { dynamicRegistration: false, prepareSupport: true },
    codeAction: {
      dynamicRegistration: false,
      isPreferredSupport: true,
      disabledSupport: true,
      resolveSupport: { properties: ["edit"] },
      codeActionLiteralSupport: {
        codeActionKind: {
          valueSet: [
            "",
            "quickfix",
            "refactor",
            "refactor.extract",
            "refactor.inline",
            "refactor.rewrite",
            "source",
            "source.organizeImports",
          ],
        },
      },
    },
    publishDiagnostics: { relatedInformation: false, tagSupport: { valueSet: [1, 2] }, versionSupport: false },
    diagnostic: { dynamicRegistration: false, relatedDocumentSupport: false },
  },
};

/**
 * Identifiant de langage LSP d'un document : celui du serveur, sauf pour TypeScript et
 * JavaScript, où il dit au serveur si le fichier contient du JSX (sinon `.tsx` est en erreur).
 */
export function documentLanguageId(def: LanguageDef, path: string): string {
  if (def.id !== "typescript") return def.id;
  const ext = path.slice(path.lastIndexOf(".") + 1).toLowerCase();
  if (ext === "tsx") return "typescriptreact";
  if (ext === "jsx") return "javascriptreact";
  if (ext === "js" || ext === "mjs" || ext === "cjs") return "javascript";
  return "typescript";
}
