import { onCleanup, onMount, Show } from "solid-js";
import { newConversation } from "../lib/conversations";
import { resizePanel, showView, toggleView, zoneShown } from "../lib/layout";
import { addTerminal, pickProject } from "../lib/project";
import { openOrchestrate } from "../lib/orchestrator";
import { state } from "../lib/store";
import { closeTab, saveActive } from "../lib/tabs";
import { openCommandPalette } from "./CommandPalette";
import { createViewBodies, DockProvider, Zone } from "./Dock";
import EditorArea from "./EditorArea";
import { openPreferences } from "./Preferences";
import { openQuickOpen } from "./QuickOpen";
import { focusSearch } from "./Search";
import { openSymbolSearch } from "./SymbolSearch";
import ResizeHandle from "./ResizeHandle";

/** Raccourcis globaux. Les combinaisons Ctrl ne s'appliquent pas dans un terminal (Ctrl+S, Ctrl+W… y ont un sens). */
function useShortcuts() {
  const onKey = (e: KeyboardEvent) => {
    const inTerminal = (e.target as HTMLElement | null)?.closest?.(".xterm") != null;
    const key = e.key.toLowerCase();
    let handled = true;

    if (e.altKey && !e.ctrlKey && !e.shiftKey && e.code === "Digit1") toggleView("files");
    else if (e.altKey && !e.ctrlKey && !e.shiftKey && e.code === "Digit2") toggleView("claude");
    else if (e.altKey && !e.ctrlKey && !e.shiftKey && (e.code === "Digit3" || e.code === "F12")) toggleView("terminal");
    else if (e.ctrlKey && e.shiftKey && key === "n") void newConversation();
    else if (e.ctrlKey && !e.shiftKey && key === ",") openPreferences();
    else if (e.ctrlKey && !e.shiftKey && key === "p") openQuickOpen();
    else if (e.ctrlKey && !e.shiftKey && key === "t" && !inTerminal) openSymbolSearch();
    else if (e.ctrlKey && e.shiftKey && key === "f") focusSearch();
    else if (e.ctrlKey && e.shiftKey && key === "p") openCommandPalette();
    else if (e.ctrlKey && e.shiftKey && key === "t") {
      addTerminal();
      showView("terminal");
    } else if (inTerminal) handled = false;
    else if (e.ctrlKey && !e.shiftKey && key === "s") void saveActive();
    else if (e.ctrlKey && !e.shiftKey && key === "w") state.activeTab && void closeTab(state.activeTab);
    else if (e.ctrlKey && !e.shiftKey && key === "o") void pickProject();
    else if (e.ctrlKey && e.shiftKey && key === "o" && state.git.isRepo) openOrchestrate();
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
  // Contenu des panneaux créé une seule fois : il est ensuite déplacé d'une zone à l'autre.
  const bodies = createViewBodies();
  // Éditeur masqué : le panneau de droite (sinon celui de gauche) prend la largeur libérée ;
  // sans panneau latéral, c'est la zone basse qui prend toute la hauteur.
  const fill = () => (layout().showCenter ? null : zoneShown("right") ? "right" : zoneShown("left") ? "left" : null);
  const topShown = () => layout().showCenter || zoneShown("left") || zoneShown("right");

  return (
    <DockProvider bodies={bodies}>
      <div class="workbench">
        <div class="workbench-main">
          <div class="workbench-top" style={{ display: topShown() ? undefined : "none" }}>
            <Show when={zoneShown("left")}>
              <div class="panel left" style={fill() === "left" ? { flex: "1 1 0" } : { width: `${layout().left}px` }}>
                <Zone zone="left" />
              </div>
              <Show when={fill() !== "left"}>
                <ResizeHandle
                  direction="horizontal"
                  sign={1}
                  size={() => layout().left}
                  onResize={(s) => resizePanel("left", s)}
                />
              </Show>
            </Show>

            {/* Masqué plutôt que démonté : onglets, modèles et état de Monaco sont conservés. */}
            <div class="panel center" style={{ display: layout().showCenter ? undefined : "none" }}>
              <EditorArea />
            </div>

            <Show when={zoneShown("right")}>
              <Show when={layout().showCenter}>
                <ResizeHandle
                  direction="horizontal"
                  sign={-1}
                  size={() => layout().right}
                  onResize={(s) => resizePanel("right", s)}
                />
              </Show>
              <div
                class="panel right"
                style={fill() === "right" ? { flex: "1 1 0" } : { width: `${layout().right}px` }}
              >
                <Zone zone="right" />
              </div>
            </Show>
          </div>

          <Show when={zoneShown("bottom")}>
            <Show when={topShown()}>
              <ResizeHandle
                direction="vertical"
                sign={-1}
                size={() => layout().bottom}
                onResize={(s) => resizePanel("bottom", s)}
              />
            </Show>
            <div class="panel bottom" style={topShown() ? { height: `${layout().bottom}px` } : { flex: "1 1 0" }}>
              <Zone zone="bottom" />
            </div>
          </Show>
        </div>
      </div>
    </DockProvider>
  );
}
