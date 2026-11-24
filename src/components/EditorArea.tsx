import { createEffect, createSignal, For, Match, on, onCleanup, onMount, Show, Switch } from "solid-js";
import { debug } from "../lib/debug/session";
import { breakpoints, toggleBreakpoint } from "../lib/debug/breakpoints";
import { installConflictSupport } from "../lib/conflictEditor";
import MergeView from "./MergeView";
import MediaView from "./MediaView";
import { mediaKind } from "../lib/media";
import { isMarkdown, markdownMode, type MarkdownMode, setMarkdownMode } from "../lib/markdownPreview";
import MarkdownPreview from "./MarkdownPreview";
import { showFileHistory } from "./History";
import { hunkExcluded, revertHunk, toggleHunk } from "../lib/git";
import { BLAME_WIDTH, blameDecorations, blamed, loadBlame, setBlamed, toggleBlame } from "../lib/blame";
import { keyOf, type CommandId } from "../lib/keymap";
import { api, basename, type FileContent, type Hunk } from "../lib/api";
import { discardAndReload, docState, getViewState, openDocument, saveViewState, setDocState } from "../lib/documents";
import { locale, t } from "../lib/i18n";
import { editorOptions, monaco } from "../lib/monaco";
import { isDotenvFile } from "../lib/languages/dotenv";
import { conversationTitle, mentionInClaude } from "../lib/conversations";
import { taskById } from "../lib/tasks";
import { graphIdOf, graphs } from "../lib/orchestrator";
import { graphTabState } from "../lib/graphTabStatus";
import GraphView from "./GraphView";
import WebPage from "./WebPage";
import { webIdOf, webPage, webTitle } from "../lib/browser";
import {
  changeByPath,
  gitRootFor,
  moveItem,
  notify,
  reportError,
  setState,
  shortcutLabel,
  state,
  type Tab,
} from "../lib/store";
import {
  activeTab,
  closeTab,
  closeTabs,
  editorFocusRequest,
  openDiff,
  openFile,
  revealInTree,
  setRevealHandler,
  setSelectionProvider,
  tabsBeside,
  takePendingReveal,
  unmodifiedTabs,
} from "../lib/tabs";
import { LspBanner, LspStatusChip } from "./LspStatus";
import { activateFor, consumeUserIntent } from "../lib/lsp/manager";
import { startTabDrag } from "../lib/drag";
import FileIcon from "./FileIcon";
import { type MenuItem, showContextMenu } from "./ContextMenu";
import { renameSymbol } from "../lib/refactor/commands";
import { copyText } from "../lib/clipboard";
import {
  Claude,
  CircleCheck,
  CircleX,
  CodeXml,
  Columns2,
  Diff,
  Eye,
  GitFork,
  Globe,
  LoaderCircle,
  Pause,
  TriangleAlert,
  Workflow,
} from "./Icon";
import { fromUriPath } from "../lib/platform";

/**
 * État d'un graphe pour son onglet : le graphe chargé (nœuds à jour) s'il l'est, sinon le résumé
 * de la liste (statut seul).
 */
function graphStateOf(id: number) {
  return graphTabState(
    graphs[id]?.graph.status ?? state.graphs.find((g) => g.id === id)?.status,
    graphs[id]?.graph.nodes,
  );
}

/** Infobulle de l'onglet d'un graphe : son identifiant (celui du MCP), son titre et son état. */
function graphTabTitle(path: string) {
  const id = graphIdOf(path);
  const base = `#${id} ${state.graphs.find((g) => g.id === id)?.title ?? ""}`.trim();
  const s = graphStateOf(id);
  return s === "none" ? base : `${base} : ${t(`orchestrator.tabState.${s}`)}`;
}

/** Icône d'état devant le titre d'un onglet de graphe (rien pour un brouillon sans activité). */
function GraphStateIcon(props: { id: number }) {
  const s = () => graphStateOf(props.id);
  return (
    <Show when={s() !== "none"}>
      <span class={`tab-state tab-state-${s()}`} aria-hidden="true">
        <Switch>
          <Match when={s() === "running"}>
            <LoaderCircle size={12} />
          </Match>
          <Match when={s() === "decision"}>
            <TriangleAlert size={12} />
          </Match>
          <Match when={s() === "paused"}>
            <Pause size={12} />
          </Match>
          <Match when={s() === "cancelled"}>
            <CircleX size={12} />
          </Match>
          <Match when={s() === "done"}>
            <CircleCheck size={12} />
          </Match>
        </Switch>
      </span>
    </Show>
  );
}

function languageFor(path: string): string {
  const name = basename(path).toLowerCase();
  // .env, .env.* et *.env : les extensions de Monaco ne couvrent pas `.env.local`.
  if (isDotenvFile(name)) return "dotenv";
  const lang = monaco.languages
    .getLanguages()
    .find((l) => l.filenames?.some((f) => f.toLowerCase() === name) || l.extensions?.some((e) => name.endsWith(e)));
  return lang?.id ?? "plaintext";
}

function textOf(content: FileContent | null): string | null {
  if (!content) return "";
  return content.kind === "text" ? content.content : null;
}

type Placeholder = { kind: "none" } | { kind: "message"; text: string };

/** Raccourcis rappelés quand aucun onglet n'est ouvert. */
const WELCOME_KEYS: [CommandId, string][] = [
  ["view.files", "editor.shortcuts.explorer"],
  ["view.claude", "common.views.claude"],
  ["view.terminal", "common.views.terminal"],
  ["file.save", "common.actions.save"],
  ["tab.close", "editor.shortcuts.closeTab"],
  ["file.quickOpen", "editor.shortcuts.findFile"],
  ["symbol.search", "editor.shortcuts.findSymbol"],
  ["symbol.file", "prefs.keys.cmd.symbol.file"],
  ["search.files", "editor.shortcuts.findInFiles"],
  ["palette", "editor.shortcuts.commandPalette"],
  ["claude.new", "editor.shortcuts.newConversation"],
  ["terminal.new", "editor.shortcuts.newTerminal"],
  ["app.preferences", "editor.shortcuts.preferences"],
];

/** Modes d'affichage d'un fichier Markdown, dans l'ordre du sélecteur. */
const MD_MODES: [MarkdownMode, typeof CodeXml][] = [
  ["source", CodeXml],
  ["split", Columns2],
  ["preview", Eye],
];

export default function EditorArea() {
  let editorHost!: HTMLDivElement;
  let diffHost!: HTMLDivElement;
  let editor: monaco.editor.IStandaloneCodeEditor;
  let diff: monaco.editor.IStandaloneDiffEditor;
  /** Fichier affiché dans l'éditeur simple (pour mémoriser curseur/scroll en changeant d'onglet). */
  let shownPath: string | null = null;
  /** Par onglet de diff : côté « original » (HEAD ou avant la conversation), et modèle vide
   *  pour le côté « modifié » quand le fichier n'existe plus. */
  const originalModels = new Map<string, monaco.editor.ITextModel>();
  const emptyModels = new Map<string, monaco.editor.ITextModel>();

  const [mode, setMode] = createSignal<"editor" | "diff" | "graph" | "merge" | "web" | "media" | "none">("none");
  /** Présentation d'un fichier Markdown : source, scindée (source et aperçu) ou aperçu seul. */
  const mdView = (): MarkdownMode => {
    const path = shown();
    return mode() === "editor" && path && isMarkdown(path) ? markdownMode() : "source";
  };
  /** Fichier de l'éditeur simple, suivi pour les annotations (blame). */
  const [shown, setShown] = createSignal<string | null>(null);
  /** Fichier du diff de travail (HEAD / disque) : ses blocs se choisissent pour le commit. */
  const [diffFile, setDiffFile] = createSignal<string | null>(null);
  const [hunks, setHunks] = createSignal<Hunk[]>([]);
  /** Ligne du côté modifié où s'affiche la case d'un bloc. */
  const hunkLine = (h: Hunk) => Math.max(1, h.newStart);
  const [placeholder, setPlaceholder] = createSignal<Placeholder>({ kind: "none" });

  onMount(() => {
    editor = monaco.editor.create(editorHost, { ...editorOptions(), model: null, glyphMargin: true });
    installConflictSupport();
    diff = monaco.editor.createDiffEditor(diffHost, {
      ...editorOptions(),
      glyphMargin: true,
      originalEditable: false,
      renderSideBySide: true,
      ignoreTrimWhitespace: false,
      renderOverviewRuler: true,
    });
    addClaudeAction(editor);
    addClaudeAction(diff);
    addRenameAction(editor);
    // Analyse « à la demande » : un clic ou une frappe dans un fichier l'active (et la garde éveillée).
    for (const ed of [editor, diff.getModifiedEditor()]) {
      const touch = (what: string) => () =>
        activateFor(ed.getModel()?.uri.scheme === "file" ? ed.getModel()!.getLanguageId() : undefined, what);
      ed.onMouseDown(touch("editorClick"));
      ed.onKeyDown(touch("editorKey"));
    }
    // Fichier déjà affiché : on déplace simplement le curseur.
    setRevealHandler((path, range) => {
      if (mode() !== "editor" || shownPath !== path) return false;
      revealRange(range);
      editor.focus();
      return true;
    });
    onCleanup(() => setRevealHandler(null));
    setSelectionProvider(() => {
      const ed = mode() === "diff" ? diff.getModifiedEditor() : mode() === "editor" ? editor : null;
      const sel = ed?.getSelection();
      return sel && ed?.getModel() ? ed.getModel()!.getValueInRange(sel) : "";
    });
    onCleanup(() => setSelectionProvider(null));

    createEffect(
      on(
        editorFocusRequest,
        () =>
          requestAnimationFrame(() => {
            if (mode() === "editor") editor.focus();
            else if (mode() === "diff") diff.getModifiedEditor().focus();
          }),
        { defer: true },
      ),
    );

    // Éditeur réaffiché (fichier ouvert alors qu'il était masqué) : on lui rend le focus.
    createEffect(
      on(
        () => state.layout.showCenter,
        (shown) => {
          if (!shown) return;
          requestAnimationFrame(() => {
            const ed = mode() === "diff" ? diff.getModifiedEditor() : mode() === "editor" ? editor : null;
            ed?.layout();
            ed?.focus();
          });
        },
        { defer: true },
      ),
    );

    // Annotations Git du fichier affiché : rechargées après chaque changement Git ou
    // enregistrement, retirées en quittant le fichier.
    const blameDecos = editor.createDecorationsCollection();
    let blameRun = 0;
    createEffect(
      on(
        () => {
          const path = mode() === "editor" ? shown() : null;
          return [path, path && blamed[path], state.gitRevision, path && docState.dirty[path]] as const;
        },
        async ([path, on]) => {
          const run = ++blameRun;
          if (!path || !on) {
            blameDecos.clear();
            editor.updateOptions({ lineDecorationsWidth: 10 });
            return;
          }
          try {
            const blame = await loadBlame(path);
            if (run !== blameRun || !blame) return;
            editor.updateOptions({ lineDecorationsWidth: BLAME_WIDTH });
            blameDecos.set(blameDecorations(blame));
          } catch (e) {
            setBlamed(path, undefined);
            reportError(e);
          }
        },
      ),
    );

    // Débogage : points d'arrêt (clic dans la marge) et ligne où le programme est arrêté.
    const debugDecos = editor.createDecorationsCollection();
    createEffect(() => {
      const path = mode() === "editor" ? shown() : null;
      const lines = path ? (breakpoints[path] ?? []) : [];
      const here = path && debug.current?.path === path ? debug.current.line : null;
      debugDecos.set([
        ...lines.map((line) => ({
          range: { startLineNumber: line, startColumn: 1, endLineNumber: line, endColumn: 1 },
          options: { glyphMarginClassName: "breakpoint-glyph", stickiness: 1 },
        })),
        ...(here
          ? [
              {
                range: { startLineNumber: here, startColumn: 1, endLineNumber: here, endColumn: 1 },
                options: {
                  isWholeLine: true,
                  className: "debug-current-line",
                  glyphMarginClassName: "debug-current-glyph",
                },
              },
            ]
          : []),
      ]);
    });
    editor.onMouseDown((e) => {
      const path = shown();
      const t = e.target.type;
      if (
        !path ||
        mode() !== "editor" ||
        (t !== monaco.editor.MouseTargetType.GUTTER_GLYPH_MARGIN &&
          t !== monaco.editor.MouseTargetType.GUTTER_LINE_DECORATIONS)
      )
        return;
      const line = e.target.position?.lineNumber;
      if (line) toggleBreakpoint(path, line);
    });

    // Blocs du diff de travail : une case par bloc dans la marge (inclus / écarté du commit),
    // « Annuler ce bloc » au clic droit.
    const modifiedEditor = diff.getModifiedEditor();
    const hunkDecos = modifiedEditor.createDecorationsCollection();
    let hunkRun = 0;
    createEffect(
      on(
        () => [mode() === "diff" ? diffFile() : null, state.gitRevision] as const,
        async ([path]) => {
          const run = ++hunkRun;
          if (!path) return setHunks([]);
          const root = gitRootFor(path);
          const list = root ? await api.gitHunks(root, path).catch(() => []) : [];
          if (run === hunkRun) setHunks(list);
        },
      ),
    );
    createEffect(() => {
      const path = diffFile();
      hunkDecos.set(
        path && mode() === "diff"
          ? hunks().map((h) => ({
              range: { startLineNumber: hunkLine(h), startColumn: 1, endLineNumber: hunkLine(h), endColumn: 1 },
              options: {
                glyphMarginClassName: `hunk-glyph ${hunkExcluded(path, h) ? "hunk-off" : "hunk-on"}`,
                glyphMarginHoverMessage: {
                  value: hunkExcluded(path, h) ? t("git.hunks.excludedHint") : t("git.hunks.includedHint"),
                },
              },
            }))
          : [],
      );
    });
    modifiedEditor.onMouseDown((e) => {
      const path = diffFile();
      if (!path || e.target.type !== monaco.editor.MouseTargetType.GUTTER_GLYPH_MARGIN) return;
      const line = e.target.position?.lineNumber;
      const h = hunks().find((x) => hunkLine(x) === line);
      if (h) toggleHunk(path, h);
    });
    modifiedEditor.addAction({
      id: "ideuh.revertHunk",
      label: t("git.hunks.revert"),
      contextMenuGroupId: "1_modification",
      contextMenuOrder: 0,
      precondition: undefined,
      run: (ed) => {
        const path = diffFile();
        const line = ed.getPosition()?.lineNumber ?? 0;
        const h = hunks().find((x) =>
          x.newLines ? line >= x.newStart && line < x.newStart + x.newLines : line === hunkLine(x),
        );
        if (path && h) void revertHunk(path, h);
        else notify(t("git.hunks.none"));
      },
    });

    // Réglages modifiés (préférences ou settings.toml) : appliqués à chaud.
    createEffect(
      on(
        () => editorOptions(),
        (opts) => {
          editor.updateOptions(opts);
          diff.updateOptions(opts);
        },
        { defer: true },
      ),
    );
    onCleanup(() => {
      editor.dispose();
      diff.dispose();
      for (const m of [...originalModels.values(), ...emptyModels.values()]) m.dispose();
    });
  });

  function rememberViewState() {
    if (shownPath) saveViewState(shownPath, editor.saveViewState());
  }

  async function showFile(tab: Tab) {
    // Image, vidéo, son : aperçu plutôt que texte.
    if (mediaKind(tab.path)) {
      setPlaceholder({ kind: "none" });
      setMode("media");
      return;
    }
    const model = await openDocument(tab.path);
    if (state.activeTab !== tab.id) return; // L'utilisateur a changé d'onglet pendant le chargement.
    const status = docState.status[tab.path];
    if (!model) {
      setMode("none");
      setPlaceholder({ kind: "message", text: describeStatus(status) });
      return;
    }
    setPlaceholder({ kind: "none" });
    setMode("editor");
    editor.setModel(model);
    const vs = getViewState(tab.path);
    if (vs) editor.restoreViewState(vs);
    shownPath = tab.path;
    setShown(tab.path);
    consumeUserIntent(tab.path, model.getLanguageId());
    const reveal = takePendingReveal(tab.path);
    if (reveal) revealRange(reveal);
    // Un clic dans l'explorateur y laisse le focus (Ctrl+C, Ctrl+V, flèches…).
    if (!document.activeElement?.closest(".tree")) editor.focus();
  }

  function revealRange(range: monaco.IRange) {
    editor.setSelection(range);
    editor.revealRangeInCenterIfOutsideViewport(range, monaco.editor.ScrollType.Smooth);
  }

  /** Contenu de référence : HEAD pour un diff Git, état avant la conversation pour une revue,
   *  parent du commit pour un onglet de commit, base de la tâche pour un onglet de tâche. */
  async function originalModel(tab: Tab): Promise<monaco.editor.ITextModel | null> {
    const root = state.project!.root;
    const worktree = () => {
      if (tab.wt) return tab.wt;
      const task = taskById(tab.task!);
      if (!task) throw new Error(t("editor.taskGone"));
      return task.worktree;
    };
    const content =
      tab.kind === "review"
        ? await api.conversationBaseline(root, tab.conv!, tab.path)
        : tab.kind === "commit"
          ? await api.gitFileAt(gitRootFor(tab.path)!, `${tab.rev}^`, tab.oldPath ?? tab.path)
          : tab.kind === "task"
            ? await api.gitFileAt(worktree(), tab.rev!, tab.oldPath ?? tab.path)
            : await api.gitHeadContent(gitRootFor(tab.path)!, tab.path);
    const scheme = {
      review: "ideuh-before",
      commit: "ideuh-parent",
      task: "ideuh-base",
      diff: "ideuh-head",
      file: "ideuh-head",
      graph: "ideuh-head",
      merge: "ideuh-head",
      web: "ideuh-head",
    }[tab.kind];
    return textModel(originalModels, tab, textOf(content), scheme);
  }

  /** Modèle (créé une fois par onglet) portant un contenu en lecture seule. */
  function textModel(
    map: Map<string, monaco.editor.ITextModel>,
    tab: Tab,
    text: string | null,
    scheme: string,
  ): monaco.editor.ITextModel | null {
    if (text === null) return null;
    let model = map.get(tab.id);
    if (!model) {
      model = monaco.editor.createModel(
        text,
        languageFor(tab.path),
        monaco.Uri.from({ scheme, path: tab.path, query: tab.conv ?? tab.rev ?? "" }),
      );
      map.set(tab.id, model);
    } else if (model.getValue() !== text) {
      model.setValue(text);
    }
    return model;
  }

  /** Onglet de commit : parent / commit, les deux côtés lus dans Git, en lecture seule. */
  async function showCommit(tab: Tab) {
    setPlaceholder({ kind: "none" });
    let original: monaco.editor.ITextModel | null = null;
    let modified: monaco.editor.ITextModel | null = null;
    try {
      const [o, m] = await Promise.all([originalModel(tab), api.gitFileAt(gitRootFor(tab.path)!, tab.rev!, tab.path)]);
      original = o;
      modified = textModel(emptyModels, tab, textOf(m), "ideuh-rev");
    } catch (e) {
      setPlaceholder({ kind: "message", text: String(e) });
    }
    if (state.activeTab !== tab.id) return;
    if (!original || !modified) {
      setMode("none");
      if (placeholder().kind === "none") setPlaceholder({ kind: "message", text: t("editor.diffUnavailable") });
      return;
    }
    setMode("diff");
    diff.setModel({ original, modified });
    diff.getModifiedEditor().updateOptions({ readOnly: true });
  }

  async function showDiff(tab: Tab) {
    setPlaceholder({ kind: "none" });
    const deletedInGit = tab.kind === "diff" && changeByPath().get(tab.path) === "deleted";
    const [original, working] = await Promise.all([
      originalModel(tab).catch((e) => {
        setPlaceholder({ kind: "message", text: String(e) });
        return null;
      }),
      deletedInGit ? Promise.resolve(undefined) : openDocument(tab.path),
    ]);
    if (state.activeTab !== tab.id) return;
    // Revue ou tâche : un fichier supprimé depuis s'affiche contre un côté « modifié » vide.
    const deleted =
      deletedInGit ||
      ((tab.kind === "review" || tab.kind === "task") && !working && docState.status[tab.path]?.kind === "error");
    if (!original || (!deleted && !working)) {
      setMode("none");
      if (placeholder().kind === "none") {
        setPlaceholder({ kind: "message", text: t("editor.diffUnavailable") });
      }
      return;
    }
    let modified = working;
    if (!modified) {
      modified = emptyModels.get(tab.id);
      if (!modified) {
        modified = monaco.editor.createModel(
          "",
          languageFor(tab.path),
          monaco.Uri.from({ scheme: "ideuh-empty", path: tab.path, query: tab.id }),
        );
        emptyModels.set(tab.id, modified);
      }
    }
    setPlaceholder({ kind: "none" });
    setMode("diff");
    consumeUserIntent(tab.path, modified.getLanguageId());
    diff.setModel({ original, modified });
    diff.getModifiedEditor().updateOptions({ readOnly: deleted });
    setDiffFile(tab.kind === "diff" && !deleted && changeByPath().get(tab.path) === "modified" ? tab.path : null);
    diff.getModifiedEditor().focus();
  }

  createEffect(
    on(
      () => state.activeTab,
      () => {
        rememberViewState();
        shownPath = null;
        setDiffFile(null);
        const tab = activeTab();
        if (!tab) {
          editor.setModel(null);
          diff.setModel(null);
          setMode("none");
          setPlaceholder({ kind: "none" });
          return;
        }
        if (tab.kind === "graph" || tab.kind === "merge" || tab.kind === "web") {
          setPlaceholder({ kind: "none" });
          setMode(tab.kind);
          return;
        }
        void (tab.kind === "file" ? showFile(tab) : tab.kind === "commit" ? showCommit(tab) : showDiff(tab));
      },
    ),
  );

  // Après un commit, le contenu HEAD change : on rafraîchit l'original des diffs ouverts.
  createEffect(
    on(
      () => state.gitRevision,
      () => {
        for (const tab of state.tabs) if (tab.kind === "diff" && originalModels.has(tab.id)) void originalModel(tab);
      },
      { defer: true },
    ),
  );

  // Libère les modèles des diffs fermés.
  createEffect(() => {
    const diffTabs = new Set(state.tabs.filter((t) => t.kind !== "file").map((t) => t.id));
    for (const map of [originalModels, emptyModels]) {
      for (const [id, model] of map) {
        if (!diffTabs.has(id)) {
          if (mode() === "diff" && diff.getModel()?.original === model) diff.setModel(null);
          model.dispose();
          map.delete(id);
        }
      }
    }
  });

  /** Langage Monaco du fichier actif (pour l'état du serveur de langage). */
  const activeLanguage = () => {
    const tab = activeTab();
    return tab ? languageFor(tab.path) : undefined;
  };

  const conflictPath = () => {
    const tab = activeTab();
    return tab && docState.conflict[tab.path] ? tab.path : null;
  };

  return (
    <div class="editor-area">
      <div class="bar editor-bar">
        <div class="tab-strip">
          <For each={state.tabs}>
            {(tab, i) => (
              <div
                data-tab
                onPointerDown={(e) =>
                  startTabDrag(e, {
                    label: basename(tab.path),
                    from: i(),
                    onReorder: (from, to) => setState("tabs", (t) => moveItem(t, from, to)),
                  })
                }
                class="tab"
                classList={{
                  active: state.activeTab === tab.id,
                  [`git-${changeByPath().get(tab.path)}`]: !!changeByPath().get(tab.path),
                }}
                onClick={() => {
                  setState("activeTab", tab.id);
                  activateFor(languageFor(tab.path), "tabClick");
                }}
                onMouseDown={(e) => {
                  if (e.button === 1) {
                    e.preventDefault();
                    closeTab(tab.id);
                  }
                }}
                onContextMenu={(e) => tabMenu(e, tab)}
                title={
                  tab.kind === "graph"
                    ? graphTabTitle(tab.path)
                    : tab.kind === "web"
                      ? (webPage(webIdOf(tab.path))?.url ?? tab.path)
                      : tab.path
                }
              >
                <Show when={tab.kind === "diff"}>
                  <span class="tab-diff">±</span>
                </Show>
                <Show when={tab.kind === "commit"}>
                  <span class="tab-commit" title={t("editor.tab.commit", { rev: tab.rev?.slice(0, 7) ?? "" })}>
                    {tab.rev?.slice(0, 7)}
                  </span>
                </Show>
                <Show when={tab.kind === "merge"}>
                  <span class="tab-review" title={t("conflicts.title")}>
                    <Diff size={12} />
                  </span>
                </Show>
                <Show when={tab.kind === "task"}>
                  <span
                    class="tab-review"
                    title={t("editor.tab.task", {
                      title:
                        (tab.task && taskById(tab.task)?.title) ||
                        (state.runs.find((r) => r.worktree === tab.wt)?.branch ?? ""),
                    })}
                  >
                    <GitFork size={12} />
                  </span>
                </Show>
                <Show when={tab.kind === "review"}>
                  <span class="tab-review" title={t("editor.tab.review", { title: conversationTitle(tab.conv!) })}>
                    <Claude size={12} />
                  </span>
                </Show>
                <Show
                  when={tab.kind === "graph"}
                  fallback={
                    <Show
                      when={tab.kind === "web"}
                      fallback={
                        <>
                          <FileIcon path={tab.path} />
                          <span class="tab-name">{basename(tab.path)}</span>
                        </>
                      }
                    >
                      <span class="tab-graph">
                        <Globe size={12} />
                      </span>
                      <span class="tab-name">{webTitle(webIdOf(tab.path))}</span>
                    </Show>
                  }
                >
                  <span class="tab-graph">
                    <Workflow size={12} />
                  </span>
                  <GraphStateIcon id={graphIdOf(tab.path)} />
                  <span class="tab-name">
                    {state.graphs.find((g) => g.id === graphIdOf(tab.path))?.title ?? t("orchestrator.title")}
                  </span>
                </Show>
                <span
                  class="tab-close"
                  classList={{ dirty: !!docState.dirty[tab.path] }}
                  title={t("common.actions.close")}
                  onClick={(e) => {
                    e.stopPropagation();
                    closeTab(tab.id);
                  }}
                />
              </div>
            )}
          </For>
        </div>
        <LspStatusChip language={activeLanguage()} />
      </div>
      <LspBanner language={activeLanguage()} />

      <Show when={conflictPath()}>
        {(path) => (
          <div class="banner">
            {t("editor.conflict.message")}
            <button onClick={() => void discardAndReload(path())}>{t("editor.conflict.reload")}</button>
            <button onClick={() => setDocState("conflict", path(), false)}>{t("editor.conflict.keep")}</button>
          </div>
        )}
      </Show>

      <div class="editor-stack">
        <div
          class="monaco-host"
          ref={editorHost}
          style={{
            display: mode() === "editor" && mdView() !== "preview" ? "block" : "none",
            right: mdView() === "split" ? "50%" : "0",
          }}
        />
        <Show when={mdView() !== "source" && shown()} keyed>
          {(path) => (
            <div class="md-pane" classList={{ split: mdView() === "split" }}>
              <MarkdownPreview path={path} editor={editor} />
            </div>
          )}
        </Show>
        <Show when={mode() === "editor" && shown() && isMarkdown(shown()!)}>
          <div class="md-modes" role="radiogroup">
            <For each={MD_MODES}>
              {([m, Icon]) => (
                <button
                  class="icon-btn"
                  classList={{ on: markdownMode() === m }}
                  title={t(`editor.markdown.${m}`)}
                  onClick={() => setMarkdownMode(m)}
                >
                  <Icon size={14} />
                </button>
              )}
            </For>
          </div>
        </Show>
        <div class="monaco-host" ref={diffHost} style={{ display: mode() === "diff" ? "block" : "none" }} />
        <Show when={mode() === "graph" && activeTab()?.kind === "graph" ? activeTab() : undefined} keyed>
          {(tab) => <GraphView id={graphIdOf(tab.path)} />}
        </Show>
        <Show when={mode() === "web" && activeTab()?.kind === "web" ? activeTab() : undefined} keyed>
          {(tab) => <WebPage id={webIdOf(tab.path)} />}
        </Show>
        <Show when={mode() === "merge" && activeTab()?.kind === "merge" ? activeTab() : undefined} keyed>
          {(tab) => <MergeView path={tab.path} />}
        </Show>
        <Show when={mode() === "media" && activeTab()?.kind === "file" ? activeTab() : undefined} keyed>
          {(tab) => <MediaView path={tab.path} />}
        </Show>
        <Switch>
          <Match when={placeholder().kind === "message"}>
            <div class="editor-placeholder">{(placeholder() as { text: string }).text}</div>
          </Match>
          <Match when={mode() === "none" && !state.tabs.length}>
            <div class="editor-placeholder">
              <div class="shortcuts">
                <For each={WELCOME_KEYS}>
                  {([id, label]) => (
                    <Show when={keyOf(id)}>
                      <div>
                        <For each={shortcutLabel(keyOf(id)).split(/\+(?=.)/)}>
                          {(k, i) => (
                            <>
                              <Show when={i() > 0}>+</Show>
                              <kbd>{k}</kbd>
                            </>
                          )}
                        </For>{" "}
                        {t(label)}
                      </div>
                    </Show>
                  )}
                </For>
              </div>
            </div>
          </Match>
        </Switch>
      </div>
    </div>
  );
}

/** Clic droit sur un onglet de l'éditeur : fermer (lui, les autres, à gauche, à droite…), chemins, navigation. */
function tabMenu(e: MouseEvent, tab: Tab) {
  const root = state.project?.root ?? "";
  const rel = tab.path.startsWith(root + "/") ? tab.path.slice(root.length + 1) : tab.path;
  const changed = changeByPath().get(tab.path);
  const left = tabsBeside(tab.id, "left");
  const right = tabsBeside(tab.id, "right");
  const others = tabsBeside(tab.id, "others");
  const closing: MenuItem[] = [
    { label: t("menu.tabs.close"), hint: shortcutLabel(keyOf("tab.close")), action: () => void closeTab(tab.id) },
    { label: t("menu.tabs.closeOthers"), disabled: !others.length, action: () => void closeTabs(others) },
    { label: t("menu.tabs.closeLeft"), disabled: !left.length, action: () => void closeTabs(left) },
    { label: t("menu.tabs.closeRight"), disabled: !right.length, action: () => void closeTabs(right) },
    {
      label: t("menu.tabs.closeUnmodified"),
      disabled: !unmodifiedTabs().length,
      action: () => void closeTabs(unmodifiedTabs()),
    },
    { label: t("menu.tabs.closeAll"), action: () => void closeTabs(state.tabs.map((x) => x.id)) },
  ];
  // Un graphe n'est pas un fichier : seulement la fermeture.
  if (tab.kind === "graph" || tab.kind === "web") return showContextMenu(e, closing);
  showContextMenu(e, [
    ...closing,
    "separator",
    ...(tab.kind === "file"
      ? changed
        ? [{ label: t("menu.tabs.openDiff"), action: () => openDiff(tab.path) }]
        : []
      : changed !== "deleted"
        ? [{ label: t("menu.tabs.openFile"), action: () => openFile(tab.path) }]
        : []),
    {
      label: t("menu.tabs.revealInTree"),
      disabled: changed === "deleted" || tab.kind === "task",
      action: () => revealInTree(tab.path),
    },
    ...(tab.kind === "task" || !state.git.isRepo
      ? []
      : [{ label: t("history.fileHistoryMenu"), action: () => showFileHistory(tab.path) }]),
    ...(tab.kind === "file" && state.git.isRepo && changed !== "untracked"
      ? [
          {
            label: blamed[tab.path] ? t("blame.hide") : t("blame.show"),
            action: () => toggleBlame(tab.path),
          },
        ]
      : []),
    {
      label: t("menu.tabs.sendToClaude"),
      hint: shortcutLabel("Ctrl+Alt+K"),
      action: () => void mentionInClaude(tab.path),
    },
    "separator",
    { label: t("common.actions.copyPath"), action: () => void copyText(tab.path) },
    { label: t("common.actions.copyRelativePath"), action: () => void copyText(rel) },
  ]);
}

/** Renommer le symbole (F2) : serveur de langage, ou renommage textuel avec aperçu. */
function addRenameAction(ed: monaco.editor.IStandaloneCodeEditor) {
  ed.addAction({
    id: "ideuh.renameSymbol",
    label: t("refactor.renameAction"),
    keybindings: [monaco.KeyCode.F2],
    precondition: "!editorReadonly",
    contextMenuGroupId: "1_modification",
    contextMenuOrder: 1,
    run: (e) => void renameSymbol(e),
  });
}

/**
 * « Envoyer à Claude » (clic droit ou Ctrl+Alt+K) : mentionne le fichier et les lignes
 * sélectionnées dans la session Claude active.
 */
function addClaudeAction(ed: monaco.editor.IStandaloneCodeEditor | monaco.editor.IStandaloneDiffEditor) {
  ed.addAction({
    id: "ideuh.sendToClaude",
    label: t("editor.sendToClaude"),
    keybindings: [monaco.KeyMod.CtrlCmd | monaco.KeyMod.Alt | monaco.KeyCode.KeyK],
    contextMenuGroupId: "navigation",
    contextMenuOrder: 0,
    run: (e: monaco.editor.ICodeEditor) => {
      const model = e.getModel();
      // Côté HEAD ou fichier supprimé du diff : le chemin du modèle reste celui du fichier.
      if (!model) return;
      const sel = e.getSelection();
      let lines: { start: number; end: number } | undefined;
      if (sel && !sel.isEmpty()) {
        // Une sélection qui s'arrête en colonne 1 n'inclut pas vraiment sa dernière ligne.
        const end =
          sel.endColumn === 1 && sel.endLineNumber > sel.startLineNumber ? sel.endLineNumber - 1 : sel.endLineNumber;
        lines = { start: sel.startLineNumber, end };
      }
      void mentionInClaude(fromUriPath(model.uri.path), lines);
    },
  });
}

function describeStatus(status: ReturnType<() => (typeof docState.status)[string]> | undefined): string {
  switch (status?.kind) {
    case "binary":
      return t("editor.binary");
    case "tooLarge":
      return t("editor.tooLarge", {
        size: (status.size / 1024 / 1024).toLocaleString(locale(), {
          minimumFractionDigits: 1,
          maximumFractionDigits: 1,
        }),
      });
    case "error":
      return status.message;
    default:
      return t("editor.loading");
  }
}
