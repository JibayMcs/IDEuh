import { createSignal, For, onCleanup, onMount, Show } from "solid-js";
import type { McpServer } from "../lib/api";
import { sendToClaude } from "../lib/claude";
import { t } from "../lib/i18n";
import { checkMcp, mcp } from "../lib/mcp";
import { state } from "../lib/store";

const STATE_KEY: Record<McpServer["state"], string> = {
  connected: "mcp.states.connected",
  failed: "mcp.states.failed",
  "needs-auth": "mcp.states.needsAuth",
  unknown: "mcp.states.unknown",
};

const ago = (at: number) => {
  const s = Math.round((Date.now() - at) / 1000);
  return s < 60
    ? t("common.time.justNow")
    : s < 3600
      ? t("common.time.minutesAgo", { n: Math.round(s / 60) })
      : t("common.time.hoursAgo", { n: Math.round(s / 3600) });
};

/**
 * Bouton « MCP » de la barre de titre : serveurs connectés / en échec selon
 * `claude mcp list`, vérifié à l'ouverture du projet et à la demande.
 */
export default function McpStatus() {
  const [open, setOpen] = createSignal(false);
  const ok = () => mcp.servers.filter((s) => s.state === "connected").length;
  const ko = () => mcp.servers.length - ok();
  let el!: HTMLDivElement;
  const onDoc = (e: MouseEvent) => el && !el.contains(e.target as Node) && setOpen(false);
  onMount(() => document.addEventListener("mousedown", onDoc));
  onCleanup(() => document.removeEventListener("mousedown", onDoc));

  const recheck = () => state.project && void checkMcp(state.project.root);
  // Trié : les serveurs en échec d'abord, ce sont eux qu'on vient voir.
  const sorted = () =>
    [...mcp.servers].sort((a, b) => Number(a.state === "connected") - Number(b.state === "connected") || a.name.localeCompare(b.name));

  return (
    <div class="mcp-wrap" ref={el}>
      <button
        class="mcp-btn"
        classList={{ failing: ko() > 0, checking: mcp.checking }}
        onClick={() => setOpen(!open())}
        title={
          mcp.checking
            ? t("mcp.checkingTitle")
            : mcp.error
              ? t("mcp.errorTitle", { error: mcp.error })
              : t("mcp.summary", { ok: ok(), ko: ko() })
        }
      >
        MCP
        <Show when={mcp.checking} fallback={
          <Show when={mcp.servers.length}>
            <span class="mcp-count ok">{ok()}</span>
            <Show when={ko()}>
              <span class="mcp-count ko">{ko()}</span>
            </Show>
          </Show>
        }>
          <span class="mcp-pulse" />
        </Show>
      </button>
      <Show when={open()}>
        <div class="menu mcp-menu">
          <div class="menu-label mcp-head">
            <span>
              {t("mcp.title")}
              <Show when={mcp.checkedAt && !mcp.checking}> · {t("mcp.checkedAt", { ago: ago(mcp.checkedAt!) })}</Show>
            </span>
            <button class="link-btn" disabled={mcp.checking} onClick={recheck}>
              {mcp.checking ? t("mcp.checking") : t("mcp.recheck")}
            </button>
          </div>
          <Show when={mcp.error}>
            <div class="menu-label mcp-error">{mcp.error}</div>
          </Show>
          <div class="mcp-list">
            <For
              each={sorted()}
              fallback={
                <div class="menu-label">
                  {mcp.checking ? t("mcp.launching") : t("mcp.none")}
                </div>
              }
            >
              {(s) => (
                <div class="mcp-item" title={`${s.target}\n${s.detail}`}>
                  <span class={`mcp-dot state-${s.state}`} title={t(STATE_KEY[s.state])} />
                  <span class="mcp-name">{s.name}</span>
                  <span class="tree-dim mcp-target">{s.target}</span>
                  <Show when={s.state !== "connected"}>
                    <div class="mcp-detail">{s.detail}</div>
                  </Show>
                </div>
              )}
            </For>
          </div>
          <Show when={state.activeClaude}>
            <div class="menu-sep" />
            <div
              class="menu-item"
              title={t("mcp.manageTitle")}
              onClick={() => {
                setOpen(false);
                sendToClaude(state.activeClaude!, "/mcp");
              }}
            >
              {t("mcp.manage")} <kbd>/mcp</kbd>
            </div>
          </Show>
        </div>
      </Show>
    </div>
  );
}
