import { createSignal, For, onMount, Show } from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { t } from "../lib/i18n";
import { attachFrame, loadPlugins, pluginCode, pluginErrors, plugins } from "../lib/plugins/host";
import { currentTheme, pluginDocument } from "../lib/plugins/srcdoc";
import { reportError } from "../lib/store";
import { openPreferences } from "./Preferences";
import { Retry, Settings } from "./Icon";

/** Barre du panneau Extensions : recharger, gérer. */
export function ExtensionsActions() {
  return (
    <span class="bar-actions">
      <button class="icon-btn" title={t("plugins.reload")} onClick={() => void loadPlugins()}>
        <Retry />
      </button>
      <button class="icon-btn" title={t("plugins.manage")} onClick={() => openPreferences("plugins")}>
        <Settings />
      </button>
    </span>
  );
}

/**
 * Panneau Extensions : héberge l'iframe isolée de chaque extension active ; celles qui
 * déclarent un panneau y dessinent leur interface (un onglet chacune), les autres tournent
 * en arrière-plan (commandes, événements).
 */
export function ExtensionsBody() {
  onMount(() => void loadPlugins());
  const active = () => plugins().filter((p) => p.enabled && p.manifest && pluginCode[p.id] !== undefined);
  const panels = () => active().filter((p) => p.manifest!.panel);
  const [current, setCurrent] = createSignal<string | null>(null);
  const shown = () => (panels().some((p) => p.id === current()) ? current() : (panels()[0]?.id ?? null));
  const theme = currentTheme();
  const createSample = async () => {
    try {
      await invoke("plugin_create_sample");
      await loadPlugins();
    } catch (e) {
      reportError(e);
    }
  };
  return (
    <div class="extensions">
      <Show when={panels().length > 1}>
        <div class="tab-strip extensions-tabs">
          <For each={panels()}>
            {(p) => (
              <div class="tab" classList={{ active: shown() === p.id }} onClick={() => setCurrent(p.id)}>
                <span class="tab-name">{p.manifest!.panel!.title}</span>
              </div>
            )}
          </For>
        </div>
      </Show>
      <For each={active()}>
        {(p) => (
          <iframe
            class="extension-frame"
            classList={{ visible: shown() === p.id && !!p.manifest!.panel }}
            title={p.manifest!.name}
            sandbox="allow-scripts"
            srcdoc={pluginDocument(pluginCode[p.id]!, theme)}
            ref={(el) => {
              attachFrame(p.id, el.contentWindow);
              el.addEventListener("load", () => attachFrame(p.id, el.contentWindow));
            }}
          />
        )}
      </For>
      <Show when={!panels().length}>
        <div class="empty-hint">
          <p>{plugins().length ? t("plugins.noPanel") : t("plugins.none")}</p>
          <Show when={!plugins().length}>
            <button onClick={() => void createSample()}>{t("plugins.createSample")}</button>
          </Show>
        </div>
      </Show>
      <For each={Object.entries(pluginErrors).filter(([, e]) => e)}>
        {([id, e]) => (
          <div class="banner extensions-error">
            {id} : {e}
          </div>
        )}
      </For>
    </div>
  );
}
