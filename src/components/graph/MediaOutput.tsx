import { createEffect, createMemo, createSignal, For, on, onMount, Show } from "solid-js";
import { ask } from "../../lib/dialogs";
import { formatBytes } from "../../lib/format";
import { deleteMedia, loadMedia, markSeen, mediaByGraph, scanMedia, setViewer } from "../../lib/graphMedia";
import { locale, t } from "../../lib/i18n";
import { graphs } from "../../lib/orchestrator";
import { notify } from "../../lib/store";
import { relativeTime } from "../../lib/time";
import MediaThumb, { MediaFlags, mediaName } from "./MediaThumb";
import { Close } from "../Icon";
import LoadMore, { MEDIA_PAGE } from "./LoadMore";

/**
 * Sortie du graphe : tous les médias des agents (captures d'écran…), du plus récent au plus
 * ancien, filtrables par nœud ; ce que l'agent en a fait, quand ; sélection à supprimer,
 * nettoyage complet, relecture des journaux.
 */
export default function MediaOutput(props: { graph: number; onClose: () => void }) {
  const [node, setNode] = createSignal<string>("");
  const [picked, setPicked] = createSignal<ReadonlySet<number>>(new Set());
  onMount(() => {
    void loadMedia(props.graph).then(() => markSeen(props.graph, null));
  });
  const nodes = () => graphs[props.graph]?.graph.nodes ?? [];
  const titles = createMemo(() => new Map(nodes().map((n) => [n.id, n.title] as const)));
  const title = (id: string) => titles().get(id) || id;
  const items = createMemo(() => (mediaByGraph[props.graph] ?? []).filter((m) => !node() || m.nodeId === node()));
  // Seule une tranche de vignettes est dans le DOM ; elle grandit en approchant du bas.
  const [limit, setLimit] = createSignal(MEDIA_PAGE);
  createEffect(on([node, () => props.graph], () => setLimit(MEDIA_PAGE), { defer: true }));
  const visible = createMemo(() => items().slice(0, limit()));
  const toggle = (id: number) =>
    setPicked((s) => {
      const next = new Set(s);
      if (!next.delete(id)) next.add(id);
      return next;
    });
  const allPicked = createMemo(() => items().length > 0 && items().every((m) => picked().has(m.id)));
  const removePicked = async () => {
    await deleteMedia(props.graph, null, [...picked()]);
    setPicked(new Set<number>());
  };
  const clean = async () => {
    const ok = await ask(
      node()
        ? t("orchestrator.media.cleanNodeConfirm", { title: title(node()) })
        : t("orchestrator.media.cleanConfirm", { count: items().length }),
      {
        title: t("orchestrator.media.title"),
        kind: "warning",
        okLabel: t("orchestrator.media.clean"),
        cancelLabel: t("common.actions.cancel"),
      },
    );
    if (ok) await deleteMedia(props.graph, node() || null, []);
  };
  const scan = async () => {
    const n = await scanMedia(props.graph);
    notify(t("orchestrator.media.scanned", { count: n }), "info");
  };

  return (
    <aside class="graph-details media-output">
      <div class="graph-details-head">
        <strong>{t("orchestrator.media.title")}</strong>
        <span class="tree-dim">{items().length}</span>
        <span class="spacer" />
        <button class="icon-btn" onClick={props.onClose} title={t("common.actions.close")}>
          <Close />
        </button>
      </div>
      <div class="media-output-tools">
        <select value={node()} onChange={(e) => setNode(e.currentTarget.value)}>
          <option value="">{t("orchestrator.media.allNodes")}</option>
          <For each={nodes()}>{(n) => <option value={n.id}>{n.title || n.id}</option>}</For>
        </select>
        <button title={t("orchestrator.media.scanHint")} onClick={() => void scan()}>
          {t("orchestrator.media.scan")}
        </button>
      </div>
      <Show when={items().length} fallback={<div class="tree-dim media-empty">{t("orchestrator.media.none")}</div>}>
        <div class="media-output-tools">
          <label>
            <input
              type="checkbox"
              checked={allPicked()}
              onChange={(e) => setPicked(new Set<number>(e.currentTarget.checked ? items().map((m) => m.id) : []))}
            />{" "}
            {t("orchestrator.media.pickAll")}
          </label>
          <span class="spacer" />
          <button class="danger-btn" disabled={!picked().size} onClick={() => void removePicked()}>
            {t("orchestrator.media.deletePicked", { count: picked().size })}
          </button>
          <button class="danger-btn" onClick={() => void clean()}>
            {t("orchestrator.media.clean")}
          </button>
        </div>
        <div class="media-rows">
          <For each={visible()}>
            {(m, i) => (
              <div class="media-row" classList={{ picked: picked().has(m.id) }}>
                <input type="checkbox" checked={picked().has(m.id)} onChange={() => toggle(m.id)} />
                <MediaThumb media={m} onClick={() => setViewer({ graph: props.graph, items: items(), index: i() })} />
                <div class="media-row-info">
                  <div class="media-row-name" title={m.source}>
                    {mediaName(m)}
                  </div>
                  <div class="tree-dim media-row-meta">
                    <span>{title(m.nodeId)}</span>
                    <span title={new Date(m.at * 1000).toLocaleString(locale())}>{relativeTime(m.at)}</span>
                    <span>{formatBytes(m.size)}</span>
                  </div>
                  <MediaFlags media={m} />
                </div>
              </div>
            )}
          </For>
          <Show when={limit() < items().length}>
            <LoadMore count={limit()} onMore={() => setLimit((n) => n + MEDIA_PAGE)} />
          </Show>
        </div>
      </Show>
    </aside>
  );
}
