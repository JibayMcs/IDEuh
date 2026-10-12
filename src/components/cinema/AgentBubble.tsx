// Bulle d'interaction d'un ouvrier de la vue Cinéma, ouverte au survol : titre et état du nœud,
// dernière activité, les mêmes actions que le panneau du nœud (règles de lib/nodeActions,
// fonctions d'orchestrator.ts) et un champ « Parler » pour donner une consigne à l'agent.

import { createEffect, createSignal, For, type JSX, on, Show } from "solid-js";
import type { GraphNode } from "../../lib/api";
import { t } from "../../lib/i18n";
import { hasReport, type NodeActionId, nodeActions, talkMode } from "../../lib/nodeActions";
import { defaultChoice, fixMode, fixRequest } from "../../lib/nodeFix";
import { askMainWindow } from "../../lib/nodeWindow";
import {
  fixNode,
  instructNode,
  nodeAction,
  nodeActivity,
  resetNode,
  stopAgent,
  takeOverAgent,
  watchAgent,
} from "../../lib/orchestrator";
import { state } from "../../lib/store";
import { focusTask, openTaskSession } from "../../lib/tasks";
import { isMainWindow } from "../../lib/windowRole";
import { stateTone } from "../graph/Canvas";
import { KindIcon } from "../graph/kinds";
import { nodeTimer } from "../graph/NodeProgress";
import {
  ArrowUp,
  Check,
  CircleCheck,
  Claude,
  Close,
  Diff,
  GitBranch,
  type IconProps,
  MessageSquare,
  Pencil,
  Retry,
  StepOver,
  Stop,
  Terminal,
  Undo,
} from "../Icon";
import { openRunReview } from "../RunReview";

/** Largeur de la bulle en pixels CSS (voir .cinema-bubble). */
export const BUBBLE_WIDTH = 300;

interface ActionView {
  label: string;
  hint?: string;
  icon: (p: IconProps) => JSX.Element;
  tone?: "primary" | "danger";
}

export default function AgentBubble(props: {
  graph: number;
  node: GraphNode;
  /** Centre de la bulle et pointe de sa queue, en pixels CSS dans la vue. */
  x: number;
  tailX: number;
  /** Haut (bulle au-dessus) ou bas (bulle en dessous) de l'ouvrier. */
  y: number;
  below: boolean;
  onEnter: () => void;
  onLeave: () => void;
  onClose: () => void;
}) {
  const n = () => props.node;
  const [text, setText] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  /** Message envoyé à un agent qui travaille : il faut d'abord l'arrêter ou prendre la main. */
  const [busyNote, setBusyNote] = createSignal(false);
  createEffect(
    on(
      () => [n().id, n().state] as const,
      () => setBusyNote(false),
    ),
  );

  const session = () => state.tasks.find((x) => x.id === n().taskId)?.sessionId;
  const actions = () =>
    nodeActions(n(), { run: !!state.run, session: !!session(), mainWindow: isMainWindow }).filter(
      // La consigne passe par le champ « Parler ».
      (a) => a !== "instruct",
    );
  const talk = () => talkMode(n());
  const request = () => fixRequest((n().review?.findings ?? []).map(defaultChoice), [], text());
  const fixable = () => fixMode(request(), hasReport(n())) !== "none";

  const run = async (action: () => Promise<boolean>) => {
    setBusy(true);
    try {
      if (await action()) setText("");
    } finally {
      setBusy(false);
    }
  };

  const follow = (id: string) => {
    const tk = state.tasks.find((x) => x.id === id);
    if (!isMainWindow) void askMainWindow({ kind: "follow", taskId: id });
    else if (tk) focusTask(tk, true);
  };
  const openSession = (id: string) => {
    const tk = state.tasks.find((x) => x.id === id);
    if (!isMainWindow) void askMainWindow({ kind: "session", taskId: id });
    else if (tk) openTaskSession(tk);
  };

  const perform = (a: NodeActionId) => {
    const g = props.graph;
    const id = n().id;
    switch (a) {
      case "fix":
        return void run(() => fixNode(g, id, request()));
      case "instruct":
        return void run(() => instructNode(g, id, text()));
      case "done":
      case "approve":
      case "markDone":
        return void nodeAction(g, id, "done");
      case "seeChanges":
        return openRunReview();
      case "retry":
      case "skip":
        return void nodeAction(g, id, a);
      case "reset":
        return void resetNode(g, id);
      case "follow":
        return n().taskId && follow(n().taskId!);
      case "session":
        return n().taskId && openSession(n().taskId!);
      case "watch":
        return watchAgent(g, id);
      case "takeOver":
        return session() && void takeOverAgent(g, id, session()!);
      case "stop":
        return void stopAgent(g, id);
    }
  };

  const view = (a: NodeActionId): ActionView => {
    const agent = n().kind === "agent";
    switch (a) {
      case "fix":
        return { label: t("orchestrator.fix.fix"), hint: t("orchestrator.fix.fixHint"), icon: Pencil, tone: "primary" };
      case "instruct":
        return { label: t("orchestrator.fix.send"), hint: t("orchestrator.fix.sendHint"), icon: ArrowUp };
      case "done":
        return { label: t("orchestrator.node.done"), icon: Check, tone: "primary" };
      case "approve":
        return { label: t("orchestrator.node.approve"), icon: CircleCheck, tone: "primary" };
      case "seeChanges":
        return { label: t("orchestrator.node.seeChanges"), icon: Diff };
      case "retry":
        return {
          label: t(agent ? "orchestrator.node.recheck" : "orchestrator.node.retry"),
          hint: t(agent ? "orchestrator.node.recheckHint" : "orchestrator.node.retryHint"),
          icon: Retry,
        };
      case "reset":
        return { label: t("orchestrator.node.reset"), hint: t("orchestrator.node.resetHint"), icon: Undo };
      case "markDone":
        return { label: t("orchestrator.node.markDone"), hint: t("orchestrator.node.doneHint"), icon: Check };
      case "skip":
        return { label: t("orchestrator.node.skip"), hint: t("orchestrator.node.skipHint"), icon: StepOver };
      case "follow":
        return { label: t("orchestrator.node.follow"), hint: t("orchestrator.node.followHint"), icon: GitBranch };
      case "session":
        return { label: t("orchestrator.node.session"), hint: t("orchestrator.node.sessionHint"), icon: Terminal };
      case "watch":
        return { label: t("orchestrator.node.watch"), hint: t("orchestrator.node.watchHint"), icon: MessageSquare };
      case "takeOver":
        return {
          label: t("orchestrator.node.takeOver"),
          hint: t("orchestrator.node.takeOverHint"),
          icon: Claude,
          tone: "danger",
        };
      case "stop":
        return {
          label: t("orchestrator.node.stop"),
          hint: t("orchestrator.node.stopHint"),
          icon: Stop,
          tone: "danger",
        };
    }
  };

  const ActionButton = (p: { id: NodeActionId }) => {
    const v = view(p.id);
    return (
      <button
        class="pixel-btn"
        classList={{ primary: v.tone === "primary", danger: v.tone === "danger" }}
        title={v.hint ?? v.label}
        disabled={busy() || (p.id === "fix" && !fixable())}
        onClick={() => perform(p.id)}
      >
        {v.icon({ size: 12 })}
        <span>{v.label}</span>
      </button>
    );
  };

  const say = (e: SubmitEvent) => {
    e.preventDefault();
    if (!text().trim()) return;
    switch (talk()) {
      case "instruct":
        return perform("instruct");
      case "fix":
        return perform("fix");
      case "busy":
        return setBusyNote(true);
    }
  };

  const live = () => nodeActivity(props.graph, n().id) || n().message || "";

  return (
    <div
      class={`cinema-bubble tone-${stateTone(n().state)}`}
      classList={{ below: props.below }}
      style={{
        left: `${props.x}px`,
        top: `${props.y}px`,
        width: `${BUBBLE_WIDTH}px`,
        "--tail": `${props.tailX - props.x}px`,
      }}
      onPointerEnter={() => props.onEnter()}
      onPointerLeave={() => props.onLeave()}
      onPointerDown={(e) => e.stopPropagation()}
      onKeyDown={(e) => {
        e.stopPropagation();
        if (e.key === "Escape") {
          e.preventDefault();
          props.onClose();
        }
      }}
    >
      <header class="cinema-bubble-head">
        <span class="cinema-bubble-icon">
          <KindIcon kind={n().kind} size={14} />
        </span>
        <span class="cinema-bubble-title" title={n().title}>
          {n().title || t(`orchestrator.kind.${n().kind}`)}
        </span>
        <button
          class="pixel-btn icon-only"
          title={t("orchestrator.cinema.bubble.close")}
          onClick={() => props.onClose()}
        >
          <Close size={12} />
        </button>
      </header>
      <div class="cinema-bubble-chips">
        <span class="cinema-bubble-state">{t(`orchestrator.state.${n().state}`)}</span>
        <span class="cinema-bubble-id">{n().id}</span>
        <Show when={nodeTimer(n())}>{(time) => <span class="cinema-bubble-id">{time()}</span>}</Show>
      </div>
      <div class="cinema-bubble-label">{t("orchestrator.cinema.bubble.activity")}</div>
      <div class="cinema-bubble-activity" title={live()}>
        {live() || t("orchestrator.cinema.bubble.idle")}
      </div>
      <Show when={actions().length}>
        <div class="cinema-bubble-actions">
          <For each={actions()}>{(a) => <ActionButton id={a} />}</For>
        </div>
      </Show>
      <Show when={talk() !== "none"}>
        <form class="cinema-bubble-talk" onSubmit={say}>
          <input
            value={text()}
            placeholder={t(`orchestrator.cinema.bubble.talk.${talk()}`)}
            onInput={(e) => setText(e.currentTarget.value)}
          />
          <button
            type="submit"
            class="pixel-btn primary"
            title={t("orchestrator.cinema.bubble.sayHint")}
            disabled={busy() || !text().trim()}
          >
            <MessageSquare size={12} />
            <span>{t("orchestrator.cinema.bubble.say")}</span>
          </button>
        </form>
      </Show>
      <Show when={busyNote() && talk() === "busy"}>
        <div class="cinema-bubble-note">
          <div>{t("orchestrator.cinema.bubble.busy")}</div>
          <div class="cinema-bubble-actions">
            <Show when={actions().includes("stop")}>
              <ActionButton id="stop" />
            </Show>
            <Show when={actions().includes("takeOver")}>
              <ActionButton id="takeOver" />
            </Show>
            <Show when={actions().includes("watch")}>
              <ActionButton id="watch" />
            </Show>
          </div>
        </div>
      </Show>
    </div>
  );
}
