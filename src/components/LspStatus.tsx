import { createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { t } from "../lib/i18n";
import { settings, updateSettings, type AnalysisMode } from "../lib/settings";
import { reportError } from "../lib/store";
import {
  clearInstallError,
  dismissOffer,
  formatSize,
  installLanguage,
  languageForMonaco,
  lsp,
  offerFor,
  restartLanguage,
  sleepLanguage,
  startLanguageNow,
} from "../lib/lsp/manager";
import { openPreferences } from "./Preferences";
import { dismissOnOutside } from "../lib/popover";
import { Check, Close } from "./Icon";

/** Taille totale à télécharger pour un langage (composants non installés). */
function pendingDownload(id: string): string {
  const l = lsp.languages.find((x) => x.id === id);
  const missing = l?.components.filter((c) => !c.installed) ?? [];
  const known = missing.reduce((sum, c) => sum + (c.downloadSize ?? 0), 0);
  const npm = missing.some((c) => c.downloadSize == null);
  return `${formatSize(known)}${npm ? t("lsp.banner.npmPackages") : ""}`;
}

/**
 * Bandeau au-dessus de l'éditeur : proposition d'installer le support d'un langage,
 * progression de l'installation, ou erreur.
 */
export function LspBanner(props: { language?: string }) {
  const offer = () => offerFor(props.language);
  const lang = () => (props.language ? languageForMonaco(props.language) : undefined);
  const install = () => {
    const l = lang();
    return l ? lsp.installing[l.id] : undefined;
  };

  return (
    <Show
      when={install()}
      fallback={
        <Show when={offer()}>
          {(l) => (
            <div class="banner lsp-banner">
              <span>
                <b>{t("lsp.banner.support", { name: l().name })}</b>
                {t("lsp.banner.offer", {
                  components: l()
                    .components.filter((c) => !c.installed)
                    .map((c) => c.name)
                    .join(" + "),
                  size: pendingDownload(l().id),
                })}
              </span>
              <button class="primary" onClick={() => void installLanguage(l().id)}>
                {t("lsp.actions.install")}
              </button>
              <button onClick={() => dismissOffer(l().id)}>{t("lsp.actions.notNow")}</button>
            </div>
          )}
        </Show>
      }
    >
      {(st) => (
        <div class="banner lsp-banner" classList={{ error: !!st().error }}>
          <Show
            when={st().error}
            fallback={
              <>
                <span class="lsp-progress-text">{st().text}</span>
                <div class="progress">
                  <div
                    class="progress-bar"
                    classList={{ indeterminate: st().ratio === undefined }}
                    style={{ width: st().ratio !== undefined ? `${Math.round(st().ratio! * 100)}%` : undefined }}
                  />
                </div>
              </>
            }
          >
            <span class="lsp-error-text" title={st().error}>
              {st().error}
            </span>
            <button class="primary" onClick={() => void installLanguage(lang()!.id)}>
              {t("common.actions.retry")}
            </button>
            <button onClick={() => clearInstallError(lang()!.id)}>{t("common.actions.close")}</button>
          </Show>
        </div>
      )}
    </Show>
  );
}

const [logsFor, setLogsFor] = createSignal<string | null>(null);

function LogViewer() {
  let pre!: HTMLPreElement;
  const onKey = (e: KeyboardEvent) => e.key === "Escape" && setLogsFor(null);
  onMount(() => {
    window.addEventListener("keydown", onKey);
    pre.scrollTop = pre.scrollHeight;
  });
  onCleanup(() => window.removeEventListener("keydown", onKey));
  const l = () => lsp.languages.find((x) => x.id === logsFor());
  return (
    <div class="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && setLogsFor(null)}>
      <div class="modal log-viewer">
        <header class="modal-header">
          <span>{t("lsp.log.title", { name: l()?.name ?? "" })}</span>
          <button class="icon-btn" onClick={() => setLogsFor(null)}>
            <Close />
          </button>
        </header>
        <pre ref={pre}>{(lsp.logs[logsFor()!] ?? [t("lsp.log.empty")]).join("\n")}</pre>
      </div>
    </div>
  );
}

/** Indicateur d'état du serveur du fichier actif, à droite de la barre d'onglets. */
// Mode et suffixe de ses clés de traduction (lsp.modes.<clé> et lsp.modes.<clé>Hint).
const MODES: Array<[AnalysisMode, string]> = [
  ["on-demand", "onDemand"],
  ["auto", "auto"],
  ["off", "off"],
];

export function LspStatusChip(props: { language?: string }) {
  const [menu, setMenu] = createSignal(false);
  const lang = () => (props.language ? languageForMonaco(props.language) : undefined);
  const status = () => {
    const l = lang();
    return l ? lsp.status[l.id] : undefined;
  };
  const running = () => status()?.state === "starting" || status()?.state === "ready";
  const mode = () => settings.analysis.mode;
  /** Libellé quand aucun serveur ne tourne. */
  const idleLabel = () =>
    mode() === "off" ? t("lsp.chip.off") : status()?.state === "error" ? t("lsp.chip.error") : t("lsp.chip.idle");
  let el!: HTMLDivElement;
  dismissOnOutside(
    () => setMenu(false),
    () => [el],
  );
  const act = (f: () => void) => () => {
    setMenu(false);
    f();
  };

  return (
    <>
      <Show when={lang() && (status() || lang()!.installed)}>
        <div class="lsp-chip-wrap" ref={el}>
          <button
            class="lsp-chip"
            classList={{
              [`state-${running() ? status()!.state : status()?.state === "error" ? "error" : "idle"}`]: true,
            }}
            onClick={() => setMenu(!menu())}
            title={
              status()?.message ??
              status()?.progress ??
              (running()
                ? status()?.managed === false
                  ? t("lsp.chip.systemServer", { server: status()?.server ?? "" })
                  : `${status()?.server}`
                : mode() === "off"
                  ? t("lsp.chip.analysisOff")
                  : t("lsp.chip.idleHint"))
            }
          >
            <span class="lsp-dot" />
            {lang()!.name}
            <Show when={!running()}>
              <span class="lsp-chip-progress">{idleLabel()}</span>
            </Show>
            <Show when={running() && status()?.progress}>
              <span class="lsp-chip-progress">{status()!.progress}</span>
            </Show>
          </button>
          <Show when={menu()}>
            <div class="menu lsp-menu">
              <div class="menu-label">
                {running()
                  ? status()?.managed === false
                    ? t("lsp.menu.system", { server: `${status()?.server}` })
                    : t("lsp.menu.managed", { server: `${status()?.server}` })
                  : mode() === "off"
                    ? t("lsp.menu.analysisOff")
                    : t("lsp.menu.analysisIdle")}
              </div>
              <Show when={status()?.message}>
                <div class="menu-label lsp-menu-note" classList={{ error: status()?.state === "error" }}>
                  {status()!.message}
                </div>
              </Show>
              <div class="menu-sep" />
              <Show when={running()}>
                <div class="menu-item" onClick={act(() => sleepLanguage(lang()!.id))}>
                  {t("lsp.menu.sleepNow")}
                </div>
              </Show>
              <Show when={!running() && mode() !== "off"}>
                <div class="menu-item" onClick={act(() => startLanguageNow(lang()!.id))}>
                  {t("lsp.menu.start")}
                </div>
              </Show>
              <Show when={running() || status()?.state === "error"}>
                <div class="menu-item" onClick={act(() => void restartLanguage(lang()!.id))}>
                  {t("lsp.menu.restart")}
                </div>
              </Show>
              <div class="menu-sep" />
              <div class="menu-label">{t("lsp.menu.modeTitle")}</div>
              <For each={MODES}>
                {([m, key]) => (
                  <div
                    class="menu-item lsp-mode"
                    title={t(`lsp.modes.${key}Hint`)}
                    onClick={act(() => void updateSettings((s) => (s.analysis.mode = m)).catch(reportError))}
                  >
                    <span class="lsp-check">
                      <Show when={mode() === m}>
                        <Check size={12} />
                      </Show>
                    </span>
                    <span>{t(`lsp.modes.${key}`)}</span>
                  </div>
                )}
              </For>
              <div class="menu-sep" />
              <div class="menu-item" onClick={act(() => setLogsFor(lang()!.id))}>
                {t("lsp.menu.showLog")}
              </div>
              <div class="menu-item" onClick={act(() => openPreferences("languages"))}>
                {t("lsp.menu.settings")}
              </div>
            </div>
          </Show>
        </div>
      </Show>
      <Show when={logsFor()}>
        <LogViewer />
      </Show>
    </>
  );
}
