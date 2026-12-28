import { onCleanup, onMount, Show } from "solid-js";
import { newConversation } from "../lib/conversations";
import { resizePanel, showView, toggleView, zoneShown } from "../lib/layout";
import { addTerminal, pickProject } from "../lib/project";
import { openOrchestrate } from "../lib/orchestrator";
import { capturingKeys, commandFor, comboOf, KEY_COMMANDS, type CommandId } from "../lib/keymap";
import { hasRepos, state } from "../lib/store";
import { closeTab, saveActive } from "../lib/tabs";
import { toggleWebPage } from "../lib/browser";
import { openCommandPalette } from "./CommandPalette";
import { createViewBodies, DockProvider, Zone } from "./Dock";
import EditorArea from "./EditorArea";
import LeaseBanner from "./LeaseBanner";
import { openPreferences } from "./Preferences";
import { openQuickOpen } from "./QuickOpen";
import { focusSearch } from "./Search";
import { openSymbolSearch } from "./SymbolSearch";
import { openFileOutline } from "../lib/symbolIndex";
import ResizeHandle from "./ResizeHandle";
import { openWebPrompt } from "./WebPage";

/** Action de chaque commande à raccourci (combinaisons : lib/keymap.ts et réglages). */
const ACTIONS: Record<CommandId, () => void> = {
  "view.files": () => toggleView("files"),
  "view.claude": () => toggleView("claude"),
  "view.terminal": () => toggleView("terminal"),
  "claude.new": () => void newConversation(),
  "app.preferences": () => openPreferences(),
  "file.quickOpen": () => openQuickOpen(),
  "symbol.search": () => openSymbolSearch(),
  "symbol.file": () => openFileOutline(),
  "search.files": () => focusSearch(),
  palette: () => openCommandPalette(),
  "terminal.new": () => {
    addTerminal();
    showView("terminal");
  },
  "file.save": () => void saveActive(),
  "tab.close": () => state.activeTab && void closeTab(state.activeTab),
  "project.open": () => void pickProject(),
  "orchestrator.open": () => hasRepos() && openOrchestrate(),
  "web.open": () => openWebPrompt(),
  "web.toggle": () => toggleWebPage(),
};

/** Raccourcis globaux. Certains ne s'appliquent pas dans un terminal (Ctrl+S, Ctrl+W… y ont un sens). */
function useShortcuts() {
  const onKey = (e: KeyboardEvent) => {
    if (capturingKeys()) return;
    const combo = comboOf(e);
    const id = combo && commandFor(combo);
    if (!id) return;
    const inTerminal = (e.target as HTMLElement | null)?.closest?.(".xterm") != null;
    if (inTerminal && !KEY_COMMANDS.find((c) => c.id === id)?.terminal) return;
    e.preventDefault();
    e.stopPropagation();
    ACTIONS[id]();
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
        <LeaseBanner />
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
