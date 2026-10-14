import { createEffect, createSignal, For, Match, on, onCleanup, Show, Switch } from "solid-js";
import { createStore, reconcile, unwrap } from "solid-js/store";
import { api, type ChatEntry, type GraphNode } from "../../lib/api";
import { t } from "../../lib/i18n";
import { nodeActivity } from "../../lib/orchestrator";
import { state } from "../../lib/store";
import ChatText from "./ChatText";
import { settings } from "../../lib/settings";
import { formatCost } from "../../lib/format";

/** Messages gardés dans le fil (comme `CHAT_LIMIT` côté cœur). */
const CHAT_LIMIT = 600;
/** Messages dessinés à l'ouverture, puis par « plus anciens » : tout dessiner (Markdown
 *  compris) retardait l'apparition du panneau. */
const SHOWN_STEP = 80;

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
  const [shown, setShown] = createSignal(SHOWN_STEP);
  const visible = () => chat.entries.slice(-shown());
  const hidden = () => Math.max(0, chat.entries.length - shown());
  let timer: number | undefined;
  let request = 0;
  // Fin du fil à redemander : depuis le premier outil encore sans résultat parmi les derniers
  // messages, sinon le dernier (la fin d'un tour peut le compléter). Le reste ne bouge plus.
  const tailStart = (have: ChatEntry[]) => {
    const recent = have.slice(-50);
    return (recent.find((e) => e.kind === "tool" && e.output === undefined) ?? recent[recent.length - 1])?.seq ?? 0;
  };
  createEffect(
    on(
      () => [props.node.id, props.node.state, props.node.attempts, nodeActivity(props.graph, props.node.id)] as const,
      ([id], previous) => {
        clearTimeout(timer);
        const load = async (fresh: boolean) => {
          const root = state.project?.root;
          if (!root) return;
          const mine = ++request;
          const have = fresh ? [] : unwrap(chat.entries);
          const since = tailStart(have);
          const list = await api.graphNodeChat(root, props.graph, id, since).catch(() => null);
          if (mine !== request || !list) return;
          // Journal raccourci entre-temps (rangs décalés) : relu en entier.
          if (since && list[0]?.seq !== since) return void load(true);
          const merged = since ? [...have.filter((e) => e.seq < since), ...list].slice(-CHAT_LIMIT) : list;
          // Entrées reconnues par leur rang : seules les nouvelles et les modifiées se redessinent.
          setChat("entries", fresh ? merged : reconcile(merged, { key: "seq", merge: true }));
        };
        // Changement de nœud : tout de suite ; activité de l'agent : regroupée.
        if (!previous || previous[0] !== id) {
          setShown(SHOWN_STEP);
          void load(true);
        } else timer = window.setTimeout(() => void load(false), 400);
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
        <Show when={hidden()}>
          <button class="chat-older" onClick={() => setShown(shown() + SHOWN_STEP * 2)}>
            {t("orchestrator.chat.older", { count: hidden() })}
          </button>
        </Show>
        <For each={visible()}>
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
