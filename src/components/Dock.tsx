// Panneaux ancrables : Files, Changes, Claude et Terminal se déplacent au glisser (par leur
// barre) vers la zone gauche, droite ou basse, à n'importe quelle position, et se replient.
//
// Le contenu de chaque panneau est créé une seule fois (`createViewBodies`) puis *déplacé*
// dans le DOM d'une zone à l'autre : les sessions Claude et les terminaux survivent donc au
// déplacement et au masquage.

import { ExtensionsActions, ExtensionsBody } from "./ExtensionsPanel";
import { WebPanelActions, WebPanelBody } from "./WebPage";
import { DebugActions, DebugBody } from "./DebugPanel";
import { createContext, For, type JSX, onMount, Show, useContext } from "solid-js";
import { insertionIndex, startDrag } from "../lib/drag";
import { t } from "../lib/i18n";
import { startCreate } from "../lib/explorer";
import {
  moveView,
  resetLayout,
  setViewHidden,
  setViewWeights,
  toggleCollapsed,
  visibleViews,
  zoneShown,
} from "../lib/layout";
import { setState, state, type ViewId, VIEWS, type ZoneId } from "../lib/store";
import { Changes, ChangesActions } from "./Changes";
import { showContextMenu } from "./ContextMenu";
import { ClaudeBody, ClaudeTabs } from "./ClaudePanel";
import FileTree from "./FileTree";
import { HistoryActions, HistoryBody } from "./History";
import { ProblemsActions, ProblemsBody, problemsBadge } from "./Problems";
import { SearchActions, SearchBody } from "./Search";
import { TasksActions, TasksBody } from "./TasksPanel";
import { TerminalBody, TerminalTabs } from "./TerminalPanel";
import { NodeSection, NodeSectionActions } from "./graph/NodeSection";
import { ChevronDown, ChevronRight, CollapseAll } from "./Icon";

interface ViewDef {
  count?: () => number | undefined;
  /** Contenu de la barre à droite du titre : onglets et/ou actions. */
  bar?: () => JSX.Element;
  body: () => JSX.Element;
}

function FilesActions() {
  const root = () => state.project!.root;
  return (
    <span class="bar-actions">
      <button class="icon-btn" title={t("layout.files.newFile")} onClick={() => startCreate(root(), false)}>
        +
      </button>
      <button
        class="icon-btn"
        title={t("layout.files.collapseAll")}
        onClick={() => setState("expanded", { [root()]: true })}
      >
        <CollapseAll />
      </button>
    </span>
  );
}

const DEFS: Record<ViewId, ViewDef> = {
  files: { bar: FilesActions, body: () => <FileTree root={state.project!.root} /> },
  changes: {
    count: () => state.git.changes.length,
    bar: ChangesActions,
    body: () => <Changes />,
  },
  claude: { bar: ClaudeTabs, body: () => <ClaudeBody /> },
  tasks: { count: () => state.tasks.length || undefined, bar: TasksActions, body: () => <TasksBody /> },
  terminal: { bar: TerminalTabs, body: () => <TerminalBody /> },
  problems: { count: problemsBadge, bar: ProblemsActions, body: () => <ProblemsBody /> },
  history: { bar: HistoryActions, body: () => <HistoryBody /> },
  search: { bar: SearchActions, body: () => <SearchBody /> },
  debug: { bar: DebugActions, body: () => <DebugBody /> },
  extensions: { bar: ExtensionsActions, body: () => <ExtensionsBody /> },
  node: { bar: NodeSectionActions, body: () => <NodeSection /> },
  web: { bar: WebPanelActions, body: () => <WebPanelBody /> },
};

/** Titre d'un panneau, dans la langue courante. */
const viewTitle = (view: ViewId) => t(`common.views.${view}`);

type Bodies = Record<ViewId, HTMLElement>;
const BodiesContext = createContext<Bodies>();

/** Crée le contenu de chaque panneau, une seule fois (à appeler dans le composant parent). */
export function createViewBodies(): Bodies {
  return Object.fromEntries(
    VIEWS.map((v) => [v, (<div class="view-body">{DEFS[v].body()}</div>) as HTMLElement]),
  ) as Bodies;
}

export function DockProvider(props: { bodies: Bodies; children: JSX.Element }) {
  return <BodiesContext.Provider value={props.bodies}>{props.children}</BodiesContext.Provider>;
}

// ---------------------------------------------------------------------------
// Déplacement d'un panneau
// ---------------------------------------------------------------------------

/** Bandes de dépôt sur les bords pour les zones vides ou masquées. */
function createEdges(): HTMLElement[] {
  const main = document.querySelector(".workbench-main")?.getBoundingClientRect();
  if (!main) return [];
  const size = 44;
  const rects: Record<ZoneId, [number, number, number, number]> = {
    left: [main.left, main.top, size, main.height],
    right: [main.right - size, main.top, size, main.height],
    bottom: [main.left, main.bottom - size, main.width, size],
  };
  return (Object.keys(rects) as ZoneId[])
    .filter((z) => !zoneShown(z))
    .map((z) => {
      const [left, top, width, height] = rects[z];
      const el = document.createElement("div");
      el.className = `dock-edge dock-edge-${z}`;
      el.dataset.zone = z;
      el.textContent = t(`layout.edge.${z}`);
      Object.assign(el.style, { left: `${left}px`, top: `${top}px`, width: `${width}px`, height: `${height}px` });
      return document.body.appendChild(el);
    });
}

/** Position parmi les panneaux affichés → position dans la zone (panneaux masqués compris). */
function fullIndex(zone: ZoneId, visibleIndex: number): number {
  const all = state.layout.zones[zone];
  const shown = visibleViews(zone);
  if (visibleIndex < shown.length) return all.indexOf(shown[visibleIndex]);
  return shown.length ? all.indexOf(shown[shown.length - 1]) + 1 : all.length;
}

function startViewDrag(e: PointerEvent, view: ViewId) {
  if ((e.target as HTMLElement).closest("button, input, [data-tab]")) return;
  let target: { zone: ZoneId; index: number } | null = null;
  let edges: HTMLElement[] = [];
  startDrag(e, {
    label: viewTitle(view),
    onStart: () => (edges = createEdges()),
    onMove: (x, y) => {
      const el = document.elementFromPoint(x, y)?.closest<HTMLElement>("[data-zone]");
      for (const edge of edges) edge.classList.toggle("hover", edge === el);
      if (!el) {
        target = null;
        return null;
      }
      const zone = el.dataset.zone as ZoneId;
      if (el.classList.contains("dock-edge")) {
        target = { zone, index: state.layout.zones[zone].length };
        return null;
      }
      const hit = insertionIndex([...el.querySelectorAll(":scope > [data-section]")], x, y, zone === "bottom");
      target = { zone, index: fullIndex(zone, hit.index) };
      return hit.line;
    },
    onDrop: () => {
      if (target) moveView(view, target.zone, target.index);
    },
    onEnd: () => edges.forEach((edge) => edge.remove()),
  });
}

// ---------------------------------------------------------------------------
// Zones et sections
// ---------------------------------------------------------------------------

const MIN_SECTION = 80;

/** Poignée entre deux panneaux dépliés d'une même zone : répartit l'espace entre eux. */
function SectionResizer(props: { a: ViewId; b: ViewId; horizontal: boolean }) {
  const hidden = () => !!state.layout.collapsed[props.a] || !!state.layout.collapsed[props.b];
  function onPointerDown(e: PointerEvent) {
    e.preventDefault();
    const zoneEl = (e.currentTarget as HTMLElement).parentElement!;
    const elA = zoneEl.querySelector<HTMLElement>(`:scope > [data-section="${props.a}"]`)!;
    const elB = zoneEl.querySelector<HTMLElement>(`:scope > [data-section="${props.b}"]`)!;
    const size = (el: HTMLElement) => (props.horizontal ? el.offsetWidth : el.offsetHeight);
    const [a, b] = [size(elA), size(elB)];
    const total = (state.layout.weights[props.a] ?? 1) + (state.layout.weights[props.b] ?? 1);
    const start = props.horizontal ? e.clientX : e.clientY;
    document.body.classList.add(props.horizontal ? "resizing-h" : "resizing-v");
    const move = (ev: PointerEvent) => {
      const d = (props.horizontal ? ev.clientX : ev.clientY) - start;
      const newA = Math.min(a + b - MIN_SECTION, Math.max(MIN_SECTION, a + d));
      setViewWeights({ [props.a]: (total * newA) / (a + b), [props.b]: (total * (a + b - newA)) / (a + b) });
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      document.body.classList.remove("resizing-h", "resizing-v");
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  }
  return (
    <div
      class={`resize-handle section-resizer ${props.horizontal ? "horizontal" : "vertical"}`}
      style={{ display: hidden() ? "none" : undefined }}
      onPointerDown={onPointerDown}
    />
  );
}

/** Clic droit sur la barre d'un panneau : replier, masquer, changer de zone. */
function panelMenu(e: MouseEvent, view: ViewId) {
  const here = (Object.keys(state.layout.zones) as ZoneId[]).find((z) => state.layout.zones[z].includes(view));
  const zones: ZoneId[] = ["left", "bottom", "right"];
  showContextMenu(e, [
    {
      label: state.layout.collapsed[view] ? t("menu.panel.expand") : t("menu.panel.collapse"),
      action: () => toggleCollapsed(view),
    },
    { label: t("menu.panel.hide"), action: () => setViewHidden(view, true) },
    "separator",
    ...zones
      .filter((z) => z !== here)
      .map((z) => ({
        label: t("menu.panel.moveTo", { zone: t(`common.zones.${z}`) }),
        action: () => moveView(view, z, state.layout.zones[z].length),
      })),
    "separator",
    { label: t("menu.panel.resetLayout"), action: resetLayout },
  ]);
}

function Section(props: { view: ViewId; horizontal: boolean }) {
  const bodies = useContext(BodiesContext)!;
  const def = DEFS[props.view];
  const collapsed = () => !!state.layout.collapsed[props.view];
  let slot!: HTMLDivElement;
  // Déplace le contenu persistant du panneau ici (il quitte son ancienne zone s'il y était).
  onMount(() => slot.appendChild(bodies[props.view]));

  return (
    <section
      class="section"
      data-section={props.view}
      classList={{ collapsed: collapsed() }}
      style={{ flex: collapsed() ? undefined : `${state.layout.weights[props.view] ?? 1} 1 0` }}
    >
      <div
        class="bar"
        onPointerDown={(e) => startViewDrag(e, props.view)}
        onContextMenu={(e) => panelMenu(e, props.view)}
      >
        <span class="bar-toggle" title={t("layout.sectionToggle")} onClick={() => toggleCollapsed(props.view)}>
          <span class="tree-chevron">{collapsed() ? <ChevronRight size={12} /> : <ChevronDown size={12} />}</span>
          <span class="bar-title">{viewTitle(props.view)}</span>
          <Show when={def.count?.()}>
            <span class="badge">{def.count!()}</span>
          </Show>
        </span>
        <Show when={!collapsed() && def.bar}>
          <div class="bar-content">{def.bar!()}</div>
        </Show>
      </div>
      <div class="section-body" ref={slot} style={{ display: collapsed() ? "none" : undefined }} />
    </section>
  );
}

export function Zone(props: { zone: ZoneId }) {
  const horizontal = props.zone === "bottom";
  const views = () => visibleViews(props.zone);
  return (
    <div class="zone" classList={{ horizontal, vertical: !horizontal }} data-zone={props.zone}>
      <For each={views()}>
        {(view, i) => (
          <>
            <Show when={i() > 0}>
              <SectionResizer a={views()[i() - 1]} b={view} horizontal={horizontal} />
            </Show>
            <Section view={view} horizontal={horizontal} />
          </>
        )}
      </For>
    </div>
  );
}
