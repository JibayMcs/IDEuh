import { For, Show } from "solid-js";
import { createStore } from "solid-js/store";
import { api } from "../lib/api";
import { claudeStatus, registerClaudeTerminal } from "../lib/claude";
import { startTabDrag } from "../lib/drag";
import { claudeOptions, settings } from "../lib/settings";
import {
  closeClaude,
  conversationTitle,
  moveItem,
  newConversation,
  openClaude,
  refreshConversations,
  resizeConversations,
  setState,
  state,
  viewVisible,
  visibleConversations,
} from "../lib/store";
import { ConversationsBar, ConversationsList } from "./Conversations";
import ResizeHandle from "./ResizeHandle";
import SlashCommandsButton from "./SlashCommands";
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

// Par conversation : mode de permissions et options du lancement en cours, et « génération »
// du terminal (l'incrémenter remonte le terminal, donc relance la session). Partagé entre
// la barre (badge BYPASS) et le corps du panneau.
const [sessions, setSessions] = createStore<
  Record<string, { bypass?: boolean; options?: string; generation: number }>
>({});
const optionsKey = () => JSON.stringify(claudeOptions(false));

/** Onglets des sessions Claude ouvertes, dans la barre du panneau ; réordonnables au glisser. */
export function ClaudeTabs() {
  return (
    <>
      <div class="tab-strip">
        <For each={state.claudeTabs}>
          {(id, i) => (
            <div
              class="tab"
              data-tab
              classList={{ active: state.activeClaude === id }}
              onClick={() => setState("activeClaude", id)}
              onPointerDown={(e) => {
                e.stopPropagation();
                startTabDrag(e, {
                  label: conversationTitle(id),
                  from: i(),
                  onReorder: (from, to) => setState("claudeTabs", (t) => moveItem(t, from, to)),
                });
              }}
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
      <SlashCommandsButton />
      <button class="icon-btn" title="Nouvelle conversation (Ctrl+Maj+N)" onClick={() => void newConversation()}>
        +
      </button>
    </>
  );
}

/**
 * Corps du panneau Claude : liste des conversations (repliable) puis un vrai `claude`
 * interactif dans un PTY par conversation ouverte. Les terminaux restent vivants quand
 * on change d'onglet ou qu'on déplace le panneau (seul l'affichage bascule).
 */
export function ClaudeBody() {
  const root = () => state.project!.root;

  const launch = async (id: string) => {
    const spec = await api.conversationLaunch(root(), id);
    setSessions(id, (s) => ({ generation: s?.generation ?? 0, bypass: spec.bypass, options: optionsKey() }));
    void refreshConversations();
    return spec;
  };

  /** Sessions lancées dans un autre mode que celui demandé par le switch Bypass. */
  const bypassOutdated = () =>
    state.claudeTabs.filter((id) => {
      const b = sessions[id]?.bypass;
      return b !== undefined && b !== settings.security.bypassPermissions;
    });
  /** Sessions lancées avec d'autres options (Préférences > Claude). Les options du mode
   *  Bypass n'interviennent que via le switch, déjà couvert au-dessus. */
  const optionsOutdated = () =>
    state.claudeTabs.filter((id) => {
      const o = sessions[id]?.options;
      return o !== undefined && o !== optionsKey();
    });
  const outdated = () => [...new Set([...bypassOutdated(), ...optionsOutdated()])];

  const relaunch = (ids: string[]) => {
    for (const id of ids)
      setSessions(id, (s) => ({ generation: (s?.generation ?? 0) + 1, bypass: undefined, options: undefined }));
  };

  const latest = () => visibleConversations()[0];
  const collapsed = () => state.layout.conversationsCollapsed;

  return (
    <div class="claude-panel">
      <ConversationsBar
        collapsed={collapsed()}
        onToggle={() => setState("layout", "conversationsCollapsed", (c) => !c)}
      />
      <Show when={!collapsed()}>
        <div class="conversations-pane" style={{ height: `${state.layout.conversationsHeight}px` }}>
          <ConversationsList />
        </div>
        <ResizeHandle
          direction="vertical"
          sign={1}
          size={() => state.layout.conversationsHeight}
          onResize={resizeConversations}
        />
      </Show>

      <Show when={outdated().length}>
        <div class="banner">
          {bypassOutdated().length
            ? settings.security.bypassPermissions
              ? "Bypass activé : les sessions ouvertes demandent encore les permissions."
              : "Bypass désactivé : des sessions ouvertes tournent encore sans restriction."
            : "Options de lancement de Claude modifiées : les sessions ouvertes utilisent les anciennes."}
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
                  visible={state.activeClaude === id && viewVisible("claude")}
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
