import { createEffect, createMemo, createResource, createSignal, For, on, Show } from "solid-js";
import { api, basename, dirname, type CommitInfo } from "../lib/api";
import { createBranch, revertCommit } from "../lib/git";
import { openCommitDiff, reportError, state, viewVisible } from "../lib/store";
import { showContextMenu } from "./ContextMenu";

const PAGE = 300;

const KIND_LETTER = { modified: "M", added: "A", deleted: "D", renamed: "R", untracked: "U", conflicted: "C" } as const;

/** « il y a 5 min », « hier », puis la date. */
export function relativeTime(seconds: number): string {
  const diff = Date.now() / 1000 - seconds;
  if (diff < 60) return "à l'instant";
  if (diff < 3600) return `il y a ${Math.floor(diff / 60)} min`;
  if (diff < 86400) return `il y a ${Math.floor(diff / 3600)} h`;
  if (diff < 2 * 86400) return "hier";
  if (diff < 7 * 86400) return `il y a ${Math.floor(diff / 86400)} j`;
  return new Date(seconds * 1000).toLocaleDateString("fr-FR", { day: "numeric", month: "short", year: "numeric" });
}

const [filter, setFilter] = createSignal("");
const [commits, setCommits] = createSignal<CommitInfo[]>([]);
const [complete, setComplete] = createSignal(false);
const [loading, setLoading] = createSignal(false);

async function load(more = false) {
  const root = state.project?.root;
  if (!root || !state.git.isRepo) {
    setCommits([]);
    return;
  }
  setLoading(true);
  try {
    const skip = more ? commits().length : 0;
    // Rechargement : on garde au moins ce qui était déjà affiché.
    const limit = more ? PAGE : Math.max(PAGE, commits().length);
    const page = await api.gitLog(root, skip, limit);
    if (state.project?.root !== root) return;
    setCommits(more ? [...commits(), ...page] : page);
    setComplete(page.length < limit);
  } catch (e) {
    reportError(e);
  } finally {
    setLoading(false);
  }
}

/** Barre de l'historique : nombre de commits chargés et actualisation. */
export function HistoryActions() {
  return (
    <span class="bar-actions">
      <button class="icon-btn" title="Actualiser" onClick={() => void load()}>
        ⟳
      </button>
    </span>
  );
}

/**
 * Historique de la branche courante. Un clic sur un commit montre son message complet et
 * ses fichiers ; un clic sur un fichier ouvre ses changements (lecture seule).
 */
export function HistoryBody() {
  const [expanded, setExpanded] = createSignal<string | null>(null);
  const [branchFrom, setBranchFrom] = createSignal<string | null>(null);
  const [branchName, setBranchName] = createSignal("");

  // Rechargé après chaque changement Git, seulement quand le panneau est visible.
  createEffect(
    on(
      () => [state.project?.root, state.gitRevision, viewVisible("history")] as const,
      ([root, , visible], prev) => {
        if (!visible) return;
        if (prev && prev[0] !== root) setExpanded(null);
        void load();
      },
    ),
  );

  const shown = createMemo(() => {
    const q = filter().trim().toLowerCase();
    if (!q) return commits();
    return commits().filter(
      (c) =>
        c.summary.toLowerCase().includes(q) ||
        c.author.toLowerCase().includes(q) ||
        c.id.startsWith(q) ||
        c.refs.some((r) => r.toLowerCase().includes(q)),
    );
  });

  const menu = (e: MouseEvent, c: CommitInfo) =>
    showContextMenu(e, [
      { label: "Copier le hash", action: () => void navigator.clipboard.writeText(c.id) },
      { label: "Copier le message", action: () => void navigator.clipboard.writeText(c.message) },
      "separator",
      {
        label: "Nouvelle branche ici…",
        action: () => {
          setBranchName("");
          setBranchFrom(c.id);
        },
      },
      { label: "Annuler ce commit (revert)…", action: () => void revertCommit(c.id, c.summary) },
    ]);

  return (
    <Show when={state.git.isRepo} fallback={<div class="empty-hint">Pas un dépôt Git</div>}>
      <div class="history">
        <div class="history-filter">
          <input
            type="text"
            placeholder="Filtrer : message, auteur, hash, branche…"
            value={filter()}
            onInput={(e) => setFilter(e.currentTarget.value)}
          />
        </div>
        <div class="history-list">
          <For
            each={shown()}
            fallback={<div class="empty-hint">{loading() ? "Chargement…" : state.git.hasCommits ? "Aucun commit ne correspond" : "Aucun commit"}</div>}
          >
            {(c) => (
              <>
                <div
                  class="history-row"
                  classList={{ expanded: expanded() === c.id, merge: c.parents.length > 1 }}
                  onClick={() => setExpanded(expanded() === c.id ? null : c.id)}
                  onContextMenu={(e) => menu(e, c)}
                  title={`${c.short} · ${c.author} <${c.email}>\n${new Date(c.time * 1000).toLocaleString("fr-FR")}\n\n${c.message}`}
                >
                  <span class="history-dot" classList={{ unpushed: c.unpushed }} title={c.unpushed ? "Pas encore poussé" : undefined} />
                  <span class="history-summary">{c.summary}</span>
                  <For each={c.refs}>
                    {(r) => (
                      <span class="history-ref" classList={{ head: r === "HEAD", remote: r.includes("/") }}>
                        {r}
                      </span>
                    )}
                  </For>
                  <span class="tree-dim history-author">{c.author}</span>
                  <span class="tree-dim history-date">{relativeTime(c.time)}</span>
                </div>
                <Show when={branchFrom() === c.id}>
                  <div class="history-branch-form">
                    <input
                      type="text"
                      placeholder="nom-de-la-branche"
                      value={branchName()}
                      ref={(i) => requestAnimationFrame(() => i.focus())}
                      onInput={(e) => setBranchName(e.currentTarget.value)}
                      onKeyDown={(e) => {
                        if (e.key === "Escape") setBranchFrom(null);
                        if (e.key === "Enter" && branchName().trim()) {
                          setBranchFrom(null);
                          void createBranch(branchName().trim(), c.id, true);
                        }
                      }}
                    />
                    <span class="tree-dim">Entrée : créer et basculer · Échap : annuler</span>
                  </div>
                </Show>
                <Show when={expanded() === c.id}>
                  <CommitDetails commit={c} />
                </Show>
              </>
            )}
          </For>
          <Show when={!complete() && !filter() && commits().length}>
            <button class="link-btn history-more" disabled={loading()} onClick={() => void load(true)}>
              {loading() ? "Chargement…" : "Commits plus anciens"}
            </button>
          </Show>
        </div>
      </div>
    </Show>
  );
}

function CommitDetails(props: { commit: CommitInfo }) {
  const [files] = createResource(
    () => [state.project?.root, props.commit.id] as const,
    ([root, id]) => (root ? api.gitCommitFiles(root, id) : Promise.resolve([])),
  );
  const root = () => state.project!.root;
  const rel = (p: string) => (p.startsWith(root() + "/") ? p.slice(root().length + 1) : p);
  const body = () => props.commit.message.split("\n").slice(1).join("\n").trim();
  return (
    <div class="history-details">
      <div class="history-meta">
        <span class="history-hash" title="Copier le hash" onClick={() => void navigator.clipboard.writeText(props.commit.id)}>
          {props.commit.short}
        </span>
        <span>
          {props.commit.author} · {new Date(props.commit.time * 1000).toLocaleString("fr-FR", { dateStyle: "medium", timeStyle: "short" })}
        </span>
      </div>
      <Show when={body()}>
        <pre class="history-body">{body()}</pre>
      </Show>
      <For each={files()} fallback={<div class="tree-dim history-nofile">{files.loading ? "…" : "Aucun fichier"}</div>}>
        {(f) => (
          <div
            class={`tree-row history-file git-${f.kind}`}
            classList={{ active: state.activeTab === `commit:${props.commit.id}:${f.path}` }}
            onClick={() => openCommitDiff(props.commit.id, f.path, f.oldPath)}
            title={f.oldPath ? `${rel(f.oldPath)} → ${f.relPath}` : f.relPath}
          >
            <span class={`change-letter git-${f.kind}`}>{KIND_LETTER[f.kind]}</span>
            <span class="tree-name">{basename(f.relPath)}</span>
            <span class="tree-dim">{f.relPath.includes("/") ? dirname(f.relPath) : ""}</span>
          </div>
        )}
      </For>
    </div>
  );
}
