import { createResource, createSignal, Match, onCleanup, Show, Switch } from "solid-js";
import { listen } from "@tauri-apps/api/event";
import type { FsChanged } from "../lib/api";
import { t } from "../lib/i18n";
import { mediaKind, mediaSrc, MEDIA_MAX_BYTES } from "../lib/media";

/** Aperçu d'une image, d'une vidéo ou d'un son, relu quand le fichier change sur le disque. */
export default function MediaView(props: { path: string }) {
  const kind = () => mediaKind(props.path);
  const [version, setVersion] = createSignal(0);
  const [error, setError] = createSignal<string | null>(null);
  const [size, setSize] = createSignal<[number, number] | null>(null);
  /** Image à sa taille réelle plutôt qu'ajustée à la zone. */
  const [actual, setActual] = createSignal(false);
  const unlisten = listen<FsChanged>("fs:changed", ({ payload }) => {
    if (payload.paths.includes(props.path)) {
      setError(null);
      setVersion(Date.now());
    }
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
    void unlisten.then((f) => f());
    release();
  });
  const failed = () => setError(t("editor.mediaError"));

  return (
    <div class="media-view">
      <Show when={!error()} fallback={<div class="editor-placeholder">{error()}</div>}>
        <Switch>
          <Match when={kind() === "image"}>
            <div class="media-stage checkerboard" classList={{ actual: actual() }}>
              <img
                src={src()}
                alt=""
                title={actual() ? t("editor.mediaFit") : t("editor.mediaActual")}
                onClick={() => setActual(!actual())}
                onLoad={(e) => setSize([e.currentTarget.naturalWidth, e.currentTarget.naturalHeight])}
                onError={failed}
              />
            </div>
            <Show when={size()}>{(s) => <div class="media-info tree-dim">{`${s()[0]} × ${s()[1]} px`}</div>}</Show>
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
