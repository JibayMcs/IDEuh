import { createResource, createSignal, For, Show } from "solid-js";
import { api, basename, dirname, type Conversation, type TouchedFile } from "../lib/api";
import { claudeStatus } from "../lib/claude";
import { locale, t } from "../lib/i18n";
import {
  hideConversation,
  newConversation,
  openClaude,
  renameConversation,
  visibleConversations,
} from "../lib/conversations";
import { state, tabId } from "../lib/store";
import { openReview } from "../lib/tabs";
import { ActivityDot } from "./ClaudePanel";
import FileIcon from "./FileIcon";

/** Fichiers modifiés par une conversation, rechargés quand son transcript avance. */
export function useTouchedFiles(conv: () => Conversation | undefined) {
  const [files] = createResource(
    () => {
      const c = conv();
      return c?.hasTranscript ? { id: c.id, at: c.lastActivity } : undefined;
    },
    ({ id }) => api.conversationFiles(state.project!.root, id).catch((): TouchedFile[] => []),
  );
  return files;
}

export const activeConversation = () => state.conversations.find((c) => c.id === state.activeClaude);

function relativeTime(iso: string): string {
  const diff = (Date.now() - new Date(iso).getTime()) / 1000;
  if (diff < 60) return t("common.time.justNow");
  if (diff < 3600) return t("common.time.minutesAgo", { n: Math.floor(diff / 60) });
  if (diff < 86400) return t("common.time.hoursAgo", { n: Math.floor(diff / 3600) });
  if (diff < 7 * 86400) return t("common.time.daysAgo", { n: Math.floor(diff / 86400) });
  return new Date(iso).toLocaleDateString(locale());
}

/** Fichiers modifiés par la conversation ; un clic ouvre le diff « avant la conversation ». */
function ConversationFiles(props: { conv: Conversation }) {
  const files = useTouchedFiles(() => props.conv);
  const root = () => state.project!.root;
  return (
    <div class="conv-files">
      <Show when={!files.loading || files.latest} fallback={<div class="empty-hint">…</div>}>
        <For each={files.latest} fallback={<div class="empty-hint">{t("claude.conversations.noFiles")}</div>}>
          {(f) => {
            const rel = f.inProject ? f.path.slice(root().length + 1) : f.path;
            const letter = !f.exists ? "D" : f.created ? "A" : "M";
            const kind = !f.exists ? "deleted" : f.created ? "added" : "modified";
            return (
              <div
                class={`tree-row git-${kind}`}
                classList={{ active: state.activeTab === tabId("review", f.path, props.conv.id) }}
                onClick={() => openReview(props.conv.id, f.path)}
                title={`${f.path}\n${t("claude.conversations.diffTitle")}`}
              >
                <span class={`change-letter git-${kind}`}>{letter}</span>
                <FileIcon path={rel} />
                <span class="tree-name">{basename(rel)}</span>
                <span class="tree-dim">{rel.includes("/") ? dirname(rel) : ""}</span>
              </div>
            );
          }}
        </For>
      </Show>
    </div>
  );
}

function ConversationRow(props: { conv: Conversation }) {
  const [editing, setEditing] = createSignal(false);
  const [showFiles, setShowFiles] = createSignal(false);
  const isOpen = () => state.claudeTabs.includes(props.conv.id);

  function commit(input: HTMLInputElement) {
    setEditing(false);
    const title = input.value.trim();
    if (title && title !== props.conv.title) void renameConversation(props.conv.id, title);
  }

  return (
    <>
      <div
        class="conv-row"
        classList={{ active: state.activeClaude === props.conv.id, external: !props.conv.tracked }}
        onClick={() => !editing() && openClaude(props.conv.id)}
        onDblClick={() => setEditing(true)}
        title={props.conv.tracked ? props.conv.title : `${props.conv.title}\n${t("claude.conversations.external")}`}
      >
        <span
          class="tree-chevron conv-chevron"
          title={props.conv.hasTranscript ? t("claude.conversations.filesTitle") : undefined}
          onClick={(e) => {
            e.stopPropagation();
            if (props.conv.hasTranscript) setShowFiles(!showFiles());
          }}
        >
          {props.conv.hasTranscript ? (showFiles() ? "▾" : "▸") : ""}
        </span>
        <Show
          when={claudeStatus[props.conv.id]}
          fallback={
            <span class="conv-dot" classList={{ live: isOpen() }}>
              ●
            </span>
          }
        >
          <span class="conv-activity">
            <ActivityDot id={props.conv.id} />
          </span>
        </Show>
        <div class="conv-main">
          <Show when={editing()} fallback={<div class="conv-title">{props.conv.title}</div>}>
            <input
              class="inline-input"
              value={props.conv.title}
              ref={(el) => requestAnimationFrame(() => el.select())}
              onClick={(e) => e.stopPropagation()}
              onBlur={(e) => commit(e.currentTarget)}
              onKeyDown={(e) => {
                if (e.key === "Enter") commit(e.currentTarget);
                if (e.key === "Escape") setEditing(false);
              }}
            />
          </Show>
          <div class="conv-meta">
            {relativeTime(props.conv.lastActivity)}
            <Show when={props.conv.branch}>
              <span class="conv-branch">⎇ {props.conv.branch}</span>
            </Show>
          </div>
        </div>
        <span class="row-actions">
          <button
            class="icon-btn"
            title={t("common.actions.rename")}
            onClick={(e) => {
              e.stopPropagation();
              setEditing(true);
            }}
          >
            ✎
          </button>
          <button
            class="icon-btn"
            title={t("claude.conversations.hide")}
            onClick={(e) => {
              e.stopPropagation();
              void hideConversation(props.conv.id);
            }}
          >
            ×
          </button>
        </span>
      </div>
      <Show when={showFiles()}>
        <ConversationFiles conv={props.conv} />
      </Show>
    </>
  );
}

/** Barre de la liste des conversations (repliable), en haut du panneau Claude. */
export function ConversationsBar(props: { collapsed: boolean; onToggle: () => void }) {
  return (
    <div class="bar sub-bar" onClick={props.onToggle}>
      <span class="tree-chevron">{props.collapsed ? "▸" : "▾"}</span>
      <span class="bar-title">{t("claude.conversations.title")}</span>
      <Show when={visibleConversations().length}>
        <span class="badge">{visibleConversations().length}</span>
      </Show>
      <span class="bar-actions" onClick={(e) => e.stopPropagation()}>
        <button class="icon-btn" title={t("claude.newConversationTitle")} onClick={() => void newConversation()}>
          +
        </button>
      </span>
    </div>
  );
}

export function ConversationsList() {
  return (
    <div class="conversations-list">
      <Show
        when={visibleConversations().length}
        fallback={<div class="empty-hint">{t("claude.conversations.empty")}</div>}
      >
        <For each={visibleConversations()}>{(c) => <ConversationRow conv={c} />}</For>
      </Show>
    </div>
  );
}
