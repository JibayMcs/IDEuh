import { createEffect, createSignal, For, on, Show } from "solid-js";
import { showFileHistory } from "./History";
import { createStore, produce, reconcile } from "solid-js/store";
import { api, type DirEntry } from "../lib/api";
import { docState } from "../lib/documents";
import { t } from "../lib/i18n";
import { basename, dirname } from "../lib/api";
import { refreshGit } from "../lib/project";
import { mentionInClaude } from "../lib/conversations";
import {
  cancelTreeEdit,
  commitTreeEdit,
  dragEntry,
  dragSource,
  dropTarget,
  revealInSystem,
  setCursor,
  startCreate,
  startRename,
  toggleDir,
  trashPath,
  treeCursor as cursor,
} from "../lib/explorer";
import { changeByPath, notify, reportError, setState, shortcutLabel, state } from "../lib/store";
import { focusEditor, openFile } from "../lib/tabs";
import { showContextMenu, type MenuItem } from "./ContextMenu";
import FileIcon from "./FileIcon";
import { copyFiles, copyImage, copyText, pasteInto } from "../lib/clipboard";
import { mediaKind } from "../lib/media";
import { ChevronDown, ChevronRight } from "./Icon";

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
    <Show
      when={loaded()}
      fallback={
        <div class="tree-loading" style={{ "padding-left": `${pad(props.depth)}px` }}>
          …
        </div>
      }
    >
      <Show when={state.treeEdit?.kind === "create" && state.treeEdit.dir === props.path}>
        <div class="tree-input-row" style={{ "padding-left": `${pad(props.depth)}px` }}>
          <span class="tree-chevron" />
          <FileIcon path="" dir={state.treeEdit?.kind === "create" && state.treeEdit.isDir} />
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
  copyText(text).then(
    () => notify(t("files.copied", { text })),
    () => notify(t("files.copyFailed")),
  );
}

/** Copie l'élément comme fichier, à coller ici (Ctrl+V) ou dans le gestionnaire de fichiers. */
function copyEntry(path: string) {
  copyFiles([path]).then(() => notify(t("files.copiedFiles", { count: 1 }), "info"), reportError);
}

/** Recharge des dossiers de l'arbre (un dossier ignoré par Git n'est pas surveillé). */
function reloadDirs(dirs: string[]) {
  setState(
    produce((s) => {
      for (const d of dirs) s.dirVersion[d] = (s.dirVersion[d] ?? 0) + 1;
    }),
  );
}

/** Colle dans `dir` les fichiers copiés ou coupés (ici ou dans le gestionnaire de fichiers) ou
 *  l'image du presse-papiers. */
function pasteIn(dir: string) {
  pasteInto(dir).then((created) => {
    reloadDirs([dir, ...created.map(dirname)]);
    notify(t("files.pasted", { count: created.length }), "info");
  }, reportError);
}

/** Ignore l'élément dans Git : `.gitignore` (partagé) ou `.git/info/exclude` (local). */
function ignoreEntry(path: string, local: boolean) {
  api.gitIgnorePath(path, local).then((r) => {
    notify(
      t(r.tracked ? "files.ignoredTracked" : "files.ignored", { pattern: r.pattern, file: basename(r.file) }),
      "info",
    );
    reloadDirs([dirname(path)]);
    void refreshGit();
  }, reportError);
}

function entryMenu(entry: DirEntry): MenuItem[] {
  const dir = entry.isDir ? entry.path : dirname(entry.path);
  const root = state.project!.root;
  return [
    { label: t("files.menu.newFile"), action: () => startCreate(dir, false) },
    { label: t("files.menu.newFolder"), action: () => startCreate(dir, true) },
    "separator",
    { label: t("files.menu.mention"), action: () => void mentionInClaude(entry.path) },
    { label: t("files.menu.rename"), hint: "F2", action: () => startRename(entry.path) },
    "separator",
    { label: t("files.menu.copy"), hint: shortcutLabel("Ctrl+C"), action: () => copyEntry(entry.path) },
    { label: t("files.menu.paste"), hint: shortcutLabel("Ctrl+V"), action: () => pasteIn(dir) },
    ...(mediaKind(entry.path) === "image"
      ? [
          {
            label: t("files.menu.copyImage"),
            action: () => copyImage(entry.path).then(() => notify(t("files.imageCopied")), reportError),
          },
        ]
      : []),
    ...(entry.isDir || !state.git.isRepo
      ? []
      : [{ label: t("history.fileHistoryMenu"), action: () => showFileHistory(entry.path) }]),
    {
      label: t(entry.isDir ? "files.menu.openInSystem" : "files.menu.revealInSystem"),
      action: () => revealInSystem(entry.path),
    },
    { label: t("common.actions.copyPath"), action: () => copy(entry.path) },
    { label: t("common.actions.copyRelativePath"), action: () => copy(entry.path.slice(root.length + 1)) },
    ...(!state.git.isRepo || entry.ignored
      ? []
      : [
          "separator" as const,
          { label: t("files.menu.gitignore"), action: () => ignoreEntry(entry.path, false) },
          { label: t("files.menu.gitExclude"), action: () => ignoreEntry(entry.path, true) },
        ]),
    "separator",
    {
      label: t("common.actions.delete"),
      hint: t("files.keys.delete"),
      danger: true,
      action: () => void trashPath(entry.path, entry.isDir),
    },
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
        data-path={props.entry.path}
        data-dir={props.entry.isDir ? "1" : undefined}
        classList={{
          active: active(),
          cursor: cursor() === props.entry.path,
          "drop-target": dropTarget() === props.entry.path,
          "drag-source": dragSource() === props.entry.path,
          ignored: props.entry.ignored,
          [`git-${change()}`]: !!change(),
        }}
        style={{ "padding-left": `${pad(props.depth)}px` }}
        onClick={() => {
          setCursor(props.entry.path);
          if (props.entry.isDir) toggleDir(props.entry.path);
          else openFile(props.entry.path);
        }}
        onDblClick={() => !props.entry.isDir && focusEditor()}
        onPointerDown={(e) => dragEntry(e, props.entry)}
        onContextMenu={(e) => {
          setCursor(props.entry.path);
          showContextMenu(e, entryMenu(props.entry));
        }}
        title={props.entry.path}
      >
        <span class="tree-chevron">
          <Show when={props.entry.isDir}>{expanded() ? <ChevronDown size={12} /> : <ChevronRight size={12} />}</Show>
        </span>
        <FileIcon path={props.entry.name} dir={props.entry.isDir} ignored={props.entry.ignored} />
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

/** Clavier de l'arbre : flèches (déplacer, déplier, replier), Entrée (ouvrir), F2 (renommer),
 *  Suppr (mettre à la corbeille). */
function onTreeKey(e: KeyboardEvent, tree: HTMLElement) {
  const rows = [...tree.querySelectorAll<HTMLElement>(".tree-row[data-path]")];
  if (!rows.length) return;
  const index = rows.findIndex((r) => r.dataset.path === cursor());
  const row = rows[index];
  const path = row?.dataset.path;
  const isDir = !!row?.dataset.dir;
  const move = (i: number) => {
    const next = rows[Math.max(0, Math.min(rows.length - 1, i))];
    setCursor(next.dataset.path!);
    next.scrollIntoView({ block: "nearest" });
  };
  const handled = () => {
    e.preventDefault();
    e.stopPropagation();
  };
  switch (e.key) {
    case "ArrowDown":
      handled();
      return move(index < 0 ? 0 : index + 1);
    case "ArrowUp":
      handled();
      return move(index < 0 ? 0 : index - 1);
  }
  if ((e.ctrlKey || e.metaKey) && !e.shiftKey && !e.altKey) {
    const key = e.key.toLowerCase();
    if (key === "c" && path) {
      handled();
      return copyEntry(path);
    }
    if (key === "v") {
      handled();
      return pasteIn(path ? (isDir ? path : dirname(path)) : state.project!.root);
    }
  }
  if (!path) return;
  switch (e.key) {
    case "ArrowRight":
      handled();
      if (isDir && !state.expanded[path]) toggleDir(path);
      else if (isDir) move(index + 1);
      return;
    case "ArrowLeft": {
      handled();
      if (isDir && state.expanded[path]) return toggleDir(path);
      const parent = rows.findIndex((r) => r.dataset.path === dirname(path));
      if (parent >= 0) move(parent);
      return;
    }
    case "Enter":
      handled();
      if (isDir) return toggleDir(path);
      openFile(path);
      return focusEditor();
    case "F2":
      handled();
      return startRename(path);
    case "Delete":
      handled();
      return void trashPath(path, isDir);
  }
}

export default function FileTree(props: { root: string }) {
  return (
    <div
      class="tree"
      classList={{ "drop-target": dropTarget() === props.root }}
      tabIndex={0}
      onKeyDown={(e) => onTreeKey(e, e.currentTarget)}
      onContextMenu={(e) =>
        showContextMenu(e, [
          { label: t("files.menu.newFile"), action: () => startCreate(props.root, false) },
          { label: t("files.menu.newFolder"), action: () => startCreate(props.root, true) },
          "separator",
          { label: t("files.menu.paste"), hint: shortcutLabel("Ctrl+V"), action: () => pasteIn(props.root) },
          "separator",
          { label: t("files.menu.openInSystem"), action: () => revealInSystem(props.root) },
        ])
      }
    >
      <DirChildren path={props.root} depth={0} />
    </div>
  );
}
