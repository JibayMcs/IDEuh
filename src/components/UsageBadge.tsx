import { createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { levelOf, limitLabel, refreshUsage, refreshUsageIfOlder, resetsLabel, usage, worstLimit } from "../lib/usage";

function Bar(props: { percent: number; small?: boolean }) {
  return (
    <span class="usage-bar" classList={{ small: props.small }}>
      <span class={`usage-fill level-${levelOf(props.percent)}`} style={{ width: `${Math.min(100, props.percent)}%` }} />
    </span>
  );
}

const ago = (t?: number) => {
  if (!t) return "";
  const s = Math.round((Date.now() - t) / 1000);
  return s < 60 ? "à l'instant" : `il y a ${Math.round(s / 60)} min`;
};

/**
 * Quota de l'abonnement Claude dans la barre de titre : la limite la plus entamée en
 * barre ; un clic montre toutes les limites (session, semaine…) et leurs échéances.
 */
export default function UsageBadge() {
  const [open, setOpen] = createSignal(false);
  let el!: HTMLDivElement;
  const onDoc = (e: MouseEvent) => el && !el.contains(e.target as Node) && setOpen(false);
  onMount(() => document.addEventListener("mousedown", onDoc));
  onCleanup(() => document.removeEventListener("mousedown", onDoc));

  const worst = () => worstLimit();
  const title = () =>
    usage.error
      ? `Quota Claude indisponible : ${usage.error}`
      : (usage.data?.limits ?? []).map((l) => `${limitLabel(l.label)} : ${l.percent} %`).join("\n") || "Quota Claude";

  return (
    <div class="usage-wrap" ref={el}>
      <button
        class="usage-btn"
        classList={{ on: open(), error: !!usage.error && !usage.data }}
        title={title()}
        onClick={() => {
          setOpen(!open());
          if (!open()) return;
          refreshUsageIfOlder(30_000);
        }}
      >
        <span class="usage-logo">✳</span>
        <Show when={worst()} fallback={<span class="tree-dim">{usage.loading ? "…" : "quota"}</span>}>
          {(w) => (
            <>
              <Bar percent={w().percent} small />
              <span class={`usage-pct level-${levelOf(w().percent)}`}>{w().percent} %</span>
            </>
          )}
        </Show>
      </button>
      <Show when={open()}>
        <div class="menu usage-menu">
          <div class="menu-label usage-head">
            <span>
              Quota Claude
              <Show when={usage.checkedAt && !usage.loading}> · {ago(usage.checkedAt)}</Show>
            </span>
            <button class="link-btn" disabled={usage.loading} onClick={() => void refreshUsage()}>
              {usage.loading ? "Actualisation…" : "Actualiser"}
            </button>
          </div>
          <Show when={usage.error}>
            <div class="menu-label usage-error">{usage.error}</div>
          </Show>
          <For each={usage.data?.limits}>
            {(l) => (
              <div class="usage-limit">
                <div class="usage-limit-head">
                  <span>{limitLabel(l.label)}</span>
                  <span class={`usage-pct level-${levelOf(l.percent)}`}>{l.percent} %</span>
                </div>
                <Bar percent={l.percent} />
                <Show when={l.resets}>
                  <div class="tree-dim usage-resets" title={l.resets ?? ""}>
                    Réinitialisation {resetsLabel(l.resets)}
                  </div>
                </Show>
              </div>
            )}
          </For>
          <Show when={usage.data?.details}>
            <details class="usage-details">
              <summary>Ce qui pèse sur la consommation (sessions de cette machine)</summary>
              <pre>{usage.data!.details}</pre>
            </details>
          </Show>
          <div class="menu-label tree-dim">Source : /usage de Claude Code (sans requête au modèle)</div>
        </div>
      </Show>
    </div>
  );
}
