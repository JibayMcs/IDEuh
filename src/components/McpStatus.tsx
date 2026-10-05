import { createSignal, For, onCleanup, onMount, Show } from "solid-js";
import type { McpServer } from "../lib/api";
import { sendToClaude } from "../lib/claude";
import { checkMcp, mcp } from "../lib/mcp";
import { state } from "../lib/store";

const STATE_LABEL: Record<McpServer["state"], string> = {
  connected: "connecté",
  failed: "échec",
  "needs-auth": "authentification requise",
  unknown: "état inconnu",
};

const ago = (t: number) => {
  const s = Math.round((Date.now() - t) / 1000);
  return s < 60 ? "à l'instant" : s < 3600 ? `il y a ${Math.round(s / 60)} min` : `il y a ${Math.round(s / 3600)} h`;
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
            ? "Vérification des serveurs MCP…"
            : mcp.error
              ? `Serveurs MCP : ${mcp.error}`
              : `Serveurs MCP : ${ok()} connecté(s), ${ko()} en échec`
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
              Serveurs MCP
              <Show when={mcp.checkedAt && !mcp.checking}> · vérifiés {ago(mcp.checkedAt!)}</Show>
            </span>
            <button class="link-btn" disabled={mcp.checking} onClick={recheck}>
              {mcp.checking ? "Vérification…" : "Revérifier"}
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
                  {mcp.checking ? "Lancement de chaque serveur pour le tester (quelques secondes)…" : "Aucun serveur MCP configuré."}
                </div>
              }
            >
              {(s) => (
                <div class="mcp-item" title={`${s.target}\n${s.detail}`}>
                  <span class={`mcp-dot state-${s.state}`} title={STATE_LABEL[s.state]} />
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
              title="Insère /mcp dans la session Claude active (reconnexion, authentification, activation)"
              onClick={() => {
                setOpen(false);
                sendToClaude(state.activeClaude!, "/mcp");
              }}
            >
              Gérer dans la session Claude <kbd>/mcp</kbd>
            </div>
          </Show>
        </div>
      </Show>
    </div>
  );
}
