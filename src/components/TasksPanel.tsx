import { createResource, createSignal, For, Show } from "solid-js";
import { executorName } from "./ExecutorSelect";
import { keyOf } from "../lib/keymap";
import { Portal } from "solid-js/web";
import { api, type TaskInfo } from "../lib/api";
import { claudeStatus } from "../lib/claude";
import { t } from "../lib/i18n";
import { hasRepos, multiRepo, shortcutLabel, state } from "../lib/store";
import { dismissOnOutside } from "../lib/popover";
import { settings } from "../lib/settings";
import {
  askToIntegrate,
  dequeueTask,
  enqueueTask,
  runItemOf,
  editGates,
  gateRun,
  mergeTask,
  openTaskSession,
  openTaskTerminal,
  removeTask,
  requestRepair,
  reviewRun,
  reviewTask,
  sendReview,
  verifyTask,
  repoLabel,
} from "../lib/tasks";
import { openGraph, openOrchestrate, planning } from "../lib/orchestrator";
import { readOnly } from "../lib/lease";
import { ActivityDot } from "./ClaudePanel";
import { showContextMenu } from "./ContextMenu";
import { formOpen, openTaskForm, setFormOpen, TaskForm } from "./tasks/TaskForm";
import { GraphList, RunBar, TaskListHead, tasksOpen } from "./tasks/RunBar";
import {
  canEnqueue,
  ReviewBadge,
  ReviewDetails,
  RunBadge,
  TaskFiles,
  VerifyBadge,
  VerifyDetails,
} from "./tasks/TaskStatus";
import { copyText } from "../lib/clipboard";
import { Close } from "./Icon";
import { ChevronDown, ChevronRight, Circle, GitFork, GitMerge, ListChecks, Terminal, Workflow } from "./Icon";

/** Gates du projet (celles de `.ideuh/gates.toml`, ou détectées), sous le bouton de la barre. */
function GatesMenu(props: { anchor: DOMRect; onClose: () => void }) {
  const [config] = createResource(
    () => state.project?.root,
    (root) => api.gatesConfig(root),
  );
  let el!: HTMLDivElement;
  dismissOnOutside(props.onClose, () => [el, ".gates-btn"]);
  const width = 360;
  const left = Math.max(8, Math.min(props.anchor.right - width, window.innerWidth - width - 8));
  return (
    <div
      class="menu gates-menu"
      ref={el}
      style={{ top: `${props.anchor.bottom + 2}px`, left: `${left}px`, width: `${width}px` }}
    >
      <div class="menu-label">{config()?.fromFile ? t("tasks.gates.fromFile") : t("tasks.gates.detected")}</div>
      <Show when={config.error}>
        <div class="menu-label usage-error">{String(config.error)}</div>
      </Show>
      <For
        each={config()?.gates}
        fallback={<div class="menu-label tree-dim">{config.loading ? "…" : t("tasks.gates.none")}</div>}
      >
        {(g) => (
          <div
            class="gate-line"
            classList={{ disabled: !g.enabled }}
            title={g.dir ? `${g.dir} : ${g.command}` : g.command}
          >
            <span class="gate-name">{g.name}</span>
            <code class="tree-dim">{g.command}</code>
          </div>
        )}
      </For>
      <div class="menu-sep" />
      <div class="menu-label tree-dim">
        {settings.tasks.autoVerify
          ? t("tasks.gates.auto", { max: settings.tasks.maxAttempts })
          : t("tasks.gates.manual")}
      </div>
      <div
        class="menu-item"
        onClick={() => {
          props.onClose();
          void editGates();
        }}
      >
        {t("tasks.gates.edit")}
      </div>
    </div>
  );
}

/** Barre du panneau Tâches. */
export function TasksActions() {
  const [gates, setGates] = createSignal<DOMRect | null>(null);
  return (
    <span class="bar-actions">
      <button
        class="icon-btn"
        title={`${t("orchestrator.open")} (${shortcutLabel(keyOf("orchestrator.open"))})`}
        onPointerDown={(e) => e.stopPropagation()}
        disabled={readOnly()}
        onClick={openOrchestrate}
      >
        <Workflow />
      </button>
      <button
        class="icon-btn gates-btn"
        classList={{ on: !!gates() }}
        title={t("tasks.gates.title")}
        onPointerDown={(e) => e.stopPropagation()}
        onClick={(e) => setGates(gates() ? null : e.currentTarget.getBoundingClientRect())}
      >
        <ListChecks />
      </button>
      <Show when={gates()}>
        {(a) => (
          <Portal>
            <GatesMenu anchor={a()} onClose={() => setGates(null)} />
          </Portal>
        )}
      </Show>
      <button
        class="icon-btn"
        classList={{ on: formOpen() }}
        title={t("tasks.new")}
        onClick={() => setFormOpen(!formOpen())}
      >
        +
      </button>
    </span>
  );
}

function taskMenu(e: MouseEvent, task: TaskInfo) {
  const failed = task.verification && !task.verification.passed;
  showContextMenu(e, [
    { label: t("tasks.actions.session"), disabled: !task.exists, action: () => openTaskSession(task) },
    { label: t("tasks.actions.terminal"), disabled: !task.exists, action: () => openTaskTerminal(task) },
    "separator",
    {
      label: t("tasks.actions.verify"),
      disabled: !task.exists || gateRun[task.id] !== undefined,
      action: () => void verifyTask(task),
    },
    { label: t("tasks.actions.requestRepair"), disabled: !failed, action: () => void requestRepair(task) },
    {
      label: t("tasks.actions.review"),
      disabled: !task.exists || !!reviewRun[task.id] || settings.tasks.review === "off",
      action: () => void reviewTask(task),
    },
    {
      label: t("tasks.actions.sendReview"),
      disabled: !task.review || task.review.approved,
      action: () => void sendReview(task),
    },
    { label: t("tasks.gates.edit"), action: () => void editGates() },
    "separator",
    {
      label: t("tasks.actions.enqueue"),
      disabled: readOnly() || !canEnqueue(task),
      action: () => void enqueueTask(task),
    },
    {
      label: t("tasks.actions.dequeue"),
      disabled: readOnly() || !["queued", "failed", "conflict", "blocked"].includes(runItemOf(task.id)?.status ?? ""),
      action: () => void dequeueTask(task),
    },
    {
      label: t("tasks.actions.askIntegrate"),
      disabled: !["failed", "conflict"].includes(runItemOf(task.id)?.status ?? ""),
      action: () => void askToIntegrate(task),
    },
    {
      label: t("tasks.actions.mergeDirect", { branch: state.git.branch ?? "HEAD" }),
      disabled: !task.exists || (task.ahead === 0 && task.uncommitted === 0) || task.merged,
      action: () => void mergeTask(task),
    },
    "separator",
    { label: t("tasks.actions.copyBranch"), action: () => void copyText(task.branch) },
    { label: t("common.actions.copyPath"), action: () => void copyText(task.cwd) },
    {
      label: t("tasks.actions.copyPrompt"),
      disabled: !task.prompt,
      action: () => void copyText(task.prompt),
    },
    "separator",
    { label: t("tasks.actions.remove"), danger: true, action: () => void removeTask(task) },
  ]);
}

function TaskCard(props: { task: TaskInfo }) {
  const [showFiles, setShowFiles] = createSignal(false);
  const [showVerify, setShowVerify] = createSignal(false);
  const [showReview, setShowReview] = createSignal(false);
  const task = () => props.task;
  const isOpen = () => state.claudeTabs.includes(task().sessionId);

  return (
    <>
      <div
        class="conv-row task-row"
        classList={{ active: state.activeClaude === task().sessionId, gone: !task().exists }}
        onClick={() => task().exists && openTaskSession(task())}
        onContextMenu={(e) => taskMenu(e, task())}
        title={task().prompt || task().title}
      >
        <span
          class="tree-chevron conv-chevron"
          title={t("tasks.card.filesTitle")}
          onClick={(e) => {
            e.stopPropagation();
            setShowFiles(!showFiles());
          }}
        >
          {showFiles() ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
        </span>
        <Show
          when={claudeStatus[task().sessionId]}
          fallback={
            <span class="conv-dot" classList={{ live: isOpen() }}>
              <Circle size={8} class="icon-fill" />
            </span>
          }
        >
          <span class="conv-activity">
            <ActivityDot id={task().sessionId} />
          </span>
        </Show>
        <div class="conv-main">
          <div class="conv-title">
            {task().title}
            <span class={`task-autonomy-badge ${task().autonomy}`}>{t(`tasks.autonomy.${task().autonomy}Short`)}</span>
          </div>
          <div class="conv-meta">
            <span
              class="conv-branch"
              title={t("tasks.card.base", { base: task().baseBranch ?? task().baseSha.slice(0, 7) })}
            >
              <GitFork size={11} /> {task().branch}
            </span>
            <Show when={multiRepo()}>
              <span class="chip repo-chip" title={t("repos.label")}>
                {repoLabel(task().repo)}
              </span>
            </Show>
            <Show when={!task().exists}>
              <span class="task-stat warn">{t("tasks.card.gone")}</span>
            </Show>
            <Show when={task().merged}>
              <span class="task-stat ok">{t("tasks.card.merged")}</span>
            </Show>
            <Show when={!task().merged && task().ahead}>
              <span class="task-stat">{t("tasks.card.commits", { count: task().ahead })}</span>
            </Show>
            <Show when={task().uncommitted}>
              <span class="task-stat">{t("tasks.card.uncommitted", { count: task().uncommitted })}</span>
            </Show>
            <Show when={task().executor !== "claude"}>
              <span class="task-stat">{executorName(task().executor)}</span>
            </Show>
            <Show when={task().model}>
              <span class="task-stat">{task().model}</span>
            </Show>
            <Show when={task().graph}>
              {(g) => (
                <span
                  class="task-stat graph-badge"
                  title={t("tasks.card.graph", { node: g().nodeId, state: t(`orchestrator.state.${g().state}`) })}
                  onClick={(e) => {
                    e.stopPropagation();
                    openGraph(g().graphId);
                  }}
                >
                  <Workflow size={11} /> {g().nodeId} · {t(`orchestrator.state.${g().state}`)}
                </span>
              )}
            </Show>
            <VerifyBadge task={task()} onClick={() => setShowVerify(!showVerify())} />
            <ReviewBadge task={task()} onClick={() => setShowReview(!showReview())} />
            <RunBadge task={task()} />
          </div>
        </div>
        <span class="row-actions">
          <button
            class="icon-btn"
            title={t("tasks.actions.verify")}
            disabled={!task().exists || gateRun[task().id] !== undefined}
            onClick={(e) => {
              e.stopPropagation();
              setShowVerify(true);
              void verifyTask(task());
            }}
          >
            <ListChecks size={13} />
          </button>
          <button
            class="icon-btn"
            title={t("tasks.actions.terminal")}
            disabled={!task().exists}
            onClick={(e) => {
              e.stopPropagation();
              openTaskTerminal(task());
            }}
          >
            <Terminal size={13} />
          </button>
          <button
            class="icon-btn"
            title={t("tasks.actions.enqueue")}
            disabled={readOnly() || !canEnqueue(task())}
            onClick={(e) => {
              e.stopPropagation();
              void enqueueTask(task());
            }}
          >
            <GitMerge size={13} />
          </button>
          <button
            class="icon-btn"
            title={t("tasks.actions.remove")}
            onClick={(e) => {
              e.stopPropagation();
              void removeTask(task());
            }}
          >
            <Close />
          </button>
        </span>
      </div>
      <Show when={showVerify()}>
        <VerifyDetails task={task()} />
      </Show>
      <Show when={showReview()}>
        <ReviewDetails task={task()} />
      </Show>
      <Show when={showFiles()}>
        <TaskFiles task={task()} />
      </Show>
    </>
  );
}

/** Panneau Tâches : agents Claude en parallèle, chacun dans sa branche et son worktree. */
export function TasksBody() {
  const repo = () => hasRepos();
  return (
    <div class="tasks-panel">
      <Show when={repo()} fallback={<div class="empty-hint">{t("tasks.noRepo")}</div>}>
        <Show when={formOpen()}>
          <TaskForm />
        </Show>
        <Show when={state.graphs.length || planning()}>
          <GraphList />
        </Show>
        <For each={state.runs}>{(run) => <RunBar run={run} />}</For>
        <Show when={state.tasks.length}>
          <TaskListHead />
        </Show>
        <div class="conversations-list">
          <For
            each={tasksOpen() ? state.tasks : []}
            fallback={
              <Show when={!formOpen() && !state.tasks.length}>
                <div class="claude-empty tasks-empty">
                  <p class="tree-dim">{t("tasks.empty")}</p>
                  <button onClick={openTaskForm}>{t("tasks.new")}</button>
                </div>
              </Show>
            }
          >
            {(task) => <TaskCard task={task} />}
          </For>
        </div>
      </Show>
    </div>
  );
}
