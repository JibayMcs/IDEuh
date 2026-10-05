import { onMount, Show } from "solid-js";
import ContextMenuHost from "./components/ContextMenu";
import Preferences from "./components/Preferences";
import QuickOpen from "./components/QuickOpen";
import CommandPalette from "./components/CommandPalette";
import SymbolSearch from "./components/SymbolSearch";
import TitleBar from "./components/TitleBar";
import Welcome from "./components/Welcome";
import Workbench from "./components/Workbench";
import { api } from "./lib/api";
import { initLayout } from "./lib/layout";
import { openProject } from "./lib/project";
import { setState, state } from "./lib/store";

export default function App() {
  onMount(async () => {
    // Disposition des panneaux (layout.json) avant d'afficher l'espace de travail.
    await initLayout();
    // Dossier passé en argument, sinon on rouvre le dernier projet (comme JetBrains).
    const startup = (await api.startupProject()) ?? (await api.recentProjects())[0];
    if (startup) await openProject(startup);
  });

  return (
    <div class="app">
      <TitleBar />
      {/* `keyed` : changer de projet remonte tout l'espace de travail (terminaux relancés dans le bon dossier). */}
      <Show when={state.project?.root} keyed fallback={<Welcome />}>
        {(_root) => <Workbench />}
      </Show>
      <Preferences />
      <ContextMenuHost />
      <QuickOpen />
      <SymbolSearch />
      <CommandPalette />
      <Show when={state.toast}>
        <div class="toast" classList={{ info: state.toastKind === "info" }} onClick={() => setState("toast", null)}>
          {state.toast}
        </div>
      </Show>
    </div>
  );
}
