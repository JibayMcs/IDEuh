import { For, Show } from "solid-js";
import { createStore } from "solid-js/store";
import { api } from "../lib/api";
import { claudeStatus, registerClaudeTerminal } from "../lib/claude";
import { settings } from "../lib/settings";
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

/** Pastille d'activité : tourne quand Claude travaille, orange quand il attend une réponse. */
export function ActivityDot(props: { id: string }) {
  const status = () => claudeStatus[props.id];
  return (
    <Show when={status()}>
      {(s) => (
        <span
          class={`activity activity-${s().activity}`}
          title={
            s().activity === "working"
              ? "Claude travaille…"
              : s().activity === "waiting"
                ? (s().message ?? "Claude attend votre réponse")
                : "Claude attend une nouvelle demande"
          }
        />
      )}
    </Show>
  );
}

/**
 * Panneau Claude Code : un vrai `claude` interactif dans un PTY par conversation ouverte.
 * Les terminaux restent vivants quand on change d'onglet (seul l'affichage bascule).
 */
export default function ClaudePanel() {
  const root = () => state.project!.root;
  // Par conversation : mode de permissions du lancement en cours, et « génération »
  // du terminal (l'incrémenter remonte le terminal, donc relance la session).
  const [sessions, setSessions] = createStore<Record<string, { bypass?: boolean; generation: number }>>({});

  const launch = async (id: string) => {
    const spec = await api.conversationLaunch(root(), id);
    setSessions(id, (s) => ({ generation: s?.generation ?? 0, bypass: spec.bypass }));
    void refreshConversations();
    return spec;
  };

  /** Sessions lancées dans un autre mode que celui actuellement demandé par le switch. */
  const outdated = () =>
    state.claudeTabs.filter((id) => {
      const b = sessions[id]?.bypass;
      return b !== undefined && b !== settings.security.bypassPermissions;
    });

  const relaunch = (ids: string[]) => {
    for (const id of ids) setSessions(id, (s) => ({ generation: (s?.generation ?? 0) + 1, bypass: undefined }));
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
                <ActivityDot id={id} />
                <Show when={sessions[id]?.bypass}>
                  <span class="bypass-badge" title="Session lancée sans demande de permissions">
                    bypass
                  </span>
                </Show>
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

      <Show when={outdated().length}>
        <div class="banner">
          {settings.security.bypassPermissions
            ? "Bypass activé : les sessions ouvertes demandent encore les permissions."
            : "Bypass désactivé : des sessions ouvertes tournent encore sans restriction."}
          <button onClick={() => relaunch(outdated())}>
            Relancer {outdated().length > 1 ? `les ${outdated().length} sessions` : "la session"}
          </button>
        </div>
      </Show>

      <div class="claude-body">
        <For each={state.claudeTabs}>
          {(id) => (
            <Show when={`gen-${sessions[id]?.generation ?? 0}`} keyed>
              {(_generation) => (
                <Terminal
                  cwd={root()}
                  visible={state.activeClaude === id && state.layout.showRight}
                  autoFocus
                  lazy
                  expose={(handle) => registerClaudeTerminal(id, handle)}
                  command={() => launch(id)}
                  onExit={() => void refreshConversations()}
                />
              )}
            </Show>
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
