import { createSignal, For, Show } from "solid-js";
import { t } from "../lib/i18n";
import { levelOf, limitLabel, meterOf, resetsLabel } from "../lib/usage";
import { dismissOnOutside } from "../lib/popover";
import { Claude } from "./Icon";
import { executorName } from "./ExecutorSelect";

function Bar(props: { percent: number; small?: boolean }) {
  return (
    <span class="usage-bar" classList={{ small: props.small }}>
      <span
        class={`usage-fill level-${levelOf(props.percent)}`}
        style={{ width: `${Math.min(100, props.percent)}%` }}
      />
    </span>
  );
}

const ago = (at?: number) => {
  if (!at) return "";
  const s = Math.round((Date.now() - at) / 1000);
  return s < 60 ? t("common.time.justNow") : t("common.time.minutesAgo", { n: Math.round(s / 60) });
};

/**
 * Quota de l'abonnement Claude dans la barre de titre : la limite la plus entamée en
 * barre ; un clic montre toutes les limites (session, semaine…) et leurs échéances.
 */
export default function UsageBadge(props: { engine?: string }) {
  const engine = () => props.engine ?? "claude";
  const m = meterOf(engine());
  const usage = m.usage;
  const [open, setOpen] = createSignal(false);
  let el!: HTMLDivElement;
  dismissOnOutside(
    () => setOpen(false),
    () => [el],
  );

  const worst = () => m.worst();
  const title = () =>
    usage.error
      ? t("usage.unavailable", { error: usage.error })
      : (usage.data?.limits ?? [])
          .map((l) => t("usage.limitLine", { label: limitLabel(l.label), percent: l.percent }))
          .join("\n") || t("usage.title");

  return (
    <div class="usage-wrap" ref={el}>
      <button
        class="usage-btn"
        classList={{ on: open(), error: !!usage.error && !usage.data }}
        title={title()}
        onClick={() => {
          setOpen(!open());
          if (!open()) return;
          m.refreshIfOlder(30_000);
        }}
      >
        <span class="usage-logo">
          <Show when={engine() === "claude"} fallback={<span class="usage-engine">{executorName(engine())}</span>}>
            <Claude size={13} />
          </Show>
        </span>
        <Show when={worst()} fallback={<span class="tree-dim">{usage.loading ? "…" : t("usage.short")}</span>}>
          {(w) => (
            <>
              <Bar percent={w().percent} small />
              <span class={`usage-pct level-${levelOf(w().percent)}`}>
                {t("usage.percent", { percent: w().percent })}
              </span>
            </>
          )}
        </Show>
      </button>
      <Show when={open()}>
        <div class="menu usage-menu">
          <div class="menu-label usage-head">
            <span>
              {engine() === "claude" ? t("usage.title") : (usage.data?.plan ?? executorName(engine()))}
              <Show when={usage.checkedAt && !usage.loading}> · {ago(usage.checkedAt)}</Show>
            </span>
            <button class="link-btn" disabled={usage.loading} onClick={() => void m.refresh()}>
              {usage.loading ? t("usage.refreshing") : t("common.actions.refresh")}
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
                  <span class={`usage-pct level-${levelOf(l.percent)}`}>
                    {t("usage.percent", { percent: l.percent })}
                  </span>
                </div>
                <Bar percent={l.percent} />
                <Show when={l.resets}>
                  <div class="tree-dim usage-resets" title={l.resets ?? ""}>
                    {t("usage.resets", { when: resetsLabel(l.resets) ?? "" })}
                  </div>
                </Show>
              </div>
            )}
          </For>
          <Show when={usage.data?.details}>
            <details class="usage-details">
              <summary>{t("usage.details")}</summary>
              <pre>{usage.data!.details}</pre>
            </details>
          </Show>
          <div class="menu-label tree-dim">{engine() === "claude" ? t("usage.source") : t("usage.codexSource")}</div>
        </div>
      </Show>
    </div>
  );
}
