import { createResource, For, onMount, Show } from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { ask } from "@tauri-apps/plugin-dialog";
import { formatSize, installLanguage, lsp, refreshToolchain, uninstallLanguage } from "../lib/lsp/manager";
import { t } from "../lib/i18n";
import { reportError } from "../lib/store";
import { Circle, CircleCheck } from "./Icon";

interface Props {
  useSystem: (id: string) => boolean;
  systemPath: (id: string) => string;
  setLsp: (id: string, v: { useSystem?: boolean; systemPath?: string }) => void;
}

/**
 * Préférences > Langages : ce qu'IDEuh gère lui-même (boîte à outils) et, séparément,
 * ce qui est détecté sur le système (information, utilisable seulement sur option).
 */
export default function LanguagesSection(props: Props) {
  const [location] = createResource(() => invoke<string>("toolchain_location"));
  onMount(() => void refreshToolchain());

  async function uninstall(id: string, name: string) {
    const ok = await ask(t("prefs.languages.uninstallMessage", { name }), {
      title: t("prefs.languages.uninstallTitle", { name }),
      kind: "warning",
      okLabel: t("lsp.actions.uninstall"),
      cancelLabel: t("common.actions.cancel"),
    });
    if (ok) uninstallLanguage(id).catch(reportError);
  }

  return (
    <div class="languages">
      <p class="pref-hint languages-intro">
        {t("prefs.languages.introStart")} <b>{t("prefs.languages.introStrong")}</b>{" "}
        {t("prefs.languages.introEnd", { location: location() ?? "…" })}
      </p>
      <For each={lsp.languages}>
        {(l) => {
          const installing = () => lsp.installing[l.id];
          const total = () => l.components.reduce((sum, c) => sum + (c.installedSize ?? 0), 0);
          return (
            <div class="lang-card">
              <div class="lang-head">
                <span class="lang-name">{l.name}</span>
                <span class="lang-state" classList={{ ok: l.installed }}>
                  {l.installed
                    ? t("prefs.languages.installed", { size: formatSize(total()) })
                    : t("prefs.languages.notInstalled")}
                </span>
                <span class="spacer" />
                <Show
                  when={installing()}
                  fallback={
                    <Show
                      when={l.installed}
                      fallback={
                        <button class="primary" onClick={() => void installLanguage(l.id)}>
                          {t("lsp.actions.install")}
                        </button>
                      }
                    >
                      <button onClick={() => void uninstall(l.id, l.name)}>{t("lsp.actions.uninstall")}</button>
                    </Show>
                  }
                >
                  {(st) => (
                    <span class="lang-installing" classList={{ error: !!st().error }} title={st().error}>
                      {st().error ? t("prefs.languages.failed") : st().text}
                    </span>
                  )}
                </Show>
              </div>

              <div class="lang-block">
                <div class="lang-block-title">{t("prefs.languages.managed")}</div>
                <For each={l.components}>
                  {(c) => (
                    <div class="lang-component">
                      <span class="lang-check" classList={{ ok: c.installed }}>
                        {c.installed ? <CircleCheck size={13} /> : <Circle size={13} />}
                      </span>
                      <span>{c.name}</span>
                      <span class="tree-dim">{c.version}</span>
                      <span class="tree-dim">
                        {c.kind === "runtime" ? t("prefs.languages.runtime") : t("prefs.languages.server")}
                      </span>
                      <span class="spacer" />
                      <span class="tree-dim">
                        {c.installed
                          ? formatSize(c.installedSize)
                          : c.downloadSize
                            ? t("prefs.languages.toDownload", { size: formatSize(c.downloadSize) })
                            : t("prefs.languages.viaNpm")}
                      </span>
                    </div>
                  )}
                </For>
              </div>

              <div class="lang-block">
                <div class="lang-block-title">{t("prefs.languages.detected")}</div>
                <div class="lang-component">
                  <span class="tree-dim">{l.systemServer ?? t("prefs.languages.noServer")}</span>
                </div>
                <label class="lang-component lang-opt">
                  <input
                    type="checkbox"
                    checked={props.useSystem(l.id)}
                    onChange={(e) => props.setLsp(l.id, { useSystem: e.currentTarget.checked })}
                  />
                  {t("prefs.languages.useSystem")}
                </label>
                <Show when={props.useSystem(l.id)}>
                  <input
                    class="lang-path"
                    type="text"
                    placeholder={l.systemServer ?? t("prefs.languages.serverPath")}
                    value={props.systemPath(l.id)}
                    onInput={(e) => props.setLsp(l.id, { systemPath: e.currentTarget.value })}
                  />
                </Show>
              </div>

              <Show when={l.missingProjectTools.length}>
                <div class="lang-warning">
                  {t("prefs.languages.missingTools")}{" "}
                  {l.missingProjectTools.map((tool) => `${tool.command} (${tool.purpose})`).join(", ")}
                </div>
              </Show>
            </div>
          );
        }}
      </For>
    </div>
  );
}
