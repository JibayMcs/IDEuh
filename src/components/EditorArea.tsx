import { createEffect, createSignal, For, Match, on, onCleanup, onMount, Show, Switch } from "solid-js";
import { api, basename, type FileContent } from "../lib/api";
import {
  discardAndReload,
  docState,
  getViewState,
  openDocument,
  saveViewState,
  setDocState,
} from "../lib/documents";
import { editorOptions, monaco } from "../lib/monaco";
import { activeTab, changeByPath, closeTab, mentionInClaude, setState, state, type Tab } from "../lib/store";

function languageFor(path: string): string {
  const name = basename(path).toLowerCase();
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

export default function EditorArea() {
  let editorHost!: HTMLDivElement;
  let diffHost!: HTMLDivElement;
  let editor: monaco.editor.IStandaloneCodeEditor;
  let diff: monaco.editor.IStandaloneDiffEditor;
  /** Fichier affiché dans l'éditeur simple (pour mémoriser curseur/scroll en changeant d'onglet). */
  let shownPath: string | null = null;
  /** Côté « original » (HEAD) des diffs ouverts, et modèles vides pour les fichiers supprimés. */
  const headModels = new Map<string, monaco.editor.ITextModel>();
  const emptyModels = new Map<string, monaco.editor.ITextModel>();

  const [mode, setMode] = createSignal<"editor" | "diff" | "none">("none");
  const [placeholder, setPlaceholder] = createSignal<Placeholder>({ kind: "none" });

  onMount(() => {
    editor = monaco.editor.create(editorHost, { ...editorOptions(), model: null });
    diff = monaco.editor.createDiffEditor(diffHost, {
      ...editorOptions(),
      originalEditable: false,
      renderSideBySide: true,
      ignoreTrimWhitespace: false,
      renderOverviewRuler: true,
    });
    addClaudeAction(editor);
    addClaudeAction(diff);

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
      for (const m of [...headModels.values(), ...emptyModels.values()]) m.dispose();
    });
  });

  function rememberViewState() {
    if (shownPath) saveViewState(shownPath, editor.saveViewState());
  }

  async function showFile(tab: Tab) {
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
    editor.focus();
  }

  async function headModel(path: string): Promise<monaco.editor.ITextModel | null> {
    const head = await api.gitHeadContent(state.project!.root, path);
    const text = textOf(head);
    if (text === null) return null;
    let model = headModels.get(path);
    if (!model) {
      model = monaco.editor.createModel(text, languageFor(path), monaco.Uri.from({ scheme: "ideuh-head", path }));
      headModels.set(path, model);
    } else if (model.getValue() !== text) {
      model.setValue(text);
    }
    return model;
  }

  async function showDiff(tab: Tab) {
    const deleted = changeByPath().get(tab.path) === "deleted";
    const [original, working] = await Promise.all([
      headModel(tab.path),
      deleted ? Promise.resolve(undefined) : openDocument(tab.path),
    ]);
    if (state.activeTab !== tab.id) return;
    if (!original || (!deleted && !working)) {
      setMode("none");
      setPlaceholder({ kind: "message", text: "Diff indisponible (fichier binaire ou trop volumineux)" });
      return;
    }
    let modified = working;
    if (!modified) {
      modified = emptyModels.get(tab.path);
      if (!modified) {
        modified = monaco.editor.createModel("", languageFor(tab.path), monaco.Uri.from({ scheme: "ideuh-empty", path: tab.path }));
        emptyModels.set(tab.path, modified);
      }
    }
    setPlaceholder({ kind: "none" });
    setMode("diff");
    diff.setModel({ original, modified });
    diff.getModifiedEditor().updateOptions({ readOnly: deleted });
    diff.getModifiedEditor().focus();
  }

  createEffect(
    on(
      () => state.activeTab,
      () => {
        rememberViewState();
        shownPath = null;
        const tab = activeTab();
        if (!tab) {
          editor.setModel(null);
          diff.setModel(null);
          setMode("none");
          setPlaceholder({ kind: "none" });
          return;
        }
        void (tab.kind === "file" ? showFile(tab) : showDiff(tab));
      },
    ),
  );

  // Après un commit, le contenu HEAD change : on rafraîchit l'original des diffs ouverts.
  createEffect(
    on(
      () => state.gitRevision,
      () => {
        for (const path of headModels.keys()) void headModel(path);
      },
      { defer: true },
    ),
  );

  // Libère les modèles des diffs fermés.
  createEffect(() => {
    const diffPaths = new Set(state.tabs.filter((t) => t.kind === "diff").map((t) => t.path));
    for (const map of [headModels, emptyModels]) {
      for (const [path, model] of map) {
        if (!diffPaths.has(path)) {
          if (mode() === "diff" && diff.getModel()?.original === model) diff.setModel(null);
          model.dispose();
          map.delete(path);
        }
      }
    }
  });

  const conflictPath = () => {
    const tab = activeTab();
    return tab && docState.conflict[tab.path] ? tab.path : null;
  };

  return (
    <div class="editor-area">
      <div class="tabs">
        <For each={state.tabs}>
          {(tab) => (
            <div
              class="tab"
              classList={{ active: state.activeTab === tab.id, [`git-${changeByPath().get(tab.path)}`]: !!changeByPath().get(tab.path) }}
              onClick={() => setState("activeTab", tab.id)}
              onMouseDown={(e) => {
                if (e.button === 1) {
                  e.preventDefault();
                  closeTab(tab.id);
                }
              }}
              title={tab.path}
            >
              <Show when={tab.kind === "diff"}>
                <span class="tab-diff">±</span>
              </Show>
              <span class="tab-name">{basename(tab.path)}</span>
              <span
                class="tab-close"
                classList={{ dirty: !!docState.dirty[tab.path] }}
                title="Fermer"
                onClick={(e) => {
                  e.stopPropagation();
                  closeTab(tab.id);
                }}
              />
            </div>
          )}
        </For>
      </div>

      <Show when={conflictPath()}>
        {(path) => (
          <div class="banner">
            Ce fichier a été modifié sur le disque alors que vous avez des modifications non enregistrées.
            <button onClick={() => void discardAndReload(path())}>Recharger depuis le disque</button>
            <button onClick={() => setDocState("conflict", path(), false)}>Garder mes modifications</button>
          </div>
        )}
      </Show>

      <div class="editor-stack">
        <div class="monaco-host" ref={editorHost} style={{ display: mode() === "editor" ? "block" : "none" }} />
        <div class="monaco-host" ref={diffHost} style={{ display: mode() === "diff" ? "block" : "none" }} />
        <Switch>
          <Match when={placeholder().kind === "message"}>
            <div class="editor-placeholder">{(placeholder() as { text: string }).text}</div>
          </Match>
          <Match when={mode() === "none" && !state.tabs.length}>
            <div class="editor-placeholder">
              <div class="shortcuts">
                <div><kbd>Alt</kbd>+<kbd>1</kbd> Explorateur</div>
                <div><kbd>Alt</kbd>+<kbd>2</kbd> Claude</div>
                <div><kbd>Alt</kbd>+<kbd>3</kbd> Terminal</div>
                <div><kbd>Ctrl</kbd>+<kbd>S</kbd> Enregistrer</div>
                <div><kbd>Ctrl</kbd>+<kbd>W</kbd> Fermer l'onglet</div>
                <div><kbd>Ctrl</kbd>+<kbd>P</kbd> Rechercher un fichier</div>
                <div><kbd>Ctrl</kbd>+<kbd>Maj</kbd>+<kbd>N</kbd> Nouvelle conversation</div>
                <div><kbd>Ctrl</kbd>+<kbd>Maj</kbd>+<kbd>T</kbd> Nouveau terminal</div>
                <div><kbd>Ctrl</kbd>+<kbd>,</kbd> Préférences</div>
              </div>
            </div>
          </Match>
        </Switch>
      </div>
    </div>
  );
}

/**
 * « Envoyer à Claude » (clic droit ou Ctrl+Alt+K) : mentionne le fichier et les lignes
 * sélectionnées dans la session Claude active.
 */
function addClaudeAction(ed: monaco.editor.IStandaloneCodeEditor | monaco.editor.IStandaloneDiffEditor) {
  ed.addAction({
    id: "ideuh.sendToClaude",
    label: "Envoyer à Claude",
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
        const end = sel.endColumn === 1 && sel.endLineNumber > sel.startLineNumber ? sel.endLineNumber - 1 : sel.endLineNumber;
        lines = { start: sel.startLineNumber, end };
      }
      void mentionInClaude(model.uri.path, lines);
    },
  });
}

function describeStatus(status: ReturnType<() => (typeof docState.status)[string]> | undefined): string {
  switch (status?.kind) {
    case "binary":
      return "Fichier binaire - non affiché";
    case "tooLarge":
      return `Fichier trop volumineux (${(status.size / 1024 / 1024).toFixed(1)} Mo)`;
    case "error":
      return status.message;
    default:
      return "Chargement…";
  }
}
