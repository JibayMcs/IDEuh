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
} from "../lib/git";
import { state } from "../lib/store";

type Form = { kind: "create"; from: string | null } | { kind: "rename"; old: string };

/** Écart avec la branche distante : ↑ commits à pousser, ↓ commits à récupérer. */
function Divergence(props: { ahead?: number; behind?: number }) {
  return (
    <>
      <Show when={props.ahead}>
        <span class="git-ahead" title={`${props.ahead} commit(s) à pousser`}>
          ↑{props.ahead}
        </span>
      </Show>
      <Show when={props.behind}>
        <span class="git-behind" title={`${props.behind} commit(s) à récupérer`}>
          ↓{props.behind}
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
          state.git.upstream ? `Branche courante, suit ${state.git.upstream}` : "Branche courante (pas de branche distante suivie)"
        }
      >
        <Show when={gitBusy()} fallback={<span class="branch-icon">⎇</span>}>
          <span class="spin" />
        </Show>
        <Show when={state.git.detached} fallback={state.git.branch}>
          HEAD détachée ({state.git.branch})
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
    () => [state.project?.root, state.gitRevision] as const,
    ([root]) => (root ? api.gitBranches(root) : Promise.resolve([])),
  );
  const [filter, setFilter] = createSignal("");
  const [expanded, setExpanded] = createSignal<string | null>(null);
  const [form, setForm] = createSignal<Form | null>(null);
  const [name, setName] = createSignal("");
  const [switchAfter, setSwitchAfter] = createSignal(true);
  let el!: HTMLDivElement;

  const onDoc = (e: MouseEvent) =>
    el && !el.contains(e.target as Node) && !(e.target as HTMLElement).closest(".branch-wrap") && props.onClose();
  const onKey = (e: KeyboardEvent) => {
    if (e.key !== "Escape") return;
    if (form()) setForm(null);
    else props.onClose();
  };
  onMount(() => {
    document.addEventListener("mousedown", onDoc);
    window.addEventListener("keydown", onKey);
  });
  onCleanup(() => {
    document.removeEventListener("mousedown", onDoc);
    window.removeEventListener("keydown", onKey);
  });

  const visible = (remote: boolean) =>
    (branches() ?? []).filter((b) => b.remote === remote && b.name.toLowerCase().includes(filter().trim().toLowerCase()));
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

  const Actions = (p: { b: BranchInfo }) => (
    <div class="branch-actions">
      <Show when={!p.b.current}>
        <button class="link-btn" onClick={act(() => checkout(p.b.name, p.b.remote))}>
          {p.b.remote ? "Basculer (suivre)" : "Basculer"}
        </button>
      </Show>
      <button class="link-btn" onClick={() => startForm({ kind: "create", from: p.b.current ? null : p.b.name })}>
        Nouvelle branche d'ici…
      </button>
      <Show when={!p.b.current && !state.git.detached}>
        <button class="link-btn" onClick={act(() => merge(p.b.name))}>
          Fusionner dans {current()}
        </button>
      </Show>
      <Show when={!p.b.remote}>
        <button class="link-btn" onClick={() => startForm({ kind: "rename", old: p.b.name })}>
          Renommer…
        </button>
      </Show>
      <Show when={!p.b.remote && !p.b.current}>
        <button class="link-btn danger" onClick={act(() => deleteBranch(p.b.name))}>
          Supprimer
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
        onDblClick={() => !p.b.current && act(() => checkout(p.b.name, p.b.remote))()}
        title={`${p.b.name}${p.b.upstream ? ` → ${p.b.upstream}` : ""}\n${p.b.summary}`}
      >
        <span class="branch-mark">{p.b.current ? "●" : ""}</span>
        <span class="branch-name">{p.b.name}</span>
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
      <div class="branch-remote-actions">
        <button disabled={!!gitBusy()} onClick={act(fetchAll)} title="Récupérer l'état de tous les dépôts distants (git fetch --all --prune)">
          Fetch
        </button>
        <button
          disabled={!!gitBusy() || !state.git.upstream}
          onClick={act(pull)}
          title={state.git.upstream ? `Récupérer et intégrer ${state.git.upstream}` : "Pas de branche distante suivie"}
        >
          Pull{state.git.behind ? ` ↓${state.git.behind}` : ""}
        </button>
        <button
          disabled={!!gitBusy() || !!state.git.detached}
          onClick={act(() => pushBranch(false))}
          title={state.git.upstream ? `Pousser vers ${state.git.upstream}` : "Publier la branche sur le dépôt distant"}
        >
          {state.git.upstream ? "Push" : "Publier"}
          {state.git.ahead ? ` ↑${state.git.ahead}` : ""}
        </button>
        <Show when={state.git.ahead && state.git.behind}>
          <button class="danger-btn" disabled={!!gitBusy()} onClick={act(() => pushBranch(true))} title="Remplacer la branche distante (--force-with-lease)">
            Forcer le push
          </button>
        </Show>
        <span class="spacer" />
        <button class="primary" onClick={() => startForm({ kind: "create", from: null })}>
          + Branche
        </button>
      </div>

      <Show when={form()}>
        {(f) => (
          <div class="branch-form">
            <div class="menu-label">
              {f().kind === "create"
                ? `Nouvelle branche depuis ${(f() as { from: string | null }).from ?? current()}`
                : `Renommer ${(f() as { old: string }).old}`}
            </div>
            <div class="stash-form">
              <input
                type="text"
                placeholder="nom-de-la-branche"
                value={name()}
                ref={(i) => requestAnimationFrame(() => i.select())}
                onInput={(e) => setName(e.currentTarget.value)}
                onKeyDown={(e) => e.key === "Enter" && void submit()}
              />
              <button class="primary" disabled={!name().trim()} onClick={() => void submit()}>
                {f().kind === "create" ? "Créer" : "Renommer"}
              </button>
            </div>
            <Show when={f().kind === "create"}>
              <label class="stash-option">
                <input type="checkbox" checked={switchAfter()} onChange={(e) => setSwitchAfter(e.currentTarget.checked)} />
                Basculer sur la nouvelle branche
              </label>
            </Show>
          </div>
        )}
      </Show>

      <div class="menu-sep" />
      <div class="stash-form">
        <input
          type="text"
          placeholder="Filtrer les branches…"
          value={filter()}
          ref={(i) => requestAnimationFrame(() => !form() && i.focus())}
          onInput={(e) => setFilter(e.currentTarget.value)}
        />
        <button class="icon-btn" title="Actualiser" onClick={() => void refetch()}>
          ⟳
        </button>
      </div>
      <div class="branch-list">
        <div class="menu-label">Locales</div>
        <For each={visible(false)} fallback={<div class="menu-label tree-dim">Aucune</div>}>
          {(b) => <Row b={b} />}
        </For>
        <Show when={visible(true).length}>
          <div class="menu-label">Distantes</div>
          <For each={visible(true)}>{(b) => <Row b={b} />}</For>
        </Show>
      </div>
      <div class="menu-label tree-dim">Clic : actions · double-clic : basculer</div>
    </div>
  );
}
