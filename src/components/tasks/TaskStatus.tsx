import { createResource, For, Show } from "solid-js";
import { api, basename, dirname, type TaskInfo } from "../../lib/api";
import { t } from "../../lib/i18n";
import { state } from "../../lib/store";
import { settings } from "../../lib/settings";
import {
  cancelReview,
  cancelVerify,
  runItemOf,
  gateRun,
  openTaskDiff,
  requestRepair,
  graphBusy,
  retryTask,
  reviewRun,
  reviewTask,
  sendReview,
  verifyTask,
} from "../../lib/tasks";
import { openAt } from "../../lib/tabs";
import { translateWait } from "../../lib/waiting";
import { StatusIcon } from "../RunReview";
import FileIcon from "../FileIcon";
import { Check, CircleX, Flag, ScanEye } from "../Icon";
import { isAbsolute } from "../../lib/platform";

const KIND_LETTER = { modified: "M", added: "A", deleted: "D", renamed: "R", untracked: "U", conflicted: "C" } as const;

/** Fichiers modifiés par la tâche depuis sa base ; un clic ouvre le diff. */
export function TaskFiles(props: { task: TaskInfo }) {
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
export function VerifyBadge(props: { task: TaskInfo; onClick: () => void }) {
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
          <span class="spin" /> {running() === "…" ? t("tasks.verify.waiting") : translateWait(running()!)}
        </span>
      }
    >
      <Show when={props.task.needsHuman}>
        <span class="task-stat warn" onClick={click} title={t("tasks.verify.needsHumanTitle")}>
          <Flag size={12} /> {t("tasks.verify.human")}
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
            {v().passed ? <Check size={12} /> : <CircleX size={12} />}{" "}
            {v().passed
              ? t("tasks.verify.ok")
              : `${v().failed.join(", ")}${props.task.attempts ? ` (${props.task.attempts}/${settings.tasks.maxAttempts})` : ""}`}
          </span>
        )}
      </Show>
    </Show>
  );
}

/** Résultat de chaque gate de la dernière vérification, sorties des échecs dépliables. */
export function VerifyDetails(props: { task: TaskInfo }) {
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
              <span>{r.passed ? <Check size={12} /> : <CircleX size={12} />}</span>
              <span class="gate-name">{r.name}</span>
              <span class="tree-dim">{seconds(r.durationMs)}</span>
              <Show when={!r.passed && r.code !== null}>
                <span class="tree-dim">{t("tasks.verify.code", { code: r.code ?? "" })}</span>
              </Show>
              <Show
                when={r.cause && !["passed", "failed"].includes(r.cause)}
                fallback={
                  <Show when={r.envError}>
                    <span class="gate-env">{t("tasks.verify.envError")}</span>
                  </Show>
                }
              >
                <span class="gate-env">{t(`tasks.verify.cause.${r.cause}`)}</span>
              </Show>
            </summary>
            <Show when={r.note}>
              <div class="gate-note">{r.note}</div>
            </Show>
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
export function ReviewBadge(props: { task: TaskInfo; onClick: () => void }) {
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
            <ScanEye size={12} />{" "}
            {r().approved ? t("tasks.review.ok") : t("tasks.review.points", { count: r().blockers + r().majors })}
          </span>
        )}
      </Show>
    </Show>
  );
}

/** Dernière revue : résumé et points, chacun ouvrant le fichier à la ligne dans le worktree. */
export function ReviewDetails(props: { task: TaskInfo }) {
  const [details] = createResource(
    () => ({ id: props.task.id, at: props.task.review?.at ?? 0 }),
    ({ id }) => api.taskReviewDetails(state.project!.root, id).catch(() => null),
  );
  const open = (file: string, line: number | null) => {
    const path = isAbsolute(file) ? file : `${props.task.cwd}/${file}`;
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
export const canEnqueue = (task: TaskInfo) =>
  task.exists &&
  !graphBusy(task) &&
  !task.merged &&
  (task.ahead > 0 || task.uncommitted > 0) &&
  !["queued", "merging", "verifying", "integrated"].includes(runItemOf(task.id)?.status ?? "");

/** Place de la tâche dans la file d'intégration du run. */
export function RunBadge(props: { task: TaskInfo }) {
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
          <StatusIcon status={i().status} /> {t(`tasks.run.status.${i().status}`)}
        </span>
      )}
    </Show>
  );
}
