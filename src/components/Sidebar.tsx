import { createMemo, createResource, createSignal, For, type JSX, Show } from "solid-js";
import { api, basename, dirname, type ChangeKind, type Conversation, type TouchedFile } from "../lib/api";
import {
  hideConversation,
  newConversation,
  openClaude,
  openDiff,
  openReview,
  renameConversation,
  state,
  tabId,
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

const [filterByConversation, setFilterByConversation] = createSignal(
  localStorage.getItem("ideuh.changesFilter") === "on",
);

/** Fichiers modifiés par une conversation, rechargés quand son transcript avance. */
function useTouchedFiles(conv: () => Conversation | undefined) {
  const [files] = createResource(
    () => {
      const c = conv();
      return c?.hasTranscript ? { id: c.id, at: c.lastActivity } : undefined;
    },
    ({ id }) => api.conversationFiles(state.project!.root, id).catch((): TouchedFile[] => []),
  );
  return files;
}

const activeConversation = () => state.conversations.find((c) => c.id === state.activeClaude);

function Changes() {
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

function relativeTime(iso: string): string {
  const diff = (Date.now() - new Date(iso).getTime()) / 1000;
  if (diff < 60) return "à l'instant";
  if (diff < 3600) return `il y a ${Math.floor(diff / 60)} min`;
  if (diff < 86400) return `il y a ${Math.floor(diff / 3600)} h`;
  if (diff < 7 * 86400) return `il y a ${Math.floor(diff / 86400)} j`;
  return new Date(iso).toLocaleDateString();
}

/** Fichiers modifiés par la conversation ; un clic ouvre le diff « avant la conversation ». */
function ConversationFiles(props: { conv: Conversation }) {
  const files = useTouchedFiles(() => props.conv);
  const root = () => state.project!.root;
  return (
    <div class="conv-files">
      <Show when={!files.loading || files.latest} fallback={<div class="empty-hint">…</div>}>
        <For each={files.latest} fallback={<div class="empty-hint">Aucun fichier modifié</div>}>
          {(f) => {
            const rel = f.inProject ? f.path.slice(root().length + 1) : f.path;
            const letter = !f.exists ? "D" : f.created ? "A" : "M";
            const kind = !f.exists ? "deleted" : f.created ? "added" : "modified";
            return (
              <div
                class={`tree-row git-${kind}`}
                classList={{ active: state.activeTab === tabId("review", f.path, props.conv.id) }}
                onClick={() => openReview(props.conv.id, f.path)}
                title={`${f.path}\nDiff avant la conversation / maintenant`}
              >
                <span class={`change-letter git-${kind}`}>{letter}</span>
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
        title={props.conv.tracked ? props.conv.title : `${props.conv.title}\n(session lancée hors d'IDEuh)`}
      >
        <span
          class="tree-chevron conv-chevron"
          title={props.conv.hasTranscript ? "Fichiers modifiés par cette conversation" : undefined}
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
      <Show when={showFiles()}>
        <ConversationFiles conv={props.conv} />
      </Show>
    </>
  );
}

export default function Sidebar() {
  return (
    <aside class="sidebar">
      <Section
        id="changes"
        title="Changes"
        count={state.git.changes.length}
        actions={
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
        }
      >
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
