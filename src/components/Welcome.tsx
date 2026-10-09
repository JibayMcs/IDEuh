import { createResource, For, Show } from "solid-js";
import { api, basename } from "../lib/api";
import { t } from "../lib/i18n";
import { pickProject } from "../lib/project";
import { openInTab } from "../lib/projectTabs";

export default function Welcome() {
  const [recents] = createResource(api.recentProjects);
  return (
    <div class="welcome">
      <div class="welcome-card">
        <h1>IDEuh</h1>
        <p class="tagline">{t("app.welcome.tagline")}</p>
        <button class="primary" onClick={() => void pickProject()}>
          {t("app.welcome.openFolder")}
        </button>
        <Show when={recents()?.length}>
          <div class="welcome-recents">
            <div class="menu-label">{t("app.welcome.recent")}</div>
            <For each={recents()}>
              {(p) => (
                <div class="menu-item" onClick={() => void openInTab(p)} title={p}>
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
