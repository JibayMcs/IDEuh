import { createSignal, For, onCleanup, Show } from "solid-js";
import { formatBytes } from "../lib/format";
import { t } from "../lib/i18n";
import { dismissOnOutside } from "../lib/popover";
import { graphs, openGraph, setSelection } from "../lib/orchestrator";
import { loadLevel, system, watchSystem } from "../lib/sysmon";
import { Cpu, Memory } from "./Icon";

function Bar(props: { percent: number; small?: boolean }) {
  return (
    <span class="usage-bar" classList={{ small: props.small }}>
      <span
        class={`usage-fill level-${loadLevel(props.percent)}`}
        style={{ width: `${Math.min(100, Math.max(0, props.percent))}%` }}
      />
    </span>
  );
}

const pct = (n: number) => `${Math.round(n)} %`;

/**
 * Ressources de la machine dans la barre de titre : processeur et mémoire en barres ; un clic
 * ouvre le détail façon htop (cœurs, mémoire, charge, processus) et la part de chaque nœud
 * des graphes en cours.
 */
export default function SystemBadge() {
  const [open, setOpen] = createSignal(false);
  let el!: HTMLDivElement;
  dismissOnOutside(
    () => setOpen(false),
    () => [el],
  );
  onCleanup(watchSystem());

  const mem = () => {
    const s = system();
    return s && s.memTotal ? (s.memUsed * 100) / s.memTotal : 0;
  };
  const nodeTitle = (graph: number, node: string) =>
    graphs[graph]?.graph.nodes.find((n) => n.id === node)?.title ?? node;

  return (
    <div class="usage-wrap" ref={el}>
      <button
        class="usage-btn sys-btn"
        classList={{ on: open() }}
        title={t("system.title")}
        onClick={() => setOpen(!open())}
      >
        <Show when={system()} fallback={<span class="tree-dim">…</span>}>
          {(s) => (
            <>
              <Cpu size={13} />
              <Bar percent={s().cpu} small />
              <span class={`usage-pct sys-pct level-${loadLevel(s().cpu)}`}>{pct(s().cpu)}</span>
              <Memory size={13} />
              <Bar percent={mem()} small />
              <span class={`usage-pct sys-pct level-${loadLevel(mem())}`}>{pct(mem())}</span>
            </>
          )}
        </Show>
      </button>
      <Show when={open() && system()}>
        {(s) => (
          <div class="menu usage-menu sys-menu">
            <div class="menu-label usage-head">
              <span>{t("system.title")}</span>
              <span class="tree-dim">
                {t("system.load", { a: s().load[0].toFixed(2), b: s().load[1].toFixed(2), c: s().load[2].toFixed(2) })}
              </span>
            </div>
            <div class="usage-limit">
              <div class="usage-limit-head">
                <span>{t("system.cpu", { count: s().cores.length })}</span>
                <span>{pct(s().cpu)}</span>
              </div>
              <Bar percent={s().cpu} />
              <div class="sys-cores">
                <For each={s().cores}>
                  {(c, i) => (
                    <span class="sys-core" title={`${t("system.core", { n: i() + 1 })} : ${pct(c)}`}>
                      <span class={`sys-core-fill level-${loadLevel(c)}`} style={{ height: `${Math.min(100, c)}%` }} />
                    </span>
                  )}
                </For>
              </div>
            </div>
            <div class="usage-limit">
              <div class="usage-limit-head">
                <span>{t("system.memory")}</span>
                <span>
                  {formatBytes(s().memUsed)} / {formatBytes(s().memTotal)}
                </span>
              </div>
              <Bar percent={mem()} />
              <Show when={s().swapTotal > 0}>
                <div class="usage-limit-head tree-dim">
                  <span>{t("system.swap")}</span>
                  <span>
                    {formatBytes(s().swapUsed)} / {formatBytes(s().swapTotal)}
                  </span>
                </div>
              </Show>
            </div>
            <Show when={s().nodes.length}>
              <div class="menu-label">{t("system.nodes")}</div>
              <For each={[...s().nodes].sort((a, b) => b.cpu - a.cpu)}>
                {(n) => (
                  <div
                    class="sys-proc sys-node"
                    title={t("system.nodeHint", { count: n.procs, main: n.main })}
                    onClick={() => {
                      openGraph(n.graphId);
                      setSelection(n.graphId, n.nodeId);
                      setOpen(false);
                    }}
                  >
                    <span class="sys-proc-name">
                      {n.nodeId} · {nodeTitle(n.graphId, n.nodeId)}
                    </span>
                    <span class="sys-num">{pct(n.cpu)}</span>
                    <span class="sys-num">{formatBytes(n.mem)}</span>
                  </div>
                )}
              </For>
            </Show>
            <div class="menu-label sys-proc sys-proc-head">
              <span class="sys-proc-name">{t("system.processes")}</span>
              <span class="sys-num">{t("system.cpuShort")}</span>
              <span class="sys-num">{t("system.memShort")}</span>
            </div>
            <For each={s().top}>
              {(p) => (
                <div class="sys-proc" title={`PID ${p.pid}`}>
                  <span class="sys-proc-name">{p.name}</span>
                  <span class="sys-num">{pct(p.cpu)}</span>
                  <span class="sys-num">{formatBytes(p.mem)}</span>
                </div>
              )}
            </For>
          </div>
        )}
      </Show>
    </div>
  );
}
