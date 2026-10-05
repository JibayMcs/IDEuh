import { createMemo, createSignal, For, Show } from "solid-js";
import { basename, dirname, type ChangeKind } from "../lib/api";
import { openDiff, state } from "../lib/store";
import { activeConversation, useTouchedFiles } from "./Conversations";

const KIND_LETTER: Record<ChangeKind, string> = {
  modified: "M",
  added: "A",
  deleted: "D",
  renamed: "R",
  untracked: "U",
  conflicted: "C",
};

const [filterByConversation, setFilterByConversation] = createSignal(
  localStorage.getItem("ideuh.changesFilter") === "on",
);

export function Changes() {
  const touched = useTouchedFiles(activeConversation);
  const changes = createMemo(() => {
    if (!filterByConversation() || !activeConversation()) return state.git.changes;
    const paths = new Set((touched.latest ?? []).map((f) => f.path));
    return state.git.changes.filter((c) => paths.has(c.path));
  });
  return (
    <Show when={state.git.isRepo} fallback={<div class="empty-hint">Pas un dépôt Git</div>}>
      <Show
        when={changes().length}
        fallback={
          <div class="empty-hint">
            {filterByConversation() && activeConversation()
              ? "Aucune modification de cette conversation"
              : "Aucune modification"}
          </div>
        }
      >
        <For each={changes()}>
          {(c) => (
            <div
              class={`tree-row git-${c.kind}`}
              classList={{ active: state.activeTab === `diff:${c.path}` }}
              onClick={() => openDiff(c.path)}
              title={c.relPath + (c.staged ? " (indexé)" : "")}
            >
              <span class={`change-letter git-${c.kind}`}>{KIND_LETTER[c.kind]}</span>
              <span class="tree-name">{basename(c.relPath)}</span>
              <span class="tree-dim">{c.relPath.includes("/") ? dirname(c.relPath) : ""}</span>
            </div>
          )}
        </For>
      </Show>
    </Show>
  );
}

/** Bouton ✳ : ne montrer que les fichiers modifiés par la conversation Claude active. */
export function ChangesActions() {
  return (
    <button
      class="icon-btn filter-btn"
      classList={{ on: filterByConversation() }}
      title={
        activeConversation()
          ? `Ne montrer que les fichiers modifiés par « ${activeConversation()!.title} »`
          : "Filtrer sur la conversation Claude active (aucune ouverte)"
      }
      onClick={() => {
        const v = !filterByConversation();
        setFilterByConversation(v);
        localStorage.setItem("ideuh.changesFilter", v ? "on" : "off");
      }}
    >
      ✳
    </button>
  );
}
