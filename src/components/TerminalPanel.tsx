import { For, Show } from "solid-js";
import { startTabDrag } from "../lib/drag";
import { t } from "../lib/i18n";
import { addTerminal, closeTerminal, moveItem, setState, state, viewVisible } from "../lib/store";
import Terminal from "./Terminal";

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
                  label: t("terminal.tab", { n: i() + 1 }),
                  from: i(),
                  onReorder: (from, to) => setState("terminals", (t) => moveItem(t, from, to)),
                });
              }}
              onMouseDown={(e) => e.button === 1 && closeTerminal(id)}
            >
              <span class="tab-name">{t("terminal.tab", { n: i() + 1 })}</span>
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
      <button class="icon-btn" title={t("terminal.newTitle")} onClick={addTerminal}>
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
            cwd={state.project!.root}
            visible={viewVisible("terminal") && state.activeTerminal === id}
            autoFocus
            command={async () => ({})}
          />
        )}
      </For>
      <Show when={!state.terminals.length}>
        <div class="claude-empty">
          <button onClick={addTerminal}>{t("terminal.new")}</button>
        </div>
      </Show>
    </div>
  );
}
