import { Show } from "solid-js";
import { t } from "../../lib/i18n";
import { setViewHidden } from "../../lib/layout";
import { detachNode } from "../../lib/nodeWindow";
import { focusedNode, graphs } from "../../lib/orchestrator";
import NodePanel from "./NodePanel";
import { Undock } from "../Icon";

/** Barre du panneau « Nœud » : le remettre à flotter près du nœud. */
export function NodeSectionActions() {
  return (
    <span class="bar-actions">
      <button class="icon-btn" title={t("orchestrator.panel.float")} onClick={() => setViewHidden("node", true)}>
        <Undock />
      </button>
    </span>
  );
}

/** Panneau « Nœud » (barre latérale) : le détail du dernier nœud cliqué, dans n'importe quel graphe. */
export function NodeSection() {
  const target = () => {
    const f = focusedNode();
    const node = f && graphs[f.graph]?.graph.nodes.find((n) => n.id === f.node);
    return f && node ? { graph: f.graph, node } : undefined;
  };
  return (
    <div class="node-section">
      <Show when={target()} fallback={<div class="tree-dim node-section-empty">{t("orchestrator.panel.noNode")}</div>}>
        {(x) => (
          <NodePanel
            graph={x().graph}
            node={x().node}
            mode="dock"
            onDetach={() => void detachNode(x().graph, x().node.id, graphs[x().graph]?.graph.title ?? "")}
          />
        )}
      </Show>
    </div>
  );
}
