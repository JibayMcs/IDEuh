/* @refresh reload */
// Actions Git de l'interface (commit, branches, dépôt distant, stash) et brouillon de commit.
// Les opérations passent par la commande git du système (crates/ideuh-core/src/git_cli.rs).
import { createEffect, createRoot, createSignal } from "solid-js";
import { createStore } from "solid-js/store";
import { ask } from "./dialogs";
import { api, basename, type Hunk, type RebaseOutcome, type RebaseStep } from "./api";
import { docState } from "./documents";
import { t } from "./i18n";
import { refreshGit } from "./project";
import { settings } from "./settings";
import { gitRoot, notify, reportError, state } from "./store";
import { isMainWindow } from "./windowRole";

// ---------------------------------------------------------------------------
// Opération en cours
// ---------------------------------------------------------------------------

/** Libellé de l'opération Git en cours (« Push… »), affiché dans l'interface. */
export const [gitBusy, setGitBusy] = createSignal<string | null>(null);

/** Lance une opération Git : indicateur, rafraîchissement, message de réussite ou d'erreur. */
async function op<T>(label: string, run: (root: string) => Promise<T>, done?: (result: T) => string | undefined) {
  const root = gitRoot();
  if (!root) return;
  if (gitBusy()) {
    notify(t("git.busyOperation", { op: gitBusy() ?? "" }));
    return;
  }
  setGitBusy(label);
  try {
    const result = await run(root);
    const message = done?.(result);
    if (message) notify(message, "info");
    return result;
  } catch (e) {
    reportError(e);
  } finally {
    setGitBusy(null);
    await refreshGit();
  }
}

// ---------------------------------------------------------------------------
// Brouillon de commit (par projet)
// ---------------------------------------------------------------------------

interface Draft {
  message: string;
  amend: boolean;
  /** Fichiers décochés ; tout le reste (y compris ce qui apparaît ensuite) est coché. */
  excluded: Record<string, boolean>;
  /** Blocs écartés du commit, par fichier (commit partiel ; non mémorisés entre sessions). */
  hunks: Record<string, Hunk[] | undefined>;
}

export const [draft, setDraft] = createStore<Draft>({ message: "", amend: false, excluded: {}, hunks: {} });

export const sameHunk = (a: Hunk, b: Hunk) =>
  a.oldStart === b.oldStart && a.oldLines === b.oldLines && a.newStart === b.newStart && a.newLines === b.newLines;
export const hunkExcluded = (path: string, h: Hunk) => !!draft.hunks[path]?.some((x) => sameHunk(x, h));
/** Inclut ou écarte un bloc du prochain commit. */
export function toggleHunk(path: string, h: Hunk) {
  const current = draft.hunks[path] ?? [];
  const next = hunkExcluded(path, h) ? current.filter((x) => !sameHunk(x, h)) : [...current, h];
  setDraft("hunks", path, next.length ? next : undefined);
}

/** Annule un bloc dans le fichier (le reste de ses modifications est gardé). */
export async function revertHunk(path: string, h: Hunk) {
  if (docState.dirty[path]) return notify(t("git.hunks.saveFirst"));
  const ok = await ask(t("git.hunks.revertConfirm", { line: h.newStart }), {
    title: t("git.hunks.revert"),
    kind: "warning",
    okLabel: t("git.hunks.revert"),
    cancelLabel: t("common.actions.cancel"),
  });
  if (ok) await op(t("git.busy.rollback"), (root) => api.gitRevertHunk(root, path, h));
}
const draftKey = (root: string) => `ideuh.commit:${root}`;

createRoot(() => {
  let loadedFor: string | undefined;
  createEffect(() => {
    const root = gitRoot();
    if (root === loadedFor) return;
    loadedFor = root;
    let saved: Partial<Draft> = {};
    try {
      saved = JSON.parse(localStorage.getItem(draftKey(root ?? "")) ?? "{}");
    } catch {
      /* brouillon illisible : on repart de zéro */
    }
    setDraft({ message: saved.message ?? "", amend: false, excluded: saved.excluded ?? {}, hunks: {} });
  });
  createEffect(() => {
    const root = gitRoot();
    const data = JSON.stringify({ message: draft.message, excluded: { ...draft.excluded } });
    if (root && root === loadedFor) localStorage.setItem(draftKey(root), data);
  });
});

export const isChecked = (path: string) => !draft.excluded[path];
export const setChecked = (path: string, on: boolean) => setDraft("excluded", path, on ? undefined! : true);

/** Fichiers cochés parmi les modifications actuelles (avec l'ancien chemin des renommés). */
export function checkedPaths(): string[] {
  return state.git.changes
    .filter((c) => isChecked(c.path))
    .flatMap((c) => (c.oldPath ? [c.path, c.oldPath] : [c.path]));
}

let lastMessage = "";

/** Amend : reprend le message du dernier commit si le champ est vide. */
export async function setAmend(on: boolean) {
  setDraft("amend", on);
  const root = gitRoot();
  if (!root) return;
  if (on && !draft.message.trim()) {
    try {
      lastMessage = await api.gitLastMessage(root);
      if (draft.amend && !draft.message.trim()) setDraft("message", lastMessage);
    } catch (e) {
      reportError(e);
    }
  } else if (!on && draft.message === lastMessage) {
    setDraft("message", "");
  }
}

/**
 * Pourquoi l'état du dépôt interdit un commit (même règle que `Draft::can_commit` du cœur) : une
 * opération en cours se conclut par « Continuer », un fichier en conflit doit d'abord être résolu.
 */
export function commitBlocked(): string | null {
  if (state.git.operation && OPERATIONS.includes(state.git.operation)) return t("git.commit.operationPending");
  if (state.git.changes.some((c) => c.kind === "conflicted" && isChecked(c.path))) return t("git.commit.conflicted");
  return null;
}

export async function commit(push = false) {
  const blocked = commitBlocked();
  if (blocked) return notify(blocked);
  const paths = checkedPaths();
  if (!draft.message.trim()) return notify(t("git.commit.noMessage"));
  if (!paths.length && !draft.amend) return notify(t("git.commit.noFiles"));
  const { amend, message } = draft;
  // Fichiers dont des blocs sont écartés : commités en partie.
  const partial = paths.filter((p) => draft.hunks[p]?.length).map((p) => ({ path: p, excluded: [...draft.hunks[p]!] }));
  const whole = paths.filter((p) => !draft.hunks[p]?.length);
  const summary = await op(amend ? t("git.busy.amend") : t("git.busy.commit"), (root) =>
    api.gitCommit(root, message, whole, amend, partial),
  );
  if (summary === undefined) return;
  // Les fichiers décochés le restent ; on oublie ceux qui n'ont plus de modification.
  const remaining = new Set(state.git.changes.map((c) => c.path));
  setDraft({
    // Un message écrit pendant le commit est gardé pour le suivant.
    message: draft.message === message ? "" : draft.message,
    amend: false,
    hunks: {},
    excluded: Object.fromEntries(
      Object.keys(draft.excluded)
        .filter((p) => remaining.has(p))
        .map((p) => [p, true]),
    ),
  });
  if (push) await pushBranch(false, t("git.commit.pushPrefix", { summary }));
  else notify(t(amend ? "git.commit.amended" : "git.commit.created", { summary }), "info");
}

// ---------------------------------------------------------------------------
// Génération du message par Claude
// ---------------------------------------------------------------------------

export const [generating, setGenerating] = createSignal(false);
/** Dépôt dont le message est en cours de rédaction : c'est la sienne que l'on arrête. */
let generatingFor: string | undefined;

export async function generateMessage() {
  const root = gitRoot();
  if (!root || generating()) return;
  const paths = checkedPaths();
  if (!paths.length && !draft.amend) return notify(t("git.generate.noFiles"));
  setGenerating(true);
  generatingFor = root;
  try {
    const { message, truncated } = await api.gitGenerateMessage(root, paths, draft.amend);
    setDraft("message", message);
    if (truncated) notify(t("git.generate.truncated"), "info");
  } catch (e) {
    if (String(e) !== "annulé") reportError(e);
  } finally {
    setGenerating(false);
  }
}

export const cancelGeneration = () => {
  if (generating() && generatingFor) void api.gitGenerateCancel(generatingFor);
};

// ---------------------------------------------------------------------------
// Fichiers
// ---------------------------------------------------------------------------

/** Annule les modifications (retour à HEAD ; les nouveaux fichiers vont à la corbeille). */
export async function rollback(paths: string[]) {
  if (!paths.length) return;
  const names = paths.map((p) => basename(p));
  const ok = await ask(
    `${names.slice(0, 8).join("\n")}${names.length > 8 ? `\n${t("git.rollback.more", { count: names.length - 8 })}` : ""}\n\n` +
      t("git.rollback.details"),
    {
      title: t("git.rollback.title"),
      kind: "warning",
      okLabel: t("git.rollback.ok"),
      cancelLabel: t("git.rollback.keep"),
    },
  );
  if (!ok) return;
  await op(t("git.busy.rollback"), (root) => api.gitRollback(root, paths));
}

// ---------------------------------------------------------------------------
// Dépôt distant
// ---------------------------------------------------------------------------

const lastLine = (s: string) => s.trim().split("\n").filter(Boolean).pop() ?? "";

export async function pushBranch(force = false, prefix?: string) {
  if (force) {
    const ok = await ask(t("git.remote.forceMessage"), {
      title: t("git.remote.forceTitle"),
      kind: "warning",
      okLabel: t("git.remote.forceOk"),
      cancelLabel: t("common.actions.cancel"),
    });
    if (!ok) return;
  }
  await op(
    t("git.busy.push"),
    (root) => api.gitPush(root, force),
    (out) =>
      [prefix, t("git.remote.pushDone", { result: lastLine(out) || t("git.remote.upToDate") })]
        .filter(Boolean)
        .join("\n"),
  );
}

export const pull = () =>
  op(
    t("git.busy.pull"),
    (root) => api.gitPull(root),
    (out) => t("git.remote.pullDone", { result: lastLine(out) || t("git.remote.upToDate") }),
  );
export const fetchAll = () =>
  op(
    t("git.busy.fetch"),
    async (root) => {
      await api.gitFetch(root);
      lastFetch = Date.now();
      setAutoFetch({ at: Date.now(), error: null });
    },
    () => t("git.remote.fetchDone"),
  );

// ---------------------------------------------------------------------------
// Récupération automatique (`[git] auto_fetch_minutes`)
// ---------------------------------------------------------------------------

/** Dernière récupération (automatique ou non) et erreur éventuelle (menu Git). */
export const [autoFetch, setAutoFetch] = createStore<{ at: number | null; error: string | null }>({
  at: null,
  error: null,
});
let lastFetch = Date.now();

/**
 * Toutes les minutes : si le délai réglé est écoulé, `git fetch` silencieux (jamais de
 * demande de mot de passe). Les références distantes changent, le watcher met à jour ↓N.
 */
async function backgroundFetch() {
  const minutes = settings.git.autoFetchMinutes;
  const root = gitRoot();
  if (!minutes || !root || !state.git.isRepo || gitBusy() || Date.now() - lastFetch < minutes * 60_000) return;
  lastFetch = Date.now();
  try {
    if (await api.gitFetchBackground(root)) setAutoFetch({ at: Date.now(), error: null });
  } catch (e) {
    setAutoFetch({ at: Date.now(), error: String(e) });
  }
}
if (isMainWindow) setInterval(() => void backgroundFetch(), 60_000);

// ---------------------------------------------------------------------------
// Branches
// ---------------------------------------------------------------------------

export const checkout = (name: string, remote = false) =>
  op(
    t("git.busy.checkout", { name }),
    (root) => api.gitCheckout(root, name, remote),
    () => t("git.branch.checkedOut", { name: remote ? name.split("/").slice(1).join("/") : name }),
  );

export const createBranch = (name: string, start: string | null, checkoutAfter = true) =>
  op(
    t("git.busy.createBranch"),
    (root) => api.gitBranchCreate(root, name, start, checkoutAfter),
    () => t("git.branch.created", { name }),
  );

export const renameBranch = (old: string, name: string) =>
  op(
    t("git.busy.renameBranch"),
    (root) => api.gitBranchRename(root, old, name),
    () => t("git.branch.renamed", { name }),
  );

export async function deleteBranch(name: string) {
  const ok = await ask(t("git.branch.deleteMessage", { name }), {
    title: t("git.branch.deleteTitle"),
    kind: "warning",
    okLabel: t("common.actions.delete"),
    cancelLabel: t("common.actions.cancel"),
  });
  if (!ok) return;
  const root = gitRoot();
  if (!root) return;
  try {
    await api.gitBranchDelete(root, name, false);
    notify(t("git.branch.deleted", { name }), "info");
  } catch (e) {
    // Git refuse une branche non fusionnée : on propose de forcer, en le disant clairement.
    const force = await ask(`${e}\n\n${t("git.branch.unmergedWarning")}`, {
      title: t("git.branch.unmergedTitle"),
      kind: "warning",
      okLabel: t("git.branch.deleteAnyway"),
      cancelLabel: t("common.actions.cancel"),
    });
    if (force)
      await op(
        t("git.busy.deleting"),
        (r) => api.gitBranchDelete(r, name, true),
        () => t("git.branch.deleted", { name }),
      );
  }
  await refreshGit();
}

export async function merge(name: string) {
  const into = state.git.branch;
  const ok = await ask(t("git.merge.message", { name, into: into ?? "" }), {
    title: t("git.merge.title"),
    okLabel: t("git.merge.ok"),
    cancelLabel: t("common.actions.cancel"),
  });
  if (!ok) return;
  await op(
    t("git.busy.merge", { name }),
    (root) => api.gitMerge(root, name),
    (out) => t("git.merge.done", { result: lastLine(out) || t("git.merge.finished") }),
  );
  if (state.git.operation === "merge") notify(t("git.conflictsToResolve", { view: t("common.views.changes") }));
}

export async function revertCommit(id: string, summary: string) {
  const ok = await ask(t("git.revert.message", { summary }), {
    title: t("git.revert.title"),
    okLabel: t("git.revert.ok"),
    cancelLabel: t("common.actions.cancel"),
  });
  if (!ok) return;
  await op(
    t("git.busy.revert"),
    (root) => api.gitRevert(root, id),
    (s) => t("git.revert.done", { summary: s }),
  );
  if (state.git.operation === "revert") notify(t("git.conflictsToResolve", { view: t("common.views.changes") }));
}

/**
 * Conflit : tout un côté pour le fichier, qui est alors marqué résolu. Un côté qui a supprimé le
 * fichier le retire du disque : la question le dit, et le cœur refuse sans cet accord.
 */
export async function takeSide(path: string, side: "ours" | "theirs") {
  if (docState.dirty[path]) return notify(t("git.hunks.saveFirst"));
  const root = gitRoot();
  if (!root) return;
  let deleted: boolean;
  try {
    deleted = (await api.gitConflictSides(root, path))[side] === null;
  } catch (e) {
    return reportError(e);
  }
  const question = deleted ? "takeAllDelete" : "takeAllConfirm";
  const ok = await ask(t(`conflicts.${question}.${side}`, { name: basename(path) }), {
    title: t("conflicts.title"),
    kind: "warning",
    okLabel: t(`conflicts.takeAll.${side}`),
    cancelLabel: t("common.actions.cancel"),
  });
  if (ok)
    await op(
      t("git.busy.applying"),
      (root) => api.gitTakeSide(root, path, side, deleted),
      () => t("conflicts.resolved", { name: basename(path) }),
    );
}

/** Conflit résolu à la main (plus aucun marqueur) : `git add`. */
export async function markResolved(path: string) {
  if (docState.dirty[path]) return notify(t("git.hunks.saveFirst"));
  await op(
    t("git.busy.applying"),
    (root) => api.gitMarkResolved(root, path),
    () => t("conflicts.resolved", { name: basename(path) }),
  );
}

/** Applique un commit d'une autre branche sur la branche courante. */
export async function cherryPick(id: string, summary: string) {
  const ok = await ask(t("git.cherryPick.message", { summary, branch: state.git.branch ?? "HEAD" }), {
    title: t("git.cherryPick.title"),
    okLabel: t("git.cherryPick.ok"),
    cancelLabel: t("common.actions.cancel"),
  });
  if (!ok) return;
  await op(
    t("git.busy.cherryPick"),
    (root) => api.gitCherryPick(root, id),
    (s) => t("git.cherryPick.done", { summary: s }),
  );
  if (state.git.operation === "cherry-pick") notify(t("git.conflictsToResolve", { view: t("common.views.changes") }));
}

export const createTag = (name: string, id: string, message = "") =>
  op(
    t("git.busy.tag"),
    (root) => api.gitTagCreate(root, name, id, message),
    () => t("git.tag.created", { name }),
  );

export async function deleteTag(name: string) {
  const ok = await ask(t("git.tag.deleteConfirm", { name }), {
    title: t("git.tag.title"),
    kind: "warning",
    okLabel: t("common.actions.delete"),
    cancelLabel: t("common.actions.cancel"),
  });
  if (ok)
    await op(
      t("git.busy.tag"),
      (root) => api.gitTagDelete(root, name),
      () => t("git.tag.deleted", { name }),
    );
}

export const pushTag = (name: string) =>
  op(
    t("git.busy.push"),
    (root) => api.gitTagPush(root, name),
    () => t("git.tag.pushed", { name }),
  );

/** Arrêt sur conflit : la suite se fait depuis le panneau Changes (Continuer / Abandonner). */
function reportOutcome(outcome: RebaseOutcome | undefined, done: string) {
  if (!outcome) return;
  if (outcome === "done") notify(done, "info");
  else
    notify(
      [t("git.continue.conflicts", { view: t("common.views.changes") }), outcome.stopped.message]
        .filter(Boolean)
        .join("\n"),
    );
}

/** Rebase interactif des commits choisis (du plus ancien au plus récent) sur `base`. */
export async function rebaseInteractive(base: string | null, steps: RebaseStep[]) {
  const outcome = await op(t("git.busy.rebase"), (root) => api.gitRebaseInteractive(root, base, steps));
  reportOutcome(outcome, t("git.rebase.done"));
}

/** Reprend l'opération arrêtée, une fois les conflits résolus. */
export async function continueOperation() {
  const operation = state.git.operation;
  if (!operation || !OPERATIONS.includes(operation)) return;
  const outcome = await op(t("git.busy.continue"), (root) => api.gitContinue(root, operation));
  const label = operationLabel(operation);
  reportOutcome(outcome, t("git.continue.done", { op: label.charAt(0).toUpperCase() + label.slice(1) }));
}

/** Opérations abandonnables ; libellés dans git.operations.* et git.banner.*. */
const OPERATIONS = ["merge", "rebase", "cherry-pick", "revert"];

export async function abortOperation() {
  const operation = state.git.operation;
  if (!operation || !OPERATIONS.includes(operation)) return;
  const ok = await ask(t("git.abort.message", { op: operationLabel(operation) }), {
    title: t("git.abort.title"),
    kind: "warning",
    okLabel: t("git.abort.ok"),
    cancelLabel: t("git.abort.cancel"),
  });
  if (ok)
    await op(
      t("git.busy.abort"),
      (root) => api.gitAbort(root, operation),
      () => t("git.abort.done"),
    );
}

/** « la fusion », « le rebase »… (nom brut pour une opération inconnue). */
export const operationLabel = (op: string) => (OPERATIONS.includes(op) ? t(`git.operations.${op}`) : op);

/** Bandeau de Changes pendant une opération en cours. */
export const operationBanner = (op: string) =>
  OPERATIONS.includes(op) ? t(`git.banner.${op}`) : t("git.banner.other", { op: op[0].toUpperCase() + op.slice(1) });

// ---------------------------------------------------------------------------
// Stash
// ---------------------------------------------------------------------------

export const stashPush = (message: string, includeUntracked: boolean) =>
  op(
    t("git.busy.stash"),
    (root) => api.gitStashPush(root, message, includeUntracked),
    () => t("git.stash.pushed"),
  );

export async function stashAction(index: number, action: "apply" | "pop" | "drop") {
  if (action === "drop") {
    const ok = await ask(t("git.stash.dropMessage"), {
      title: t("git.stash.dropTitle"),
      kind: "warning",
      okLabel: t("common.actions.delete"),
      cancelLabel: t("common.actions.cancel"),
    });
    if (!ok) return;
  }
  const label = t({ apply: "git.busy.applying", pop: "git.busy.applying", drop: "git.busy.deleting" }[action]);
  const done = t({ apply: "git.stash.applied", pop: "git.stash.popped", drop: "git.stash.dropped" }[action]);
  await op(
    label,
    (root) => api.gitStashAction(root, index, action),
    () => done,
  );
}
