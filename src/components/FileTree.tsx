import { createEffect, createSignal, For, on, Show } from "solid-js";
import { createStore, reconcile } from "solid-js/store";
import { api, type DirEntry } from "../lib/api";
import { docState } from "../lib/documents";
import { dirname } from "../lib/api";
import {
  cancelTreeEdit,
  changeByPath,
  commitTreeEdit,
  mentionInClaude,
  notify,
  openFile,
  startCreate,
  startRename,
  state,
  toggleDir,
  trashPath,
} from "../lib/store";
import { showContextMenu, type MenuItem } from "./ContextMenu";

function DirChildren(props: { path: string; depth: number }) {
  const [entries, setEntries] = createStore<DirEntry[]>([]);
  const [loaded, setLoaded] = createSignal(false);

  // Rechargé à chaque événement du watcher sur ce dossier. `reconcile` par chemin conserve
  // les nœuds inchangés : les sous-dossiers ouverts ne sont pas recréés ni rechargés.
  createEffect(
    on(
      () => [props.path, state.dirVersion[props.path]] as const,
      ([path]) => {
        api
          .readDir(path)
          .catch((): DirEntry[] => []) // Dossier supprimé entre-temps.
          .then((list) => {
            setEntries(reconcile(list, { key: "path" }));
            setLoaded(true);
          });
      },
    ),
  );

  return (
    <Show when={loaded()} fallback={<div class="tree-loading" style={{ "padding-left": `${pad(props.depth)}px` }}>…</div>}>
      <Show when={state.treeEdit?.kind === "create" && state.treeEdit.dir === props.path}>
        <div class="tree-input-row" style={{ "padding-left": `${pad(props.depth)}px` }}>
          <span class="tree-chevron" />
          <span class={state.treeEdit?.kind === "create" && state.treeEdit.isDir ? "icon-dir" : "icon-file"} />
          <NameInput value="" />
        </div>
      </Show>
      <For each={entries}>{(entry) => <Node entry={entry} depth={props.depth} />}</For>
    </Show>
  );
}

function pad(depth: number) {
  return 8 + depth * 14;
}

/** Saisie inline : Entrée valide, Échap ou perte de focus annule. */
function NameInput(props: { value: string }) {
  let done = false;
  const finish = (value: string | null) => {
    if (done) return;
    done = true;
    if (value === null) cancelTreeEdit();
    else void commitTreeEdit(value);
  };
  return (
    <input
      class="inline-input"
      value={props.value}
      ref={(el) =>
        requestAnimationFrame(() => {
          el.focus();
          // Sélectionne le nom sans l'extension, comme JetBrains.
          const dot = props.value.lastIndexOf(".");
          el.setSelectionRange(0, dot > 0 ? dot : props.value.length);
        })
      }
      onClick={(e) => e.stopPropagation()}
      onKeyDown={(e) => {
        e.stopPropagation();
        if (e.key === "Enter") finish(e.currentTarget.value);
        if (e.key === "Escape") finish(null);
      }}
      onBlur={() => finish(null)}
    />
  );
}

function copy(text: string) {
  navigator.clipboard.writeText(text).then(() => notify("Copié : " + text), () => notify("Copie impossible"));
}

function entryMenu(entry: DirEntry): MenuItem[] {
  const dir = entry.isDir ? entry.path : dirname(entry.path);
  const root = state.project!.root;
  return [
    { label: "Nouveau fichier", action: () => startCreate(dir, false) },
    { label: "Nouveau dossier", action: () => startCreate(dir, true) },
    "separator",
    { label: "Mentionner dans Claude", action: () => void mentionInClaude(entry.path) },
    { label: "Renommer…", action: () => startRename(entry.path) },
    { label: "Copier le chemin", action: () => copy(entry.path) },
    { label: "Copier le chemin relatif", action: () => copy(entry.path.slice(root.length + 1)) },
    "separator",
    { label: "Supprimer", danger: true, action: () => void trashPath(entry.path, entry.isDir) },
  ];
}

function Node(props: { entry: DirEntry; depth: number }) {
  const expanded = () => !!state.expanded[props.entry.path];
  const change = () => changeByPath().get(props.entry.path);
  const active = () => state.activeTab === `file:${props.entry.path}`;

  return (
    <>
      <div
        class="tree-row"
        classList={{ active: active(), ignored: props.entry.ignored, [`git-${change()}`]: !!change() }}
        style={{ "padding-left": `${pad(props.depth)}px` }}
        onClick={() => (props.entry.isDir ? toggleDir(props.entry.path) : openFile(props.entry.path))}
        onContextMenu={(e) => showContextMenu(e, entryMenu(props.entry))}
        title={props.entry.path}
      >
        <span class="tree-chevron">{props.entry.isDir ? (expanded() ? "▾" : "▸") : ""}</span>
        <span class={props.entry.isDir ? "icon-dir" : "icon-file"} />
        <Show
          when={state.treeEdit?.kind === "rename" && state.treeEdit.path === props.entry.path}
          fallback={<span class="tree-name">{props.entry.name}</span>}
        >
          <NameInput value={props.entry.name} />
        </Show>
        <Show when={docState.dirty[props.entry.path]}>
          <span class="dirty-dot" />
        </Show>
      </div>
      <Show when={props.entry.isDir && expanded()}>
        <DirChildren path={props.entry.path} depth={props.depth + 1} />
      </Show>
    </>
  );
}

export default function FileTree(props: { root: string }) {
  return (
    <div
      class="tree"
      onContextMenu={(e) =>
        showContextMenu(e, [
          { label: "Nouveau fichier", action: () => startCreate(props.root, false) },
          { label: "Nouveau dossier", action: () => startCreate(props.root, true) },
        ])
      }
    >
      <DirChildren path={props.root} depth={0} />
    </div>
  );
}
