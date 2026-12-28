import DialogHost from "./DialogHost";
import { createEffect, createSignal, onCleanup, Show } from "solid-js";
import { listen } from "../lib/events";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { basename } from "../lib/api";
import { t } from "../lib/i18n";
import { askMainWindow } from "../lib/nodeWindow";
import { graphs, loadGraph } from "../lib/orchestrator";
import { setState } from "../lib/store";
import { windowParams } from "../lib/windowRole";
import NodePanel from "./graph/NodePanel";
import LeaseBanner from "./LeaseBanner";
import MediaLightbox from "./MediaLightbox";

/**
 * Fenêtre détachée du panneau d'un nœud : suit la sélection du graphe dans la fenêtre
 * principale (sauf si on la fige), se met à jour en direct, et se remet dans le graphe d'un clic.
 */
export default function NodeWindow() {
  const graph = Number(windowParams.get("nodeWindow"));
  const root = windowParams.get("root") ?? "";
  const [nodeId, setNodeId] = createSignal(windowParams.get("node"));
  const [follow, setFollow] = createSignal(true);
  setState("project", { root, name: basename(root) });
  void loadGraph(graph);
  const unlisten = listen<{ graph: number; node: string }>("node-window:select", ({ payload }) => {
    if (follow() && payload.graph === graph) setNodeId(payload.node);
  });
  onCleanup(() => void unlisten.then((f) => f()));
  const node = () => graphs[graph]?.graph.nodes.find((n) => n.id === nodeId());
  createEffect(() => {
    const n = node();
    if (n) void getCurrentWindow().setTitle(t("orchestrator.panel.window", { title: n.title || n.id }));
  });
  const attach = (id: string) =>
    void askMainWindow({ kind: "attach", graph, node: id }).then(() => getCurrentWindow().close());

  return (
    <div class="node-window">
      <DialogHost />
      <LeaseBanner />
      <div class="node-window-bar">
        <span class="tree-dim">{graphs[graph]?.graph.title}</span>
        <span class="spacer" />
        <label title={t("orchestrator.panel.followHint")}>
          <input type="checkbox" checked={follow()} onChange={(e) => setFollow(e.currentTarget.checked)} />{" "}
          {t("orchestrator.panel.follow")}
        </label>
      </div>
      <Show when={node()} fallback={<div class="editor-placeholder">{t("orchestrator.panel.noNode")}</div>}>
        {(n) => <NodePanel graph={graph} node={n()} mode="window" onAttach={() => attach(n().id)} />}
      </Show>
      <MediaLightbox />
    </div>
  );
}
