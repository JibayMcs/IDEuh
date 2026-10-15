import { createEffect, createMemo, createResource, createSignal, For, on, Show } from "solid-js";
import { api, basename, dirname, type BranchInfo, type CommitInfo } from "../lib/api";
import { cherryPick, createBranch, createTag, deleteTag, pushTag, revertCommit } from "../lib/git";
import { locale, t } from "../lib/i18n";
import { showView, viewVisible } from "../lib/layout";
import { gitRoot, reportError, state } from "../lib/store";
import { openCommitDiff } from "../lib/tabs";
import { relativeTime } from "../lib/time";
import { showContextMenu, type MenuItem } from "./ContextMenu";
import { commitGraph, graphWidth, type GraphRow } from "../lib/commitGraph";
import { openRebase } from "./RebaseDialog";
import FileIcon from "./FileIcon";
import { copyText } from "../lib/clipboard";
import { RepoSwitch } from "./RepoSelect";
import { Close, Refresh } from "./Icon";

const PAGE = 300;
/** Valeur du sélecteur de branche : toutes les branches (graphe complet). */
const ALL = "--all";

/** Dessin du graphe : largeur d'une voie, hauteur d'une ligne (celle de .history-row). */
const LANE = 12;
const ROW = 24;
const LANE_COLORS = ["#548af7", "#5fb865", "#e5a54b", "#c77dbb", "#4cb8b8", "#e06c75", "#b3ae60", "#9a8cf2"];
const laneColor = (k: number) => LANE_COLORS[k % LANE_COLORS.length];

/** Une ligne du graphe : voies qui passent, enfants qui convergent, départs vers les parents. */
function GraphCell(props: { row: GraphRow; width: number; unpushed: boolean; merge: boolean }) {
  const x = (k: number) => k * LANE + LANE / 2;
  const mid = ROW / 2;
  const curve = (x1: number, y1: number, x2: number, y2: number) =>
    x1 === x2 ? `M${x1} ${y1}L${x2} ${y2}` : `M${x1} ${y1}C${x1} ${(y1 + y2) / 2} ${x2} ${(y1 + y2) / 2} ${x2} ${y2}`;
  const passing = () =>
    props.row.top.flatMap((id, k) => {
      if (id === null || props.row.incoming.includes(k)) return [];
      const j = props.row.bottom.indexOf(id);
      return [{ d: curve(x(k), 0, x(j < 0 ? k : j), ROW), color: laneColor(k) }];
    });
  return (
    <svg class="history-graph" width={props.width * LANE} height={ROW}>
      <For each={passing()}>{(p) => <path d={p.d} stroke={p.color} />}</For>
      <For each={props.row.incoming}>
        {(k) => <path d={curve(x(k), 0, x(props.row.col), mid)} stroke={laneColor(k)} />}
      </For>
      <For each={props.row.parents}>
        {(j) => <path d={curve(x(props.row.col), mid, x(j), ROW)} stroke={laneColor(j)} />}
      </For>
      <circle
        cx={x(props.row.col)}
        cy={mid}
        r={props.merge ? 3 : 4}
        fill={props.unpushed ? "var(--git-added)" : props.merge ? "var(--bg)" : laneColor(props.row.col)}
        stroke={props.unpushed ? "var(--git-added)" : laneColor(props.row.col)}
      />
    </svg>
  );
}

const KIND_LETTER = { modified: "M", added: "A", deleted: "D", renamed: "R", untracked: "U", conflicted: "C" } as const;

const [filter, setFilter] = createSignal("");
/** Historique d'un fichier (chemin absolu) plutôt que de la branche. */
const [filePath, setFilePath] = createSignal<string | null>(null);
/** Branche affichée (`null` : la courante). */
const [branch, setBranch] = createSignal<string | null>(null);

/** Montre l'historique d'un fichier dans le panneau Historique. */
export function showFileHistory(path: string) {
  setFilePath(path);
  showView("history");
}
const [commits, setCommits] = createSignal<CommitInfo[]>([]);
const [complete, setComplete] = createSignal(false);
const [loading, setLoading] = createSignal(false);

async function load(more = false) {
  const root = gitRoot();
  if (!root || !state.git.isRepo) {
    setCommits([]);
    return;
  }
  setLoading(true);
  try {
    const skip = more ? commits().length : 0;
    // Rechargement : on garde au moins ce qui était déjà affiché.
    const limit = more ? PAGE : Math.max(PAGE, commits().length);
    const page = await api.gitLog(root, skip, limit, filePath(), branch());
    if (gitRoot() !== root) return;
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
      <button class="icon-btn" title={t("common.actions.refresh")} onClick={() => void load()}>
        <Refresh />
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
  const [tagOn, setTagOn] = createSignal<string | null>(null);
  const [tagName, setTagName] = createSignal("");
  const [branches] = createResource(
    // Dépôt en cours de création (git init) : une erreur lue par l'interface la ferait tomber.
    () => [gitRoot(), state.gitRevision, state.git.isRepo] as const,
    ([root, , repo]) => (root && repo ? api.gitBranches(root).catch((): BranchInfo[] => []) : Promise.resolve([])),
  );
  const rel = (p: string) => {
    const root = gitRoot();
    return root && p.startsWith(root + "/") ? p.slice(root.length + 1) : p;
  };

  // Rechargé après chaque changement Git, seulement quand le panneau est visible.
  createEffect(
    on(
      () => [gitRoot(), state.gitRevision, viewVisible("history"), filePath(), branch()] as const,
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

  // Graphe sur la liste complète chargée ; masqué pendant un filtre ou l'historique d'un fichier.
  const graph = createMemo(() => {
    if (filter().trim() || filePath()) return null;
    const rows = commitGraph(commits());
    return { rows, width: Math.min(graphWidth(rows), 12) };
  });

  /** Rebase interactif des commits de HEAD jusqu'à `c` compris (branche courante, sans fusion). */
  const rebaseItem = (c: CommitInfo): MenuItem => {
    const at = commits().findIndex((x) => x.id === c.id);
    const range = commits().slice(0, at + 1);
    const merges = range.some((x) => x.parents.length > 1);
    return {
      label: merges ? t("history.rebaseMerges") : t("history.rebaseFromHere"),
      disabled: merges || at < 0 || !!state.git.operation,
      action: () => openRebase(range, c.parents[0] ?? null),
    };
  };

  const menu = (e: MouseEvent, c: CommitInfo) =>
    showContextMenu(e, [
      { label: t("history.copyHash"), action: () => void copyText(c.id) },
      { label: t("history.copyMessage"), action: () => void copyText(c.message) },
      "separator",
      {
        label: t("history.newBranchHere"),
        action: () => {
          setBranchName("");
          setBranchFrom(c.id);
        },
      },
      {
        label: t("history.newTag"),
        action: () => {
          setTagName("");
          setTagOn(c.id);
        },
      },
      ...(branch() ? [{ label: t("history.cherryPick"), action: () => void cherryPick(c.id, c.summary) }] : []),
      ...(branch() || filePath() ? [] : [rebaseItem(c)]),
      { label: t("history.revert"), disabled: !!branch(), action: () => void revertCommit(c.id, c.summary) },
      ...c.tags.flatMap((name): MenuItem[] => [
        "separator",
        { label: t("history.pushTag", { name }), action: () => void pushTag(name) },
        { label: t("history.deleteTag", { name }), danger: true, action: () => void deleteTag(name) },
      ]),
    ]);

  return (
    <Show
      when={state.git.isRepo}
      fallback={
        <>
          <RepoSwitch />
          <div class="empty-hint">{t("git.notRepo")}</div>
        </>
      }
    >
      <div class="history">
        <RepoSwitch />
        <Show when={filePath()}>
          {(path) => (
            <div class="history-file-banner">
              <span>{t("history.fileHistory", { path: rel(path()) })}</span>
              <button class="icon-btn" title={t("history.clearFile")} onClick={() => setFilePath(null)}>
                <Close />
              </button>
            </div>
          )}
        </Show>
        <div class="history-filter">
          <select
            class="history-branch"
            title={t("history.branch")}
            value={branch() ?? ""}
            onChange={(e) => setBranch(e.currentTarget.value || null)}
          >
            <option value="">{t("history.current", { name: state.git.branch ?? "HEAD" })}</option>
            <option value={ALL}>{t("history.allBranches")}</option>
            <For each={(branches() ?? []).filter((b) => !b.current)}>
              {(b) => <option value={b.name}>{b.name}</option>}
            </For>
          </select>
          <input
            type="text"
            placeholder={t("history.filterPlaceholder")}
            value={filter()}
            onInput={(e) => setFilter(e.currentTarget.value)}
          />
        </div>
        <div class="history-list">
          <For
            each={shown()}
            fallback={
              <div class="empty-hint">
                {loading()
                  ? t("history.loading")
                  : state.git.hasCommits
                    ? t("history.noMatch")
                    : t("history.noCommits")}
              </div>
            }
          >
            {(c, i) => (
              <>
                <div
                  class="history-row"
                  classList={{ expanded: expanded() === c.id, merge: c.parents.length > 1 }}
                  onClick={() => setExpanded(expanded() === c.id ? null : c.id)}
                  onContextMenu={(e) => menu(e, c)}
                  title={`${c.short} · ${c.author} <${c.email}>\n${new Date(c.time * 1000).toLocaleString(locale())}\n\n${c.message}`}
                >
                  <Show
                    when={graph()}
                    fallback={
                      <span
                        class="history-dot"
                        classList={{ unpushed: c.unpushed }}
                        title={c.unpushed ? t("history.unpushed") : undefined}
                      />
                    }
                  >
                    {(g) => (
                      <GraphCell
                        row={g().rows[i()]}
                        width={g().width}
                        unpushed={c.unpushed}
                        merge={c.parents.length > 1}
                      />
                    )}
                  </Show>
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
                      placeholder={t("git.branch.namePlaceholder")}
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
                    <span class="tree-dim">{t("history.branchFormHint")}</span>
                  </div>
                </Show>
                <Show when={tagOn() === c.id}>
                  <div class="history-branch-form">
                    <input
                      type="text"
                      placeholder={t("history.tagPlaceholder")}
                      value={tagName()}
                      ref={(i) => requestAnimationFrame(() => i.focus())}
                      onInput={(e) => setTagName(e.currentTarget.value)}
                      onKeyDown={(e) => {
                        if (e.key === "Escape") setTagOn(null);
                        if (e.key === "Enter" && tagName().trim()) {
                          setTagOn(null);
                          void createTag(tagName().trim(), c.id);
                        }
                      }}
                    />
                    <span class="tree-dim">{t("history.tagFormHint")}</span>
                  </div>
                </Show>
                <Show when={expanded() === c.id}>
                  <CommitDetails commit={c} focus={filePath()} />
                </Show>
              </>
            )}
          </For>
          <Show when={!complete() && !filter() && commits().length}>
            <button class="link-btn history-more" disabled={loading()} onClick={() => void load(true)}>
              {loading() ? t("history.loading") : t("history.older")}
            </button>
          </Show>
        </div>
      </div>
    </Show>
  );
}

function CommitDetails(props: { commit: CommitInfo; focus: string | null }) {
  const [files] = createResource(
    () => [gitRoot(), props.commit.id] as const,
    ([root, id]) => (root ? api.gitCommitFiles(root, id) : Promise.resolve([])),
  );
  const root = () => gitRoot()!;
  const rel = (p: string) => (p.startsWith(root() + "/") ? p.slice(root().length + 1) : p);
  const body = () => props.commit.message.split("\n").slice(1).join("\n").trim();
  return (
    <div class="history-details">
      <div class="history-meta">
        <span class="history-hash" title={t("history.copyHash")} onClick={() => void copyText(props.commit.id)}>
          {props.commit.short}
        </span>
        <span>
          {props.commit.author} ·{" "}
          {new Date(props.commit.time * 1000).toLocaleString(locale(), { dateStyle: "medium", timeStyle: "short" })}
        </span>
      </div>
      <Show when={body()}>
        <pre class="history-body">{body()}</pre>
      </Show>
      <For
        each={files()}
        fallback={<div class="tree-dim history-nofile">{files.loading ? "…" : t("history.noFiles")}</div>}
      >
        {(f) => (
          <div
            class={`tree-row history-file git-${f.kind}`}
            classList={{
              active: state.activeTab === `commit:${props.commit.id}:${f.path}`,
              focused: f.path === props.focus,
            }}
            onClick={() => openCommitDiff(props.commit.id, f.path, f.oldPath)}
            title={f.oldPath ? `${rel(f.oldPath)} → ${f.relPath}` : f.relPath}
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
