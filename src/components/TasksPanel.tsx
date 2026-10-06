import { createResource, createSignal, For, Show } from "solid-js";
import { Portal } from "solid-js/web";
import { api, basename, dirname, type Autonomy, type BranchInfo, type TaskInfo } from "../lib/api";
import { claudeStatus } from "../lib/claude";
import { t } from "../lib/i18n";
import { shortcutLabel, state } from "../lib/store";
import { dismissOnOutside } from "../lib/popover";
import { settings } from "../lib/settings";
import {
  askToIntegrate,
  cancelReview,
  cancelRun,
  cancelVerify,
  createTask,
  dequeueTask,
  enqueueTask,
  resumeRun,
  runItemOf,
  editGates,
  gateRun,
  lastAutonomy,
  mergeTask,
  openTaskDiff,
  openTaskSession,
  openTaskTerminal,
  removeTask,
  requestRepair,
  graphBusy,
  retryTask,
  reviewRun,
  reviewTask,
  sendReview,
  verifyTask,
} from "../lib/tasks";
import { openAt } from "../lib/tabs";
import { deleteGraph, graphTabId, openGraph, openOrchestrate, planning } from "../lib/orchestrator";
import { ActivityDot } from "./ClaudePanel";
import { openRunReview, STATUS_ICON } from "./RunReview";
import { showContextMenu } from "./ContextMenu";
import FileIcon from "./FileIcon";

const KIND_LETTER = { modified: "M", added: "A", deleted: "D", renamed: "R", untracked: "U", conflicted: "C" } as const;
const AUTONOMIES: Autonomy[] = ["auto", "edits", "bypass"];
const MODELS = ["opus", "sonnet", "haiku", "fable"];

const [formOpen, setFormOpen] = createSignal(false);
export const openTaskForm = () => setFormOpen(true);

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
        title={`${t("orchestrator.open")} (${shortcutLabel("Ctrl+Shift+O")})`}
        onPointerDown={(e) => e.stopPropagation()}
        onClick={openOrchestrate}
      >
        ◇
      </button>
      <button
        class="icon-btn gates-btn"
        classList={{ on: !!gates() }}
        title={t("tasks.gates.title")}
        onPointerDown={(e) => e.stopPropagation()}
        onClick={(e) => setGates(gates() ? null : e.currentTarget.getBoundingClientRect())}
      >
        ✓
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

/** Nouvelle tâche : titre, consigne, base, modèle et autonomie (choisis à chaque fois). */
function TaskForm() {
  const [title, setTitle] = createSignal("");
  const [prompt, setPrompt] = createSignal("");
  const [base, setBase] = createSignal("");
  const [model, setModel] = createSignal("");
  const [autonomy, setAutonomy] = createSignal<Autonomy>(lastAutonomy());
  const [busy, setBusy] = createSignal(false);
  const [branches] = createResource(
    () => state.project?.root,
    (root) => api.gitBranches(root).catch((): BranchInfo[] => []),
  );

  const submit = async () => {
    if (!title().trim() || busy()) return;
    setBusy(true);
    const ok = await createTask({
      title: title().trim(),
      prompt: prompt().trim(),
      base: base() || null,
      model: model().trim() || null,
      autonomy: autonomy(),
    });
    setBusy(false);
    if (ok) setFormOpen(false);
  };
  const keys = (e: KeyboardEvent) => {
    if (e.key === "Enter" && e.ctrlKey) {
      e.preventDefault();
      void submit();
    } else if (e.key === "Escape") setFormOpen(false);
  };

  return (
    <div class="task-form" onKeyDown={keys}>
      <input
        class="task-input"
        placeholder={t("tasks.form.title")}
        value={title()}
        ref={(el) => requestAnimationFrame(() => el.focus())}
        onInput={(e) => setTitle(e.currentTarget.value)}
      />
      <textarea
        class="commit-message task-prompt"
        placeholder={t("tasks.form.prompt")}
        value={prompt()}
        onInput={(e) => setPrompt(e.currentTarget.value)}
      />
      <div class="task-form-row">
        <label class="task-field" title={t("tasks.form.baseHint")}>
          <span>{t("tasks.form.base")}</span>
          <select value={base()} onChange={(e) => setBase(e.currentTarget.value)}>
            <option value="">{t("tasks.form.baseCurrent", { branch: state.git.branch ?? "HEAD" })}</option>
            <For each={(branches() ?? []).filter((b) => !b.remote && !b.current)}>
              {(b) => <option value={b.name}>{b.name}</option>}
            </For>
          </select>
        </label>
        <label class="task-field" title={t("tasks.form.modelHint")}>
          <span>{t("tasks.form.model")}</span>
          <input
            list="task-models"
            placeholder={t("tasks.form.modelDefault")}
            value={model()}
            onInput={(e) => setModel(e.currentTarget.value)}
          />
          <datalist id="task-models">
            <For each={MODELS}>{(m) => <option value={m} />}</For>
          </datalist>
        </label>
      </div>
      <div class="task-autonomy" role="radiogroup">
        <For each={AUTONOMIES}>
          {(a) => (
            <button
              classList={{ on: autonomy() === a, danger: a === "bypass" }}
              role="radio"
              aria-checked={autonomy() === a}
              title={t(`tasks.autonomy.${a}Hint`)}
              onClick={() => setAutonomy(a)}
            >
              {t(`tasks.autonomy.${a}`)}
            </button>
          )}
        </For>
      </div>
      <div class="tree-dim task-autonomy-hint">{t(`tasks.autonomy.${autonomy()}Hint`)}</div>
      <div class="task-form-actions">
        <button onClick={() => setFormOpen(false)}>{t("common.actions.cancel")}</button>
        <button
          class="primary"
          disabled={!title().trim() || busy()}
          title={shortcutLabel("Ctrl+Enter")}
          onClick={() => void submit()}
        >
          {busy() ? t("tasks.form.creating") : t("tasks.form.create")}
        </button>
      </div>
    </div>
  );
}

/** Fichiers modifiés par la tâche depuis sa base ; un clic ouvre le diff. */
function TaskFiles(props: { task: TaskInfo }) {
  const [files] = createResource(
    // Rechargés quand le travail de la tâche avance.
    () => ({ id: props.task.id, v: `${props.task.uncommitted}:${props.task.ahead}:${state.gitRevision}` }),
    ({ id }) => api.taskFiles(state.project!.root, id).catch(() => []),
  );
  return (
    <div class="conv-files">
      <For each={files.latest} fallback={<div class="empty-hint">{files.loading ? "…" : t("tasks.card.noFiles")}</div>}>
        {(f) => (
          <div
            class={`tree-row git-${f.kind}`}
            classList={{ active: state.activeTab === `task:${f.path}` }}
            onClick={() => openTaskDiff(props.task, f.path, f.oldPath)}
            title={f.relPath}
          >
            <span class={`change-letter git-${f.kind}`}>{KIND_LETTER[f.kind]}</span>
            <FileIcon path={f.relPath} />
            <span class="tree-name">{basename(f.relPath)}</span>
            <span class="tree-dim">{f.relPath.includes("/") ? dirname(f.relPath) : ""}</span>
          </div>
        )}
      </For>
    </div>
  );
}

/** État de vérification d'une tâche : gate en cours, réussite, échecs, décision humaine. */
function VerifyBadge(props: { task: TaskInfo; onClick: () => void }) {
  const running = () => gateRun[props.task.id];
  const v = () => props.task.verification;
  const click = (e: MouseEvent) => {
    e.stopPropagation();
    props.onClick();
  };
  return (
    <Show
      when={!running()}
      fallback={
        <span class="task-stat verify-running" onClick={click} title={t("tasks.verify.runningTitle")}>
          <span class="spin" /> {running() === "…" ? t("tasks.verify.waiting") : running()}
        </span>
      }
    >
      <Show when={props.task.needsHuman}>
        <span class="task-stat warn" onClick={click} title={t("tasks.verify.needsHumanTitle")}>
          ⚑ {t("tasks.verify.human")}
        </span>
      </Show>
      <Show when={!props.task.needsHuman && v()}>
        {(v) => (
          <span
            class="task-stat"
            classList={{ ok: v().passed, warn: !v().passed, stale: !v().current }}
            onClick={click}
            title={v().current ? t("tasks.verify.detailsTitle") : t("tasks.verify.staleTitle")}
          >
            {v().passed
              ? `✓ ${t("tasks.verify.ok")}`
              : `✗ ${v().failed.join(", ")}${props.task.attempts ? ` (${props.task.attempts}/${settings.tasks.maxAttempts})` : ""}`}
          </span>
        )}
      </Show>
    </Show>
  );
}

/** Résultat de chaque gate de la dernière vérification, sorties des échecs dépliables. */
function VerifyDetails(props: { task: TaskInfo }) {
  const [details] = createResource(
    () => ({ id: props.task.id, at: props.task.verification?.at ?? 0 }),
    ({ id }) => api.taskVerification(state.project!.root, id).catch(() => null),
  );
  const seconds = (ms: number) => (ms < 1000 ? `${ms} ms` : `${(ms / 1000).toFixed(1)} s`);
  return (
    <div class="verify-details">
      <For each={details.latest?.results} fallback={<div class="empty-hint">{t("tasks.verify.never")}</div>}>
        {(r) => (
          <details class="gate-result" open={!r.passed}>
            <summary classList={{ ok: r.passed, warn: !r.passed }}>
              <span>{r.passed ? "✓" : "✗"}</span>
              <span class="gate-name">{r.name}</span>
              <span class="tree-dim">{seconds(r.durationMs)}</span>
              <Show when={!r.passed && r.code !== null}>
                <span class="tree-dim">{t("tasks.verify.code", { code: r.code ?? "" })}</span>
              </Show>
            </summary>
            <pre class="gate-output">{r.output || t("tasks.verify.noOutput")}</pre>
          </details>
        )}
      </For>
      <div class="verify-actions">
        <Show
          when={gateRun[props.task.id] === undefined}
          fallback={<button onClick={() => cancelVerify(props.task)}>{t("common.actions.cancel")}</button>}
        >
          <button onClick={() => void verifyTask(props.task)}>{t("tasks.actions.verify")}</button>
          <Show when={props.task.needsHuman}>
            <button class="primary" onClick={() => void retryTask(props.task)}>
              {t("tasks.actions.retry")}
            </button>
          </Show>
          <Show when={!props.task.needsHuman && props.task.verification && !props.task.verification.passed}>
            <button onClick={() => void requestRepair(props.task)}>{t("tasks.actions.requestRepair")}</button>
          </Show>
        </Show>
      </div>
    </div>
  );
}

/** État de la relecture : en cours, approuvée, points à corriger. */
function ReviewBadge(props: { task: TaskInfo; onClick: () => void }) {
  const click = (e: MouseEvent) => {
    e.stopPropagation();
    props.onClick();
  };
  const r = () => props.task.review;
  return (
    <Show
      when={!reviewRun[props.task.id]}
      fallback={
        <span class="task-stat verify-running" onClick={click}>
          <span class="spin" /> {t("tasks.review.running")}
        </span>
      }
    >
      <Show when={r()}>
        {(r) => (
          <span
            class="task-stat"
            classList={{ ok: r().approved, warn: !r().approved, stale: !r().current }}
            onClick={click}
            title={r().current ? t("tasks.review.detailsTitle") : t("tasks.review.staleTitle")}
          >
            {r().approved
              ? `◉ ${t("tasks.review.ok")}`
              : `◉ ${t("tasks.review.points", { count: r().blockers + r().majors })}`}
          </span>
        )}
      </Show>
    </Show>
  );
}

/** Dernière revue : résumé et points, chacun ouvrant le fichier à la ligne dans le worktree. */
function ReviewDetails(props: { task: TaskInfo }) {
  const [details] = createResource(
    () => ({ id: props.task.id, at: props.task.review?.at ?? 0 }),
    ({ id }) => api.taskReviewDetails(state.project!.root, id).catch(() => null),
  );
  const open = (file: string, line: number | null) => {
    const path = file.startsWith("/") ? file : `${props.task.cwd}/${file}`;
    openAt(path, line ? { startLineNumber: line, startColumn: 1, endLineNumber: line, endColumn: 1 } : undefined);
  };
  return (
    <div class="verify-details">
      <Show when={details.latest} fallback={<div class="empty-hint">{t("tasks.review.never")}</div>}>
        {(d) => (
          <>
            <div class="review-summary">{d().review.summary}</div>
            <For each={d().review.findings}>
              {(f) => (
                <div class={`finding finding-${f.severity}`} onClick={() => open(f.file, f.line)} title={f.detail}>
                  <span class="finding-sev">{t(`tasks.review.severity.${f.severity}`)}</span>
                  <span class="finding-title">{f.title}</span>
                  <span class="tree-dim">
                    {f.file}
                    {f.line ? `:${f.line}` : ""}
                  </span>
                  <div class="finding-detail">{f.detail}</div>
                </div>
              )}
            </For>
            <div class="tree-dim">{t("tasks.review.by", { model: d().model })}</div>
          </>
        )}
      </Show>
      <div class="verify-actions">
        <Show
          when={!reviewRun[props.task.id]}
          fallback={<button onClick={() => cancelReview(props.task)}>{t("common.actions.cancel")}</button>}
        >
          <button disabled={settings.tasks.review === "off"} onClick={() => void reviewTask(props.task)}>
            {t("tasks.actions.review")}
          </button>
          <Show when={props.task.review && !props.task.review.approved}>
            <button onClick={() => void sendReview(props.task)}>{t("tasks.actions.sendReview")}</button>
          </Show>
        </Show>
      </div>
    </div>
  );
}

/** Peut entrer dans la file d'intégration : du travail, et pas déjà en file ni intégrée. */
const canEnqueue = (task: TaskInfo) =>
  task.exists &&
  !graphBusy(task) &&
  !task.merged &&
  (task.ahead > 0 || task.uncommitted > 0) &&
  !["queued", "merging", "verifying", "integrated"].includes(runItemOf(task.id)?.status ?? "");

/** Place de la tâche dans la file d'intégration du run. */
function RunBadge(props: { task: TaskInfo }) {
  const item = () => runItemOf(props.task.id);
  return (
    <Show when={item()}>
      {(i) => (
        <span
          class="task-stat run-badge"
          classList={{
            ok: i().status === "integrated",
            warn: ["failed", "conflict", "blocked"].includes(i().status),
          }}
          title={i().message ?? t(`tasks.run.status.${i().status}`)}
        >
          {STATUS_ICON[i().status]} {t(`tasks.run.status.${i().status}`)}
        </span>
      )}
    </Show>
  );
}

/** Graphes de l'orchestrateur : un clic ouvre le graphe dans l'éditeur. */
function GraphList() {
  return (
    <div class="graph-list">
      <Show when={planning()}>
        <div class="graph-list-row tree-dim">
          <span class="spin" /> {t("orchestrator.planningShort")}
        </div>
      </Show>
      <For each={state.graphs.filter((g) => g.status !== "cancelled")}>
        {(g) => (
          <div
            class="graph-list-row"
            classList={{ active: state.activeTab === graphTabId(g.id) }}
            onClick={() => openGraph(g.id)}
            onContextMenu={(e) =>
              showContextMenu(e, [
                { label: t("common.actions.open"), action: () => openGraph(g.id) },
                { label: t("common.actions.delete"), danger: true, action: () => void deleteGraph(g.id) },
              ])
            }
          >
            <span class="tab-graph">◇</span>
            <span class="graph-list-title">{g.title}</span>
            <span class={`graph-status status-${g.status}`}>{t(`orchestrator.status.${g.status}`)}</span>
            <span class="tree-dim">
              {g.merged}/{g.nodes}
            </span>
          </div>
        )}
      </For>
    </div>
  );
}

/** Run d'intégration ouvert : branche, avancement de la file, relecture et fusion. */
function RunBar() {
  const run = () => state.run!;
  const count = (...s: string[]) => run().items.filter((i) => s.includes(i.status)).length;
  return (
    <div class="run-bar">
      <div class="run-bar-head">
        <Show when={run().processing}>
          <span class="spin" />
        </Show>
        <span class="run-bar-title" title={run().worktree}>
          {t("tasks.run.bar", { branch: run().branch, target: run().target })}
        </span>
        <span class="tree-dim">
          {t("tasks.run.counts", {
            integrated: count("integrated"),
            queued: count("queued", "merging", "verifying"),
            problems: count("failed", "conflict", "blocked"),
          })}
        </span>
      </div>
      <div class="run-bar-actions">
        <Show when={run().processing}>
          <button onClick={cancelRun}>{t("tasks.run.stop")}</button>
        </Show>
        <Show when={!run().processing && count("queued")}>
          <button onClick={resumeRun}>{t("tasks.run.resume")}</button>
        </Show>
        <button class="primary" disabled={!count("integrated")} onClick={openRunReview}>
          {t("tasks.run.review")}
        </button>
      </div>
    </div>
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
      disabled: !canEnqueue(task),
      action: () => void enqueueTask(task),
    },
    {
      label: t("tasks.actions.dequeue"),
      disabled: !["queued", "failed", "conflict", "blocked"].includes(runItemOf(task.id)?.status ?? ""),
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
    { label: t("tasks.actions.copyBranch"), action: () => void navigator.clipboard.writeText(task.branch) },
    { label: t("common.actions.copyPath"), action: () => void navigator.clipboard.writeText(task.cwd) },
    {
      label: t("tasks.actions.copyPrompt"),
      disabled: !task.prompt,
      action: () => void navigator.clipboard.writeText(task.prompt),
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
          {showFiles() ? "▾" : "▸"}
        </span>
        <Show
          when={claudeStatus[task().sessionId]}
          fallback={
            <span class="conv-dot" classList={{ live: isOpen() }}>
              ●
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
              ⑂ {task().branch}
            </span>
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
                  ◇ {g().nodeId} · {t(`orchestrator.state.${g().state}`)}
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
            ✓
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
            ›_
          </button>
          <button
            class="icon-btn"
            title={t("tasks.actions.enqueue")}
            disabled={!canEnqueue(task())}
            onClick={(e) => {
              e.stopPropagation();
              void enqueueTask(task());
            }}
          >
            ⤵
          </button>
          <button
            class="icon-btn"
            title={t("tasks.actions.remove")}
            onClick={(e) => {
              e.stopPropagation();
              void removeTask(task());
            }}
          >
            ×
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
  const repo = () => state.git.isRepo;
  return (
    <div class="tasks-panel">
      <Show when={repo()} fallback={<div class="empty-hint">{t("tasks.noRepo")}</div>}>
        <Show when={formOpen()}>
          <TaskForm />
        </Show>
        <Show when={state.graphs.length || planning()}>
          <GraphList />
        </Show>
        <Show when={state.run}>
          <RunBar />
        </Show>
        <div class="conversations-list">
          <For
            each={state.tasks}
            fallback={
              <Show when={!formOpen()}>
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
