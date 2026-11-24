import { Match, Show, Switch } from "solid-js";
import type { GraphMedia } from "../../lib/api";
import { t } from "../../lib/i18n";
import { mediaKind, mediaSrc } from "../../lib/media";
import { Film, ImageDown, Music } from "../Icon";

/** Ce que l'agent a fait du média : lu, écrit, reçu d'un outil. */
export function MediaFlags(props: { media: GraphMedia }) {
  return (
    <span class="media-flags">
      <Show when={props.media.written}>
        <span class="chip flag-written" title={t("orchestrator.media.writtenHint")}>
          {t("orchestrator.media.written")}
        </span>
      </Show>
      <Show when={props.media.read}>
        <span class="chip flag-read" title={t("orchestrator.media.readHint")}>
          {t("orchestrator.media.read")}
        </span>
      </Show>
      <Show when={props.media.received}>
        <span class="chip flag-received" title={t("orchestrator.media.receivedHint")}>
          {t("orchestrator.media.received")}
        </span>
      </Show>
    </span>
  );
}

/** Dimensions réservées à la vignette (le CSS la recadre) : pas de relayout au chargement. */
const THUMB_SIZE = 96;

export const mediaName = (m: GraphMedia) => m.source.slice(m.source.lastIndexOf("/") + 1);

/**
 * Miniature : la vignette générée, une tuile en attendant (jamais l'original, plus lourd), ou une
 * tuile pour une vidéo ou un son.
 */
export default function MediaThumb(props: { media: GraphMedia; onClick?: () => void }) {
  const kind = () => mediaKind(props.media.path);
  return (
    <button
      class="media-thumb"
      classList={{ unseen: !props.media.seen }}
      title={props.media.source}
      onClick={() => props.onClick?.()}
    >
      <Switch
        fallback={
          <span class="media-tile">
            <Music size={22} />
          </span>
        }
      >
        <Match when={kind() === "image" && props.media.thumb}>
          {(thumb) => (
            <img
              src={mediaSrc(thumb())}
              alt=""
              loading="lazy"
              decoding="async"
              width={THUMB_SIZE}
              height={THUMB_SIZE}
            />
          )}
        </Match>
        <Match when={kind() === "image"}>
          <span class="media-tile">
            <ImageDown size={22} />
          </span>
        </Match>
        <Match when={kind() === "video"}>
          <span class="media-tile">
            <Film size={22} />
          </span>
        </Match>
      </Switch>
    </button>
  );
}
