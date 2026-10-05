import { createResource, For, Show } from "solid-js";
import { api, basename } from "../lib/api";
import { openProject, pickProject } from "../lib/store";

export default function Welcome() {
  const [recents] = createResource(api.recentProjects);
  return (
    <div class="welcome">
      <div class="welcome-card">
        <h1>Idéeuh</h1>
        <p class="tagline">Éditeur + Git + terminal + Claude Code</p>
        <button class="primary" onClick={() => void pickProject()}>
          Ouvrir un dossier
        </button>
        <Show when={recents()?.length}>
          <div class="welcome-recents">
            <div class="menu-label">Récents</div>
            <For each={recents()}>
              {(p) => (
                <div class="menu-item" onClick={() => void openProject(p)} title={p}>
                  <span>{basename(p)}</span>
                  <span class="tree-dim">{p}</span>
                </div>
              )}
            </For>
          </div>
        </Show>
      </div>
    </div>
  );
}
