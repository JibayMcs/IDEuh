import { For, Match, Switch } from "solid-js";
import { type Block, blocks, type Inline } from "../../lib/inlineMarkdown";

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
        <Match when={x.kind === "italic"}>
          <em>{x.text}</em>
        </Match>
      </Switch>
    )}
  </For>
);

const Line = (p: { b: Block }) => {
  const b = p.b;
  if (b.kind === "pre") return <pre class="md-pre">{b.text}</pre>;
  return (
    <div
      class={`md-${b.kind}`}
      classList={{ [`md-h${b.kind === "h" ? b.level : 0}`]: b.kind === "h" }}
      data-n={b.kind === "ol" ? `${b.num}.` : undefined}
    >
      <Parts parts={b.parts} />
    </div>
  );
};

/** Texte Markdown mis en forme (code, gras, italique, puces, listes numérotées, titres, blocs
 *  de code) : messages d'agent, objectif d'un graphe. */
export default function ChatText(props: { text: string; class?: string }) {
  return (
    <div class={`chat-text ${props.class ?? ""}`}>
      <For each={blocks(props.text)}>{(b) => <Line b={b} />}</For>
    </div>
  );
}
