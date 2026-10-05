import { createEffect, createSignal, For, on, Show } from "solid-js";
import { createStore, reconcile } from "solid-js/store";
import { api, type DirEntry } from "../lib/api";
import { docState } from "../lib/documents";
import { changeByPath, openFile, state, toggleDir } from "../lib/store";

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
      <For each={entries}>{(entry) => <Node entry={entry} depth={props.depth} />}</For>
    </Show>
  );
}

function pad(depth: number) {
  return 8 + depth * 14;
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
        title={props.entry.path}
      >
        <span class="tree-chevron">{props.entry.isDir ? (expanded() ? "▾" : "▸") : ""}</span>
        <span class={props.entry.isDir ? "icon-dir" : "icon-file"} />
        <span class="tree-name">{props.entry.name}</span>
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
    <div class="tree">
      <DirChildren path={props.root} depth={0} />
    </div>
  );
}
