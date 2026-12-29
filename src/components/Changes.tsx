import { createEffect, createMemo, createResource, createSignal, For, Show } from "solid-js";
import { api, basename, dirname, type ChangeKind, type FileChange, type StashInfo } from "../lib/api";
import {
  markResolved,
  takeSide,
  abortOperation,
  cancelGeneration,
  commit,
  commitBlocked,
  draft,
  generateMessage,
  generating,
  gitBusy,
  isChecked,
  continueOperation,
  operationBanner,
  rollback,
  setAmend,
  setChecked,
  setDraft,
  stashAction,
  stashPush,
} from "../lib/git";
import { locale, t } from "../lib/i18n";
import { mentionInClaude } from "../lib/conversations";
import { showView } from "../lib/layout";
import { focusedTask, gitRoot, state } from "../lib/store";
import { focusTask } from "../lib/tasks";
import { openDiff, openFile, openMerge } from "../lib/tabs";
import { showContextMenu } from "./ContextMenu";
import { activeConversation, useTouchedFiles } from "./Conversations";
import { openPreferences } from "./Preferences";
import FileIcon from "./FileIcon";
import { dismissOnOutside } from "../lib/popover";
import { copyText } from "../lib/clipboard";
import { RepoSwitch } from "./RepoSelect";
import { Claude, Close, Partial } from "./Icon";

const KIND_LETTER: Record<ChangeKind, string> = {
  modified: "M",
  added: "A",
  deleted: "D",
  renamed: "R",
  untracked: "U",
  conflicted: "C",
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
      ...(c.kind === "conflicted"
        ? [
            { label: t("conflicts.open"), action: () => openMerge(c.path) },
            { label: t("conflicts.takeAll.ours"), action: () => void takeSide(c.path, "ours") },
            { label: t("conflicts.takeAll.theirs"), action: () => void takeSide(c.path, "theirs") },
            { label: t("conflicts.markResolved"), action: () => void markResolved(c.path) },
            "separator" as const,
          ]
        : []),
      { label: t("git.changes.showDiff"), action: () => openDiff(c.path) },
      ...(c.kind === "deleted" ? [] : [{ label: t("git.changes.openFile"), action: () => openFile(c.path) }]),
      { label: t("git.changes.sendToClaude"), action: () => void mentionInClaude(c.path) },
      "separator",
      { label: t("common.actions.copyRelativePath"), action: () => void copyText(c.relPath) },
      "separator",
      {
        label: t("git.changes.rollback"),
        danger: true,
        action: () => void rollback(c.oldPath ? [c.path, c.oldPath] : [c.path]),
      },
    ]);

  return (
    <Show
      when={state.git.isRepo}
      fallback={
        <>
          <RepoSwitch />
          <div class="empty-hint">{t("git.notRepo")}</div>
        </>
      }
    >
      <div class="changes">
        <RepoSwitch />
        <Show when={focusedTask()}>
          {(task) => (
            <div class="banner changes-banner task-focus-banner" title={task().cwd}>
              <span>{t("tasks.focus.banner", { title: task().title, branch: task().branch })}</span>
              <button onClick={() => focusTask(null)}>{t("tasks.focus.back")}</button>
            </div>
          )}
        </Show>
        <Show when={state.git.operation}>
          {(op) => (
            <div class="banner changes-banner">
              <span>{operationBanner(op())}</span>
              <Show when={op() !== "bisect"}>
                <button
                  class="primary"
                  disabled={state.git.changes.some((c) => c.kind === "conflicted")}
                  title={t("git.continue.title")}
                  onClick={() => void continueOperation()}
                >
                  {t("git.continue.button")}
                </button>
                <button onClick={() => void abortOperation()}>{t("git.abort.button")}</button>
              </Show>
            </div>
          )}
        </Show>
        <div class="changes-list">
          <Show
            when={changes().length}
            fallback={
              <div class="empty-hint">
                {filterByConversation() && activeConversation()
                  ? t("git.changes.noChangesInConversation")
                  : t("git.changes.noChanges")}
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
                {t("git.changes.filesToCommit", { checked: checkedCount(), count: changes().length })}
              </span>
            </div>
            <For each={changes()}>
              {(c) => (
                <div
                  class={`tree-row change-row git-${c.kind}`}
                  classList={{ active: state.activeTab === `diff:${c.path}`, unchecked: !isChecked(c.path) }}
                  onClick={() => (c.kind === "conflicted" ? openMerge(c.path) : openDiff(c.path))}
                  onContextMenu={(e) => menu(e, c)}
                  title={`${c.relPath} : ${t(`git.kinds.${c.kind}`)}${c.staged ? t("git.kinds.staged") : ""}`}
                >
                  <input
                    type="checkbox"
                    checked={isChecked(c.path)}
                    onClick={(e) => e.stopPropagation()}
                    onChange={(e) => setChecked(c.path, e.currentTarget.checked)}
                  />
                  <span class={`change-letter git-${c.kind}`}>{KIND_LETTER[c.kind]}</span>
                  <FileIcon path={c.relPath} />
                  <span class="tree-name">{basename(c.relPath)}</span>
                  <span class="tree-dim">{c.relPath.includes("/") ? dirname(c.relPath) : ""}</span>
                  <Show when={isChecked(c.path) && draft.hunks[c.path]?.length}>
                    <span class="change-partial" title={t("git.hunks.partial", { count: draft.hunks[c.path]!.length })}>
                      <Partial size={12} />
                    </span>
                  </Show>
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
  const canCommit = () => !busy() && !commitBlocked() && !!draft.message.trim() && (props.checked > 0 || draft.amend);
  return (
    <div class="commit-box">
      <textarea
        ref={messageInput}
        class="commit-message"
        placeholder={generating() ? t("git.commit.generatingPlaceholder") : t("git.commit.placeholder")}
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
        <label class="commit-amend" title={t("git.commit.amendTitle")}>
          <input type="checkbox" checked={draft.amend} onChange={(e) => void setAmend(e.currentTarget.checked)} />
          {t("git.commit.amend")}
        </label>
        <Show
          when={!generating()}
          fallback={
            <button class="commit-generate" onClick={cancelGeneration} title={t("git.commit.stopGenerating")}>
              <span class="spin" /> {t("common.actions.cancel")}
            </button>
          }
        >
          <button
            class="commit-generate"
            disabled={busy()}
            onClick={() => void generateMessage()}
            title={t("git.commit.generateTitle")}
          >
            <Claude /> <span>{t("git.commit.generate")}</span>
          </button>
        </Show>
        <button class="icon-btn" title={t("git.commit.settingsTitle")} onClick={() => openPreferences("git")}>
          <svg class="cog" viewBox="0 0 16 16">
            <circle cx="8" cy="8" r="2.2" />
            <path d="M8 1.5v2M8 12.5v2M1.5 8h2M12.5 8h2M3.4 3.4l1.4 1.4M11.2 11.2l1.4 1.4M3.4 12.6l1.4-1.4M11.2 4.8l1.4-1.4" />
          </svg>
        </button>
        <span class="spacer" />
        <button
          disabled={!canCommit()}
          onClick={() => void commit(true)}
          title={commitBlocked() ?? t("git.commit.commitAndPushTitle")}
        >
          {t("git.commit.commitAndPush")}
        </button>
        <button
          class="primary"
          disabled={!canCommit()}
          onClick={() => void commit(false)}
          title={commitBlocked() ?? undefined}
        >
          {draft.amend ? t("git.commit.amend") : t("git.commit.commit")}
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
            ? t("git.changes.filterConversation", { title: activeConversation()!.title })
            : t("git.changes.filterNoConversation")
        }
        onClick={() => {
          const v = !filterByConversation();
          setFilterByConversation(v);
          localStorage.setItem("ideuh.changesFilter", v ? "on" : "off");
        }}
      >
        <Claude />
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
        title={t("git.stash.buttonTitle", { suffix: state.git.stashes ? ` (${state.git.stashes})` : "" })}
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
    () => [gitRoot(), state.gitRevision, state.git.isRepo] as const,
    ([root, , repo]) =>
      root && repo ? api.gitStashList(root).catch((e): StashInfo[] => (reportError(e), [])) : Promise.resolve([]),
  );
  const [message, setMessage] = createSignal("");
  const [untracked, setUntracked] = createSignal(true);
  let el!: HTMLDivElement;
  dismissOnOutside(props.onClose, () => [el, ".stash-wrap"]);

  const push = async () => {
    await stashPush(message(), untracked());
    setMessage("");
    void refetch();
  };

  return (
    <div class="menu stash-menu" ref={el}>
      <div class="menu-label">{t("git.stash.menuTitle")}</div>
      <div class="stash-form">
        <input
          type="text"
          placeholder={t("git.stash.descriptionPlaceholder")}
          value={message()}
          onInput={(e) => setMessage(e.currentTarget.value)}
          onKeyDown={(e) => e.key === "Enter" && void push()}
        />
        <button class="primary" disabled={!state.git.changes.length || !!gitBusy()} onClick={() => void push()}>
          {t("git.stash.stash")}
        </button>
      </div>
      <label class="stash-option">
        <input type="checkbox" checked={untracked()} onChange={(e) => setUntracked(e.currentTarget.checked)} />
        {t("git.stash.includeUntracked")}
      </label>
      <div class="menu-sep" />
      <For each={list()} fallback={<div class="menu-label">{t("git.stash.empty")}</div>}>
        {(s) => (
          <div class="stash-item" title={s.message}>
            <span class="stash-msg">{s.message.replace(/^On [^:]+: /, "")}</span>
            <span class="tree-dim">
              {new Date(s.time * 1000).toLocaleString(locale(), { dateStyle: "short", timeStyle: "short" })}
            </span>
            <button class="link-btn" title={t("git.stash.popTitle")} onClick={() => void stashAction(s.index, "pop")}>
              {t("git.stash.pop")}
            </button>
            <button
              class="link-btn"
              title={t("git.stash.applyTitle")}
              onClick={() => void stashAction(s.index, "apply")}
            >
              {t("git.stash.apply")}
            </button>
            <button
              class="link-btn danger"
              title={t("common.actions.delete")}
              onClick={() => void stashAction(s.index, "drop")}
            >
              <Close />
            </button>
          </div>
        )}
      </For>
    </div>
  );
}
