import { onCleanup, onMount, Show } from "solid-js";
import { copyImage } from "../lib/clipboard";
import { formatBytes } from "../lib/format";
import { deleteMedia, setViewer, viewer } from "../lib/graphMedia";
import { locale, t } from "../lib/i18n";
import { mediaKind } from "../lib/media";
import { graphs } from "../lib/orchestrator";
import { notify, reportError } from "../lib/store";
import { openFile } from "../lib/tabs";
import { isMainWindow } from "../lib/windowRole";
import MediaView from "./MediaView";
import { MediaFlags, mediaName } from "./graph/MediaThumb";
import { ChevronLeft, ChevronRight, Close, ExternalLink, Trash } from "./Icon";

/**
 * Visionneuse des médias d'un agent : en grand, précédent / suivant (flèches du clavier),
 * d'où il vient, quand, ce que l'agent en a fait ; suppression, ouverture dans un onglet.
 */
export default function MediaLightbox() {
  const v = viewer;
  const current = () => {
    const s = v();
    return s ? s.items[s.index] : undefined;
  };
  const move = (delta: number) => {
    const s = v();
    if (s) setViewer({ ...s, index: (s.index + delta + s.items.length) % s.items.length });
  };
  const close = () => setViewer(null);
  const remove = async () => {
    const s = v();
    const m = current();
    if (!s || !m) return;
    await deleteMedia(s.graph, null, [m.id]);
    const items = s.items.filter((x) => x.id !== m.id);
    setViewer(items.length ? { ...s, items, index: Math.min(s.index, items.length - 1) } : null);
  };
  const onKey = (e: KeyboardEvent) => {
    if (!v()) return;
    if (e.key === "Escape") close();
    else if (e.key === "ArrowRight") move(1);
    else if (e.key === "ArrowLeft") move(-1);
    else if (e.key === "Delete") void remove();
    else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "c" && mediaKind(current()?.path ?? "") === "image") {
      // Copie de l'image, sauf si du texte de la visionneuse est sélectionné.
      if (window.getSelection()?.toString()) return;
      copyImage(current()!.path).then(() => notify(t("editor.mediaCopied")), reportError);
    } else return;
    e.preventDefault();
    e.stopPropagation();
  };
  onMount(() => window.addEventListener("keydown", onKey, true));
  onCleanup(() => window.removeEventListener("keydown", onKey, true));
  const nodeTitle = () => {
    const s = v();
    const m = current();
    return (s && m && graphs[s.graph]?.graph.nodes.find((n) => n.id === m.nodeId)?.title) || current()?.nodeId;
  };

  return (
    <Show when={current()}>
      {(m) => (
        <div class="media-lightbox" onClick={(e) => e.target === e.currentTarget && close()}>
          <div class="media-lightbox-frame">
            <header class="media-lightbox-head">
              <strong>{mediaName(m())}</strong>
              <span class="tree-dim">
                {nodeTitle()} · {new Date(m().at * 1000).toLocaleString(locale())} · {formatBytes(m().size)}
              </span>
              <MediaFlags media={m()} />
              <span class="spacer" />
              <span class="tree-dim">
                {v()!.index + 1} / {v()!.items.length}
              </span>
              <Show when={isMainWindow}>
                <button
                  class="icon-btn"
                  title={t("orchestrator.media.openTab")}
                  onClick={() => {
                    openFile(m().path);
                    close();
                  }}
                >
                  <ExternalLink />
                </button>
              </Show>
              <button class="icon-btn" title={t("orchestrator.media.delete")} onClick={() => void remove()}>
                <Trash />
              </button>
              <button class="icon-btn" title={t("common.actions.close")} onClick={close}>
                <Close />
              </button>
            </header>
            <div class="media-lightbox-body">
              <Show when={m().path} keyed>
                {(path) => <MediaView path={path} />}
              </Show>
              <Show when={v()!.items.length > 1}>
                <button class="media-nav prev" title="←" onClick={() => move(-1)}>
                  <ChevronLeft size={28} />
                </button>
                <button class="media-nav next" title="→" onClick={() => move(1)}>
                  <ChevronRight size={28} />
                </button>
              </Show>
            </div>
            <footer class="media-lightbox-foot tree-dim" title={m().source}>
              {m().source === m().tool ? t("orchestrator.media.fromTool", { tool: m().tool }) : m().source}
            </footer>
          </div>
        </div>
      )}
    </Show>
  );
}
