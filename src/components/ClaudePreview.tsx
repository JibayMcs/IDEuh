import { createEffect, createResource, For, Show } from "solid-js";
import { api } from "../lib/api";
import { t } from "../lib/i18n";
import { state } from "../lib/store";
import ChatText from "./graph/ChatText";
import { Claude } from "./Icon";

/**
 * Session Claude restaurée, en sommeil : ses derniers messages (lus dans le transcript), sans
 * terminal ni processus. Un clic ou une frappe la réveille (le vrai terminal relance
 * `claude --resume`).
 */
export default function ClaudePreview(props: { id: string; visible: boolean; onWake: () => void }) {
  const [messages] = createResource(
    () => (props.visible ? props.id : null),
    (id) => {
      const root = state.project?.root;
      return root ? api.conversationTail(root, id).catch(() => []) : Promise.resolve([]);
    },
  );
  let box!: HTMLDivElement;
  // Ouvert en bas, sur les derniers échanges ; le clavier réveille la session.
  createEffect(() => {
    if (!props.visible || messages.loading) return;
    requestAnimationFrame(() => {
      box.scrollTop = box.scrollHeight;
      box.focus();
    });
  });
  return (
    <div
      class="claude-preview"
      style={{ display: props.visible ? "flex" : "none" }}
      ref={box}
      tabIndex={0}
      onKeyDown={(e) => {
        if (e.ctrlKey || e.metaKey || e.altKey) return;
        e.preventDefault();
        props.onWake();
      }}
    >
      <div class="claude-preview-messages">
        <For each={messages() ?? []} fallback={<div class="tree-dim">{t("claude.preview.empty")}</div>}>
          {(m) => (
            <div class={`chat-msg ${m.role === "user" ? "chat-user" : "chat-assistant"}`}>
              <ChatText text={m.text} />
            </div>
          )}
        </For>
      </div>
      <div class="claude-preview-bar">
        <Claude size={14} />
        <span class="tree-dim">{t("claude.preview.hint")}</span>
        <span class="spacer" />
        <button class="primary" onClick={() => props.onWake()}>
          {t("claude.preview.resume")}
        </button>
      </div>
      <Show when={messages.loading}>
        <div class="tree-dim claude-preview-loading">…</div>
      </Show>
    </div>
  );
}
