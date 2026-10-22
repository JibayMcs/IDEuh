import { createSignal, For, onCleanup, Show } from "solid-js";
import { formatBytes } from "../lib/format";
import { t } from "../lib/i18n";
import { dismissOnOutside } from "../lib/popover";
import { graphs, openGraph, setSelection } from "../lib/orchestrator";
import { diskLevel, loadLevel, system, watchSystem } from "../lib/sysmon";
import { Cpu, HardDrive, Memory } from "./Icon";
import type { Disk, NodeUsage } from "../lib/api";
import { activateTab, tabsInfo } from "../lib/projectTabs";
import { state } from "../lib/store";

function Bar(props: { percent: number; small?: boolean; disk?: boolean }) {
  return (
    <span class="usage-bar" classList={{ small: props.small }}>
      <span
        class={`usage-fill level-${(props.disk ? diskLevel : loadLevel)(props.percent)}`}
        style={{ width: `${Math.min(100, Math.max(0, props.percent))}%` }}
      />
    </span>
  );
}

const pct = (n: number) => `${Math.round(n)} %`;
const diskPct = (d: Disk) => (d.total ? (d.used * 100) / d.total : 0);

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
  const disk = () => system()?.disks.find((d) => d.project);
  /** Nœuds en cours par projet : celui de l'onglet d'abord, puis les autres projets ouverts. */
  const byProject = () => {
    const here = state.project?.root;
    const groups = new Map<string, NodeUsage[]>();
    for (const n of [...(system()?.nodes ?? [])].sort((a, b) => b.cpu - a.cpu)) {
      groups.set(n.root, [...(groups.get(n.root) ?? []), n]);
    }
    return [...groups].sort(([a], [b]) => Number(b === here) - Number(a === here));
  };
  const projectName = (root: string) => root.split("/").filter(Boolean).pop() ?? root;
  /** Nœud d'un autre projet : son onglet est activé (le graphe s'ouvre depuis cet onglet). */
  const showNode = (n: NodeUsage) => {
    if (n.root !== state.project?.root) {
      const tab = tabsInfo().tabs.find((x) => x.root === n.root);
      if (tab) activateTab(tab.label);
      setOpen(false);
      return;
    }
    openGraph(n.graphId);
    setSelection(n.graphId, n.nodeId);
    setOpen(false);
  };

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
              <Show when={disk()}>
                {(d) => (
                  <>
                    <HardDrive size={13} />
                    <Bar percent={diskPct(d())} small disk />
                    <span class={`usage-pct sys-pct level-${diskLevel(diskPct(d()))}`}>{pct(diskPct(d()))}</span>
                  </>
                )}
              </Show>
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
            <Show when={s().disks.length}>
              <div class="menu-label">{t("system.disks")}</div>
              <For each={s().disks}>
                {(d) => (
                  <div class="usage-limit">
                    <div class="usage-limit-head">
                      <span class="sys-proc-name" title={d.mount}>
                        {d.mount}
                      </span>
                      <span>
                        {formatBytes(d.used)} / {formatBytes(d.total)}
                      </span>
                    </div>
                    <Bar percent={diskPct(d)} disk />
                    <div class="usage-limit-head tree-dim">
                      <span>{t("system.diskFree", { free: formatBytes(d.free) })}</span>
                      <span>{pct(diskPct(d))}</span>
                    </div>
                  </div>
                )}
              </For>
              <Show when={s().ideuh}>
                {(u) => (
                  <div class="usage-limit-head tree-dim sys-ideuh" title={t("system.ideuhHint")}>
                    <span>{t("system.ideuh")}</span>
                    <span>
                      {t("system.ideuhSizes", {
                        worktrees: formatBytes(u().worktrees),
                        state: formatBytes(u().state),
                      })}
                    </span>
                  </div>
                )}
              </Show>
            </Show>
            <Show when={s().nodes.length}>
              <div class="menu-label">{t("system.nodes")}</div>
              <For each={byProject()}>
                {([root, nodes]) => (
                  <>
                    <div class="sys-project" classList={{ here: root === state.project?.root }} title={root}>
                      {projectName(root)}
                    </div>
                    <For each={nodes}>
                      {(n) => (
                        <div
                          class="sys-proc sys-node"
                          title={`${n.graphTitle}\n${t("system.nodeHint", { count: n.procs, main: n.main })}`}
                          onClick={() => showNode(n)}
                        >
                          <span class="sys-proc-name">
                            {n.nodeId} ·{" "}
                            {n.nodeTitle ||
                              graphs[n.graphId]?.graph.nodes.find((x) => x.id === n.nodeId)?.title ||
                              n.nodeId}
                          </span>
                          <span class="sys-num">{pct(n.cpu)}</span>
                          <span class="sys-num">{formatBytes(n.mem)}</span>
                        </div>
                      )}
                    </For>
                  </>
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
