import { createResource, createSignal, For, Show } from "solid-js";
import { api, basename, dirname, type Conversation, type ContextUsage, type TouchedFile } from "../lib/api";
import { claudeStatus } from "../lib/claude";
import { contextLevel, contextPercent } from "../lib/contextGauge";
import { formatBytes, formatTokens } from "../lib/format";
import { t } from "../lib/i18n";
import { relativeTime } from "../lib/time";
import { hideConversation, openClaude, renameConversation, visibleConversations } from "../lib/conversations";
import { state, tabId } from "../lib/store";
import { openReview } from "../lib/tabs";
import { ActivityDot } from "./ClaudePanel";
import FileIcon from "./FileIcon";
import { ChevronDown, ChevronRight, Circle, Close, GitBranch, Pencil, TriangleAlert } from "./Icon";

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

/** Jauge du contexte au dernier tour : barre, nombre de tokens, avertissement puis alerte. */
function ContextGauge(props: { usage: ContextUsage }) {
  const level = () => contextLevel(props.usage);
  const percent = () => contextPercent(props.usage);
  const title = () => {
    const base = t("claude.conversations.context", {
      used: formatTokens(props.usage.tokens),
      window: formatTokens(props.usage.window),
    });
    if (props.usage.overflow) return `${base} : ${t("claude.conversations.contextOverflow")}`;
    const hint = level() === "alert" ? "claude.conversations.contextHintAlert" : "claude.conversations.contextHintWarn";
    return level() === "ok" ? base : `${base} : ${t(hint)}`;
  };
  return (
    <span class={`conv-gauge ${level()}`} title={title()}>
      <span class="conv-gauge-bar">
        <span class="conv-gauge-fill" style={{ width: `${percent()}%` }} />
      </span>
      <Show when={level() !== "ok"}>
        <TriangleAlert size={11} />
      </Show>
      <span>{formatTokens(props.usage.tokens)}</span>
    </span>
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
          <Show when={props.conv.hasTranscript}>
            {showFiles() ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
          </Show>
        </span>
        <Show
          when={claudeStatus[props.conv.id]}
          fallback={
            <span class="conv-dot" classList={{ live: isOpen() }}>
              <Circle size={8} class="icon-fill" />
            </span>
          }
        >
          <span class="conv-activity">
            <ActivityDot id={props.conv.id} />
          </span>
        </Show>
        <div class="conv-main">
          <Show
            when={editing()}
            fallback={
              <div class="conv-title">
                <Show when={props.conv.engine !== "claude"}>
                  <span class="chip engine-chip">Codex</span>
                </Show>
                {props.conv.title}
              </div>
            }
          >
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
            {relativeTime(Date.parse(props.conv.lastActivity) / 1000)}
            <Show when={props.conv.branch}>
              <span class="conv-branch">
                <GitBranch size={11} /> {props.conv.branch}
              </span>
            </Show>
            <Show when={props.conv.context}>{(usage) => <ContextGauge usage={usage()} />}</Show>
            <Show when={props.conv.diskBytes > 0}>
              <span class="conv-weight" title={t("claude.conversations.weight")}>
                {formatBytes(props.conv.diskBytes)}
              </span>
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
            <Pencil size={12} />
          </button>
          <button
            class="icon-btn"
            title={t("claude.conversations.hide")}
            onClick={(e) => {
              e.stopPropagation();
              void hideConversation(props.conv.id);
            }}
          >
            <Close size={12} />
          </button>
        </span>
      </div>
      <Show when={showFiles()}>
        <ConversationFiles conv={props.conv} />
      </Show>
    </>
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
