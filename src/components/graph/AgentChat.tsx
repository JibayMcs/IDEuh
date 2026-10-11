import { createEffect, For, Match, on, onCleanup, Show, Switch } from "solid-js";
import { createStore, reconcile } from "solid-js/store";
import { api, type ChatEntry, type GraphNode } from "../../lib/api";
import { t } from "../../lib/i18n";
import { nodeActivity } from "../../lib/orchestrator";
import { state } from "../../lib/store";
import ChatText from "./ChatText";
import { settings } from "../../lib/settings";
import { formatCost } from "../../lib/format";

/**
 * Conversation réelle de l'agent d'un nœud : ses messages, chaque outil appelé (paramètres et
 * résultat, dépliables), les fins de tour. Rechargée à chaque action de l'agent ; reste en bas
 * tant que l'utilisateur n'a pas remonté le fil.
 */
export default function AgentChat(props: { graph: number; node: GraphNode }) {
  // Le fil grossit pendant des heures et chaque appel d'outil le fait relire : rafales
  // regroupées, et entrées mises à jour sur place (`reconcile`) au lieu de tout reconstruire
  // (Markdown réanalysé, blocs dépliés refermés).
  const [chat, setChat] = createStore<{ entries: ChatEntry[] }>({ entries: [] });
  let timer: number | undefined;
  let request = 0;
  createEffect(
    on(
      () => [props.node.id, props.node.state, props.node.attempts, nodeActivity(props.graph, props.node.id)] as const,
      ([id], previous) => {
        clearTimeout(timer);
        const load = async () => {
          const root = state.project?.root;
          const mine = ++request;
          const list = root ? await api.graphNodeChat(root, props.graph, id).catch(() => []) : [];
          if (mine !== request) return;
          setChat("entries", previous && previous[0] !== id ? list : reconcile(list, { merge: true }));
        };
        // Changement de nœud : tout de suite ; activité de l'agent : regroupée.
        if (!previous || previous[0] !== id) void load();
        else timer = window.setTimeout(load, 400);
      },
    ),
  );
  onCleanup(() => clearTimeout(timer));
  let box!: HTMLDivElement;
  let atBottom = true;
  createEffect(
    on(
      () => chat.entries.length,
      () => requestAnimationFrame(() => box && atBottom && (box.scrollTop = box.scrollHeight)),
    ),
  );
  return (
    <div
      class="agent-chat"
      ref={box}
      onScroll={() => (atBottom = box.scrollHeight - box.scrollTop - box.clientHeight < 40)}
    >
      <details class="chat-msg chat-user">
        <summary>{t("orchestrator.chat.goal")}</summary>
        <ChatText text={props.node.goal} />
      </details>
      <Show when={chat.entries.length} fallback={<div class="tree-dim chat-empty">{t("orchestrator.chat.empty")}</div>}>
        <For each={chat.entries}>
          {(e) => (
            <Switch>
              <Match when={e.kind === "start"}>
                <div class="chat-turn">{t("orchestrator.chat.turn", { model: e.text || "?" })}</div>
              </Match>
              <Match when={e.kind === "assistant"}>
                <div class="chat-msg chat-assistant">
                  <ChatText text={e.text} />
                </div>
              </Match>
              <Match when={e.kind === "tool"}>
                <details class="chat-tool" classList={{ failed: !!e.failed, pending: e.output === undefined }}>
                  <summary>
                    <span class="chat-tool-name">{e.tool ?? "?"}</span>
                    <span class="chat-tool-detail">{e.text.replace(e.tool ?? "", "").trim()}</span>
                    <Show when={e.output === undefined}>
                      <span class="spin" />
                    </Show>
                  </summary>
                  <Show when={e.input}>
                    <pre class="chat-io">{e.input}</pre>
                  </Show>
                  <Show when={e.output}>
                    <pre class="chat-io chat-output">{e.output}</pre>
                  </Show>
                </details>
              </Match>
              <Match when={e.kind === "result" || e.kind === "error"}>
                <div class="chat-msg chat-end" classList={{ failed: e.kind === "error" }}>
                  <div class="chat-end-head">
                    {e.kind === "error" ? t("orchestrator.chat.failed") : t("orchestrator.chat.done")}
                    <Show when={e.output}>
                      <span class="tree-dim"> · {e.output}</span>
                    </Show>
                    <Show when={settings.appearance.showCosts && e.costUsd}>
                      <span class="tree-dim"> · {formatCost(e.costUsd!)}</span>
                    </Show>
                  </div>
                  <Show when={e.text}>
                    <ChatText text={e.text} />
                  </Show>
                </div>
              </Match>
            </Switch>
          )}
        </For>
      </Show>
    </div>
  );
}
