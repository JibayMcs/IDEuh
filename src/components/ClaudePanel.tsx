import { For, Show } from "solid-js";
import { keyOf } from "../lib/keymap";
import { createStore } from "solid-js/store";
import { api } from "../lib/api";
import { claudeStatus, registerClaudeTerminal } from "../lib/claude";
import { t } from "../lib/i18n";
import { startTabDrag } from "../lib/drag";
import { claudeOptions, settings } from "../lib/settings";
import {
  awake,
  cancelHandoff,
  closeClaude,
  handoffDisabledReason,
  handoffs,
  startHandoff,
  conversationTitle,
  isTaskSession,
  hideConversation,
  newConversation,
  openClaude,
  refreshConversations,
  setPluginLoaded,
  visibleConversations,
  wakeClaude,
} from "../lib/conversations";
import ClaudePreview from "./ClaudePreview";
import { resizeConversations, toggleConversations, viewVisible } from "../lib/layout";
import { refreshTasks, taskBySession, tasksLoaded } from "../lib/tasks";
import { moveItem, setState, shortcutLabel, state } from "../lib/store";
import { showContextMenu } from "./ContextMenu";
import { ConversationsList } from "./Conversations";
import ResizeHandle from "./ResizeHandle";
import SlashCommandsButton from "./SlashCommands";
import Terminal from "./Terminal";
import { copyText } from "../lib/clipboard";
import { Claude, List } from "./Icon";
import { GitFork, Handshake } from "./Icon";
import { handoffPending } from "../lib/handoff";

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
              ? t("claude.activity.working")
              : s().activity === "waiting"
                ? (s().message ?? t("claude.activity.waiting"))
                : t("claude.activity.idle")
          }
        />
      )}
    </Show>
  );
}

// Par conversation : mode de permissions et options du lancement en cours, et « génération »
// du terminal (l'incrémenter remonte le terminal, donc relance la session). Partagé entre
// la barre (badge BYPASS) et le corps du panneau.
const [sessions, setSessions] = createStore<Record<string, { bypass?: boolean; options?: string; generation: number }>>(
  {},
);
const optionsKey = () => JSON.stringify(claudeOptions(false));

/** Relance des sessions (même conversation, `--resume`) : leur terminal est remonté. */
function relaunch(ids: string[]) {
  for (const id of ids)
    setSessions(id, (s) => ({ generation: (s?.generation ?? 0) + 1, bypass: undefined, options: undefined }));
}

/** Clic droit sur un onglet de session Claude. */
function sessionMenu(e: MouseEvent, id: string) {
  const tabs = state.claudeTabs;
  const i = tabs.indexOf(id);
  const others = tabs.filter((x) => x !== id);
  const closeAll = (ids: string[]) => ids.forEach(closeClaude);
  showContextMenu(e, [
    { label: t("menu.tabs.close"), action: () => closeClaude(id) },
    { label: t("menu.tabs.closeOthers"), disabled: !others.length, action: () => closeAll(others) },
    { label: t("menu.tabs.closeLeft"), disabled: i <= 0, action: () => closeAll(tabs.slice(0, i)) },
    { label: t("menu.tabs.closeRight"), disabled: i >= tabs.length - 1, action: () => closeAll(tabs.slice(i + 1)) },
    "separator",
    { label: t("menu.claude.relaunch"), action: () => relaunch([id]) },
    { label: t("menu.claude.copyId"), action: () => void copyText(id) },
    {
      label: t("menu.claude.newConversation"),
      hint: shortcutLabel(keyOf("claude.new")),
      action: () => void newConversation(),
    },
    ...(taskBySession(id)
      ? []
      : [
          "separator" as const,
          { label: t("menu.claude.hide"), danger: true, action: () => void hideConversation(id) },
        ]),
  ]);
}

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
              onContextMenu={(e) => sessionMenu(e, id)}
              title={conversationTitle(id)}
            >
              <ActivityDot id={id} />
              <Show when={sessions[id]?.bypass}>
                <span class="bypass-badge" title={t("claude.tabs.bypassTitle")}>
                  bypass
                </span>
              </Show>
              <Show when={isTaskSession(id)}>
                <GitFork size={12} />
              </Show>
              <span class="tab-name">{conversationTitle(id)}</span>
              <span
                class="tab-close"
                title={t("claude.tabs.closeTitle")}
                onClick={(e) => {
                  e.stopPropagation();
                  closeClaude(id);
                }}
              />
            </div>
          )}
        </For>
      </div>
      <button
        class="icon-btn history-toggle"
        classList={{ on: state.layout.conversationsOpen }}
        title={t("claude.conversations.toggle", { count: visibleConversations().length })}
        onPointerDown={(e) => e.stopPropagation()}
        onClick={toggleConversations}
      >
        <List />
        <Show when={visibleConversations().length}>
          <span class="history-count">{visibleConversations().length}</span>
        </Show>
      </button>
      <SlashCommandsButton />
      <button
        class="icon-btn"
        title={handoffDisabledReason(state.activeClaude) ?? t("claude.handoff.title")}
        disabled={!!handoffDisabledReason(state.activeClaude)}
        onPointerDown={(e) => e.stopPropagation()}
        onClick={() => state.activeClaude && startHandoff(state.activeClaude)}
      >
        <Handshake />
      </button>
      <button
        class="icon-btn"
        title={t("claude.newConversationTitle")}
        onClick={() => void newConversation()}
        onContextMenu={(e) =>
          showContextMenu(e, [
            { label: t("claude.newWith", { name: "Claude" }), action: () => void newConversation("claude") },
            { label: t("claude.newWith", { name: "Codex" }), action: () => void newConversation("codex") },
          ])
        }
      >
        +
      </button>
    </>
  );
}

/**
 * Corps du panneau Claude : historique des conversations (affiché par le bouton ☰ de la
 * barre) puis un vrai `claude`
 * interactif dans un PTY par conversation ouverte. Les terminaux restent vivants quand
 * on change d'onglet ou qu'on déplace le panneau (seul l'affichage bascule).
 */
export function ClaudeBody() {
  const root = () => state.project!.root;

  const launch = async (id: string) => {
    // Session d'une tâche parallèle : lancée dans son worktree, avec son autonomie.
    await tasksLoaded();
    const task = taskBySession(id);
    const spec = task ? await api.taskLaunch(root(), task.id) : await api.conversationLaunch(root(), id);
    setSessions(id, (s) => ({ generation: s?.generation ?? 0, bypass: spec.bypass, options: optionsKey() }));
    setPluginLoaded(id, spec.plugin);
    void (task ? refreshTasks() : refreshConversations());
    return spec;
  };

  /** Sessions lancées dans un autre mode que celui demandé par le switch Bypass (les tâches
   *  ont leur propre autonomie, choisie à leur création). */
  const bypassOutdated = () =>
    state.claudeTabs.filter((id) => {
      const b = sessions[id]?.bypass;
      return b !== undefined && b !== settings.security.bypassPermissions && !taskBySession(id);
    });
  /** Sessions lancées avec d'autres options (Préférences > Claude). Les options du mode
   *  Bypass n'interviennent que via le switch, déjà couvert au-dessus. */
  const optionsOutdated = () =>
    state.claudeTabs.filter((id) => {
      const o = sessions[id]?.options;
      return o !== undefined && o !== optionsKey();
    });
  const outdated = () => [...new Set([...bypassOutdated(), ...optionsOutdated()])];

  const latest = () => visibleConversations()[0];

  return (
    <div class="claude-panel">
      <Show when={state.layout.conversationsOpen}>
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
              ? t("claude.banner.bypassOn")
              : t("claude.banner.bypassOff")
            : t("claude.banner.optionsChanged")}
          <button onClick={() => relaunch(outdated())}>
            {t("claude.banner.relaunch", { count: outdated().length })}
          </button>
        </div>
      </Show>

      <Show when={state.activeClaude && handoffs[state.activeClaude] && handoffPending(handoffs[state.activeClaude]!)}>
        <div class="banner">
          {t("claude.handoff.running")}
          <button onClick={() => cancelHandoff(state.activeClaude!)}>{t("claude.handoff.cancel")}</button>
        </div>
      </Show>

      <div class="claude-body">
        <For each={state.claudeTabs}>
          {(id) => (
            <Show when={`gen-${sessions[id]?.generation ?? 0}`} keyed>
              {(_generation) => (
                <Show
                  when={awake[id]}
                  fallback={
                    <ClaudePreview
                      id={id}
                      visible={state.activeClaude === id && viewVisible("claude")}
                      onWake={() => wakeClaude(id)}
                    />
                  }
                >
                  <Terminal
                    cwd={root()}
                    visible={state.activeClaude === id && viewVisible("claude")}
                    autoFocus
                    lazy
                    expose={(handle) => registerClaudeTerminal(id, handle)}
                    command={() => launch(id)}
                    onExit={() => void (taskBySession(id) ? refreshTasks() : refreshConversations())}
                  />
                </Show>
              )}
            </Show>
          )}
        </For>
        <Show when={!state.claudeTabs.length}>
          <div class="claude-empty">
            <div class="claude-logo">
              <Claude size={44} />
            </div>
            <p>{t("claude.empty.noSession")}</p>
            <div class="claude-empty-new">
              <button class="primary" onClick={() => void newConversation("claude")}>
                {t("claude.newWith", { name: "Claude" })}
              </button>
              <button class="primary" onClick={() => void newConversation("codex")}>
                {t("claude.newWith", { name: "Codex" })}
              </button>
            </div>
            <Show when={latest()}>
              {(conv) => (
                <button onClick={() => openClaude(conv().id)}>
                  {t("claude.empty.resume", { title: conv().title })}
                </button>
              )}
            </Show>
          </div>
        </Show>
      </div>
    </div>
  );
}
