// Vue cinéma d'un graphe : l'usine pixel-art animée (scene.ts, render.ts) qui remplit la zone
// du graphe, un HUD discret par-dessus (projet, graphe, avancement, durée, lignes, fichiers
// récents) et le panneau du nœud choisi. Clic sur un ouvrier : sélection du nœud ; molette :
// zoom ; glisser : déplacement ; double-clic : retour à la vue d'ensemble.

import { children, createEffect, createMemo, createSignal, For, type JSX, onCleanup, onMount, Show } from "solid-js";
import { api, type GraphNode, type GraphStats, type NodeChanges } from "../../lib/api";
import { nowSecs } from "../../lib/clock";
import { formatDuration } from "../../lib/format";
import { MERGE } from "../../lib/graphLayout";
import { t } from "../../lib/i18n";
import { sectionOpen, setSectionOpen } from "../../lib/nodeView";
import { isActiveTab, thisTab } from "../../lib/projectTabs";
import { state } from "../../lib/store";
import { nodeUsage, watchSystem } from "../../lib/sysmon";
import { Eye, EyeOff, ExitFullscreen } from "../Icon";
import { fitScale, render, screenToScene } from "./render";
import { buildScene, hitTest, type Scene } from "./scene";

/** Environ 30 images par seconde : l'animation la plus vive en a 6. */
const FRAME_MS = 1000 / 30;
/** Échelle de la vue d'ensemble plafonnée (un graphe de deux nœuds n'a pas à remplir l'écran). */
const MAX_FIT = 6;
const MAX_SCALE = 16;
/** Rafraîchissement des lignes modifiées et de la durée. */
const STATS_EVERY = 8;
const RECENT = 5;

/** Placement de la scène dans le canvas, en pixels physiques. */
interface Placement {
  scale: number;
  x: number;
  y: number;
}

export default function CinemaView(props: {
  graphId: number;
  title: string;
  status: string;
  nodes: GraphNode[];
  selected: string | null;
  onSelect: (id: string | null) => void;
  fullscreen: boolean;
  onExitFullscreen: () => void;
  panel?: JSX.Element;
}) {
  // Résolu une fois : relire `props.panel` recréerait le panneau.
  const panel = children(() => props.panel);
  let host!: HTMLDivElement;
  let canvas!: HTMLCanvasElement;

  onCleanup(watchSystem());

  // Temps de l'animation : secondes depuis l'ouverture de la vue ; les changements d'état
  // (secondes Unix) sont ramenés sur la même base.
  const base = Date.now() / 1000;
  const scene = createMemo<Scene>(() =>
    buildScene(
      props.nodes.map((n) => ({ id: n.id, title: n.title, kind: n.kind, state: n.state, depends: n.depends })),
      {
        cpu: Object.fromEntries(
          props.nodes.flatMap((n) => {
            const u = nodeUsage(props.graphId, n.id);
            return u ? [[n.id, u.cpu]] : [];
          }),
        ),
        changedAt: Object.fromEntries(props.nodes.flatMap((n) => (n.since ? [[n.id, n.since - base]] : []))),
      },
    ),
  );

  // Vue d'ensemble tant que l'utilisateur n'a ni zoomé ni déplacé la scène.
  let user: Placement | null = null;
  const dpr = () => window.devicePixelRatio || 1;
  const placement = (): Placement => {
    if (user) return user;
    const s = scene();
    const scale = Math.min(MAX_FIT, fitScale(s, canvas.width, canvas.height));
    return {
      scale,
      x: Math.round((canvas.width - s.width * scale) / 2),
      y: Math.round((canvas.height - s.height * scale) / 2),
    };
  };
  /** Point d'un évènement souris en pixels physiques du canvas. */
  const at = (e: MouseEvent) => {
    const r = canvas.getBoundingClientRect();
    return { x: (e.clientX - r.left) * dpr(), y: (e.clientY - r.top) * dpr() };
  };
  const nodeAt = (e: MouseEvent) => {
    const p = placement();
    const { x, y } = screenToScene(at(e).x, at(e).y, { scale: p.scale, offsetX: p.x, offsetY: p.y });
    const id = hitTest(scene(), x, y);
    return id === MERGE ? null : id;
  };

  /** Cadre (en pixels d'art) autour d'une station : sélection ou survol. */
  const outline = (ctx: CanvasRenderingContext2D, id: string | null, color: string) => {
    const s = id && scene().stations.find((x) => x.id === id);
    if (!s) return;
    const p = placement();
    ctx.save();
    ctx.setTransform(p.scale, 0, 0, p.scale, p.x, p.y);
    ctx.fillStyle = color;
    ctx.fillRect(s.x - 1, s.y - 1, s.w + 2, 1);
    ctx.fillRect(s.x - 1, s.y + s.h, s.w + 2, 1);
    ctx.fillRect(s.x - 1, s.y, 1, s.h);
    ctx.fillRect(s.x + s.w, s.y, 1, s.h);
    ctx.restore();
  };

  const [hover, setHover] = createSignal<string | null>(null);
  const draw = () => {
    const ctx = canvas.getContext("2d");
    if (!ctx || !canvas.width || !canvas.height) return;
    const p = placement();
    render(ctx, scene(), Date.now() / 1000 - base, { scale: p.scale, offsetX: p.x, offsetY: p.y });
    outline(ctx, hover() !== props.selected ? hover() : null, "rgba(255, 255, 255, 0.35)");
    outline(ctx, props.selected, "#f5c542");
  };

  // Boucle d'animation, arrêtée quand l'onglet ou la fenêtre est caché.
  const [docVisible, setDocVisible] = createSignal(!document.hidden);
  const onVisibility = () => setDocVisible(!document.hidden);
  document.addEventListener("visibilitychange", onVisibility);
  onCleanup(() => document.removeEventListener("visibilitychange", onVisibility));
  const visible = () => docVisible() && (!thisTab || isActiveTab());
  let raf = 0;
  let last = 0;
  const frame = (now: number) => {
    raf = requestAnimationFrame(frame);
    if (now - last < FRAME_MS - 2) return;
    last = now;
    draw();
  };
  createEffect(() => {
    if (visible() && !raf) raf = requestAnimationFrame(frame);
    else if (!visible() && raf) {
      cancelAnimationFrame(raf);
      raf = 0;
    }
  });
  onCleanup(() => cancelAnimationFrame(raf));

  onMount(() => {
    const ro = new ResizeObserver(() => {
      canvas.width = Math.round(host.clientWidth * dpr());
      canvas.height = Math.round(host.clientHeight * dpr());
      draw();
    });
    ro.observe(host);
    onCleanup(() => ro.disconnect());
  });

  const onWheel = (e: WheelEvent) => {
    if ((e.target as HTMLElement).closest(".node-panel, .cinema-hud")) return;
    e.preventDefault();
    const p = placement();
    const scale = Math.max(1, Math.min(MAX_SCALE, p.scale + (e.deltaY < 0 ? 1 : -1)));
    if (scale === p.scale) return;
    // Le point sous le curseur reste en place.
    const m = at(e);
    const sx = (m.x - p.x) / p.scale;
    const sy = (m.y - p.y) / p.scale;
    user = { scale, x: Math.round(m.x - sx * scale), y: Math.round(m.y - sy * scale) };
  };

  const onPointerDown = (e: PointerEvent) => {
    if (e.button !== 0 || e.target !== canvas) return;
    const start = { x: e.clientX, y: e.clientY, p: placement() };
    let moved = false;
    const move = (ev: PointerEvent) => {
      const dx = ev.clientX - start.x;
      const dy = ev.clientY - start.y;
      if (!moved && Math.hypot(dx, dy) < 4) return;
      moved = true;
      user = { ...start.p, x: Math.round(start.p.x + dx * dpr()), y: Math.round(start.p.y + dy * dpr()) };
    };
    const up = (ev: PointerEvent) => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      if (!moved) props.onSelect(nodeAt(ev));
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };
  const hovered = () => props.nodes.find((n) => n.id === hover());

  // HUD : masquable (bouton, touche H), choix gardé d'une session à l'autre.
  const hud = () => sectionOpen("cinema:hud", true);
  const toggleHud = () => setSectionOpen("cinema:hud", !hud());
  const onKey = (e: KeyboardEvent) => {
    if (e.ctrlKey || e.metaKey || e.altKey) return;
    const el = e.target as HTMLElement | null;
    if (el?.closest?.("input, textarea, select, [contenteditable], .node-panel")) return;
    // Vue cachée (autre onglet de l'éditeur) : la touche ne la concerne pas.
    if (!host.getClientRects().length) return;
    if (e.key === "Escape" && props.fullscreen) {
      e.preventDefault();
      props.onExitFullscreen();
    } else if (e.key === "h" || e.key === "H") {
      e.preventDefault();
      toggleHud();
    }
  };
  window.addEventListener("keydown", onKey);
  onCleanup(() => window.removeEventListener("keydown", onKey));

  // Lignes modifiées et durée : rechargées toutes les quelques secondes et à chaque changement
  // d'état, tant que la vue est visible. Les valeurs précédentes restent affichées entre deux.
  const [changes, setChanges] = createSignal<NodeChanges[]>([]);
  const [stats, setStats] = createSignal<GraphStats | null>(null);
  const version = createMemo(
    () => visible() && `${Math.floor(nowSecs() / STATS_EVERY)}:${props.nodes.map((n) => n.state).join(",")}`,
  );
  createEffect(() => {
    if (!version()) return;
    const root = state.project?.root;
    if (!root) return;
    api.graphCinemaStats(root, props.graphId).then(setChanges, () => {});
    api.graphStats(root, props.graphId).then(setStats, () => {});
  });
  const added = () => changes().reduce((a, c) => a + c.added, 0);
  const removed = () => changes().reduce((a, c) => a + c.removed, 0);
  const recent = createMemo(() =>
    changes()
      .flatMap((c) => c.files.filter((f) => f.modifiedAt > 0).map((f) => ({ ...f, node: c.nodeId })))
      .sort((a, b) => b.modifiedAt - a.modifiedAt)
      .slice(0, RECENT),
  );
  const nodeTitle = (id: string) => props.nodes.find((n) => n.id === id)?.title || id;
  const merged = () => props.nodes.filter((n) => n.state === "merged" || n.state === "skipped").length;
  const duration = () => {
    const s = stats();
    if (!s) return null;
    const drift = props.status === "running" && s.at ? Math.max(0, nowSecs() - s.at) : 0;
    return s.runningSecs + drift;
  };
  const fileName = (path: string) => path.split("/").pop() || path;

  return (
    <div class="cinema-view" classList={{ fullscreen: props.fullscreen }} ref={host} onWheel={onWheel}>
      <canvas
        ref={canvas}
        class="cinema-canvas"
        classList={{ pointing: !!hover() }}
        title={hovered()?.title ?? ""}
        onPointerDown={onPointerDown}
        onPointerMove={(e) => e.buttons === 0 && setHover(nodeAt(e))}
        onPointerLeave={() => setHover(null)}
        onDblClick={() => (user = null)}
      />
      <Show when={hud()}>
        <div class="cinema-hud cinema-hud-top">
          <div class="cinema-hud-title">
            <span class="cinema-hud-dim">{state.project?.name}</span>
            <span class="cinema-hud-sep">/</span>
            <strong>{props.title}</strong>
          </div>
          <div class="cinema-hud-line">
            <span>{t("orchestrator.cinema.progress", { merged: merged(), total: props.nodes.length })}</span>
            <Show when={duration() != null}>
              <span title={t("orchestrator.cinema.durationHint")}>{formatDuration(duration()!)}</span>
            </Show>
            <span title={t("orchestrator.cinema.linesHint")}>
              <span class="cinema-add">+{added()}</span> <span class="cinema-del">-{removed()}</span>{" "}
              {t("orchestrator.cinema.lines")}
            </span>
          </div>
        </div>
        <Show when={recent().length}>
          <div class="cinema-hud cinema-hud-bottom">
            <div class="cinema-hud-dim">{t("orchestrator.cinema.recent")}</div>
            <For each={recent()}>
              {(f) => (
                <div class="cinema-hud-file" title={f.path}>
                  <span class="cinema-hud-path">{fileName(f.path)}</span>
                  <span class="cinema-hud-dim">{nodeTitle(f.node)}</span>
                </div>
              )}
            </For>
          </div>
        </Show>
      </Show>
      <div class="cinema-controls">
        <button
          class="icon-btn"
          title={t(hud() ? "orchestrator.cinema.hideHud" : "orchestrator.cinema.showHud")}
          onClick={toggleHud}
        >
          {hud() ? <EyeOff /> : <Eye />}
        </button>
        <Show when={props.fullscreen}>
          <button class="icon-btn" title={t("orchestrator.cinema.exitFullscreen")} onClick={props.onExitFullscreen}>
            <ExitFullscreen />
          </button>
        </Show>
      </div>
      <Show when={panel()}>
        <div class="cinema-panel" onKeyDown={(e) => e.stopPropagation()}>
          {panel()}
        </div>
      </Show>
    </div>
  );
}
