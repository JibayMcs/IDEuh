// Vue cinéma d'un graphe : l'usine pixel-art animée (scene.ts, render.ts) qui remplit la zone
// du graphe, un HUD discret par-dessus (projet, graphe, avancement, durée, lignes, fichiers
// récents), les bulles d'activité des ouvriers actifs et le panneau du nœud choisi. Clic sur un
// ouvrier : sélection du nœud ; molette : zoom ; glisser : déplacement ; double-clic : retour à
// la vue d'ensemble. La caméra (camera.ts) ne laisse jamais voir le vide autour du sol.

import { children, createEffect, createMemo, createSignal, For, type JSX, onCleanup, onMount, Show } from "solid-js";
import { api, type GraphNode, type GraphStats, type NodeChanges } from "../../lib/api";
import { nowSecs } from "../../lib/clock";
import { formatDuration } from "../../lib/format";
import { MERGE } from "../../lib/graphLayout";
import { t } from "../../lib/i18n";
import { sectionOpen, setSectionOpen } from "../../lib/nodeView";
import { nodeActivity } from "../../lib/orchestrator";
import { isActiveTab, thisTab } from "../../lib/projectTabs";
import { state } from "../../lib/store";
import { nodeUsage, watchSystem } from "../../lib/sysmon";
import { Eye, EyeOff, ExitFullscreen, MessageSquare, MessageSquareOff } from "../Icon";
import { bubbleAlpha, type BubbleBox, drawBubble, layoutBubbles, shortActivity } from "./bubbles";
import { clampView, fitView, panBy, toScene, type View, zoomAt, zoomStep } from "./camera";
import { render } from "./render";
import { buildScene, hitTest, type Scene } from "./scene";

/** Environ 30 images par seconde : l'animation la plus vive en a 6. */
const FRAME_MS = 1000 / 30;
/** Rafraîchissement des lignes modifiées et de la durée. */
const STATS_EVERY = 8;
const RECENT = 5;

/** États dont l'ouvrier affiche sa dernière activité dans une bulle. */
const TALKING = new Set(["running", "verifying", "repairing", "reviewing", "integrating"]);
/** Taille du texte des bulles, en pixels CSS (indépendante du zoom). */
const BUBBLE_FONT = 11;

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

  // Vue d'ensemble (la scène remplit la vue) tant que l'utilisateur n'a ni zoomé ni déplacé la
  // scène ; sa caméra est toujours ramenée dans les bornes (la scène peut changer de taille).
  let user: View | null = null;
  const dpr = () => window.devicePixelRatio || 1;
  const viewSize = () => ({ width: canvas.width, height: canvas.height });
  const placement = (): View => (user ? clampView(user, scene(), viewSize()) : fitView(scene(), viewSize()));
  /** Point d'un évènement souris en pixels physiques du canvas. */
  const at = (e: MouseEvent) => {
    const r = canvas.getBoundingClientRect();
    return { x: (e.clientX - r.left) * dpr(), y: (e.clientY - r.top) * dpr() };
  };
  const nodeAt = (e: MouseEvent) => {
    const m = at(e);
    const { x, y } = toScene(placement(), m.x, m.y);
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

  // Bulles : dernière activité connue de chaque ouvrier actif et l'instant où elle est apparue.
  const bubbles = () => sectionOpen("cinema:bubbles", true);
  const toggleBubbles = () => setSectionOpen("cinema:bubbles", !bubbles());
  const said = new Map<string, { text: string; at: number }>();
  let mono = "monospace";
  const drawBubbles = (ctx: CanvasRenderingContext2D, s: Scene, v: View) => {
    const d = dpr();
    const now = Date.now() / 1000;
    const fontPx = Math.round(BUBBLE_FONT * d);
    const font = `${fontPx}px ${mono}`;
    const u = Math.max(1, Math.round(1.5 * d));
    const pad = 3 * u;
    const boxes: BubbleBox[] = [];
    const texts = new Map<string, { text: string; alpha: number }>();
    ctx.font = font;
    for (const st of s.stations) {
      const raw = TALKING.has(st.state) ? nodeActivity(props.graphId, st.id) : undefined;
      if (!raw) {
        said.delete(st.id);
        continue;
      }
      let last = said.get(st.id);
      if (!last || last.text !== raw) said.set(st.id, (last = { text: raw, at: now }));
      const alpha = bubbleAlpha(now - last.at);
      // Ouvrier trop petit à l'écran : la bulle le couvrirait, elle est masquée.
      if (alpha <= 0 || v.scale < 1.5 * d) continue;
      const anchorX = v.x + (st.worker.x + 8) * v.scale;
      const anchorY = v.y + st.worker.y * v.scale;
      if (anchorX < 0 || anchorX > canvas.width || anchorY < 0 || anchorY > canvas.height) continue;
      const text = shortActivity(raw);
      const w = Math.ceil((ctx.measureText(text).width + 2 * pad) / u) * u;
      const h = Math.ceil((fontPx + 2 * pad) / u) * u;
      boxes.push({ id: st.id, anchorX, anchorY, w, h });
      texts.set(st.id, { text, alpha });
    }
    for (const b of layoutBubbles(boxes, canvas.width, 3 * u, u)) {
      const tx = texts.get(b.id)!;
      drawBubble(ctx, b, tx.text, tx.alpha, u, font, pad);
    }
  };

  const [hover, setHover] = createSignal<string | null>(null);
  // La scène est dessinée à sa taille dans un tampon, puis agrandie sans lissage : l'échelle
  // peut ainsi être fractionnaire (cadrage qui remplit la vue) sans joints entre les pixels.
  let buffer: HTMLCanvasElement | null = null;
  const draw = () => {
    const ctx = canvas.getContext("2d");
    if (!ctx || !canvas.width || !canvas.height) return;
    const s = scene();
    buffer ??= document.createElement("canvas");
    if (buffer.width !== s.width || buffer.height !== s.height) {
      buffer.width = s.width;
      buffer.height = s.height;
    }
    const bctx = buffer.getContext("2d");
    if (!bctx) return;
    render(bctx, s, Date.now() / 1000 - base);
    const p = placement();
    ctx.save();
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.clearRect(0, 0, canvas.width, canvas.height);
    ctx.imageSmoothingEnabled = p.scale < 1;
    ctx.setTransform(p.scale, 0, 0, p.scale, p.x, p.y);
    ctx.drawImage(buffer, 0, 0);
    ctx.restore();
    outline(ctx, hover() !== props.selected ? hover() : null, "rgba(255, 255, 255, 0.35)");
    outline(ctx, props.selected, "#f5c542");
    if (bubbles()) drawBubbles(ctx, s, p);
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
    mono = getComputedStyle(host).getPropertyValue("--mono").trim() || mono;
    // Nouvelle taille (fenêtre, plein écran) : retour au cadrage qui remplit la vue.
    const ro = new ResizeObserver(() => {
      canvas.width = Math.round(host.clientWidth * dpr());
      canvas.height = Math.round(host.clientHeight * dpr());
      user = null;
      draw();
    });
    ro.observe(host);
    onCleanup(() => ro.disconnect());
  });

  const onWheel = (e: WheelEvent) => {
    if ((e.target as HTMLElement).closest(".node-panel, .cinema-hud")) return;
    e.preventDefault();
    const p = placement();
    const scale = zoomStep(p.scale, e.deltaY < 0 ? 1 : -1, scene(), viewSize());
    if (scale === p.scale) return;
    // Le point sous le curseur reste en place (autant que les bornes le permettent).
    const m = at(e);
    user = zoomAt(p, m.x, m.y, scale, scene(), viewSize());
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
      user = panBy(start.p, dx * dpr(), dy * dpr(), scene(), viewSize());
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
    } else if (e.key === "b" || e.key === "B") {
      e.preventDefault();
      toggleBubbles();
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
        <button
          class="icon-btn"
          title={t(bubbles() ? "orchestrator.cinema.hideBubbles" : "orchestrator.cinema.showBubbles")}
          onClick={toggleBubbles}
        >
          {bubbles() ? <MessageSquareOff /> : <MessageSquare />}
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
