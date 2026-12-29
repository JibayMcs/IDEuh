import {
  children,
  createEffect,
  createMemo,
  createSignal,
  For,
  type JSX,
  onCleanup,
  onMount,
  Show,
  untrack,
} from "solid-js";
import { exportGraphPng } from "../../lib/graphExport";
import { multiRepo } from "../../lib/store";
import { repoLabel } from "../../lib/tasks";
import { ACTIVE_STATES, type Graph, type GraphConfig, type GraphNode } from "../../lib/api";
import { agentExecutor, agentModel } from "../../lib/graphEdit";
import { loadLevel, nodeUsage, system, watchSystem } from "../../lib/sysmon";
import { type FileLink, fileLinks } from "../../lib/fileLinks";
import { formatBytes } from "../../lib/format";
import {
  edgeEnds,
  type EdgePorts,
  edgeShape,
  layoutGraph,
  MERGE,
  NODE_H,
  NODE_W,
  OBJECTIVE,
} from "../../lib/graphLayout";
import { t } from "../../lib/i18n";
import {
  autoSize,
  fixOverflow,
  graphLook,
  hasManualSize,
  setGraphLook,
  graphViewState,
  nodeOpen,
  nodeSize,
  setGraphViewState,
  panelResizing,
  resizeNode,
  setPanelTab,
  setSectionOpen,
  toggleNodeOpen,
} from "../../lib/nodeView";
import { mediaCount, unseenCount } from "../../lib/graphMedia";
import {
  canPauseAfter,
  moveNodes,
  nodeEditable,
  nodeActivity,
  notApplied,
  setPauseAfter,
} from "../../lib/orchestrator";
import { readOnly } from "../../lib/lease";
import { showContextMenu } from "../ContextMenu";
import { movedGroup, nodesInRect, rectBetween, snappedOffset, toggleId, type Rect } from "../../lib/graphSelection";
import { sampleFrames } from "../../lib/perf";
import { plainText } from "../../lib/inlineMarkdown";
import ChatText from "./ChatText";
import { KindIcon } from "./kinds";
import { NodeProgress, nodeTimer } from "./NodeProgress";
import {
  ArrowUp,
  Camera,
  ChevronDown,
  ChevronUp,
  Close,
  Cpu,
  Eye,
  EyeOff,
  Fit,
  GitMerge,
  Lock,
  Pause,
  Retry,
  Target,
} from "../Icon";
import { frameScheduler } from "../../lib/frame";
import { ladderOf, type Rung } from "../../lib/settings";
import { executorName } from "../ExecutorSelect";

/** Palier de l'escalade d'un nœud, comme le backend (`GraphNode::rung_in`) : celui de sa
 *  montée, sinon le premier quand le graphe escalade et que le nœud n'a pas de modèle à lui. */
export function nodeRung(node: GraphNode, config: GraphConfig): { index: number; rung: Rung } | undefined {
  const executor = agentExecutor(node, config);
  const ladder = ladderOf(executor);
  // Le dernier palier attend toujours un accord : sans palier avant lui, rien ne démarre.
  const last = ladder.length - 2;
  const start = Math.min(node.tier ?? 0, last);
  const index = node.climb ? node.climb.rung : config.escalate && !node.model && last >= 0 ? start : -1;
  const rung = ladder[index];
  return rung ? { index, rung } : undefined;
}

/** « gpt-6.1-sol · high » */
export const rungLabel = (r: Rung) =>
  [r.model.trim() || t("orchestrator.executor.defaultModel"), r.effort.trim()].filter(Boolean).join(" · ");

/** Exécuteur et modèle d'un agent, tels qu'ils seront lancés (« Codex · gpt-5-codex »). */
export function agentLabel(node: GraphNode, config: GraphConfig) {
  const executor = agentExecutor(node, config);
  const rung = nodeRung(node, config);
  const model = rung ? rungLabel(rung.rung) : (agentModel(node, config) ?? t("orchestrator.executor.defaultModel"));
  return executor === "claude" ? model : `${executorName(executor)} · ${model}`;
}

/** Couleur d'un état : en cours, à vous, fait, en échec, en attente. */
export function stateTone(state: GraphNode["state"]): "run" | "wait" | "ok" | "err" | "idle" {
  if (ACTIVE_STATES.includes(state)) return "run";
  if (state === "blocked") return "wait";
  if (state === "merged") return "ok";
  if (state === "failed") return "err";
  return "idle";
}

/** Carte d'un nœud de tâche : repliée (titre, avancement) ou dépliée (consigne, activité). */
function NodeCard(props: {
  graph: number;
  node: GraphNode;
  selected: boolean;
  invalid: boolean;
  locked: boolean;
  editing: boolean;
  config: GraphConfig;
  status: Graph["status"];
  onPointerDown: (e: PointerEvent) => void;
  onDoubleClick: () => void;
  onLinkStart: (e: PointerEvent) => void;
  onResizeStart: (e: PointerEvent) => void;
  onMedia: () => void;
}) {
  const n = () => props.node;
  const media = () => mediaCount(props.graph, n().id);
  const fresh = () => unseenCount(props.graph, n().id);
  const live = () => (ACTIVE_STATES.includes(n().state) ? nodeActivity(props.graph, n().id) : undefined);
  const open = () => nodeOpen(props.graph, n().id);
  /** Menu du nœud : point de pause à sa fin. */
  const nodeMenu = (e: MouseEvent) => {
    const on = !!n().pauseAfter;
    showContextMenu(e, [
      {
        label: t(on ? "orchestrator.node.pauseAfterOff" : "orchestrator.node.pauseAfter"),
        disabled: readOnly() || notApplied(props.graph, n().id) || (!on && !canPauseAfter(props.status, n().state)),
        action: () => void setPauseAfter(props.graph, n().id, !on),
      },
    ]);
  };
  return (
    <div
      class={`graph-node kind-${n().kind} state-${n().state} tone-${stateTone(n().state)} risk-${n().risk}`}
      classList={{
        selected: props.selected,
        invalid: props.invalid,
        locked: props.editing && props.locked,
        open: open(),
      }}
      data-node={n().id}
      onPointerDown={(e) => props.onPointerDown(e)}
      onContextMenu={nodeMenu}
      onDblClick={(e) => {
        e.stopPropagation();
        props.onDoubleClick();
      }}
    >
      <div class="graph-node-head">
        <span class="graph-node-icon">
          <KindIcon kind={n().kind} size={12} />
        </span>
        <span class="graph-node-id">{n().id}</span>
        <span class={`graph-state state-${n().state}`}>{t(`orchestrator.state.${n().state}`)}</span>
        <Show when={n().pauseAfter}>
          <span class="graph-node-pause" title={t("orchestrator.node.pauseAfterHint")}>
            <Pause size={12} />
          </span>
        </Show>
        <Show when={nodeTimer(n(), true)}>{(time) => <span class="graph-node-timer">{time()}</span>}</Show>
        <Show when={media()}>
          <button
            class="graph-node-media"
            classList={{ fresh: fresh() > 0 }}
            title={
              fresh()
                ? t("orchestrator.media.fresh", { count: fresh() })
                : t("orchestrator.media.count", { count: media() })
            }
            onPointerDown={(e) => e.stopPropagation()}
            onClick={() => props.onMedia()}
          >
            <Camera size={12} /> {media()}
          </button>
        </Show>
        <button
          class="graph-node-fold"
          title={open() ? t("orchestrator.card.fold") : t("orchestrator.card.unfold")}
          onPointerDown={(e) => e.stopPropagation()}
          onClick={() => toggleNodeOpen(props.graph, n().id)}
        >
          {open() ? <ChevronUp size={12} /> : <ChevronDown size={12} />}
        </button>
      </div>
      <div class="graph-node-title" title={n().title}>
        {n().title || t(`orchestrator.kind.${n().kind}`)}
      </div>
      <Show when={open() && n().goal}>
        <div class="graph-node-goal">{n().goal}</div>
      </Show>
      <Show when={live()}>
        <div class="graph-node-activity" title={live()}>
          <span class="spin" /> {live()}
        </div>
      </Show>
      <div class="graph-node-foot">
        <Show when={multiRepo() && !["human", "approval", "notify"].includes(n().kind)}>
          <span class="chip repo-chip" title={t("repos.label")}>
            {repoLabel(n().repo ?? "")}
          </span>
        </Show>
        <Show when={n().kind === "agent"}>
          <span class="chip" classList={{ "climb-chip": !!n().climb }} title={n().climb?.reason}>
            <Show when={n().climb}>
              <ArrowUp size={11} />
            </Show>
            {agentLabel(n(), props.config)}
          </span>
        </Show>
        <Show when={n().kind === "shell"}>
          <code>{n().command}</code>
        </Show>
        <Show when={n().locks.length}>
          <span
            class="chip"
            title={n()
              .locks.map((l) => `${l.pattern} (${l.mode})`)
              .join("\n")}
          >
            <Lock size={11} /> {n().locks.length}
          </span>
        </Show>
        <Show when={n().attempts > 1}>
          <span class="chip" title={t("orchestrator.card.attempts")}>
            <Retry size={11} /> {n().attempts}
          </span>
        </Show>
        {/* Ressources du nœud : dans le pied, où il y a la place (l'en-tête est déjà plein). */}
        <Show when={nodeUsage(props.graph, n().id)}>
          {(u) => (
            <span
              class={`graph-node-res level-${loadLevel(u().cpu / Math.max(1, system()?.cores.length ?? 1))}`}
              title={t("system.nodeHint", { count: u().procs, main: u().main })}
            >
              <Cpu size={11} />
              <span class="graph-node-res-text">
                {Math.round(u().cpu)} % · {formatBytes(u().mem)}
              </span>
            </span>
          )}
        </Show>
      </div>
      <NodeProgress node={n()} />
      <Show when={props.editing}>
        <span
          class="graph-handle"
          title={t("orchestrator.form.handle")}
          onPointerDown={(e) => {
            e.stopPropagation();
            props.onLinkStart(e);
          }}
        />
      </Show>
      <span
        class="graph-resize"
        title={t("orchestrator.card.resize")}
        onPointerDown={(e) => {
          e.stopPropagation();
          props.onResizeStart(e);
        }}
      />
    </div>
  );
}

/** Ce que la zone du graphe expose à l'onglet : centre de la vue, positions affichées. */
export interface CanvasApi {
  center: () => { x: number; y: number };
  positions: () => Map<string, { x: number; y: number }>;
  /** Chaque carte à la taille de son contenu (titre, pastilles). */
  fitCards: () => void;
  /** Tout le graphe en PNG haute résolution (dialogue d'enregistrement), quel que soit le zoom. */
  exportPng: (title: string) => Promise<void>;
}

const SNAP = 8;
/** Sensibilité du zoom : un cran de molette (~100 px) zoome d'environ 9 %. */
const ZOOM_SPEED = 0.0009;
const Z_MIN = 0.2;
const Z_MAX = 2;

const snap = (v: number) => Math.round(v / SNAP) * SNAP;

/**
 * Zone du graphe : déplacement de la vue au glisser du fond, zoom progressif à la molette
 * (vers le curseur), double-clic sur un nœud pour le centrer, touche F pour tout afficher.
 * Nœuds déplaçables, dépliables et redimensionnables. En édition : liens tirés depuis la
 * poignée d'un nœud jusqu'à un autre, liens et nœuds supprimables (touche Suppr). Le panneau
 * du nœud sélectionné (`panel`) s'accroche à côté de lui et le suit.
 */
export default function Canvas(props: {
  graphId: number;
  nodes: GraphNode[];
  status: Graph["status"];
  editing: boolean;
  invalid: Set<string>;
  selected: string | null;
  onSelect: (id: string | null) => void;
  config: GraphConfig;
  objective: string;
  onLink: (from: string, to: string) => void;
  onUnlink: (from: string, to: string) => void;
  /** Suppression (avec confirmation) des nœuds sélectionnés. */
  onDeleteNodes: (ids: string[]) => void;
  register: (canvas: CanvasApi) => void;
  /** Panneau du nœud sélectionné, accroché à lui. */
  panel?: JSX.Element;
}) {
  // Part de chaque nœud dans les ressources de la machine (pastille des cartes).
  onCleanup(watchSystem());
  let host!: HTMLDivElement;
  // Résolu une fois : relire `props.panel` recréerait le panneau.
  const panel = children(() => props.panel);
  const look = () => graphLook(props.graphId);
  // Glisser et redimensionnement en cours : déclarés avant le placement, qui lit la taille en
  // cours dès sa création.
  /** Position en cours de déplacement (avant enregistrement). */
  const [drag, setDrag] = createSignal<{ id: string; x: number; y: number } | null>(null);
  /** Nœuds sélectionnés (le dernier cliqué est `props.selected`, auquel le panneau s'accroche). */
  const [group, setGroup] = createSignal<ReadonlySet<string>>(new Set());
  /** Déplacement groupé en cours : nœuds concernés et décalage commun (avant enregistrement). */
  const [groupDrag, setGroupDrag] = createSignal<{ ids: ReadonlySet<string>; dx: number; dy: number } | null>(null);
  /** Rectangle de sélection en cours (coordonnées du monde). */
  const [band, setBand] = createSignal<Rect | null>(null);
  // Sélection posée de l'extérieur (nouveau nœud, panneau) : le groupe la suit.
  createEffect(() => {
    const id = props.selected;
    if (!id) setGroup(new Set<string>());
    else if (!untrack(group).has(id)) setGroup(new Set([id]));
  });
  /** Taille en cours de modification. */
  const [sizing, setSizing] = createSignal<{ id: string; w: number; h: number } | null>(null);
  // Objectif et fusion : taille d'après leur texte (quatre lignes au plus), position choisie
  // à la main gardée avec l'affichage du graphe.
  const endpointText = (id: string) => (id === MERGE ? t("orchestrator.mergeHint") : plainText(props.objective));
  const endpoints = () => {
    const placed = graphViewState(props.graphId).endpoints ?? {};
    const end = (id: typeof OBJECTIVE | typeof MERGE) => ({ ...autoSize(endpointText(id)), ...placed[id] });
    // Pendant un redimensionnement, la taille suit la poignée.
    const s = sizing();
    const live = (id: typeof OBJECTIVE | typeof MERGE) => (s && s.id === id ? { ...end(id), w: s.w, h: s.h } : end(id));
    return { [OBJECTIVE]: live(OBJECTIVE), [MERGE]: live(MERGE) };
  };
  // Entrées du placement seulement : le graphe est rechargé à chaque changement d'état d'un
  // nœud pendant un run, sans que rien ne bouge ; le placement (et la mesure des cartes qui
  // le suit) n'est refait que si l'une d'elles change.
  const layoutInput = createMemo(
    () => ({
      nodes: props.nodes.map((n) => ({
        id: n.id,
        depends: n.depends,
        x: n.x,
        y: n.y,
        ...nodeSize(props.graphId, n.id, n.title, ACTIVE_STATES.includes(n.state)),
      })),
      dir: look().dir,
      spacing: look().spacing,
      endpoints: endpoints(),
    }),
    undefined,
    { equals: (a, b) => JSON.stringify(a) === JSON.stringify(b) },
  );
  const layout = createMemo(() => {
    const input = layoutInput();
    return layoutGraph(input.nodes, { dir: input.dir, spacing: input.spacing, endpoints: input.endpoints });
  });
  // Zoom et position gardés d'un onglet à l'autre.
  const saved = graphViewState(props.graphId).view;
  const [view, setViewSignal] = createSignal(saved ?? { x: 24, y: 24, z: 1 });
  const setView = (v: { x: number; y: number; z: number }) => {
    setViewSignal(v);
    setGraphViewState(props.graphId, { view: v });
  };
  /** Lien en train d'être tiré : nœud de départ et point visé (coordonnées du monde). */
  const [pulling, setPulling] = createSignal<{ from: string; x: number; y: number } | null>(null);
  const [edge, setEdge] = createSignal<{ from: string; to: string } | null>(null);
  const [hostSize, setHostSize] = createSignal({ w: 0, h: 0 });
  // Cartes de taille automatique dont le contenu déborde (titre coupé autrement que prévu) :
  // agrandies d'après la mesure réelle, après l'affichage.
  createEffect(() => {
    void layout();
    requestAnimationFrame(() => {
      for (const card of host?.querySelectorAll<HTMLElement>(".graph-node[data-node]") ?? []) {
        const extra = card.scrollHeight - card.clientHeight;
        const id = card.dataset.node!;
        // Carte dépliée : sa consigne peut déborder, c'est voulu.
        if (card.classList.contains("open")) continue;
        if (extra > 1 && !hasManualSize(props.graphId, id)) fixOverflow(props.graphId, id, extra + 2);
      }
    });
  });
  const byId = createMemo(() => new Map(props.nodes.map((n) => [n.id, n])));
  /** Rang de chaque lien parmi les sorties de sa source et les entrées de sa cible, dans
   *  l'ordre des cartes voisines : les liens ne partent plus tous du même point. */
  const ports = createMemo(() => {
    const l = layout();
    const tb = look().dir === "tb";
    const crossOf = (id: string) => {
      const p = l.nodes.get(id);
      return p ? (tb ? p.x : p.y) : 0;
    };
    const out = new Map<string, string[]>();
    const inn = new Map<string, string[]>();
    for (const e of l.edges) {
      out.set(e.from, [...(out.get(e.from) ?? []), e.to]);
      inn.set(e.to, [...(inn.get(e.to) ?? []), e.from]);
    }
    for (const list of out.values()) list.sort((a, b) => crossOf(a) - crossOf(b));
    for (const list of inn.values()) list.sort((a, b) => crossOf(a) - crossOf(b));
    return (e: { from: string; to: string }): EdgePorts => {
      const o = out.get(e.from) ?? [e.to];
      const i = inn.get(e.to) ?? [e.from];
      return { out: o.indexOf(e.to), outs: o.length, in: i.indexOf(e.from), ins: i.length };
    };
  });
  /** Rang de chaque source parmi les sources de sa couche : chacune a sa voie entre deux
   *  couches pour les liens orthogonaux. */
  const sourceLane = createMemo(() => {
    const l = layout();
    const byLayer = new Map<number, string[]>();
    for (const id of new Set(l.edges.map((e) => e.from))) {
      const layer = l.nodes.get(id)?.layer ?? 0;
      byLayer.set(layer, [...(byLayer.get(layer) ?? []), id]);
    }
    const lane = new Map<string, [number, number]>();
    for (const ids of byLayer.values()) ids.forEach((id, i) => lane.set(id, [i, ids.length]));
    return lane;
  });
  /** Nœuds qui partagent des fichiers (verrous incompatibles) : arcs en pointillés. */
  // Même liste tant que les verrous ne changent pas : les liens ne sont pas recréés à chaque
  // rechargement du graphe.
  const allShared = createMemo(() => fileLinks(props.nodes), undefined, {
    equals: (a, b) => JSON.stringify(a) === JSON.stringify(b),
  });
  const shared = () => (look().files ? allShared() : []);
  /** Arc entre deux cartes et son milieu. Dans une même couche, il passe par l'extérieur
   *  (à droite des cartes en horizontal, sous elles en vertical) pour ne traverser aucune carte. */
  const arc = (l: FileLink) => {
    const [pa, sa, pb, sb] = [pos(l.a), size(l.a), pos(l.b), size(l.b)];
    const ha = Math.min(sa.h, NODE_H);
    const hb = Math.min(sb.h, NODE_H);
    const tb = look().dir === "tb";
    const sameLayer = layout().nodes.get(l.a)?.layer === layout().nodes.get(l.b)?.layer;
    if (sameLayer && !tb) {
      const a = { x: pa.x + sa.w, y: pa.y + ha * 0.82 };
      const b = { x: pb.x + sb.w, y: pb.y + hb * 0.82 };
      const cx = Math.max(a.x, b.x) + 34 + Math.abs(b.y - a.y) / 8;
      return {
        d: `M ${a.x} ${a.y} C ${cx} ${a.y}, ${cx} ${b.y}, ${b.x} ${b.y}`,
        mid: { x: Math.max(a.x, b.x) + (cx - Math.max(a.x, b.x)) * 0.75, y: (a.y + b.y) / 2 },
      };
    }
    if (sameLayer && tb) {
      const a = { x: pa.x + sa.w * 0.82, y: pa.y + sa.h };
      const b = { x: pb.x + sb.w * 0.18, y: pb.y + sb.h };
      const cy = Math.max(a.y, b.y) + 30 + Math.abs(b.x - a.x) / 8;
      return {
        d: `M ${a.x} ${a.y} C ${a.x} ${cy}, ${b.x} ${cy}, ${b.x} ${b.y}`,
        mid: { x: (a.x + b.x) / 2, y: (a.y + b.y) / 8 + (cy * 3) / 4 },
      };
    }
    const ca = { x: pa.x + sa.w / 2, y: pa.y + ha / 2 };
    const cb = { x: pb.x + sb.w / 2, y: pb.y + hb / 2 };
    const [dx, dy] = [cb.x - ca.x, cb.y - ca.y];
    const len = Math.max(1, Math.hypot(dx, dy));
    const bulge = Math.min(120, 40 + len / 4);
    const c = { x: (ca.x + cb.x) / 2 - (dy / len) * bulge, y: (ca.y + cb.y) / 2 + (dx / len) * bulge };
    // Départ et arrivée au bord des cartes (vers le point de contrôle) : flèches visibles.
    const border = (o: { x: number; y: number }, w: number, h: number) => {
      const [vx, vy] = [c.x - o.x, c.y - o.y];
      const k = Math.min(vx ? w / 2 / Math.abs(vx) : Infinity, vy ? h / 2 / Math.abs(vy) : Infinity, 1);
      return { x: o.x + vx * k, y: o.y + vy * k };
    };
    const a = border(ca, sa.w, ha);
    const b = border(cb, sb.w, hb);
    return {
      d: `M ${a.x} ${a.y} Q ${c.x} ${c.y}, ${b.x} ${b.y}`,
      mid: { x: (a.x + 2 * c.x + b.x) / 4, y: (a.y + 2 * c.y + b.y) / 4 },
    };
  };
  const ends = (e: { from: string; to: string }) =>
    edgeEnds(pos(e.from), size(e.from), pos(e.to), size(e.to), ports()(e), look().dir);
  // Identité des nœuds déplacés : mémos qui ne notifient qu'au début et à la fin du geste, pour
  // que les arêtes et cartes étrangères au glisser ne lisent jamais la position en cours.
  const dragId = createMemo(() => drag()?.id ?? null);
  const groupIds = createMemo(() => groupDrag()?.ids ?? null);
  const pos = (id: string) => {
    if (dragId() === id) return drag() ?? layout().nodes.get(id)!;
    const base = layout().nodes.get(id)!;
    if (!groupIds()?.has(id)) return base;
    const g = groupDrag();
    return g ? { ...base, x: base.x + g.dx, y: base.y + g.dy } : base;
  };
  const size = (id: string) => {
    const s = sizing();
    if (s && s.id === id) return { w: s.w, h: s.h };
    const n = byId().get(id);
    if (n) return nodeSize(props.graphId, id, n.title, ACTIVE_STATES.includes(n.state));
    if (id === OBJECTIVE || id === MERGE) {
      const e = layoutInput().endpoints[id];
      return { w: e.w, h: e.h };
    }
    return { w: NODE_W, h: NODE_H };
  };

  // Vue animée : le zoom et le centrage glissent vers leur cible au lieu de sauter.
  let target: { x: number; y: number; z: number } | null = null;
  let frame = 0;
  const step = () => {
    frame = 0;
    if (!target) return stopMoving(150);
    const v = view();
    const k = 0.28;
    const next = { x: v.x + (target.x - v.x) * k, y: v.y + (target.y - v.y) * k, z: v.z + (target.z - v.z) * k };
    if (Math.abs(next.z - target.z) < 0.001 && Math.abs(next.x - target.x) < 0.5 && Math.abs(next.y - target.y) < 0.5) {
      setView(target);
      target = null;
      return stopMoving(150);
    }
    setView(next);
    frame = requestAnimationFrame(step);
  };
  const animateTo = (v: { x: number; y: number; z: number }) => {
    startMoving();
    target = v;
    if (!frame) frame = requestAnimationFrame(step);
  };
  const stopAnimation = () => {
    target = null;
    cancelAnimationFrame(frame);
    frame = 0;
  };
  onCleanup(stopAnimation);

  /** Coordonnées du monde d'un point de l'écran. */
  const world = (clientX: number, clientY: number) => {
    const r = host.getBoundingClientRect();
    const v = view();
    return { x: (clientX - r.left - v.x) / v.z, y: (clientY - r.top - v.y) / v.z };
  };
  props.register({
    center: () => {
      const r = host.getBoundingClientRect();
      return world(r.left + r.width / 2 - NODE_W / 2, r.top + r.height / 2 - NODE_H / 2);
    },
    positions: () => new Map([...layout().nodes].map(([id, p]) => [id, { x: p.x, y: p.y }])),
    exportPng: (title) => exportGraphPng(host, props.graphId, title),
    fitCards: () => {
      for (const n of props.nodes) {
        const card = host.querySelector<HTMLElement>(`.graph-node[data-node="${CSS.escape(n.id)}"]`);
        const head = card?.querySelector<HTMLElement>(".graph-node-head");
        if (!card || !head) continue;
        // Largeur naturelle de l'en-tête (état, chrono, pastilles), sans ses rétrécissements.
        const style = getComputedStyle(head);
        const gap = parseFloat(style.columnGap) || 0;
        const kids = [...head.children] as HTMLElement[];
        const natural = kids.reduce((s, k) => s + k.scrollWidth, 0) + gap * Math.max(0, kids.length - 1);
        const pad = card.offsetWidth - card.clientWidth + 22;
        const auto = autoSize(n.title);
        // Contenu plus haut que la carte (titre plus long que prévu par la police) : visible.
        const tall = card.scrollHeight > card.clientHeight + 1 ? card.scrollHeight + 2 : 0;
        resizeNode(props.graphId, n.id, Math.max(auto.w, natural + pad), Math.max(auto.h, tall));
      }
    },
  });

  /** Tout afficher si possible ; sinon un zoom lisible, calé en haut à gauche. */
  const fitView = () => {
    const l = layout();
    const w = host.clientWidth - 48;
    const h = host.clientHeight - 48;
    if (w <= 0 || h <= 0) return null;
    const z = Math.max(0.7, Math.min(1, w / l.width, h / l.height));
    const x = (l.width * z <= w ? (host.clientWidth - l.width * z) / 2 : 24) - l.minX * z;
    const y = (l.height * z <= h ? (host.clientHeight - l.height * z) / 2 : 24) - l.minY * z;
    return { z, x, y };
  };
  const fit = () => {
    const v = fitView();
    if (v) animateTo(v);
  };
  /** Le nœud au centre de la vue, au zoom actuel. */
  const centerOn = (id: string) => {
    const p = pos(id);
    const s = size(id);
    const z = view().z;
    animateTo({ z, x: host.clientWidth / 2 - (p.x + s.w / 2) * z, y: host.clientHeight / 2 - (p.y + s.h / 2) * z });
  };
  onMount(() => {
    if (!saved)
      requestAnimationFrame(() => {
        const v = fitView();
        if (v) setView(v);
      });
    const ro = new ResizeObserver(() => setHostSize({ w: host.clientWidth, h: host.clientHeight }));
    ro.observe(host);
    onCleanup(() => ro.disconnect());
  });

  // Vue en mouvement (glisser, zoom) : allégée le temps du geste (ombres, animations), car
  // WebKitGTK redessine alors toute la zone par le processeur à chaque image.
  const [moving, setMoving] = createSignal(false);
  let stopSample: (() => void) | null = null;
  let settle: number | undefined;
  const startMoving = () => {
    clearTimeout(settle);
    if (moving()) return;
    setMoving(true);
    stopSample = sampleFrames("graph-pan");
  };
  const stopMoving = (delay = 0) => {
    clearTimeout(settle);
    settle = window.setTimeout(() => {
      setMoving(false);
      stopSample?.();
      stopSample = null;
    }, delay);
  };
  onCleanup(() => {
    clearTimeout(settle);
    stopSample?.();
  });

  const onBackgroundDown = (e: PointerEvent) => {
    if (e.button !== 0) return;
    stopAnimation();
    host.focus();
    if (e.shiftKey) return onBandDown(e);
    const start = { x: e.clientX, y: e.clientY, v: view() };
    let moved = false;
    // Une mise à jour par image : la souris peut envoyer plusieurs positions entre deux.
    let pending: PointerEvent | null = null;
    let raf = 0;
    const apply = () => {
      raf = 0;
      if (pending)
        setView({ ...start.v, x: start.v.x + pending.clientX - start.x, y: start.v.y + pending.clientY - start.y });
    };
    const move = (ev: PointerEvent) => {
      if (!moved) startMoving();
      moved = true;
      pending = ev;
      raf ||= requestAnimationFrame(apply);
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      cancelAnimationFrame(raf);
      apply();
      if (moved) stopMoving();
      if (!moved) {
        setGroup(new Set<string>());
        props.onSelect(null);
        setEndpointOpen(null);
        setEdge(null);
      }
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };

  /** Rectangle de sélection tiré sur le fond avec Maj : sélectionne les cartes qu'il touche. */
  const onBandDown = (e: PointerEvent) => {
    const from = world(e.clientX, e.clientY);
    let moved = false;
    const move = (ev: PointerEvent) => {
      if (!moved && Math.hypot(ev.clientX - e.clientX, ev.clientY - e.clientY) < 4) return;
      moved = true;
      setEdge(null);
      const r = rectBetween(from, world(ev.clientX, ev.clientY));
      setBand(r);
      const boxes = props.nodes.map((n) => ({ ...pos(n.id), ...size(n.id), id: n.id }));
      setGroup(new Set(nodesInRect(r, boxes)));
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      setBand(null);
      if (!moved) return;
      const ids = [...group()];
      if (!ids.length) props.onSelect(null);
      else if (!props.selected || !group().has(props.selected)) props.onSelect(ids[ids.length - 1]);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };

  /** Clic : sélection (Ctrl/Maj : ajoute ou retire) ; glisser : déplacement du nœud ou du groupe. */
  const onNodeDown = (id: string, e: PointerEvent) => {
    if (e.button !== 0) return;
    e.stopPropagation();
    host.focus();
    if (e.ctrlKey || e.metaKey || e.shiftKey) {
      setEdge(null);
      const next = toggleId(group(), id);
      setGroup(next);
      if (next.has(id)) props.onSelect(id);
      else if (props.selected === id) {
        const rest = [...next];
        props.onSelect(rest.length ? rest[rest.length - 1] : null);
      }
      return;
    }
    // Glisser un nœud du groupe déplace tout le groupe (sauf ses nœuds verrouillés) ; sinon le nœud seul.
    const editable = (m: string) => {
      const node = byId().get(m);
      return !!node && nodeEditable(props.status, node);
    };
    const members =
      group().has(id) && group().size > 1 ? [...group()].filter((m) => layout().nodes.has(m) && editable(m)) : [id];
    const starts = members.map((m) => ({ ...layout().nodes.get(m)!, id: m }));
    const anchor = layout().nodes.get(id)!;
    const ids = new Set(members);
    const start = { x: e.clientX, y: e.clientY };
    const z = view().z;
    let moving = false;
    // Une mise à jour par image : la souris peut envoyer plusieurs positions entre deux.
    let pending: PointerEvent | null = null;
    const apply = () => {
      if (!pending) return;
      const dx = (pending.clientX - start.x) / z;
      const dy = (pending.clientY - start.y) / z;
      setGroupDrag({ ids, ...snappedOffset(anchor, dx, dy, SNAP) });
    };
    const dragFrame = frameScheduler(apply);
    const move = (ev: PointerEvent) => {
      if (!moving && Math.hypot((ev.clientX - start.x) / z, (ev.clientY - start.y) / z) < 4) return;
      moving = true;
      pending = ev;
      dragFrame.schedule();
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      // Plus d'image en attente après le relâchement : elle n'écraserait pas le déplacement final.
      dragFrame.cancel();
      if (moving) apply();
      const d = groupDrag();
      if (moving && d) moveNodes(props.graphId, movedGroup(starts, { dx: d.dx, dy: d.dy }));
      setGroupDrag(null);
      if (!moving) {
        setEdge(null);
        setGroup(new Set([id]));
        props.onSelect(id);
      }
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };

  /** Objectif ou fusion ouvert (clic) : son texte complet dans un panneau accroché. */
  const [endpointOpen, setEndpointOpen] = createSignal<string | null>(null);
  createEffect(() => props.selected && setEndpointOpen(null));
  /** Objectif ou fusion redimensionné à la main (poignée) : taille gardée avec sa position. */
  const onEndpointResize = (id: string, e: PointerEvent) => {
    if (e.button !== 0) return;
    e.stopPropagation();
    const s0 = size(id);
    const start = { x: e.clientX, y: e.clientY };
    const z = view().z;
    const move = (ev: PointerEvent) =>
      setSizing({ id, w: s0.w + (ev.clientX - start.x) / z, h: s0.h + (ev.clientY - start.y) / z });
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      const s = sizing();
      if (s) {
        const placed = graphViewState(props.graphId).endpoints ?? {};
        const w = Math.round(Math.min(640, Math.max(200, s.w)) / 8) * 8;
        const h = Math.round(Math.min(520, Math.max(NODE_H, s.h)) / 8) * 8;
        setGraphViewState(props.graphId, { endpoints: { ...placed, [id]: { ...placed[id], w, h } } });
      }
      setSizing(null);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };

  /** Objectif ou fusion glissé : position gardée avec l'affichage du graphe. */
  const onEndpointDown = (id: string, e: PointerEvent) => {
    if (e.button !== 0) return;
    e.stopPropagation();
    host.focus();
    const p = layout().nodes.get(id)!;
    const start = { x: e.clientX, y: e.clientY };
    const z = view().z;
    let moving = false;
    const move = (ev: PointerEvent) => {
      const dx = (ev.clientX - start.x) / z;
      const dy = (ev.clientY - start.y) / z;
      if (!moving && Math.hypot(dx, dy) < 4) return;
      moving = true;
      setDrag({ id, x: snap(p.x + dx), y: snap(p.y + dy) });
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      const d = drag();
      if (moving && d) {
        const placed = graphViewState(props.graphId).endpoints ?? {};
        setGraphViewState(props.graphId, { endpoints: { ...placed, [id]: { ...placed[id], x: d.x, y: d.y } } });
      }
      setDrag(null);
      if (!moving) {
        props.onSelect(null);
        setEndpointOpen(endpointOpen() === id ? null : id);
      }
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };

  /** Poignée en bas à droite d'une carte : nouvelle taille, enregistrée au relâchement. */
  const onResizeStart = (id: string, e: PointerEvent) => {
    if (e.button !== 0) return;
    const s0 = size(id);
    const start = { x: e.clientX, y: e.clientY };
    const z = view().z;
    const move = (ev: PointerEvent) =>
      setSizing({ id, w: s0.w + (ev.clientX - start.x) / z, h: s0.h + (ev.clientY - start.y) / z });
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      const s = sizing();
      if (s) resizeNode(props.graphId, id, s.w, s.h);
      setSizing(null);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };

  /** Lien tiré depuis la poignée d'un nœud, déposé sur un autre nœud. */
  const onLinkStart = (from: string, e: PointerEvent) => {
    setPulling({ from, ...world(e.clientX, e.clientY) });
    const move = (ev: PointerEvent) => setPulling({ from, ...world(ev.clientX, ev.clientY) });
    const up = (ev: PointerEvent) => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      setPulling(null);
      const to = document.elementFromPoint(ev.clientX, ev.clientY)?.closest<HTMLElement>("[data-node]")?.dataset.node;
      if (to && to !== from) props.onLink(from, to);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };

  const onKeyDown = (e: KeyboardEvent) => {
    if ((e.target as HTMLElement).closest("input, textarea, select, .node-panel")) return;
    if (e.key === "Escape") {
      setGroup(new Set<string>());
      props.onSelect(null);
      setEdge(null);
      setEndpointOpen(null);
      return;
    }
    if (e.key === "f" || e.key === "F") {
      fit();
      e.preventDefault();
      return;
    }
    if (!props.editing || (e.key !== "Delete" && e.key !== "Backspace")) return;
    const sel = edge();
    if (sel) {
      props.onUnlink(sel.from, sel.to);
      setEdge(null);
    } else if (group().size) props.onDeleteNodes([...group()]);
    else if (props.selected) props.onDeleteNodes([props.selected]);
    else return;
    e.preventDefault();
  };

  const onWheel = (e: WheelEvent) => {
    // Le panneau du nœud défile normalement.
    if ((e.target as HTMLElement).closest(".node-panel")) return;
    e.preventDefault();
    const r = host.getBoundingClientRect();
    const base = target ?? view();
    const delta = e.deltaMode === 1 ? e.deltaY * 16 : e.deltaY;
    const z = Math.min(Z_MAX, Math.max(Z_MIN, base.z * Math.exp(-delta * ZOOM_SPEED)));
    const px = e.clientX - r.left;
    const py = e.clientY - r.top;
    animateTo({ z, x: px - ((px - base.x) * z) / base.z, y: py - ((py - base.y) * z) / base.z });
  };

  /** Liens réels (pas ceux de l'objectif ni de la fusion), modifiables en édition. */
  const real = (e: { from: string; to: string }) => e.from !== OBJECTIVE && e.to !== MERGE;

  // Panneau accroché au nœud sélectionné : à sa droite, sinon à sa gauche, dans la zone.
  const [panelSize, setPanelSize] = createSignal({ w: 320, h: 200 });
  let lastSide: "right" | "left" | "fit" = "right";
  const panelStyle = () => {
    const id = props.selected ?? endpointOpen();
    if (!id || !layout().nodes.has(id)) return { display: "none" };
    const v = view();
    const p = pos(id);
    const s = size(id);
    const { w: hw, h: hh } = hostSize();
    const ps = panelSize();
    const gap = 14;
    const right = v.x + (p.x + s.w) * v.z + gap;
    const left = v.x + p.x * v.z - gap - ps.w;
    // Pendant un redimensionnement, le panneau reste du côté où il était.
    const side = panelResizing() ? lastSide : right + ps.w <= hw - 8 ? "right" : left >= 8 ? "left" : "fit";
    lastSide = side;
    const x = side === "right" ? right : side === "left" ? left : Math.max(8, hw - ps.w - 8);
    const y = Math.min(Math.max(8, v.y + p.y * v.z), Math.max(8, hh - ps.h - 8));
    return { left: `${x}px`, top: `${y}px`, "max-height": `${Math.max(160, hh - 16)}px` };
  };

  return (
    <div
      class="graph-canvas"
      classList={{ editing: props.editing, moving: moving() }}
      ref={host}
      tabIndex={0}
      onPointerDown={onBackgroundDown}
      onWheel={onWheel}
      onKeyDown={onKeyDown}
    >
      <Show when={allShared().length}>
        <div class="graph-legend" onPointerDown={(e) => e.stopPropagation()}>
          <span class="graph-legend-item">
            <svg width="22" height="8">
              <line x1="0" y1="4" x2="22" y2="4" class="legend-dep" />
            </svg>
            {t("orchestrator.look.legendDep")}
          </span>
          {/* Liens de fichiers partagés : affichés ou masqués d'un clic (gros graphes). */}
          <button
            class="graph-legend-item graph-legend-toggle"
            classList={{ off: !look().files }}
            title={t(look().files ? "orchestrator.look.hideFiles" : "orchestrator.look.showFiles")}
            onClick={() => setGraphLook(props.graphId, { files: !look().files })}
          >
            <svg width="22" height="8">
              <line x1="0" y1="4" x2="22" y2="4" class="legend-file" />
            </svg>
            {t("orchestrator.look.legendFile")}
            <Show when={look().files} fallback={<EyeOff size={12} />}>
              <Eye size={12} />
            </Show>
          </button>
        </div>
      </Show>
      <div class="graph-world" style={{ transform: `translate(${view().x}px, ${view().y}px) scale(${view().z})` }}>
        <svg class="graph-edges" width="1" height="1">
          <For each={layout().edges}>
            {(e) => {
              const d = () => {
                const p = ports()(e);
                // Voie du segment du milieu : par source, puis par rang parmi ses sorties.
                const [i, n] = sourceLane().get(e.from) ?? [0, 1];
                const lane = (i + (p.out + 1) / (p.outs + 1)) / n;
                return edgeShape(ends(e), look().edges, look().dir, lane);
              };
              const from = () => byId().get(e.from)?.state;
              const selected = () => edge()?.from === e.from && edge()?.to === e.to;
              return (
                <g>
                  <path
                    d={d()}
                    classList={{
                      done: from() === "merged",
                      flowing: !!from() && ACTIVE_STATES.includes(from()!),
                      selected: selected(),
                      climb: byId().get(e.to)?.climb?.from === e.from,
                    }}
                  />
                  <Show when={props.editing && real(e)}>
                    <path
                      class="edge-hit"
                      d={d()}
                      onPointerDown={(ev) => {
                        ev.stopPropagation();
                        host.focus();
                        props.onSelect(null);
                        setEdge({ from: e.from, to: e.to });
                      }}
                    />
                  </Show>
                </g>
              );
            }}
          </For>
          <defs>
            <marker
              id="file-arrow"
              viewBox="0 0 10 10"
              refX="8"
              refY="5"
              markerWidth="7"
              markerHeight="7"
              orient="auto-start-reverse"
            >
              <path d="M 0 0 L 10 5 L 0 10 z" class="file-arrow" />
            </marker>
          </defs>
          <For each={shared()}>
            {(l) => {
              const a = createMemo(() => arc(l));
              return (
                <path
                  class="file-link"
                  d={a().d}
                  marker-end={l.dir !== "ba" ? "url(#file-arrow)" : undefined}
                  marker-start={l.dir !== "ab" ? "url(#file-arrow)" : undefined}
                />
              );
            }}
          </For>
          <Show when={pulling()}>
            {(p) => {
              const from = () => {
                const a = pos(p().from);
                return { x: a.x + size(p().from).w, y: a.y + NODE_H / 2 };
              };
              return (
                <path
                  class="edge-pulling"
                  d={`M ${from().x} ${from().y} C ${from().x + 60} ${from().y}, ${p().x - 60} ${p().y}, ${p().x} ${p().y}`}
                />
              );
            }}
          </Show>
        </svg>
        <For each={shared()}>
          {(l) => {
            const a = createMemo(() => arc(l));
            return (
              <span
                class="file-link-label"
                style={{ left: `${a().mid.x}px`, top: `${a().mid.y}px` }}
                title={
                  l.dir === "both"
                    ? t("orchestrator.look.fileLinkBoth", { a: l.a, b: l.b, files: l.patterns.join(", ") })
                    : t("orchestrator.look.fileLinkHint", {
                        writer: l.dir === "ab" ? l.a : l.b,
                        reader: l.dir === "ab" ? l.b : l.a,
                        files: l.patterns.join(", "),
                      })
                }
              >
                <Lock size={10} />
                <span class="file-link-name">
                  {l.patterns[0]
                    .replace(/\/(\*\*?)?$/, "")
                    .split("/")
                    .pop()}
                </span>
                <Show when={l.patterns.length > 1}>+{l.patterns.length - 1}</Show>
              </span>
            );
          }}
        </For>
        <Show when={band()}>
          {(r) => (
            <div
              class="graph-band"
              style={{
                left: `${r().x1}px`,
                top: `${r().y1}px`,
                width: `${r().x2 - r().x1}px`,
                height: `${r().y2 - r().y1}px`,
              }}
            />
          )}
        </Show>
        <Show when={edge()}>
          {(sel) => {
            const mid = () => {
              const e = ends(sel());
              return { x: (e.x1 + e.x2) / 2, y: (e.y1 + e.y2) / 2 };
            };
            return (
              <button
                class="icon-btn graph-edge-delete"
                style={{ left: `${mid().x - 10}px`, top: `${mid().y - 10}px` }}
                title={t("orchestrator.form.unlink")}
                onPointerDown={(e) => e.stopPropagation()}
                onClick={() => {
                  props.onUnlink(sel().from, sel().to);
                  setEdge(null);
                }}
              >
                <Close size={12} />
              </button>
            );
          }}
        </Show>
        <For each={[...layout().nodes.keys()]}>
          {(id) => (
            <div
              class="graph-slot"
              classList={{ dragging: dragId() === id || !!groupIds()?.has(id) || sizing()?.id === id }}
              style={{
                transform: `translate(${pos(id).x}px, ${pos(id).y}px)`,
                width: `${size(id).w}px`,
                height: `${size(id).h}px`,
              }}
            >
              <Show
                when={byId().get(id)}
                fallback={
                  <div
                    class="graph-node graph-endpoint"
                    onPointerDown={(e) => onEndpointDown(id, e)}
                    onDblClick={(e) => {
                      e.stopPropagation();
                      centerOn(id);
                    }}
                  >
                    <div class="graph-node-head">
                      <span class="graph-node-icon">
                        {id === OBJECTIVE ? <Target size={12} /> : <GitMerge size={12} />}
                      </span>
                      <span class="graph-node-id">
                        {id === MERGE ? t("orchestrator.merge") : t("orchestrator.objective")}
                      </span>
                    </div>
                    <div class="graph-node-title" title={endpointText(id)}>
                      {endpointText(id)}
                    </div>
                    <span
                      class="graph-resize"
                      title={t("orchestrator.card.resize")}
                      onPointerDown={(e) => onEndpointResize(id, e)}
                    />
                  </div>
                }
              >
                {(node) => (
                  <NodeCard
                    graph={props.graphId}
                    node={node()}
                    selected={props.selected === node().id || group().has(node().id)}
                    invalid={props.invalid.has(node().id)}
                    status={props.status}
                    locked={!nodeEditable(props.status, node())}
                    editing={props.editing}
                    config={props.config}
                    onPointerDown={(e) => onNodeDown(node().id, e)}
                    onDoubleClick={() => centerOn(node().id)}
                    onLinkStart={(e) => onLinkStart(node().id, e)}
                    onResizeStart={(e) => onResizeStart(node().id, e)}
                    onMedia={() => {
                      setPanelTab("media");
                      setSectionOpen("panel:expanded", true);
                      props.onSelect(node().id);
                    }}
                  />
                )}
              </Show>
            </div>
          )}
        </For>
      </div>
      <Show when={!panel() && endpointOpen()}>
        {(id) => (
          <div
            class="node-panel-anchor"
            ref={(el) => {
              const ro = new ResizeObserver(() => setPanelSize({ w: el.offsetWidth, h: el.offsetHeight }));
              ro.observe(el);
              onCleanup(() => ro.disconnect());
            }}
            style={panelStyle()}
            onPointerDown={(e) => e.stopPropagation()}
            onWheel={(e) => e.stopPropagation()}
          >
            <div class="node-panel endpoint-panel">
              <div class="endpoint-panel-head">
                {id() === OBJECTIVE ? <Target size={13} /> : <GitMerge size={13} />}
                <strong>{id() === MERGE ? t("orchestrator.merge") : t("orchestrator.objective")}</strong>
                <span class="spacer" />
                <button class="icon-btn" title={t("common.actions.close")} onClick={() => setEndpointOpen(null)}>
                  <Close size={13} />
                </button>
              </div>
              <ChatText
                class="endpoint-panel-text"
                text={id() === MERGE ? t("orchestrator.mergeHint") : props.objective}
              />
            </div>
          </div>
        )}
      </Show>
      <Show when={panel()}>
        <div
          class="node-panel-anchor"
          ref={(el) => {
            const ro = new ResizeObserver(() => setPanelSize({ w: el.offsetWidth, h: el.offsetHeight }));
            ro.observe(el);
            onCleanup(() => ro.disconnect());
          }}
          style={panelStyle()}
          onPointerDown={(e) => e.stopPropagation()}
          onKeyDown={(e) => e.stopPropagation()}
        >
          {panel()}
        </div>
      </Show>
      <div class="graph-zoom">
        <button class="icon-btn" title={t("orchestrator.fit")} onPointerDown={(e) => e.stopPropagation()} onClick={fit}>
          <Fit />
        </button>
      </div>
    </div>
  );
}
