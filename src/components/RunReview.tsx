import { createResource, createSignal, For, onCleanup, onMount, Show } from "solid-js";
import type { JSX } from "solid-js";
import { api, basename, dirname, type RunItem } from "../lib/api";
import { t } from "../lib/i18n";
import { reportError, state } from "../lib/store";
import {
  abandonRun,
  focusTask,
  markRunMerged,
  mergeRun,
  multiRepoLabel,
  openRunDiff,
  branchOf,
  runOf,
} from "../lib/tasks";
import FileIcon from "./FileIcon";
import { Close } from "./Icon";
import { Check, CircleX, Clock, Refresh, ScanEye, Warning, type IconProps } from "./Icon";
import { Dynamic } from "solid-js/web";
import { readOnly } from "../lib/lease";

const KIND_LETTER = { modified: "M", added: "A", deleted: "D", renamed: "R", untracked: "U", conflicted: "C" } as const;

/** Dépôt du run relu (`null` : fermé). */
const [open, setOpenRepo] = createSignal<string | null>(null);
const setOpen = (v: boolean) => !v && setOpenRepo(null);
/** Ouvre l'écran de relecture du run d'un dépôt (par défaut le premier) : diff global,
 *  rapports, fusion. */
export const openRunReview = (repo?: string) => {
  // La fusion se fait dans le projet : Git revient sur sa branche.
  focusTask(null);
  setOpenRepo(repo ?? state.runs[0]?.repo ?? null);
};

const STATUS_ICON: Record<RunItem["status"], (p: IconProps) => JSX.Element> = {
  queued: Clock,
  merging: Refresh,
  verifying: Refresh,
  integrated: Check,
  conflict: Warning,
  failed: CircleX,
  blocked: ScanEye,
};

/** Icône de l'état d'une tâche dans la file du run. */
export const StatusIcon = (p: { status: RunItem["status"] }) => <Dynamic component={STATUS_ICON[p.status]} />;

/** Relecture finale du run : tâches intégrées et leurs rapports, fichiers modifiés, fusion. */
function RunReviewDialog(props: { repo: string }) {
  const run = () => runOf(props.repo)!;
  const [files] = createResource(
    () => [state.project?.root, run().items.filter((i) => i.status === "integrated").length] as const,
    ([root]) => (root ? api.runFiles(root, props.repo).catch((e) => (reportError(e), [])) : Promise.resolve([])),
  );
  // Graphe qui travaille encore sur le dépôt : la fusion est refusée, le bouton le dit.
  const [blocker] = createResource(
    () =>
      [
        state.project?.root,
        props.repo,
        state.graphs.map((g) => g.status).join(),
        run().processing,
        run()
          .items.map((i) => i.status)
          .join(),
      ] as const,
    ([root, repo]) => (root ? api.runMergeBlocker(root, repo).catch((e) => (reportError(e), null)) : null),
  );
  const [cleanup, setCleanup] = createSignal(true);
  const [busy, setBusy] = createSignal(false);
  const integrated = () => run().items.filter((i) => i.status === "integrated");
  const others = () => run().items.filter((i) => i.status !== "integrated");
  const onTarget = () => branchOf(props.repo) === run().target;
  const rel = (p: string) => (p.startsWith(run().worktree + "/") ? p.slice(run().worktree.length + 1) : p);

  const onKey = (e: KeyboardEvent) => e.key === "Escape" && setOpen(false);
  onMount(() => window.addEventListener("keydown", onKey));
  onCleanup(() => window.removeEventListener("keydown", onKey));

  const merge = async () => {
    setBusy(true);
    const ok = await mergeRun(props.repo, cleanup());
    setBusy(false);
    if (ok) setOpen(false);
  };

  const Item = (p: { item: RunItem }) => {
    const task = () => state.tasks.find((x) => x.id === p.item.taskId);
    return (
      <div class={`run-item run-${p.item.status}`}>
        <span class="run-icon">
          <StatusIcon status={p.item.status} />
        </span>
        <span class="run-title">{p.item.title}</span>
        <span class="tree-dim">{t(`tasks.run.status.${p.item.status}`)}</span>
        <Show when={task()?.review}>
          {(r) => (
            <span class="task-stat" classList={{ ok: r().approved, warn: !r().approved }}>
              <ScanEye size={12} />{" "}
              {r().approved ? t("tasks.review.ok") : t("tasks.review.points", { count: r().blockers + r().majors })}
            </span>
          )}
        </Show>
        <Show when={p.item.results?.length}>
          <span class="task-stat ok">
            <Check size={12} /> {t("tasks.run.gatesPassed", { count: p.item.results!.length })}
          </span>
        </Show>
        <Show when={p.item.message}>
          <div class="run-message">{p.item.message}</div>
        </Show>
      </div>
    );
  };

  return (
    <div class="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && setOpen(false)}>
      <div class="modal run-review">
        <header class="modal-header">
          <span>
            {multiRepoLabel(props.repo)}
            {t("tasks.run.reviewTitle", { number: run().number, branch: run().branch, target: run().target })}
          </span>
          <button class="icon-btn" onClick={() => setOpen(false)}>
            <Close />
          </button>
        </header>
        <div class="run-review-body">
          <section>
            <div class="menu-label">{t("tasks.run.integrated", { count: integrated().length })}</div>
            <For each={integrated()} fallback={<div class="empty-hint">{t("tasks.run.nothing")}</div>}>
              {(item) => <Item item={item} />}
            </For>
            <Show when={others().length}>
              <div class="menu-label">{t("tasks.run.notIntegrated", { count: others().length })}</div>
              <For each={others()}>{(item) => <Item item={item} />}</For>
            </Show>
          </section>
          <section>
            <div class="menu-label">{t("tasks.run.files", { count: files()?.length ?? 0 })}</div>
            <div class="run-files">
              <For
                each={files()}
                fallback={<div class="empty-hint">{files.loading ? "…" : t("tasks.run.noFiles")}</div>}
              >
                {(f) => (
                  <div
                    class={`tree-row git-${f.kind}`}
                    onClick={() => {
                      openRunDiff(props.repo, f.path, f.oldPath);
                      setOpen(false);
                    }}
                    title={rel(f.path)}
                  >
                    <span class={`change-letter git-${f.kind}`}>{KIND_LETTER[f.kind]}</span>
                    <FileIcon path={f.relPath} />
                    <span class="tree-name">{basename(f.relPath)}</span>
                    <span class="tree-dim">{f.relPath.includes("/") ? dirname(f.relPath) : ""}</span>
                  </div>
                )}
              </For>
            </div>
          </section>
        </div>
        <footer class="modal-footer">
          <button
            class="danger-btn"
            disabled={busy() || readOnly()}
            onClick={() => void abandonRun(props.repo).then(() => setOpen(!!runOf(props.repo)))}
          >
            {t("tasks.run.abandon")}
          </button>
          <button
            disabled={busy() || run().processing || readOnly()}
            title={t("tasks.run.markMergedHint", { target: run().target })}
            onClick={() => void markRunMerged(props.repo).then(() => setOpen(!!runOf(props.repo)))}
          >
            {t("tasks.run.markMerged")}
          </button>
          <label class="stash-option">
            <input type="checkbox" checked={cleanup()} onChange={(e) => setCleanup(e.currentTarget.checked)} />
            {t("tasks.run.cleanup")}
          </label>
          <span class="spacer" />
          <Show when={!onTarget()}>
            <span class="tree-dim">{t("tasks.run.switchFirst", { target: run().target })}</span>
          </Show>
          <button onClick={() => setOpen(false)}>{t("common.actions.close")}</button>
          <button
            class="success"
            disabled={busy() || run().processing || !integrated().length || !onTarget() || !!blocker() || readOnly()}
            title={blocker() ?? undefined}
            onClick={() => void merge()}
          >
            {busy() ? "…" : t("tasks.run.merge", { target: run().target })}
          </button>
        </footer>
      </div>
    </div>
  );
}

export default function RunReview() {
  return (
    <Show when={open() !== null && runOf(open()!) ? open() : undefined} keyed>
      {(repo) => <RunReviewDialog repo={repo} />}
    </Show>
  );
}
