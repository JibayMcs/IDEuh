import { createEffect, createMemo, createResource, createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { api, basename, dirname, type ChangeKind, type FileChange } from "../lib/api";
import {
  abortOperation,
  cancelGeneration,
  commit,
  draft,
  generateMessage,
  generating,
  gitBusy,
  isChecked,
  operationLabel,
  rollback,
  setAmend,
  setChecked,
  setDraft,
  stashAction,
  stashPush,
} from "../lib/git";
import { mentionInClaude, openDiff, openFile, showView, state } from "../lib/store";
import { showContextMenu } from "./ContextMenu";
import { activeConversation, useTouchedFiles } from "./Conversations";
import { openPreferences } from "./Preferences";

const KIND_LETTER: Record<ChangeKind, string> = {
  modified: "M",
  added: "A",
  deleted: "D",
  renamed: "R",
  untracked: "U",
  conflicted: "C",
};

const KIND_LABEL: Record<ChangeKind, string> = {
  modified: "modifié",
  added: "ajouté",
  deleted: "supprimé",
  renamed: "renommé",
  untracked: "nouveau fichier",
  conflicted: "en conflit",
};

let messageInput: HTMLTextAreaElement | undefined;

/** Affiche Changes et place le curseur dans le message de commit. */
export function focusCommitMessage() {
  showView("changes");
  requestAnimationFrame(() => messageInput?.focus());
}

const [filterByConversation, setFilterByConversation] = createSignal(
  localStorage.getItem("ideuh.changesFilter") === "on",
);

/**
 * Panneau Changes : fichiers modifiés à cocher, puis la zone de commit (message,
 * génération par Claude, Commit / Commit et push). Seuls les fichiers cochés partent.
 */
export function Changes() {
  const touched = useTouchedFiles(activeConversation);
  const changes = createMemo(() => {
    if (!filterByConversation() || !activeConversation()) return state.git.changes;
    const paths = new Set((touched.latest ?? []).map((f) => f.path));
    return state.git.changes.filter((c) => paths.has(c.path));
  });
  const checkedCount = () => changes().filter((c) => isChecked(c.path)).length;
  const allChecked = () => changes().length > 0 && checkedCount() === changes().length;
  const toggleAll = () => {
    const on = !allChecked();
    for (const c of changes()) setChecked(c.path, on);
  };

  const menu = (e: MouseEvent, c: FileChange) =>
    showContextMenu(e, [
      { label: "Voir le diff", action: () => openDiff(c.path) },
      ...(c.kind === "deleted" ? [] : [{ label: "Ouvrir le fichier", action: () => openFile(c.path) }]),
      { label: "Envoyer à Claude", action: () => void mentionInClaude(c.path) },
      "separator",
      { label: "Copier le chemin relatif", action: () => void navigator.clipboard.writeText(c.relPath) },
      "separator",
      {
        label: "Annuler les modifications…",
        danger: true,
        action: () => void rollback(c.oldPath ? [c.path, c.oldPath] : [c.path]),
      },
    ]);

  return (
    <Show when={state.git.isRepo} fallback={<div class="empty-hint">Pas un dépôt Git</div>}>
      <div class="changes">
        <Show when={state.git.operation}>
          {(op) => (
            <div class="banner changes-banner">
              <span>
                {op() === "merge"
                  ? "Fusion en cours : résolvez les conflits (C), puis committez."
                  : `${operationLabel(op())[0].toUpperCase()}${operationLabel(op()).slice(1)} en cours.`}
              </span>
              <Show when={op() !== "bisect"}>
                <button onClick={() => void abortOperation()}>Abandonner</button>
              </Show>
            </div>
          )}
        </Show>
        <div class="changes-list">
          <Show
            when={changes().length}
            fallback={
              <div class="empty-hint">
                {filterByConversation() && activeConversation() ? "Aucune modification de cette conversation" : "Aucune modification"}
              </div>
            }
          >
            <div class="tree-row changes-head" onClick={toggleAll}>
              <input
                type="checkbox"
                checked={allChecked()}
                ref={(el) => createEffect(() => (el.indeterminate = checkedCount() > 0 && !allChecked()))}
                onClick={(e) => e.stopPropagation()}
                onChange={toggleAll}
              />
              <span class="tree-dim">
                {checkedCount()} / {changes().length} fichier{changes().length > 1 ? "s" : ""} à committer
              </span>
            </div>
            <For each={changes()}>
              {(c) => (
                <div
                  class={`tree-row change-row git-${c.kind}`}
                  classList={{ active: state.activeTab === `diff:${c.path}`, unchecked: !isChecked(c.path) }}
                  onClick={() => openDiff(c.path)}
                  onContextMenu={(e) => menu(e, c)}
                  title={`${c.relPath} : ${KIND_LABEL[c.kind]}${c.staged ? " (indexé)" : ""}`}
                >
                  <input
                    type="checkbox"
                    checked={isChecked(c.path)}
                    onClick={(e) => e.stopPropagation()}
                    onChange={(e) => setChecked(c.path, e.currentTarget.checked)}
                  />
                  <span class={`change-letter git-${c.kind}`}>{KIND_LETTER[c.kind]}</span>
                  <span class="tree-name">{basename(c.relPath)}</span>
                  <span class="tree-dim">{c.relPath.includes("/") ? dirname(c.relPath) : ""}</span>
                </div>
              )}
            </For>
          </Show>
        </div>
        <CommitBox checked={checkedCount()} />
      </div>
    </Show>
  );
}

function CommitBox(props: { checked: number }) {
  const busy = () => !!gitBusy();
  const canCommit = () => !busy() && !!draft.message.trim() && (props.checked > 0 || draft.amend);
  return (
    <div class="commit-box">
      <textarea
        ref={messageInput}
        class="commit-message"
        placeholder={generating() ? "Claude rédige le message…" : "Message de commit (Ctrl+Entrée pour committer)"}
        value={draft.message}
        disabled={generating()}
        onInput={(e) => setDraft("message", e.currentTarget.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" && e.ctrlKey) {
            e.preventDefault();
            if (canCommit()) void commit(e.shiftKey);
          }
        }}
      />
      <div class="commit-tools">
        <label class="commit-amend" title="Modifier le dernier commit (message et/ou fichiers cochés)">
          <input type="checkbox" checked={draft.amend} onChange={(e) => void setAmend(e.currentTarget.checked)} />
          Amend
        </label>
        <Show
          when={!generating()}
          fallback={
            <button class="commit-generate" onClick={cancelGeneration} title="Arrêter la génération">
              <span class="spin" /> Annuler
            </button>
          }
        >
          <button
            class="commit-generate"
            disabled={busy()}
            onClick={() => void generateMessage()}
            title="Rédiger le message avec Claude à partir du diff des fichiers cochés"
          >
            ✳ Générer
          </button>
        </Show>
        <button class="icon-btn" title="Modèle et consignes de génération (Préférences > Git)" onClick={() => openPreferences("git")}>
          <svg class="cog" viewBox="0 0 16 16">
            <circle cx="8" cy="8" r="2.2" />
            <path d="M8 1.5v2M8 12.5v2M1.5 8h2M12.5 8h2M3.4 3.4l1.4 1.4M11.2 11.2l1.4 1.4M3.4 12.6l1.4-1.4M11.2 4.8l1.4-1.4" />
          </svg>
        </button>
        <span class="spacer" />
        <button disabled={!canCommit()} onClick={() => void commit(true)} title="Commit puis push (Ctrl+Maj+Entrée)">
          Commit et push
        </button>
        <button class="primary" disabled={!canCommit()} onClick={() => void commit(false)}>
          {draft.amend ? "Amend" : "Commit"}
        </button>
      </div>
      <Show when={gitBusy()}>
        <div class="commit-status">
          <span class="spin" /> {gitBusy()}
        </div>
      </Show>
    </div>
  );
}

/** Barre de Changes : filtre ✳ et stash. */
export function ChangesActions() {
  return (
    <span class="bar-actions">
      <StashButton />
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
    </span>
  );
}

/** Stash : mettre de côté les modifications, et la liste des stashs à réappliquer. */
function StashButton() {
  const [open, setOpen] = createSignal(false);
  return (
    <span class="stash-wrap">
      <button
        class="icon-btn"
        classList={{ on: open() }}
        title={`Stash${state.git.stashes ? ` (${state.git.stashes})` : ""} : mettre de côté / réappliquer des modifications`}
        onClick={() => setOpen(!open())}
      >
        <svg class="cog" viewBox="0 0 16 16">
          <path d="M2.5 5.5h11v8h-11zM1.5 2.5h13v3h-13zM6 8.5h4" />
        </svg>
        <Show when={state.git.stashes}>
          <span class="stash-count">{state.git.stashes}</span>
        </Show>
      </button>
      <Show when={open()}>
        <StashMenu onClose={() => setOpen(false)} />
      </Show>
    </span>
  );
}

function StashMenu(props: { onClose: () => void }) {
  const [list, { refetch }] = createResource(
    () => [state.project?.root, state.gitRevision] as const,
    ([root]) => (root ? api.gitStashList(root) : Promise.resolve([])),
  );
  const [message, setMessage] = createSignal("");
  const [untracked, setUntracked] = createSignal(true);
  let el!: HTMLDivElement;
  const onDoc = (e: MouseEvent) =>
    el && !el.contains(e.target as Node) && !(e.target as HTMLElement).closest(".stash-wrap") && props.onClose();
  onMount(() => document.addEventListener("mousedown", onDoc));
  onCleanup(() => document.removeEventListener("mousedown", onDoc));

  const push = async () => {
    await stashPush(message(), untracked());
    setMessage("");
    void refetch();
  };

  return (
    <div class="menu stash-menu" ref={el}>
      <div class="menu-label">Mettre de côté les modifications en cours</div>
      <div class="stash-form">
        <input
          type="text"
          placeholder="Description (facultatif)"
          value={message()}
          onInput={(e) => setMessage(e.currentTarget.value)}
          onKeyDown={(e) => e.key === "Enter" && void push()}
        />
        <button class="primary" disabled={!state.git.changes.length || !!gitBusy()} onClick={() => void push()}>
          Stash
        </button>
      </div>
      <label class="stash-option">
        <input type="checkbox" checked={untracked()} onChange={(e) => setUntracked(e.currentTarget.checked)} />
        Inclure les nouveaux fichiers
      </label>
      <div class="menu-sep" />
      <For each={list()} fallback={<div class="menu-label">Aucun stash</div>}>
        {(s) => (
          <div class="stash-item" title={s.message}>
            <span class="stash-msg">{s.message.replace(/^On [^:]+: /, "")}</span>
            <span class="tree-dim">{new Date(s.time * 1000).toLocaleString("fr-FR", { dateStyle: "short", timeStyle: "short" })}</span>
            <button class="link-btn" title="Appliquer et retirer de la liste" onClick={() => void stashAction(s.index, "pop")}>
              Réappliquer
            </button>
            <button class="link-btn" title="Appliquer en gardant le stash" onClick={() => void stashAction(s.index, "apply")}>
              Appliquer
            </button>
            <button class="link-btn danger" title="Supprimer" onClick={() => void stashAction(s.index, "drop")}>
              ×
            </button>
          </div>
        )}
      </For>
    </div>
  );
}
