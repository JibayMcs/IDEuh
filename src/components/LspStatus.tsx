import { createSignal, For, onCleanup, onMount, Show } from "solid-js";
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

/** Taille totale à télécharger pour un langage (composants non installés). */
function pendingDownload(id: string): string {
  const l = lsp.languages.find((x) => x.id === id);
  const missing = l?.components.filter((c) => !c.installed) ?? [];
  const known = missing.reduce((t, c) => t + (c.downloadSize ?? 0), 0);
  const npm = missing.some((c) => c.downloadSize == null);
  return `${formatSize(known)}${npm ? " + paquets npm" : ""}`;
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
                <b>Support {l().name}</b> : {l().components.filter((c) => !c.installed).map((c) => c.name).join(" + ")}, installés
                dans IDEuh ({pendingDownload(l().id)} à télécharger). Rien n'est installé sur le système.
              </span>
              <button class="primary" onClick={() => void installLanguage(l().id)}>
                Installer
              </button>
              <button onClick={() => dismissOffer(l().id)}>Pas maintenant</button>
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
              Réessayer
            </button>
            <button onClick={() => clearInstallError(lang()!.id)}>Fermer</button>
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
          <span>Journal du serveur {l()?.name}</span>
          <button class="icon-btn" onClick={() => setLogsFor(null)}>
            ×
          </button>
        </header>
        <pre ref={pre}>{(lsp.logs[logsFor()!] ?? ["(vide)"]).join("\n")}</pre>
      </div>
    </div>
  );
}

/** Indicateur d'état du serveur du fichier actif, à droite de la barre d'onglets. */
const MODES: Array<[AnalysisMode, string, string]> = [
  ["on-demand", "À la demande", "démarre au premier clic ou à la première frappe dans un fichier"],
  ["auto", "Automatique", "démarre dès qu'un fichier du langage est ouvert"],
  ["off", "Désactivée", "aucun serveur de langage"],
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
  const idleLabel = () => (mode() === "off" ? "désactivée" : status()?.state === "error" ? "erreur" : "en veille");
  let el!: HTMLDivElement;
  const onDoc = (e: MouseEvent) => el && !el.contains(e.target as Node) && setMenu(false);
  onMount(() => document.addEventListener("mousedown", onDoc));
  onCleanup(() => document.removeEventListener("mousedown", onDoc));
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
            classList={{ [`state-${running() ? status()!.state : status()?.state === "error" ? "error" : "idle"}`]: true }}
            onClick={() => setMenu(!menu())}
            title={
              status()?.message ??
              status()?.progress ??
              (running()
                ? `${status()?.server}${status()?.managed === false ? " (serveur du système)" : ""}`
                : mode() === "off"
                  ? "Analyse du code désactivée"
                  : "Analyse en veille : cliquez ou tapez dans le fichier pour la démarrer")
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
                  ? `${status()?.server}${status()?.managed === false ? " · système" : " · géré par IDEuh"}`
                  : mode() === "off"
                    ? "Analyse désactivée"
                    : "Analyse en veille"}
              </div>
              <Show when={status()?.message}>
                <div class="menu-label lsp-menu-note" classList={{ error: status()?.state === "error" }}>
                  {status()!.message}
                </div>
              </Show>
              <div class="menu-sep" />
              <Show when={running()}>
                <div class="menu-item" onClick={act(() => sleepLanguage(lang()!.id))}>
                  Mettre en veille maintenant
                </div>
              </Show>
              <Show when={!running() && mode() !== "off"}>
                <div class="menu-item" onClick={act(() => startLanguageNow(lang()!.id))}>
                  Démarrer l'analyse
                </div>
              </Show>
              <Show when={running() || status()?.state === "error"}>
                <div class="menu-item" onClick={act(() => void restartLanguage(lang()!.id))}>
                  Redémarrer le serveur
                </div>
              </Show>
              <div class="menu-sep" />
              <div class="menu-label">Mode d'analyse (tous langages)</div>
              <For each={MODES}>
                {([m, label, hint]) => (
                  <div
                    class="menu-item lsp-mode"
                    title={hint}
                    onClick={act(() => void updateSettings((s) => (s.analysis.mode = m)).catch(reportError))}
                  >
                    <span class="lsp-check">{mode() === m ? "✓" : ""}</span>
                    <span>{label}</span>
                  </div>
                )}
              </For>
              <div class="menu-sep" />
              <div class="menu-item" onClick={act(() => setLogsFor(lang()!.id))}>
                Afficher le journal
              </div>
              <div class="menu-item" onClick={act(() => openPreferences("languages"))}>
                Langages et outils…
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
