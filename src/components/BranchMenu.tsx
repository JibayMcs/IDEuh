import { createResource, createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { api, type BranchInfo } from "../lib/api";
import {
  checkout,
  createBranch,
  deleteBranch,
  fetchAll,
  gitBusy,
  merge,
  pull,
  pushBranch,
  renameBranch,
  autoFetch,
} from "../lib/git";
import { t } from "../lib/i18n";
import { focusedTask, gitRoot, state } from "../lib/store";
import { focusTask } from "../lib/tasks";
import { dismissOnOutside } from "../lib/popover";
import { relativeTime } from "../lib/time";
import { ArrowDown, ArrowUp, Circle, GitBranch, GitFork, Refresh } from "./Icon";

type Form = { kind: "create"; from: string | null } | { kind: "rename"; old: string };

/** Écart avec la branche distante : ↑ commits à pousser, ↓ commits à récupérer. */
function Divergence(props: { ahead?: number; behind?: number }) {
  return (
    <>
      <Show when={props.ahead}>
        <span class="git-ahead" title={t("git.branchMenu.ahead", { count: props.ahead ?? 0 })}>
          <ArrowUp size={11} />
          {props.ahead}
        </span>
      </Show>
      <Show when={props.behind}>
        <span class="git-behind" title={t("git.branchMenu.behind", { count: props.behind ?? 0 })}>
          <ArrowDown size={11} />
          {props.behind}
        </span>
      </Show>
    </>
  );
}

/**
 * Branche courante dans la barre de titre ; un clic ouvre le menu Git : fetch / pull /
 * push, création de branche, et pour chaque branche bascule, fusion, renommage, suppression.
 */
const [open, setOpen] = createSignal(false);
/** Ouvre le menu des branches (palette de commandes). */
export const openBranchMenu = () => setOpen(true);

export default function BranchMenu() {
  return (
    <span class="branch-wrap">
      <button
        class="branch-btn"
        classList={{ on: open() }}
        onClick={() => setOpen(!open())}
        title={
          state.git.upstream
            ? t("git.branchMenu.currentTracking", { upstream: state.git.upstream })
            : t("git.branchMenu.currentNoUpstream")
        }
      >
        <Show
          when={gitBusy()}
          fallback={<span class="branch-icon">{focusedTask() ? <GitFork /> : <GitBranch />}</span>}
        >
          <span class="spin" />
        </Show>
        <Show when={state.git.detached} fallback={state.git.branch}>
          {t("git.branchMenu.detached", { name: state.git.branch ?? "" })}
        </Show>
        <Divergence ahead={state.git.ahead} behind={state.git.behind} />
      </button>
      <Show when={open()}>
        <Menu onClose={() => setOpen(false)} />
      </Show>
    </span>
  );
}

function Menu(props: { onClose: () => void }) {
  const [branches, { refetch }] = createResource(
    () => [gitRoot(), state.gitRevision, state.git.isRepo] as const,
    ([root, , repo]) =>
      root && repo ? api.gitBranches(root).catch((e): BranchInfo[] => (reportError(e), [])) : Promise.resolve([]),
  );
  const [filter, setFilter] = createSignal("");
  const [expanded, setExpanded] = createSignal<string | null>(null);
  const [form, setForm] = createSignal<Form | null>(null);
  const [name, setName] = createSignal("");
  const [switchAfter, setSwitchAfter] = createSignal(true);
  let el!: HTMLDivElement;

  // Échap ferme d'abord le formulaire (nom de branche), puis le menu.
  dismissOnOutside(props.onClose, () => [el, ".branch-wrap"], { escape: false });
  const onKey = (e: KeyboardEvent) => {
    if (e.key !== "Escape") return;
    if (form()) setForm(null);
    else props.onClose();
  };
  onMount(() => window.addEventListener("keydown", onKey));
  onCleanup(() => window.removeEventListener("keydown", onKey));

  const visible = (remote: boolean) =>
    (branches() ?? []).filter(
      (b) => b.remote === remote && b.name.toLowerCase().includes(filter().trim().toLowerCase()),
    );
  const current = () => state.git.branch ?? "";

  /** Ferme le menu puis lance l'action (le résultat s'affiche en notification). */
  const act = (f: () => unknown) => () => {
    props.onClose();
    void f();
  };

  const startForm = (f: Form) => {
    setForm(f);
    setName(f.kind === "rename" ? f.old : "");
  };
  const submit = async () => {
    const f = form();
    const n = name().trim();
    if (!f || !n) return;
    props.onClose();
    if (f.kind === "create") await createBranch(n, f.from, switchAfter());
    else if (n !== f.old) await renameBranch(f.old, n);
  };

  /** Tâche dont c'est la branche : elle est extraite dans son worktree, on la suit au lieu de basculer. */
  const taskOf = (b: BranchInfo) => (b.remote ? undefined : state.tasks.find((x) => x.branch === b.name));
  /** Basculer / suivre : la branche d'une tâche se suit ; en suivant une tâche, on ne bascule pas son worktree. */
  const openAction = (b: BranchInfo) => {
    const task = taskOf(b);
    if (task) return () => focusTask(task, true);
    if (focusedTask()) return null;
    return () => checkout(b.name, b.remote);
  };

  const Actions = (p: { b: BranchInfo }) => (
    <div class="branch-actions">
      <Show when={!p.b.current && openAction(p.b)}>
        {(go) => (
          <button class="link-btn" onClick={act(go())}>
            {taskOf(p.b)
              ? t("tasks.focus.follow")
              : p.b.remote
                ? t("git.branchMenu.checkoutTrack")
                : t("git.branchMenu.checkout")}
          </button>
        )}
      </Show>
      <button class="link-btn" onClick={() => startForm({ kind: "create", from: p.b.current ? null : p.b.name })}>
        {t("git.branchMenu.newBranchFromHere")}
      </button>
      <Show when={!p.b.current && !state.git.detached}>
        <button class="link-btn" onClick={act(() => merge(p.b.name))}>
          {t("git.branchMenu.mergeInto", { name: current() })}
        </button>
      </Show>
      <Show when={!p.b.remote}>
        <button class="link-btn" onClick={() => startForm({ kind: "rename", old: p.b.name })}>
          {t("git.branchMenu.renameEllipsis")}
        </button>
      </Show>
      <Show when={!p.b.remote && !p.b.current}>
        <button class="link-btn danger" onClick={act(() => deleteBranch(p.b.name))}>
          {t("common.actions.delete")}
        </button>
      </Show>
    </div>
  );

  const Row = (p: { b: BranchInfo }) => (
    <>
      <div
        class="branch-row"
        classList={{ current: p.b.current, expanded: expanded() === p.b.name }}
        onClick={() => setExpanded(expanded() === p.b.name ? null : p.b.name)}
        onDblClick={() => {
          const go = !p.b.current && openAction(p.b);
          if (go) act(go)();
        }}
        title={`${p.b.name}${p.b.upstream ? ` → ${p.b.upstream}` : ""}\n${p.b.summary}`}
      >
        <span class="branch-mark">
          <Show when={p.b.current}>
            <Circle size={8} class="icon-fill" />
          </Show>
        </span>
        <span class="branch-name">
          <Show when={taskOf(p.b)}>
            <GitFork size={12} />{" "}
          </Show>
          {p.b.name}
        </span>
        <Divergence ahead={p.b.ahead} behind={p.b.behind} />
        <span class="tree-dim branch-summary">{p.b.summary}</span>
      </div>
      <Show when={expanded() === p.b.name}>
        <Actions b={p.b} />
      </Show>
    </>
  );

  return (
    <div class="menu branch-menu" ref={el}>
      <Show when={focusedTask()}>
        {(task) => (
          <div class="banner task-focus-banner">
            <span>{t("tasks.focus.banner", { title: task().title, branch: task().branch })}</span>
            <button onClick={act(() => focusTask(null))}>{t("tasks.focus.back")}</button>
          </div>
        )}
      </Show>
      <div class="branch-remote-actions">
        <button
          disabled={!!gitBusy()}
          onClick={act(fetchAll)}
          title={[
            t("git.branchMenu.fetchTitle"),
            autoFetch.at
              ? autoFetch.error
                ? t("git.autoFetch.failed", { error: autoFetch.error })
                : t("git.autoFetch.last", { when: relativeTime(Math.floor(autoFetch.at / 1000)) })
              : "",
          ]
            .filter(Boolean)
            .join("\n")}
          classList={{ "fetch-failed": !!autoFetch.error }}
        >
          {t("git.branchMenu.fetch")}
        </button>
        <button
          disabled={!!gitBusy() || !state.git.upstream}
          onClick={act(pull)}
          title={
            state.git.upstream
              ? t("git.branchMenu.pullTitle", { upstream: state.git.upstream })
              : t("git.branchMenu.noUpstream")
          }
        >
          {t("git.branchMenu.pull")}
          <Show when={state.git.behind}>
            {" "}
            <ArrowDown size={11} />
            {state.git.behind}
          </Show>
        </button>
        <button
          disabled={!!gitBusy() || !!state.git.detached}
          onClick={act(() => pushBranch(false))}
          title={
            state.git.upstream
              ? t("git.branchMenu.pushTitle", { upstream: state.git.upstream })
              : t("git.branchMenu.publishTitle")
          }
        >
          {state.git.upstream ? t("git.branchMenu.push") : t("git.branchMenu.publish")}
          <Show when={state.git.ahead}>
            {" "}
            <ArrowUp size={11} />
            {state.git.ahead}
          </Show>
        </button>
        <Show when={state.git.ahead && state.git.behind}>
          <button
            class="danger-btn"
            disabled={!!gitBusy()}
            onClick={act(() => pushBranch(true))}
            title={t("git.branchMenu.forcePushTitle")}
          >
            {t("git.branchMenu.forcePush")}
          </button>
        </Show>
        <span class="spacer" />
        <button class="primary" onClick={() => startForm({ kind: "create", from: null })}>
          {t("git.branchMenu.newBranch")}
        </button>
      </div>

      <Show when={form()}>
        {(f) => (
          <div class="branch-form">
            <div class="menu-label">
              {f().kind === "create"
                ? t("git.branchMenu.newBranchFrom", { name: (f() as { from: string | null }).from ?? current() })
                : t("git.branchMenu.renameBranch", { name: (f() as { old: string }).old })}
            </div>
            <div class="stash-form">
              <input
                type="text"
                placeholder={t("git.branch.namePlaceholder")}
                value={name()}
                ref={(i) => requestAnimationFrame(() => i.select())}
                onInput={(e) => setName(e.currentTarget.value)}
                onKeyDown={(e) => e.key === "Enter" && void submit()}
              />
              <button class="primary" disabled={!name().trim()} onClick={() => void submit()}>
                {f().kind === "create" ? t("common.actions.create") : t("common.actions.rename")}
              </button>
            </div>
            <Show when={f().kind === "create"}>
              <label class="stash-option">
                <input
                  type="checkbox"
                  checked={switchAfter()}
                  onChange={(e) => setSwitchAfter(e.currentTarget.checked)}
                />
                {t("git.branchMenu.checkoutNew")}
              </label>
            </Show>
          </div>
        )}
      </Show>

      <div class="menu-sep" />
      <div class="stash-form">
        <input
          type="text"
          placeholder={t("git.branchMenu.filterPlaceholder")}
          value={filter()}
          ref={(i) => requestAnimationFrame(() => !form() && i.focus())}
          onInput={(e) => setFilter(e.currentTarget.value)}
        />
        <button class="icon-btn" title={t("common.actions.refresh")} onClick={() => void refetch()}>
          <Refresh />
        </button>
      </div>
      <div class="branch-list">
        <div class="menu-label">{t("git.branchMenu.local")}</div>
        <For each={visible(false)} fallback={<div class="menu-label tree-dim">{t("git.branchMenu.none")}</div>}>
          {(b) => <Row b={b} />}
        </For>
        <Show when={visible(true).length}>
          <div class="menu-label">{t("git.branchMenu.remote")}</div>
          <For each={visible(true)}>{(b) => <Row b={b} />}</For>
        </Show>
      </div>
      <div class="menu-label tree-dim">{t("git.branchMenu.hint")}</div>
    </div>
  );
}
