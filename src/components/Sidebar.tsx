import { createSignal, For, type JSX, Show } from "solid-js";
import { basename, dirname, type ChangeKind, type Conversation } from "../lib/api";
import {
  hideConversation,
  newConversation,
  openClaude,
  openDiff,
  renameConversation,
  state,
  visibleConversations,
} from "../lib/store";
import { claudeStatus } from "../lib/claude";
import { ActivityDot } from "./ClaudePanel";
import FileTree from "./FileTree";

const KIND_LETTER: Record<ChangeKind, string> = {
  modified: "M",
  added: "A",
  deleted: "D",
  renamed: "R",
  untracked: "U",
  conflicted: "C",
};

function Section(props: {
  id: string;
  title: string;
  count?: number;
  grow?: boolean;
  actions?: JSX.Element;
  children: JSX.Element;
}) {
  const key = `ideuh.section.${props.id}`;
  const [open, setOpen] = createSignal(localStorage.getItem(key) !== "closed");
  const toggle = () => {
    setOpen(!open());
    localStorage.setItem(key, open() ? "open" : "closed");
  };
  return (
    <section class="side-section" classList={{ grow: props.grow && open(), collapsed: !open() }}>
      <header onClick={toggle}>
        <span class="tree-chevron">{open() ? "▾" : "▸"}</span>
        <span class="side-title">{props.title}</span>
        <Show when={props.count}>
          <span class="badge">{props.count}</span>
        </Show>
        <span class="side-actions" onClick={(e) => e.stopPropagation()}>
          {props.actions}
        </span>
      </header>
      <Show when={open()}>
        <div class="side-body">{props.children}</div>
      </Show>
    </section>
  );
}

function Changes() {
  return (
    <Show when={state.git.isRepo} fallback={<div class="empty-hint">Pas un dépôt Git</div>}>
      <Show when={state.git.changes.length} fallback={<div class="empty-hint">Aucune modification</div>}>
        <For each={state.git.changes}>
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

function relativeTime(iso: string): string {
  const diff = (Date.now() - new Date(iso).getTime()) / 1000;
  if (diff < 60) return "à l'instant";
  if (diff < 3600) return `il y a ${Math.floor(diff / 60)} min`;
  if (diff < 86400) return `il y a ${Math.floor(diff / 3600)} h`;
  if (diff < 7 * 86400) return `il y a ${Math.floor(diff / 86400)} j`;
  return new Date(iso).toLocaleDateString();
}

function ConversationRow(props: { conv: Conversation }) {
  const [editing, setEditing] = createSignal(false);
  const isOpen = () => state.claudeTabs.includes(props.conv.id);

  function commit(input: HTMLInputElement) {
    setEditing(false);
    const title = input.value.trim();
    if (title && title !== props.conv.title) void renameConversation(props.conv.id, title);
  }

  return (
    <div
      class="conv-row"
      classList={{ active: state.activeClaude === props.conv.id, external: !props.conv.tracked }}
      onClick={() => !editing() && openClaude(props.conv.id)}
      onDblClick={() => setEditing(true)}
      title={props.conv.tracked ? props.conv.title : `${props.conv.title}\n(session lancée hors d'IDEuh)`}
    >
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
          title="Renommer"
          onClick={(e) => {
            e.stopPropagation();
            setEditing(true);
          }}
        >
          ✎
        </button>
        <button
          class="icon-btn"
          title="Masquer (le transcript Claude est conservé)"
          onClick={(e) => {
            e.stopPropagation();
            void hideConversation(props.conv.id);
          }}
        >
          ×
        </button>
      </span>
    </div>
  );
}

export default function Sidebar() {
  return (
    <aside class="sidebar">
      <Section id="changes" title="Changes" count={state.git.changes.length}>
        <Changes />
      </Section>
      <Section id="files" title="Files" grow>
        <FileTree root={state.project!.root} />
      </Section>
      <Section
        id="conversations"
        title="Conversations"
        count={visibleConversations().length}
        actions={
          <button class="icon-btn" title="Nouvelle conversation" onClick={() => void newConversation()}>
            +
          </button>
        }
      >
        <Show when={visibleConversations().length} fallback={<div class="empty-hint">Aucune conversation</div>}>
          <For each={visibleConversations()}>{(c) => <ConversationRow conv={c} />}</For>
        </Show>
      </Section>
    </aside>
  );
}
