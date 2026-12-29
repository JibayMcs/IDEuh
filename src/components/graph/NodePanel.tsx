import { createEffect, createMemo, createSignal, For, type JSX, on, Show } from "solid-js";
import { ACTIVE_STATES, type GraphNode } from "../../lib/api";
import { copyText } from "../../lib/clipboard";
import { t } from "../../lib/i18n";
import {
  panelSize,
  panelTab,
  type PanelTab,
  resetPanelSize,
  sectionOpen,
  setPanelResizing,
  setPanelSize,
  setPanelTab,
  setSectionOpen,
} from "../../lib/nodeView";
import LoadMore, { MEDIA_PAGE } from "./LoadMore";
import { loadMedia, markSeen, mediaByGraph, nodeMedia, setViewer, unseenCount } from "../../lib/graphMedia";
import MediaThumb from "./MediaThumb";
import { translateWait } from "../../lib/waiting";
import {
  canPauseAfter,
  graphs,
  nodeAction,
  nodeActivity,
  setPauseAfter,
  notApplied,
  stopAgent,
  takeOverAgent,
} from "../../lib/orchestrator";
import { notify, state } from "../../lib/store";
import { readOnly } from "../../lib/lease";
import { askMainWindow } from "../../lib/nodeWindow";
import { focusTask, openTaskSession } from "../../lib/tasks";
import { isMainWindow } from "../../lib/windowRole";
import AgentChat from "./AgentChat";
import NodeChecks, { hasChecks } from "./NodeChecks";
import { agentLabel, stateTone } from "./Canvas";
import { KindIcon } from "./kinds";
import NodeActions from "./NodeActions";
import { NodeProgress, nodeTimer } from "./NodeProgress";
import {
  Attach,
  Camera,
  ChevronDown,
  ChevronRight,
  Close,
  Compact,
  Detach,
  DockLeft,
  Expand,
  Eye,
  Lock,
  Pause,
  Retry,
} from "../Icon";

/** Replié ou déplié (accroché au nœud), dans sa fenêtre, ou ancré dans une barre latérale. */
export type PanelMode = "compact" | "expanded" | "window" | "dock";

/** Section repliable du panneau ; repliée, elle peut montrer un aperçu (début de la consigne). */
function Section(props: {
  id: string;
  title: string;
  count?: number;
  open?: boolean;
  preview?: string;
  tone?: string;
  action?: JSX.Element;
  children: JSX.Element;
}) {
  const open = () => sectionOpen(props.id, props.open ?? false);
  return (
    <section class={`np-section ${props.tone ?? ""}`} classList={{ open: open() }}>
      <header class="np-section-head" onClick={() => setSectionOpen(props.id, !open())}>
        <span class="np-chevron">{open() ? <ChevronDown size={12} /> : <ChevronRight size={12} />}</span>
        <span class="np-section-title">{props.title}</span>
        <Show when={props.count}>
          <span class="np-count">{props.count}</span>
        </Show>
        <span class="spacer" />
        <span onClick={(e) => e.stopPropagation()}>{props.action}</span>
      </header>
      <Show
        when={open()}
        fallback={
          <Show when={props.preview}>
            <div class="np-preview" onClick={() => setSectionOpen(props.id, true)}>
              {props.preview}
            </div>
          </Show>
        }
      >
        <div class="np-section-body">{props.children}</div>
      </Show>
    </section>
  );
}

const Chips = (p: { items: string[]; mono?: boolean }) => (
  <div class="np-chips">
    <For each={p.items}>
      {(i) => (
        <span class="chip" classList={{ mono: p.mono }}>
          {i}
        </span>
      )}
    </For>
  </div>
);

/**
 * Panneau d'un nœud : en-tête coloré selon l'état (pastilles, chrono, avancement), activité de
 * l'agent, puis replié l'essentiel et les raccourcis, déplié le détail en sections repliables
 * ou la conversation de l'agent. Accroché au nœud dans le graphe, ou dans sa propre fenêtre.
 */
export default function NodePanel(props: {
  graph: number;
  node: GraphNode;
  mode: PanelMode;
  onMode?: (mode: PanelMode) => void;
  onDetach?: () => void;
  onAttach?: () => void;
  /** Ancrer dans la barre latérale (panneau « Nœud »). */
  onDock?: () => void;
  onClose?: () => void;
}) {
  const n = () => props.node;
  const tab = panelTab;
  const setTab = setPanelTab;
  // Fenêtre détachée : la liste des tâches est dans la fenêtre principale, qui agit pour elle.
  const task = () => n().taskId ?? undefined;
  /** Session Claude de l'agent (pour prendre la main). */
  const sessionId = () => state.tasks.find((x) => x.id === n().taskId)?.sessionId;
  const follow = (id: string) => {
    const tk = state.tasks.find((x) => x.id === id);
    if (!isMainWindow) void askMainWindow({ kind: "follow", taskId: id });
    else if (tk) focusTask(tk, true);
  };
  const session = (id: string) => {
    const tk = state.tasks.find((x) => x.id === id);
    if (!isMainWindow) void askMainWindow({ kind: "session", taskId: id });
    else if (tk) openTaskSession(tk);
  };
  const active = () => ACTIVE_STATES.includes(n().state);
  const waiting = () => n().state === "blocked" || n().state === "failed";
  const graph = () => graphs[props.graph]?.graph;
  const live = () => (active() ? nodeActivity(props.graph, n().id) : undefined);
  const full = () => props.mode !== "compact";
  const floating = () => props.mode === "compact" || props.mode === "expanded";
  const size = () => (floating() ? panelSize(props.mode) : undefined);
  let root!: HTMLDivElement;
  /** Poignée en bas à droite : taille libre, mémorisée (double-clic : taille par défaut). */
  const onResize = (e: PointerEvent) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    const start = { x: e.clientX, y: e.clientY, w: root.offsetWidth, h: root.offsetHeight };
    setPanelResizing(true);
    const move = (ev: PointerEvent) =>
      setPanelSize(props.mode, start.w + ev.clientX - start.x, start.h + ev.clientY - start.y);
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      setPanelResizing(false);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };
  const hasChat = () => n().kind === "agent";
  const media = () => nodeMedia(props.graph, n().id);
  // Seule une tranche de vignettes est dans le DOM ; elle grandit en approchant du bas.
  const [mediaLimit, setMediaLimit] = createSignal(MEDIA_PAGE);
  createEffect(
    on(
      () => n().id,
      () => setMediaLimit(MEDIA_PAGE),
      { defer: true },
    ),
  );
  const mediaShown = createMemo(() => media().slice(0, mediaLimit()));
  // Fenêtre détachée, ou graphe pas encore ouvert : les médias se chargent ici.
  if (!mediaByGraph[props.graph]) void loadMedia(props.graph);
  /** Onglet affiché : un onglet sans objet pour ce nœud revient au détail. */
  const shown = (): PanelTab =>
    (tab() === "chat" && !hasChat()) ||
    (tab() === "media" && !media().length) ||
    (tab() === "checks" && !hasChecks(n()))
      ? "detail"
      : tab();
  createEffect(() => shown() === "media" && full() && markSeen(props.graph, n().id));
  const show = (which: PanelTab) => {
    setTab(which);
    if (props.mode === "compact") props.onMode?.("expanded");
  };
  const copyGoal = () =>
    copyText(n().goal).then(
      () => notify(t("orchestrator.detail.goalCopied"), "info"),
      (e) => notify(String(e)),
    );

  return (
    <div
      class={`node-panel tone-${stateTone(n().state)} mode-${props.mode}`}
      classList={{ sized: !!size() }}
      ref={root}
      style={size() ? { width: `${size()!.w}px`, height: `${size()!.h}px` } : undefined}
    >
      <header class="np-head">
        <span class="np-icon">
          <KindIcon kind={n().kind} size={17} />
        </span>
        <div class="np-titles">
          <div class="np-title" title={n().title}>
            {n().title || t(`orchestrator.kind.${n().kind}`)}
          </div>
          <div class="np-chips">
            <span class="chip np-state">{t(`orchestrator.state.${n().state}`)}</span>
            <span class="chip mono">{n().id}</span>
            <Show when={n().kind === "agent"} fallback={<span class="chip">{t(`orchestrator.kind.${n().kind}`)}</span>}>
              <Show when={graph()}>{(g) => <span class="chip">{agentLabel(n(), g().config)}</span>}</Show>
            </Show>
            <Show when={n().risk !== "low"}>
              <span class={`chip risk-${n().risk}`}>{t(`orchestrator.risk.${n().risk}`)}</span>
            </Show>
            <Show when={n().attempts > 1}>
              <span class="chip" title={t("orchestrator.card.attempts")}>
                <Retry size={11} /> {n().attempts}
              </span>
            </Show>
          </div>
        </div>
        <div class="np-tools">
          <Show when={nodeTimer(n())}>{(time) => <span class="np-timer">{time()}</span>}</Show>
          <Show when={floating()}>
            <button
              class="icon-btn"
              title={full() ? t("orchestrator.panel.compact") : t("orchestrator.panel.expand")}
              onClick={() => props.onMode?.(full() ? "compact" : "expanded")}
            >
              {full() ? <Compact /> : <Expand />}
            </button>
          </Show>
          <Show when={props.onDock}>
            <button class="icon-btn" title={t("orchestrator.panel.dock")} onClick={() => props.onDock!()}>
              <DockLeft />
            </button>
          </Show>
          <Show when={props.onDetach}>
            <button class="icon-btn" title={t("orchestrator.panel.detach")} onClick={() => props.onDetach!()}>
              <Detach />
            </button>
          </Show>
          <Show when={props.onAttach}>
            <button class="icon-btn" title={t("orchestrator.panel.attach")} onClick={() => props.onAttach!()}>
              <Attach />
            </button>
          </Show>
          <Show when={props.onClose}>
            <button class="icon-btn" title={t("common.actions.close")} onClick={() => props.onClose!()}>
              <Close />
            </button>
          </Show>
        </div>
      </header>
      <NodeProgress node={n()} />
      <Show when={live()}>
        <div class="np-activity" title={live()}>
          <span class="spin" /> {live()}
        </div>
      </Show>
      <Show when={n().message}>
        <div class="np-message" classList={{ clamp: !full() }}>
          {translateWait(n().message!)}
        </div>
      </Show>

      <Show when={!full()}>
        <div class="np-quick">
          <Show when={waiting()}>
            <button class="primary" onClick={() => show("detail")}>
              {t("orchestrator.panel.decide")}
            </button>
          </Show>
          <button onClick={() => show("detail")}>{t("orchestrator.panel.details")}</button>
          <Show when={hasChat()}>
            <button onClick={() => show("chat")}>{t("orchestrator.panel.chat")}</button>
          </Show>
          <Show when={hasChecks(n())}>
            <button onClick={() => show("checks")}>{t("orchestrator.panel.checks")}</button>
          </Show>
          <Show when={media().length}>
            <button classList={{ "np-has-new": unseenCount(props.graph, n().id) > 0 }} onClick={() => show("media")}>
              <Camera /> {media().length}
            </button>
          </Show>
          <Show when={task()}>
            {(tk) => (
              <button title={t("orchestrator.node.followHint")} onClick={() => follow(tk())}>
                {t("orchestrator.node.follow")}
              </button>
            )}
          </Show>
        </div>
      </Show>

      <Show when={full()}>
        <Show when={hasChat() || hasChecks(n()) || media().length}>
          <div class="np-tabs">
            <button classList={{ on: shown() === "detail" }} onClick={() => setTab("detail")}>
              {t("orchestrator.panel.details")}
            </button>
            <Show when={hasChat()}>
              <button classList={{ on: shown() === "chat" }} onClick={() => setTab("chat")}>
                {t("orchestrator.panel.chat")}
              </button>
            </Show>
            <Show when={hasChecks(n())}>
              <button
                classList={{
                  on: shown() === "checks",
                  "np-live": ["verifying", "reviewing", "queued", "integrating"].includes(n().state),
                }}
                onClick={() => setTab("checks")}
              >
                {t("orchestrator.panel.checks")}
              </button>
            </Show>
            <Show when={media().length}>
              <button
                classList={{ on: shown() === "media", "np-has-new": unseenCount(props.graph, n().id) > 0 }}
                onClick={() => setTab("media")}
              >
                {t("orchestrator.panel.media", { count: media().length })}
              </button>
            </Show>
          </div>
        </Show>
        <Show when={shown() === "chat"}>
          <AgentChat graph={props.graph} node={n()} />
        </Show>
        <Show when={shown() === "checks"}>
          <NodeChecks graph={props.graph} node={n()} />
        </Show>
        <Show when={shown() === "media"}>
          <div class="np-media">
            <For each={mediaShown()}>
              {(m, i) => (
                <MediaThumb media={m} onClick={() => setViewer({ graph: props.graph, items: media(), index: i() })} />
              )}
            </For>
            <Show when={mediaLimit() < media().length}>
              <LoadMore count={mediaLimit()} onMore={() => setMediaLimit((n) => n + MEDIA_PAGE)} />
            </Show>
          </div>
        </Show>
        <Show when={shown() === "detail"}>
          <div class="np-body">
            <Show when={waiting()}>
              <div class="np-decision">
                <NodeActions graph={props.graph} node={n()} />
              </div>
            </Show>
            <Section
              id="goal"
              title={t("orchestrator.detail.goal")}
              preview={n().goal}
              action={
                <button class="link-btn" onClick={copyGoal}>
                  {t("orchestrator.detail.copyGoal")}
                </button>
              }
            >
              <div class="np-goal">{n().goal}</div>
            </Section>
            <Show when={n().command}>
              <Section id="command" title={t("orchestrator.detail.command")} open>
                <pre class="gate-output">{n().command}</pre>
              </Section>
            </Show>
            <Show when={n().output}>
              <Section id={`output-${n().kind}`} title={t("orchestrator.detail.output")} open={n().kind !== "agent"}>
                <pre class="gate-output graph-output">{n().output}</pre>
              </Section>
            </Show>
            <Show when={n().kind === "review" && graph()?.dismissed.length}>
              <Section id="dismissed" title={t("orchestrator.panel.dismissed")} count={graph()!.dismissed.length}>
                <ul class="graph-detail-list">
                  <For each={graph()!.dismissed}>
                    {(d) => (
                      <li>
                        {d.title} <span class="tree-dim">({d.file})</span>
                        <Show when={d.reason}> : {d.reason}</Show>
                      </li>
                    )}
                  </For>
                </ul>
              </Section>
            </Show>
            <Show when={n().acceptance.length}>
              <Section id="acceptance" title={t("orchestrator.detail.acceptance")} count={n().acceptance.length} open>
                <ul class="np-checklist">
                  <For each={n().acceptance}>{(a) => <li>{a}</li>}</For>
                </ul>
              </Section>
            </Show>
            <Show when={n().checks.length}>
              <Section id="checks" title={t("orchestrator.detail.checks")} count={n().checks.length}>
                <Chips items={n().checks} mono />
              </Section>
            </Show>
            <Show when={n().depends.length}>
              <Section id="depends" title={t("orchestrator.detail.depends")} count={n().depends.length} open>
                <Chips items={n().depends} mono />
              </Section>
            </Show>
            <Show when={n().paths.length}>
              <Section id="paths" title={t("orchestrator.detail.paths")} count={n().paths.length}>
                <Chips items={n().paths} mono />
              </Section>
            </Show>
            <Show when={n().readOnlyPaths?.length}>
              <Section
                id="readOnlyPaths"
                title={t("orchestrator.detail.readOnlyPaths")}
                count={n().readOnlyPaths?.length ?? 0}
              >
                <Chips items={n().readOnlyPaths ?? []} mono />
              </Section>
            </Show>
            <Show when={n().locks.length}>
              <Section id="locks" title={t("orchestrator.detail.locks")} count={n().locks.length}>
                <div class="np-chips">
                  <For each={n().locks}>
                    {(l) => (
                      <span class={`chip mono lock-${l.mode}`} title={t(`orchestrator.lock.${l.mode}`)}>
                        {l.mode === "exclusive" ? <Lock size={11} /> : <Eye size={11} />} {l.pattern}
                      </span>
                    )}
                  </For>
                </div>
              </Section>
            </Show>
          </div>
        </Show>
        <footer class="np-foot">
          <Show when={task()}>
            {(tk) => (
              <>
                <button title={t("orchestrator.node.followHint")} onClick={() => follow(tk())}>
                  {t("orchestrator.node.follow")}
                </button>
                <Show
                  when={active()}
                  fallback={
                    <button title={t("orchestrator.node.sessionHint")} onClick={() => session(tk())}>
                      {t("orchestrator.node.session")}
                    </button>
                  }
                >
                  <Show when={hasChat() && tab() !== "chat"}>
                    <button title={t("orchestrator.node.watchHint")} onClick={() => setTab("chat")}>
                      {t("orchestrator.node.watch")}
                    </button>
                  </Show>
                  <Show when={isMainWindow && sessionId()}>
                    <button
                      class="danger-btn"
                      title={t("orchestrator.node.takeOverHint")}
                      disabled={readOnly()}
                      onClick={() => void takeOverAgent(props.graph, n().id)}
                    >
                      {t("orchestrator.node.takeOver")}
                    </button>
                  </Show>
                  <Show when={["running", "repairing"].includes(n().state)}>
                    <button
                      class="danger-btn"
                      title={t("orchestrator.node.stopHint")}
                      disabled={readOnly()}
                      onClick={() => void stopAgent(props.graph, n().id)}
                    >
                      {t("orchestrator.node.stop")}
                    </button>
                  </Show>
                </Show>
              </>
            )}
          </Show>
          <Show when={n().pauseAfter || canPauseAfter(graphs[props.graph]?.graph.status ?? "done", n().state)}>
            <button
              classList={{ on: !!n().pauseAfter }}
              aria-pressed={!!n().pauseAfter}
              disabled={readOnly() || notApplied(props.graph, n().id)}
              onClick={() => void setPauseAfter(props.graph, n().id, !n().pauseAfter)}
              title={t("orchestrator.node.pauseAfterHint")}
            >
              <Pause size={12} />{" "}
              {t(n().pauseAfter ? "orchestrator.node.pauseAfterOff" : "orchestrator.node.pauseAfter")}
            </button>
          </Show>
          <Show when={["pending", "ready"].includes(n().state)}>
            <button
              disabled={readOnly()}
              onClick={() => void nodeAction(props.graph, n().id, "skip")}
              title={t("orchestrator.node.skipHint")}
            >
              {t("orchestrator.node.skip")}
            </button>
          </Show>
        </footer>
      </Show>
      <Show when={floating()}>
        <span
          class="np-resize"
          title={t("orchestrator.panel.resize")}
          onPointerDown={onResize}
          onDblClick={() => resetPanelSize(props.mode)}
        />
      </Show>
    </div>
  );
}
