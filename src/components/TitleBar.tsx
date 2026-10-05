import { createResource, createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { ask } from "@tauri-apps/plugin-dialog";
import { api, basename } from "../lib/api";
import { settings, updateSettings } from "../lib/settings";
import {
  openProject,
  pickProject,
  reportError,
  state,
  resetLayout,
  setViewHidden,
  togglePanel,
  visibleViews,
  zoneShown,
  type ViewId,
  type ZoneId,
} from "../lib/store";
import BranchMenu from "./BranchMenu";
import McpStatus from "./McpStatus";
import UsageBadge from "./UsageBadge";
import { openPreferences } from "./Preferences";

const appWindow = getCurrentWindow();

function ProjectMenu(props: { onClose: () => void }) {
  const [recents] = createResource(api.recentProjects);
  let el!: HTMLDivElement;
  const onDoc = (e: MouseEvent) => !el.contains(e.target as Node) && props.onClose();
  onMount(() => setTimeout(() => document.addEventListener("mousedown", onDoc)));
  onCleanup(() => document.removeEventListener("mousedown", onDoc));
  const others = () => recents()?.filter((p) => p !== state.project?.root) ?? [];

  return (
    <div class="menu" ref={el}>
      <div
        class="menu-item"
        onClick={() => {
          props.onClose();
          void pickProject();
        }}
      >
        Ouvrir un dossier… <kbd>Ctrl+O</kbd>
      </div>
      <Show when={others().length}>
        <div class="menu-sep" />
        <div class="menu-label">Récents</div>
        <For each={others()}>
          {(p) => (
            <div
              class="menu-item"
              title={p}
              onClick={() => {
                props.onClose();
                void openProject(p);
              }}
            >
              <span>{basename(p)}</span>
              <span class="tree-dim">{p}</span>
            </div>
          )}
        </For>
      </Show>
    </div>
  );
}

/** Interrupteur « bypass des permissions », volontairement très visible quand il est actif. */
function BypassSwitch() {
  async function toggle() {
    const enable = !settings.security.bypassPermissions;
    if (enable) {
      const ok = await ask(
        "Les commandes fichiers ne seront plus limitées au projet, et les nouvelles sessions Claude " +
          `seront lancées avec ${settings.claude.bypassArgs.join(" ") || "(aucune option : Préférences > Claude)"} ` +
          "(aucune demande de confirmation avant d'exécuter ou de modifier quoi que ce soit).",
        { title: "Activer le bypass des permissions ?", kind: "warning", okLabel: "Activer", cancelLabel: "Annuler" },
      );
      if (!ok) return;
    }
    updateSettings((s) => (s.security.bypassPermissions = enable)).catch(reportError);
  }

  return (
    <button
      class="bypass-switch"
      classList={{ on: settings.security.bypassPermissions }}
      onClick={() => void toggle()}
      title={
        settings.security.bypassPermissions
          ? "Bypass actif : aucune restriction (cliquer pour désactiver)"
          : "Permissions actives : fichiers limités au projet, Claude demande confirmation"
      }
    >
      <span class="bypass-dot" />
      {settings.security.bypassPermissions ? "Bypass" : "Protégé"}
    </button>
  );
}

function WindowControls() {
  const [maximized, setMaximized] = createSignal(false);
  // L'abonnement est asynchrone : on enregistre le nettoyage tout de suite (pas après un await,
  // où Solid a perdu le contexte du composant).
  const unlisten = appWindow.onResized(async () => setMaximized(await appWindow.isMaximized()));
  onCleanup(() => void unlisten.then((f) => f()));
  onMount(async () => setMaximized(await appWindow.isMaximized()));

  return (
    <div class="window-controls">
      <button class="win-btn" title="Réduire" onClick={() => void appWindow.minimize()}>
        <svg viewBox="0 0 10 10">
          <path d="M1 5h8" />
        </svg>
      </button>
      <button
        class="win-btn"
        title={maximized() ? "Restaurer" : "Agrandir"}
        onClick={() => void appWindow.toggleMaximize()}
      >
        <Show
          when={maximized()}
          fallback={
            <svg viewBox="0 0 10 10">
              <rect x="1.5" y="1.5" width="7" height="7" />
            </svg>
          }
        >
          <svg viewBox="0 0 10 10">
            <rect x="1.5" y="3" width="5.5" height="5.5" />
            <path d="M3 3V1.5h5.5V7H7" />
          </svg>
        </Show>
      </button>
      <button class="win-btn close" title="Fermer" onClick={() => void appWindow.close()}>
        <svg viewBox="0 0 10 10">
          <path d="M1.5 1.5l7 7M8.5 1.5l-7 7" />
        </svg>
      </button>
    </div>
  );
}

const ZONE_NAME: Record<ZoneId, string> = { left: "Panneau gauche", bottom: "Panneau bas", right: "Panneau droit" };
const VIEW_NAME: Record<ViewId, string> = {
  files: "Files",
  changes: "Changes",
  claude: "Claude",
  terminal: "Terminal",
  problems: "Problèmes",
  history: "Historique",
  search: "Recherche",
};
const ZONE_FILL: Record<ZoneId, { x: number; y: number; width: number; height: number }> = {
  left: { x: 1.5, y: 2.5, width: 4.5, height: 11 },
  bottom: { x: 1.5, y: 9, width: 13, height: 4.5 },
  right: { x: 10, y: 2.5, width: 4.5, height: 11 },
};
const SHOW = { left: "showLeft", right: "showRight", bottom: "showBottom" } as const;

/** Affiche / masque une zone ; l'infobulle rappelle les panneaux qu'elle contient. */
function ZoneToggle(props: { zone: ZoneId }) {
  const views = () => visibleViews(props.zone);
  return (
    <Show when={views().length}>
      <button
        class="toggle"
        classList={{ on: zoneShown(props.zone) }}
        onClick={() => togglePanel(SHOW[props.zone])}
        title={`${ZONE_NAME[props.zone]} : ${views()
          .map((v) => VIEW_NAME[v])
          .join(", ")}`}
      >
        <svg viewBox="0 0 16 16">
          <rect x="1.5" y="2.5" width="13" height="11" rx="1.5" />
          <rect class="fill" {...ZONE_FILL[props.zone]} rx="1" />
        </svg>
      </button>
    </Show>
  );
}

const ZONE_SHORT: Record<ZoneId, string> = { left: "gauche", bottom: "bas", right: "droite" };
const VIEW_KEY: Partial<Record<ViewId, string>> = { files: "Alt+1", claude: "Alt+2", terminal: "Alt+3", search: "Ctrl+Maj+F" };

/** Menu Afficher : masquer / réafficher chaque panneau, réinitialiser la disposition. */
function ViewMenu() {
  const [open, setOpen] = createSignal(false);
  let el!: HTMLDivElement;
  const onDoc = (e: MouseEvent) => el && !el.contains(e.target as Node) && setOpen(false);
  onMount(() => document.addEventListener("mousedown", onDoc));
  onCleanup(() => document.removeEventListener("mousedown", onDoc));
  const zones: ZoneId[] = ["left", "bottom", "right"];

  return (
    <div class="view-menu-wrap" ref={el}>
      <button class="titlebar-btn" classList={{ on: open() }} onClick={() => setOpen(!open())} title="Panneaux affichés">
        Afficher <span class="caret">▾</span>
      </button>
      <Show when={open()}>
        <div class="menu view-menu">
          <For each={zones}>
            {(zone) => (
              <Show when={state.layout.zones[zone].length}>
                <div class="menu-label">Zone {ZONE_SHORT[zone]}</div>
                <For each={state.layout.zones[zone]}>
                  {(view) => (
                    <div class="menu-item view-item" onClick={() => setViewHidden(view, !state.layout.hidden[view])}>
                      <span class="view-check">{state.layout.hidden[view] ? "" : "✓"}</span>
                      <span class="view-name">{VIEW_NAME[view]}</span>
                      <Show when={VIEW_KEY[view]}>
                        <kbd>{VIEW_KEY[view]}</kbd>
                      </Show>
                    </div>
                  )}
                </For>
              </Show>
            )}
          </For>
          <div class="menu-sep" />
          <div
            class="menu-item"
            onClick={async () => {
              setOpen(false);
              const ok = await ask("Positions, tailles et panneaux masqués reviennent à la disposition par défaut.", {
                title: "Réinitialiser la disposition ?",
                okLabel: "Réinitialiser",
                cancelLabel: "Annuler",
              });
              if (ok) resetLayout();
            }}
          >
            Réinitialiser la disposition
          </div>
          <div class="menu-label tree-dim">Glisser la barre d'un panneau pour le déplacer.</div>
        </div>
      </Show>
    </div>
  );
}

/**
 * Barre de titre personnalisée (fenêtre sans décorations). Les zones marquées
 * `data-tauri-drag-region` déplacent la fenêtre ; double-clic = agrandir/restaurer.
 */
export default function TitleBar() {
  const [menu, setMenu] = createSignal(false);
  return (
    <header class="titlebar" data-tauri-drag-region>
      <div class="titlebar-left" data-tauri-drag-region>
        <Show
          when={state.project}
          fallback={
            <span class="app-name" data-tauri-drag-region>
              IDEuh
            </span>
          }
        >
          <button class="project-btn" onClick={() => setMenu(!menu())} title={state.project?.root}>
            <span class="project-badge">{state.project?.name.slice(0, 2).toUpperCase()}</span>
            {state.project?.name}
            <span class="caret">▾</span>
          </button>
          <Show when={menu()}>
            <ProjectMenu onClose={() => setMenu(false)} />
          </Show>
          <ViewMenu />
          <Show when={state.git.isRepo && state.git.branch}>
            <BranchMenu />
          </Show>
        </Show>
      </div>

      <div class="titlebar-right" data-tauri-drag-region>
        <UsageBadge />
        <Show when={state.project}>
          <McpStatus />
        </Show>
        <BypassSwitch />
        <Show when={state.project}>
          <span class="titlebar-sep" />
          <ZoneToggle zone="left" />
          <ZoneToggle zone="bottom" />
          <ZoneToggle zone="right" />
        </Show>
        <button class="toggle" onClick={() => openPreferences()} title="Préférences (Ctrl+,)">
          <svg viewBox="0 0 16 16">
            <circle cx="8" cy="8" r="2.2" />
            <path d="M8 1.5v2M8 12.5v2M1.5 8h2M12.5 8h2M3.4 3.4l1.4 1.4M11.2 11.2l1.4 1.4M3.4 12.6l1.4-1.4M11.2 4.8l1.4-1.4" />
          </svg>
        </button>
        <span class="titlebar-sep" />
        <WindowControls />
      </div>
    </header>
  );
}
