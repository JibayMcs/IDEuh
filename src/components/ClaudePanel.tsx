import { For, Show } from "solid-js";
import { api } from "../lib/api";
import {
  closeClaude,
  conversationTitle,
  newConversation,
  openClaude,
  refreshConversations,
  setState,
  state,
  visibleConversations,
} from "../lib/store";
import Terminal from "./Terminal";

/**
 * Panneau Claude Code : un vrai `claude` interactif dans un PTY par conversation ouverte.
 * Les terminaux restent vivants quand on change d'onglet (seul l'affichage bascule).
 */
export default function ClaudePanel() {
  const root = () => state.project!.root;

  const launch = async (id: string) => {
    const spec = await api.conversationLaunch(root(), id);
    void refreshConversations();
    return spec;
  };

  const latest = () => visibleConversations()[0];

  return (
    <div class="claude-panel">
      <div class="panel-header">
        <div class="claude-tabs">
          <For each={state.claudeTabs}>
            {(id) => (
              <div
                class="claude-tab"
                classList={{ active: state.activeClaude === id }}
                onClick={() => setState("activeClaude", id)}
                onMouseDown={(e) => e.button === 1 && closeClaude(id)}
                title={conversationTitle(id)}
              >
                <span class="tab-name">{conversationTitle(id)}</span>
                <span
                  class="tab-close"
                  title="Fermer (la conversation reste reprenable)"
                  onClick={(e) => {
                    e.stopPropagation();
                    closeClaude(id);
                  }}
                />
              </div>
            )}
          </For>
        </div>
        <button class="icon-btn" title="Nouvelle conversation (Ctrl+Maj+N)" onClick={() => void newConversation()}>
          +
        </button>
      </div>

      <div class="claude-body">
        <For each={state.claudeTabs}>
          {(id) => (
            <Terminal
              cwd={root()}
              visible={state.activeClaude === id && state.layout.showRight}
              autoFocus
              command={() => launch(id)}
              onExit={() => void refreshConversations()}
            />
          )}
        </For>
        <Show when={!state.claudeTabs.length}>
          <div class="claude-empty">
            <div class="claude-logo">✳</div>
            <p>Aucune session Claude ouverte</p>
            <button class="primary" onClick={() => void newConversation()}>
              Nouvelle conversation
            </button>
            <Show when={latest()}>
              {(conv) => <button onClick={() => openClaude(conv().id)}>Reprendre « {conv().title} »</button>}
            </Show>
          </div>
        </Show>
      </div>
    </div>
  );
}
