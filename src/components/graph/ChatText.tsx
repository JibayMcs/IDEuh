import { For, Match, Switch } from "solid-js";
import { blocks, type Inline } from "../../lib/inlineMarkdown";

const Parts = (p: { parts: Inline[] }) => (
  <For each={p.parts}>
    {(x) => (
      <Switch fallback={x.text}>
        <Match when={x.kind === "code"}>
          <code>{x.text}</code>
        </Match>
        <Match when={x.kind === "bold"}>
          <strong>{x.text}</strong>
        </Match>
      </Switch>
    )}
  </For>
);

/** Message d'un agent mis en forme (code, gras, puces, titres). */
export default function ChatText(props: { text: string }) {
  return (
    <div class="chat-text">
      <For each={blocks(props.text)}>
        {(b) => (
          <div class={`md-${b.kind}`}>
            <Parts parts={b.parts} />
          </div>
        )}
      </For>
    </div>
  );
}
