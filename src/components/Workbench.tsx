import { For, onCleanup, onMount, Show } from "solid-js";
import {
  addTerminal,
  closeTab,
  closeTerminal,
  newConversation,
  pickProject,
  resizePanel,
  saveActive,
  setState,
  state,
  togglePanel,
} from "../lib/store";
import ClaudePanel from "./ClaudePanel";
import { openPreferences } from "./Preferences";
import { openQuickOpen } from "./QuickOpen";
import EditorArea from "./EditorArea";
import ResizeHandle from "./ResizeHandle";
import Sidebar from "./Sidebar";
import Terminal from "./Terminal";

/** Raccourcis globaux. Les combinaisons Ctrl ne s'appliquent pas dans un terminal (Ctrl+S, Ctrl+W… y ont un sens). */
function useShortcuts() {
  const onKey = (e: KeyboardEvent) => {
    const inTerminal = (e.target as HTMLElement | null)?.closest?.(".xterm") != null;
    const key = e.key.toLowerCase();
    let handled = true;

    if (e.altKey && !e.ctrlKey && !e.shiftKey && e.code === "Digit1") togglePanel("showLeft");
    else if (e.altKey && !e.ctrlKey && !e.shiftKey && e.code === "Digit2") togglePanel("showRight");
    else if (e.altKey && !e.ctrlKey && !e.shiftKey && (e.code === "Digit3" || e.code === "F12")) togglePanel("showBottom");
    else if (e.ctrlKey && e.shiftKey && key === "n") void newConversation();
    else if (e.ctrlKey && !e.shiftKey && key === ",") openPreferences();
    else if (e.ctrlKey && !e.shiftKey && key === "p") openQuickOpen();
    else if (e.ctrlKey && e.shiftKey && key === "t") {
      addTerminal();
      setState("layout", "showBottom", true);
    }
    else if (inTerminal) handled = false;
    else if (e.ctrlKey && !e.shiftKey && key === "s") void saveActive();
    else if (e.ctrlKey && !e.shiftKey && key === "w") state.activeTab && void closeTab(state.activeTab);
    else if (e.ctrlKey && !e.shiftKey && key === "o") void pickProject();
    else handled = false;

    if (handled) {
      e.preventDefault();
      e.stopPropagation();
    }
  };
  // Phase de capture : on passe avant Monaco et xterm.
  onMount(() => window.addEventListener("keydown", onKey, true));
  onCleanup(() => window.removeEventListener("keydown", onKey, true));
}

export default function Workbench() {
  useShortcuts();
  const layout = () => state.layout;
  const root = () => state.project!.root;

  return (
    <div class="workbench">
      <div class="workbench-main">
        <div class="workbench-top">
          <Show when={layout().showLeft}>
            <div class="panel left" style={{ width: `${layout().left}px` }}>
              <Sidebar />
            </div>
            <ResizeHandle direction="horizontal" sign={1} size={() => layout().left} onResize={(s) => resizePanel("left", s)} />
          </Show>

          <div class="panel center">
            <EditorArea />
          </div>

          {/* Toujours monté : masquer le panneau ne doit pas tuer les sessions Claude. */}
          <ResizeHandle
            direction="horizontal"
            sign={-1}
            size={() => layout().right}
            onResize={(s) => resizePanel("right", s)}
            hidden={!layout().showRight}
          />
          <div class="panel right" style={{ width: `${layout().right}px`, display: layout().showRight ? "flex" : "none" }}>
            <ClaudePanel />
          </div>
        </div>

        <ResizeHandle
          direction="vertical"
          sign={-1}
          size={() => layout().bottom}
          onResize={(s) => resizePanel("bottom", s)}
          hidden={!layout().showBottom}
        />
        <div class="panel bottom" style={{ height: `${layout().bottom}px`, display: layout().showBottom ? "flex" : "none" }}>
          <div class="panel-header">
            <div class="claude-tabs">
              <For each={state.terminals}>
                {(id, i) => (
                  <div
                    class="claude-tab"
                    classList={{ active: state.activeTerminal === id }}
                    onClick={() => setState("activeTerminal", id)}
                    onMouseDown={(e) => e.button === 1 && closeTerminal(id)}
                  >
                    <span class="tab-name">Terminal {i() + 1}</span>
                    <span
                      class="tab-close"
                      title="Fermer"
                      onClick={(e) => {
                        e.stopPropagation();
                        closeTerminal(id);
                      }}
                    />
                  </div>
                )}
              </For>
            </div>
            <button class="icon-btn" title="Nouveau terminal (Ctrl+Maj+T)" onClick={addTerminal}>
              +
            </button>
          </div>
          <div class="terminal-stack">
            <For each={state.terminals}>
              {(id) => (
                <Terminal
                  cwd={root()}
                  visible={layout().showBottom && state.activeTerminal === id}
                  autoFocus
                  command={async () => ({})}
                />
              )}
            </For>
            <Show when={!state.terminals.length}>
              <div class="claude-empty">
                <button onClick={addTerminal}>Nouveau terminal</button>
              </div>
            </Show>
          </div>
        </div>
      </div>
    </div>
  );
}
