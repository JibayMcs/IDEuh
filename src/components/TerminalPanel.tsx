import { For, Show } from "solid-js";
import { keyOf } from "../lib/keymap";
import { startTabDrag } from "../lib/drag";
import { t } from "../lib/i18n";
import { showView, viewVisible } from "../lib/layout";
import { addTerminal, closeTerminal } from "../lib/project";
import { moveItem, setState, shortcutLabel, state } from "../lib/store";
import { showContextMenu } from "./ContextMenu";
import Terminal from "./Terminal";
import { markRunning, running, trackRun } from "../lib/run";
import { GitFork, Play, Stop } from "./Icon";

/** Clic droit sur un onglet de terminal. */
function terminalMenu(e: MouseEvent, id: number) {
  const tabs = state.terminals;
  const i = tabs.indexOf(id);
  const closeAll = (ids: number[]) => ids.forEach(closeTerminal);
  showContextMenu(e, [
    { label: t("menu.tabs.close"), action: () => closeTerminal(id) },
    {
      label: t("menu.tabs.closeOthers"),
      disabled: tabs.length < 2,
      action: () => closeAll(tabs.filter((x) => x !== id)),
    },
    { label: t("menu.tabs.closeLeft"), disabled: i <= 0, action: () => closeAll(tabs.slice(0, i)) },
    { label: t("menu.tabs.closeRight"), disabled: i >= tabs.length - 1, action: () => closeAll(tabs.slice(i + 1)) },
    "separator",
    {
      label: t("menu.terminalTabs.new"),
      hint: shortcutLabel(keyOf("terminal.new")),
      action: () => {
        addTerminal();
        showView("terminal");
      },
    },
  ]);
}

/** Nom de l'onglet : numéro, ou titre de la tâche pour un terminal dans son worktree. */
const terminalLabel = (id: number, i: number) => {
  const info = state.terminalInfo[id];
  return info ? info.title : t("terminal.tab", { n: i + 1 });
};

/** Onglets des terminaux, dans la barre du panneau ; réordonnables au glisser. */
export function TerminalTabs() {
  return (
    <>
      <div class="tab-strip">
        <For each={state.terminals}>
          {(id, i) => (
            <div
              class="tab"
              data-tab
              classList={{ active: state.activeTerminal === id }}
              onClick={() => setState("activeTerminal", id)}
              onPointerDown={(e) => {
                e.stopPropagation();
                startTabDrag(e, {
                  label: terminalLabel(id, i()),
                  from: i(),
                  onReorder: (from, to) => setState("terminals", (t) => moveItem(t, from, to)),
                });
              }}
              onMouseDown={(e) => e.button === 1 && closeTerminal(id)}
              onContextMenu={(e) => terminalMenu(e, id)}
              title={state.terminalInfo[id]?.cwd}
            >
              <Show when={state.terminalInfo[id]}>
                {(info) =>
                  info().run ? (
                    running[info().run!] ? (
                      <Play size={11} class="run-on" />
                    ) : (
                      <Stop size={11} />
                    )
                  ) : (
                    <GitFork size={12} />
                  )
                }
              </Show>
              <span class="tab-name">{terminalLabel(id, i())}</span>
              <span
                class="tab-close"
                title={t("common.actions.close")}
                onClick={(e) => {
                  e.stopPropagation();
                  closeTerminal(id);
                }}
              />
            </div>
          )}
        </For>
      </div>
      <button class="icon-btn" title={t("terminal.newTitle")} onClick={() => addTerminal()}>
        +
      </button>
    </>
  );
}

export function TerminalBody() {
  return (
    <div class="terminal-stack">
      <For each={state.terminals}>
        {(id) => (
          <Terminal
            cwd={state.terminalInfo[id]?.cwd ?? state.project!.root}
            visible={viewVisible("terminal") && state.activeTerminal === id}
            autoFocus
            command={async () => {
              const info = state.terminalInfo[id];
              return info?.shellCommand ? { shellCommand: info.shellCommand, env: info.env } : {};
            }}
            expose={(handle) => trackRun(id, handle)}
            onStart={() => markRunning(id, true)}
            onExit={() => markRunning(id, false)}
          />
        )}
      </For>
      <Show when={!state.terminals.length}>
        <div class="claude-empty">
          <button onClick={() => addTerminal()}>{t("terminal.new")}</button>
        </div>
      </Show>
    </div>
  );
}
