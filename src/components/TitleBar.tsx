import { createResource, createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { keyOf, type CommandId } from "../lib/keymap";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { ask } from "../lib/dialogs";
import { api, basename } from "../lib/api";
import { t } from "../lib/i18n";
import { settings, updateSettings } from "../lib/settings";
import { resetLayout, setViewHidden, toggleEditor, togglePanel, visibleViews, zoneShown } from "../lib/layout";
import { pickProject } from "../lib/project";
import { flushLocalStore } from "../lib/localStoreMirror";
import { reportError, shortcutLabel, state, type ViewId, type ZoneId } from "../lib/store";
import BranchMenu from "./BranchMenu";
import RunToolbar from "./RunToolbar";
import McpStatus from "./McpStatus";
import UsageBadge from "./UsageBadge";
import { assistants } from "../lib/assistants";

/** Un rôle au moins confié à cet assistant (modèle local : piloté par Codex, sans quota). */
const usesAssistant = (engine: string) => Object.values(settings.assistants).some((v) => v === engine);
import SystemBadge from "./SystemBadge";
import VersionBadge from "./VersionBadge";
import { openPreferences } from "./Preferences";
import { dismissOnOutside } from "../lib/popover";
import { Check, ChevronDown, Close, Globe, Plus } from "./Icon";
import { closeWebPage, showWebPage, webPage, webTitle } from "../lib/browser";
import { reorderIds } from "../lib/webPages";
import { pageTitle } from "../lib/webUrl";
import { RepoSwitch } from "./RepoSelect";
import {
  activateTab,
  closeTab,
  myLabel,
  newTab,
  openInTab,
  projectColor,
  projectIcon,
  tabsInfo,
  thisTab,
} from "../lib/projectTabs";

const appWindow = getCurrentWindow();

function ProjectMenu(props: { onClose: () => void }) {
  const [recents] = createResource(api.recentProjects);
  let el!: HTMLDivElement;
  dismissOnOutside(props.onClose, () => [el, ".project-tab.mine"]);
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
        {t("titlebar.projectMenu.openFolder")} <kbd>{shortcutLabel(keyOf("project.open"))}</kbd>
      </div>
      <Show when={others().length}>
        <div class="menu-sep" />
        <div class="menu-label">{t("titlebar.projectMenu.recent")}</div>
        <For each={others()}>
          {(p) => (
            <div
              class="menu-item"
              title={p}
              onClick={() => {
                props.onClose();
                void openInTab(p);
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
        t("titlebar.bypass.confirmMessage", {
          args: settings.claude.bypassArgs.join(" ") || t("titlebar.bypass.noArgs"),
        }),
        {
          title: t("titlebar.bypass.confirmTitle"),
          kind: "warning",
          okLabel: t("titlebar.bypass.enable"),
          cancelLabel: t("common.actions.cancel"),
        },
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
      title={settings.security.bypassPermissions ? t("titlebar.bypass.tooltipOn") : t("titlebar.bypass.tooltipOff")}
    >
      <span class="bypass-dot" />
      {settings.security.bypassPermissions ? t("titlebar.bypass.labelOn") : t("titlebar.bypass.labelOff")}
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
      <button class="win-btn" title={t("titlebar.window.minimize")} onClick={() => void appWindow.minimize()}>
        <svg viewBox="0 0 10 10">
          <path d="M1 5h8" />
        </svg>
      </button>
      <button
        class="win-btn"
        title={maximized() ? t("titlebar.window.restore") : t("titlebar.window.maximize")}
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
      <button
        class="win-btn close"
        title={t("common.actions.close")}
        onClick={() => void flushLocalStore().finally(() => appWindow.close())}
      >
        <svg viewBox="0 0 10 10">
          <path d="M1.5 1.5l7 7M8.5 1.5l-7 7" />
        </svg>
      </button>
    </div>
  );
}

const zoneName = (zone: ZoneId) => t(`titlebar.zonePanel.${zone}`);
const viewName = (view: ViewId) => t(`common.views.${view}`);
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
        title={t("titlebar.zoneToggle", { zone: zoneName(props.zone), views: views().map(viewName).join(", ") })}
      >
        <svg viewBox="0 0 16 16">
          <rect x="1.5" y="2.5" width="13" height="11" rx="1.5" />
          <rect class="fill" {...ZONE_FILL[props.zone]} rx="1" />
        </svg>
      </button>
    </Show>
  );
}

const VIEW_COMMAND: Partial<Record<ViewId, CommandId>> = {
  files: "view.files",
  claude: "view.claude",
  terminal: "view.terminal",
  search: "search.files",
};
const viewKey = (v: ViewId) => {
  const id = VIEW_COMMAND[v];
  return id ? keyOf(id) : undefined;
};

/** Menu Afficher : masquer / réafficher chaque panneau, réinitialiser la disposition. */
function ViewMenu() {
  const [open, setOpen] = createSignal(false);
  let el!: HTMLDivElement;
  dismissOnOutside(
    () => setOpen(false),
    () => [el],
  );
  const zones: ZoneId[] = ["left", "bottom", "right"];

  return (
    <div class="view-menu-wrap" ref={el}>
      <button
        class="titlebar-btn"
        classList={{ on: open() }}
        onClick={() => setOpen(!open())}
        title={t("titlebar.viewMenu.tooltip")}
      >
        {t("titlebar.viewMenu.button")}{" "}
        <span class="caret">
          <ChevronDown size={12} />
        </span>
      </button>
      <Show when={open()}>
        <div class="menu view-menu">
          <div class="menu-label">{t("titlebar.viewMenu.center")}</div>
          <div class="menu-item view-item" onClick={toggleEditor}>
            <span class="view-check">
              <Show when={state.layout.showCenter}>
                <Check size={12} />
              </Show>
            </span>
            <span class="view-name">{t("titlebar.viewMenu.editor")}</span>
          </div>
          <For each={zones}>
            {(zone) => (
              <Show when={state.layout.zones[zone].length}>
                <div class="menu-label">{t(`titlebar.viewMenu.zone.${zone}`)}</div>
                <For each={state.layout.zones[zone]}>
                  {(view) => (
                    <div class="menu-item view-item" onClick={() => setViewHidden(view, !state.layout.hidden[view])}>
                      <span class="view-check">
                        <Show when={!state.layout.hidden[view]}>
                          <Check size={12} />
                        </Show>
                      </span>
                      <span class="view-name">{viewName(view)}</span>
                      <Show when={viewKey(view)}>
                        <kbd>{shortcutLabel(viewKey(view)!)}</kbd>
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
              const ok = await ask(t("titlebar.viewMenu.resetMessage"), {
                title: t("titlebar.viewMenu.resetTitle"),
                okLabel: t("titlebar.viewMenu.resetOk"),
                cancelLabel: t("common.actions.cancel"),
              });
              if (ok) resetLayout();
            }}
          >
            {t("titlebar.viewMenu.reset")}
          </div>
          <div class="menu-label tree-dim">{t("titlebar.viewMenu.dragHint")}</div>
        </div>
      </Show>
    </div>
  );
}

/** Pastille d'un projet : son logo s'il en a un, sinon ses initiales sur sa couleur. */
function ProjectBadge(props: { root: string; name: string }) {
  return (
    <Show
      when={projectIcon(props.root)}
      fallback={
        <span class="project-badge" style={{ background: projectColor(props.root) }}>
          {props.name.slice(0, 2).toUpperCase()}
        </span>
      }
    >
      {(src) => <img class="project-badge project-logo" src={src()} alt="" />}
    </Show>
  );
}

/**
 * Onglets de projets (un par vue web) : un clic sur un autre onglet l'affiche ; sur le sien,
 * le menu du projet (dossiers récents, ouvrir) ; molette ou croix : fermer ; + : nouvel onglet.
 */
function ProjectTabs() {
  const [menu, setMenu] = createSignal(false);
  const [dragged, setDragged] = createSignal<string | null>(null);
  // Relâché ailleurs : l'onglet tenu est lâché (après le relâchement sur un onglet, qui passe avant).
  const drop = () => setTimeout(() => setDragged(null));
  window.addEventListener("mouseup", drop);
  onCleanup(() => window.removeEventListener("mouseup", drop));
  const title = (root: string | null) => (root ? basename(root) : t("titlebar.tabs.empty"));
  const webTabs = () => tabsInfo().web ?? [];
  const activeWeb = () => tabsInfo().activeWeb ?? null;
  return (
    <div class="project-tabs" data-tauri-drag-region>
      <For each={tabsInfo().tabs}>
        {(tab) => (
          <div
            class="project-tab"
            classList={{ mine: tab.label === myLabel, covered: !!activeWeb(), unloaded: !tab.loaded }}
            title={tab.root ?? t("titlebar.tabs.empty")}
            // Un onglet global recouvre le projet : un clic sur son onglet le réaffiche.
            onClick={() => (tab.label === myLabel && !activeWeb() ? setMenu(!menu()) : activateTab(tab.label))}
            onMouseDown={(e) => e.button === 1 && (e.preventDefault(), closeTab(tab.label))}
          >
            <Show when={tab.root}>{(root) => <ProjectBadge root={root()} name={title(root())} />}</Show>
            <span class="project-tab-name">{title(tab.root)}</span>
            <Show when={tab.label === myLabel && state.project}>
              <ChevronDown size={12} />
            </Show>
            <span
              class="project-tab-close"
              title={t("titlebar.tabs.close")}
              onClick={(e) => {
                e.stopPropagation();
                closeTab(tab.label);
              }}
            >
              <Close size={11} />
            </span>
          </div>
        )}
      </For>
      {/* Onglets globaux : pages web de la fenêtre, quel que soit le projet ; glisser pour les ranger. */}
      <For each={webTabs()}>
        {(tab) => (
          <div
            class="project-tab web-tab"
            classList={{ active: activeWeb() === tab.id, target: !!dragged() && dragged() !== tab.id }}
            title={webPage(tab.id)?.url ?? tab.url}
            onClick={() => showWebPage(tab.id)}
            onMouseDown={(e) => {
              if (e.button === 1) {
                e.preventDefault();
                closeWebPage(tab.id);
              } else if (e.button === 0) setDragged(tab.id);
            }}
            // Relâché sur un autre onglet global : l'onglet tenu prend sa place (souris, pas le
            // glisser-déposer HTML, capté par la fenêtre sous Windows).
            onMouseUp={() => {
              const from = dragged();
              setDragged(null);
              if (!from || from === tab.id) return;
              const ids = webTabs().map((w) => w.id);
              const next = reorderIds(ids, from, tab.id);
              if (next !== ids) void api.tabWebReorder(next).catch(reportError);
            }}
          >
            <Globe size={12} />
            <span class="project-tab-name">
              {webPage(tab.id) ? webTitle(tab.id) : pageTitle(tab.title ?? undefined, tab.url)}
            </span>
            <span
              class="project-tab-close"
              title={t("web.close")}
              onClick={(e) => {
                e.stopPropagation();
                closeWebPage(tab.id);
              }}
            >
              <Close size={11} />
            </span>
          </div>
        )}
      </For>
      <button class="icon-btn" title={t("titlebar.tabs.new")} onClick={newTab}>
        <Plus />
      </button>
      <Show when={menu() && state.project}>
        <ProjectMenu onClose={() => setMenu(false)} />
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
          when={thisTab}
          fallback={
            <Show
              when={state.project}
              fallback={
                <span class="app-name" data-tauri-drag-region>
                  IDEuh
                </span>
              }
            >
              <button class="project-btn" onClick={() => setMenu(!menu())} title={state.project?.root}>
                <ProjectBadge root={state.project!.root} name={state.project!.name} />
                {state.project?.name}
                <span class="caret">
                  <ChevronDown size={12} />
                </span>
              </button>
              <Show when={menu()}>
                <ProjectMenu onClose={() => setMenu(false)} />
              </Show>
            </Show>
          }
        >
          <ProjectTabs />
        </Show>
        <Show when={state.project}>
          <ViewMenu />
          <RepoSwitch compact />
          <Show when={state.git.isRepo && state.git.branch}>
            <BranchMenu />
          </Show>
        </Show>
      </div>

      <div class="titlebar-right" data-tauri-drag-region>
        <Show when={state.project} keyed>
          {(p) => (
            <Show when={p.root} keyed>
              <RunToolbar />
            </Show>
          )}
        </Show>
        <Show when={settings.appearance.showSystem}>
          <SystemBadge />
        </Show>
        <For each={assistants().filter((a) => a.quotas)}>
          {(a) => (
            <Show when={usesAssistant(a.id)}>
              <UsageBadge engine={a.id} />
            </Show>
          )}
        </For>
        <Show when={state.project}>
          <McpStatus />
        </Show>
        <BypassSwitch />
        <Show when={state.project}>
          <span class="titlebar-sep" />
          <ZoneToggle zone="left" />
          <button
            class="toggle"
            classList={{ on: state.layout.showCenter }}
            onClick={toggleEditor}
            title={t("titlebar.editorToggle")}
          >
            <svg viewBox="0 0 16 16">
              <rect x="1.5" y="2.5" width="13" height="11" rx="1.5" />
              <rect class="fill" x="5" y="2.5" width="6" height="11" rx="0.5" />
            </svg>
          </button>
          <ZoneToggle zone="bottom" />
          <ZoneToggle zone="right" />
        </Show>
        <VersionBadge />
        <button
          class="toggle"
          onClick={() => openPreferences()}
          title={t("titlebar.preferences", { shortcut: shortcutLabel(keyOf("app.preferences")) })}
        >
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
