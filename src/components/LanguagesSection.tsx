import { createResource, For, onMount, Show } from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { ask } from "@tauri-apps/plugin-dialog";
import { formatSize, installLanguage, lsp, refreshToolchain, uninstallLanguage } from "../lib/lsp/manager";
import { reportError } from "../lib/store";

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
    const ok = await ask(`Le serveur ${name} et les runtimes qu'aucun autre langage n'utilise seront supprimés de la boîte à outils d'IDEuh.`, {
      title: `Désinstaller le support ${name} ?`,
      kind: "warning",
      okLabel: "Désinstaller",
      cancelLabel: "Annuler",
    });
    if (ok) uninstallLanguage(id).catch(reportError);
  }

  return (
    <div class="languages">
      <p class="pref-hint languages-intro">
        Serveurs de langage et runtimes installés <b>dans IDEuh</b> ({location() ?? "…"}), indépendants de ce qui est installé sur le
        système. Un serveur détecté sur la machine n'est utilisé que si vous l'activez pour ce langage.
      </p>
      <For each={lsp.languages}>
        {(l) => {
          const installing = () => lsp.installing[l.id];
          const total = () => l.components.reduce((t, c) => t + (c.installedSize ?? 0), 0);
          return (
            <div class="lang-card">
              <div class="lang-head">
                <span class="lang-name">{l.name}</span>
                <span class="lang-state" classList={{ ok: l.installed }}>
                  {l.installed ? `Installé · ${formatSize(total())}` : "Non installé"}
                </span>
                <span class="spacer" />
                <Show
                  when={installing()}
                  fallback={
                    <Show
                      when={l.installed}
                      fallback={
                        <button class="primary" onClick={() => void installLanguage(l.id)}>
                          Installer
                        </button>
                      }
                    >
                      <button onClick={() => void uninstall(l.id, l.name)}>Désinstaller</button>
                    </Show>
                  }
                >
                  {(st) => (
                    <span class="lang-installing" classList={{ error: !!st().error }} title={st().error}>
                      {st().error ? "Échec" : st().text}
                    </span>
                  )}
                </Show>
              </div>

              <div class="lang-block">
                <div class="lang-block-title">Géré par IDEuh</div>
                <For each={l.components}>
                  {(c) => (
                    <div class="lang-component">
                      <span class="lang-check" classList={{ ok: c.installed }}>
                        {c.installed ? "✓" : "○"}
                      </span>
                      <span>{c.name}</span>
                      <span class="tree-dim">{c.version}</span>
                      <span class="tree-dim">{c.kind === "runtime" ? "runtime" : "serveur"}</span>
                      <span class="spacer" />
                      <span class="tree-dim">
                        {c.installed ? formatSize(c.installedSize) : c.downloadSize ? `${formatSize(c.downloadSize)} à télécharger` : "via npm"}
                      </span>
                    </div>
                  )}
                </For>
              </div>

              <div class="lang-block">
                <div class="lang-block-title">Détecté sur le système</div>
                <div class="lang-component">
                  <span class="tree-dim">{l.systemServer ?? "Aucun serveur trouvé"}</span>
                </div>
                <label class="lang-component lang-opt">
                  <input
                    type="checkbox"
                    checked={props.useSystem(l.id)}
                    onChange={(e) => props.setLsp(l.id, { useSystem: e.currentTarget.checked })}
                  />
                  Utiliser le serveur du système au lieu de celui d'IDEuh
                </label>
                <Show when={props.useSystem(l.id)}>
                  <input
                    class="lang-path"
                    type="text"
                    placeholder={l.systemServer ?? "Chemin du serveur"}
                    value={props.systemPath(l.id)}
                    onInput={(e) => props.setLsp(l.id, { systemPath: e.currentTarget.value })}
                  />
                </Show>
              </div>

              <Show when={l.missingProjectTools.length}>
                <div class="lang-warning">
                  Outils du projet introuvables (à installer par vous, ils dépendent du projet) :{" "}
                  {l.missingProjectTools.map((t) => `${t.command} (${t.purpose})`).join(", ")}
                </div>
              </Show>
            </div>
          );
        }}
      </For>
    </div>
  );
}
