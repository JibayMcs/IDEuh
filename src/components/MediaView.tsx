import { createResource, createSignal, Match, onCleanup, Show, Switch } from "solid-js";
import { listen } from "../lib/events";
import type { FsChanged } from "../lib/api";
import { copyImage } from "../lib/clipboard";
import { t } from "../lib/i18n";
import { mediaKind, mediaSrc, MEDIA_MAX_BYTES } from "../lib/media";
import { notify, reportError } from "../lib/store";
import { Copy, Fit, ZoomIn, ZoomOut } from "./Icon";

const MIN_ZOOM = 0.02;
const MAX_ZOOM = 32;
/** Marge autour de l'image ajustée à la zone. */
const FIT_MARGIN = 16;
/** À partir de ce zoom, les pixels sont affichés nets (inspection d'icônes, de pixel art). */
const PIXELATED_FROM = 3;

/** Aperçu d'une image, d'une vidéo ou d'un son, relu quand le fichier change sur le disque. */
export default function MediaView(props: { path: string }) {
  const kind = () => mediaKind(props.path);
  const [version, setVersion] = createSignal(0);
  const [error, setError] = createSignal<string | null>(null);
  // Rafale de fs:changed (écritures successives) : un seul rechargement, après un court répit.
  let reload: ReturnType<typeof setTimeout> | undefined;
  const unlisten = listen<FsChanged>("fs:changed", ({ payload }) => {
    if (!payload.paths.includes(props.path)) return;
    clearTimeout(reload);
    reload = setTimeout(() => {
      setError(null);
      setVersion(Date.now());
    }, 250);
  });
  const src = () => mediaSrc(props.path, version());

  // Le lecteur GStreamer de WebKitGTK refuse le protocole asset (« FormatError ») : vidéo et
  // son lui sont donnés en mémoire, par une adresse blob.
  let blobUrl: string | null = null;
  const release = () => {
    if (blobUrl) URL.revokeObjectURL(blobUrl);
    blobUrl = null;
  };
  const [playable] = createResource(
    () => (kind() === "image" ? null : src()),
    // Erreurs rattrapées : une ressource en erreur lue par l'interface la ferait tomber.
    async (url) => {
      try {
        const res = await fetch(url);
        if (Number(res.headers.get("content-length") ?? 0) > MEDIA_MAX_BYTES) {
          setError(t("editor.mediaTooLarge", { size: Math.round(MEDIA_MAX_BYTES / 1024 / 1024) }));
          return undefined;
        }
        const data = await res.blob();
        release();
        blobUrl = URL.createObjectURL(data);
        return blobUrl;
      } catch (e) {
        setError(String(e));
        return undefined;
      }
    },
  );
  onCleanup(() => {
    clearTimeout(reload);
    void unlisten.then((f) => f());
    release();
  });
  const failed = () => setError(t("editor.mediaError"));

  return (
    <div class="media-view">
      <Show when={!error()} fallback={<div class="editor-placeholder">{error()}</div>}>
        <Switch>
          <Match when={kind() === "image"}>
            <ImageViewer path={props.path} src={src()} onError={failed} />
          </Match>
          <Match when={kind() === "video" && playable()}>
            <div class="media-stage">
              <video src={playable()} controls preload="metadata" onError={failed} />
            </div>
          </Match>
          <Match when={kind() === "audio" && playable()}>
            <div class="media-stage">
              <audio src={playable()} controls preload="metadata" onError={failed} />
            </div>
          </Match>
          <Match when={playable.loading}>
            <div class="editor-placeholder">{t("editor.loading")}</div>
          </Match>
        </Switch>
      </Show>
    </div>
  );
}

/**
 * Image ajustée à la zone (jamais agrandie au-delà de sa taille réelle), zoom à la molette
 * autour du pointeur, déplacement en glissant, double-clic : ajuster / taille réelle.
 * L'image est dimensionnée en pixels (pas de `scale`) : le moteur la rééchantillonne à la
 * bonne taille au lieu d'agrandir une texture floue.
 */
function ImageViewer(props: { path: string; src: string; onError: () => void }) {
  let stage!: HTMLDivElement;
  const [natural, setNatural] = createSignal<{ w: number; h: number } | null>(null);
  const [box, setBox] = createSignal({ w: 0, h: 0 });
  /** `null` : ajustée à la zone, recalculée quand la zone change. */
  const [manual, setManual] = createSignal<{ z: number; x: number; y: number } | null>(null);
  const [dragging, setDragging] = createSignal(false);

  const fitted = () => {
    const n = natural();
    const b = box();
    if (!n || !b.w || !b.h) return { z: 1, x: 0, y: 0 };
    const z = Math.min(1, (b.w - 2 * FIT_MARGIN) / n.w, (b.h - 2 * FIT_MARGIN) / n.h);
    const zz = Math.max(MIN_ZOOM, z);
    return { z: zz, x: (b.w - n.w * zz) / 2, y: (b.h - n.h * zz) / 2 };
  };
  const view = () => manual() ?? fitted();

  /** Recentre sur un axe où l'image est plus petite que la zone, et l'empêche sinon de quitter
   *  la zone (au moins un tiers reste visible). */
  const clamp = (v: { z: number; x: number; y: number }) => {
    const n = natural();
    const b = box();
    if (!n) return v;
    const axis = (pos: number, size: number, room: number) => {
      if (size <= room) return (room - size) / 2;
      const keep = Math.min(size, room) / 3;
      return Math.min(room - keep, Math.max(keep - size, pos));
    };
    return { z: v.z, x: axis(v.x, n.w * v.z, b.w), y: axis(v.y, n.h * v.z, b.h) };
  };

  /** Zoom vers `z` en gardant fixe le point (px, py) de la zone (le centre par défaut). */
  const zoomTo = (z: number, px = box().w / 2, py = box().h / 2) => {
    const v = view();
    const next = Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, z));
    const k = next / v.z;
    setManual(clamp({ z: next, x: px - (px - v.x) * k, y: py - (py - v.y) * k }));
  };
  const zoomBy = (factor: number, px?: number, py?: number) => zoomTo(view().z * factor, px, py);
  const fit = () => setManual(null);
  const actual = (px?: number, py?: number) => zoomTo(1, px, py);

  const ro = new ResizeObserver(() => {
    setBox({ w: stage.clientWidth, h: stage.clientHeight });
    const m = manual();
    if (m) setManual(clamp(m));
  });
  onCleanup(() => ro.disconnect());

  const local = (e: MouseEvent) => {
    const r = stage.getBoundingClientRect();
    return { x: e.clientX - r.left, y: e.clientY - r.top };
  };
  const onWheel = (e: WheelEvent) => {
    e.preventDefault();
    const p = local(e);
    // Pavé tactile : petits pas continus ; molette : crans de 100 environ.
    const delta = e.deltaMode === 1 ? e.deltaY * 33 : e.deltaY;
    zoomBy(Math.exp(-delta * 0.0015), p.x, p.y);
  };
  const onPointerDown = (e: PointerEvent) => {
    if (e.button !== 0 && e.button !== 1) return;
    e.preventDefault();
    stage.focus();
    const start = { x: e.clientX, y: e.clientY, v: view() };
    stage.setPointerCapture(e.pointerId);
    setDragging(true);
    const move = (ev: PointerEvent) =>
      setManual(clamp({ z: start.v.z, x: start.v.x + ev.clientX - start.x, y: start.v.y + ev.clientY - start.y }));
    const up = () => {
      setDragging(false);
      stage.removeEventListener("pointermove", move);
      stage.removeEventListener("pointerup", up);
      stage.removeEventListener("pointercancel", up);
    };
    stage.addEventListener("pointermove", move);
    stage.addEventListener("pointerup", up);
    stage.addEventListener("pointercancel", up);
  };
  const onDblClick = (e: MouseEvent) => {
    const p = local(e);
    if (Math.abs(view().z - fitted().z) < 0.001) actual(p.x, p.y);
    else fit();
  };
  const copy = () => copyImage(props.path).then(() => notify(t("editor.mediaCopied")), reportError);
  const onKey = (e: KeyboardEvent) => {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "c") void copy();
    else if (e.ctrlKey || e.metaKey || e.altKey) return;
    else if (e.key === "+" || e.key === "=") zoomBy(1.25);
    else if (e.key === "-") zoomBy(0.8);
    else if (e.key === "0") fit();
    else if (e.key === "1") actual();
    else return;
    e.preventDefault();
    e.stopPropagation();
  };

  const percent = () => `${Math.round(view().z * 100)} %`;

  return (
    <>
      <div
        class="media-stage media-canvas checkerboard"
        classList={{ dragging: dragging(), pannable: !!manual() }}
        tabIndex={0}
        ref={(el) => {
          stage = el;
          ro.observe(el);
        }}
        onWheel={onWheel}
        onPointerDown={onPointerDown}
        onDblClick={onDblClick}
        onKeyDown={onKey}
        title={t("editor.mediaHint")}
      >
        <img
          src={props.src}
          alt=""
          draggable={false}
          decoding="async"
          style={{
            visibility: natural() ? "visible" : "hidden",
            width: `${(natural()?.w ?? 0) * view().z}px`,
            height: `${(natural()?.h ?? 0) * view().z}px`,
            transform: `translate(${view().x}px, ${view().y}px)`,
            "image-rendering": view().z >= PIXELATED_FROM ? "pixelated" : "auto",
          }}
          onLoad={(e) => {
            const img = e.currentTarget;
            const first = !natural();
            setNatural({ w: img.naturalWidth, h: img.naturalHeight });
            // Fichier modifié sur le disque : on garde le zoom choisi s'il a encore un sens.
            if (first) setManual(null);
            else if (manual()) setManual(clamp(manual()!));
          }}
          onError={props.onError}
        />
      </div>
      <div class="media-info media-toolbar tree-dim">
        <Show when={natural()}>{(n) => <span>{`${n().w} × ${n().h} px`}</span>}</Show>
        <span class="spacer" />
        <button class="icon-btn" title={t("editor.mediaZoomOut")} onClick={() => zoomBy(0.8)}>
          <ZoomOut />
        </button>
        <span class="media-zoom">{percent()}</span>
        <button class="icon-btn" title={t("editor.mediaZoomIn")} onClick={() => zoomBy(1.25)}>
          <ZoomIn />
        </button>
        <button class="icon-btn" classList={{ active: !manual() }} title={t("editor.mediaFitKey")} onClick={fit}>
          <Fit />
        </button>
        <button
          class="icon-btn media-actual"
          classList={{ active: Math.abs(view().z - 1) < 0.001 }}
          title={t("editor.mediaActualKey")}
          onClick={() => actual()}
        >
          1:1
        </button>
        <button class="icon-btn" title={t("editor.mediaCopy")} onClick={() => void copy()}>
          <Copy />
        </button>
      </div>
    </>
  );
}
